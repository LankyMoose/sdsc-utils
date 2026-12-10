//! Data-input dictation speech service.
//!
//! Speech is a product service consumed by dictation, not an OS integration
//! primitive. Backends emit [`SpeechEvent`]s on a stream; the app maps them
//! into iced messages without blocking the UI.
//!
//! Real STT is a dynamically-loaded sherpa-onnx DLC (see
//! `notes/work/onnx-pivot.md`). Debug builds support mock injection via
//! `SDSC_MOCK_STT_*` env vars and replay `osk.dictation`.

#[cfg(feature = "speech")]
mod audio;
#[cfg(feature = "speech")]
mod backend_sherpa;
pub mod install;
#[cfg(feature = "speech")]
mod sherpa_ffi;
pub mod sherpa_paths;

#[cfg(debug_assertions)]
use iced::futures::StreamExt;
use iced::futures::{SinkExt, Stream};
use iced::stream;
use std::pin::Pin;

/// One candidate transcript from STT.
#[derive(Debug, Clone, PartialEq)]
pub struct SpeechCandidate {
    pub text: String,
    /// Engine-provided confidence when available. Not a calibrated probability.
    pub confidence: Option<f64>,
}

/// Events emitted by the speech recognition worker.
#[derive(Debug, Clone)]
pub enum SpeechEvent {
    /// Backend is loading runtime/model before capture starts.
    Loading(String),
    /// Recognizer is listening.
    Started,
    /// Partial hypothesis (UI may display, but must not commit).
    Hypothesis(String),
    /// Final recognized text (legacy single-result path). The app treats this as
    /// a single candidate requiring explicit commit.
    Result(String),
    /// Final recognized candidates ranked best-first. User must explicitly pick one.
    ResultCandidates(Vec<SpeechCandidate>),
    /// Throttled mic input level in 0.0..=1.0 for dictation animation.
    Level(f32),
    /// Recognition failed or became unavailable.
    Error(String),
    /// Worker stopped (user stop, close, or session end).
    Stopped,
}

/// Handle for stopping an active dictation session.
pub struct SpeechHandle {
    stop: Option<Box<dyn FnOnce() + Send>>,
}

impl SpeechHandle {
    pub fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

impl Drop for SpeechHandle {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
    }
}

/// Boxed speech event stream.
pub type SpeechStream = Pin<Box<dyn Stream<Item = SpeechEvent> + Send>>;

/// Start dictation with contextual hotwords for recognition biasing.
/// Empty hotwords means plain recognition. Returns a handle to stop it and a
/// stream of events. The stream ends after `Stopped` or a terminal error.
pub fn start(hotwords: &[String]) -> (SpeechHandle, SpeechStream) {
    #[cfg(debug_assertions)]
    if let Some(mock) = mock_from_env() {
        return mock;
    }
    start_real(hotwords)
}

fn start_real(hotwords: &[String]) -> (SpeechHandle, SpeechStream) {
    start_real_backend(hotwords)
}

#[cfg(feature = "speech")]
fn start_real_backend(hotwords: &[String]) -> (SpeechHandle, SpeechStream) {
    let runtime = match sherpa_paths::resolve_runtime_dir() {
        Ok(dir) => dir,
        Err(err) => {
            crate::platform::app_log::warn(format!("speech: start failed: {err}"));
            return start_unavailable(&err);
        }
    };
    let model = match sherpa_paths::resolve_model_files() {
        Ok(files) => files,
        Err(err) => {
            crate::platform::app_log::warn(format!("speech: start failed: {err}"));
            return start_unavailable(&err);
        }
    };
    crate::platform::app_log::info(format!(
        "speech: starting sherpa runtime={} model={} hotwords={}",
        runtime.display(),
        model.dir.display(),
        hotwords.len(),
    ));
    backend_sherpa::start_sherpa(runtime, model, hotwords)
}

/// Preload the configured sherpa model in the background so the first
/// dictation session finds a warm recognizer in the pool. No-op when
/// nothing is configured.
#[cfg(feature = "speech")]
pub fn prewarm_current_model() {
    let runtime = match sherpa_paths::resolve_runtime_dir() {
        Ok(dir) => dir,
        Err(_) => return,
    };
    let model = match sherpa_paths::resolve_model_files() {
        Ok(files) => files,
        Err(_) => return,
    };
    backend_sherpa::prewarm(runtime, model);
}

/// Slim builds carry no STT backend; dictation install/manage still works,
/// but recognition always reports unavailability (as when no DLC is set up).
#[cfg(not(feature = "speech"))]
pub fn prewarm_current_model() {}

#[cfg(not(feature = "speech"))]
fn start_real_backend(_hotwords: &[String]) -> (SpeechHandle, SpeechStream) {
    start_unavailable("speech dictation is not included in this build")
}

#[cfg(debug_assertions)]
fn mock_from_env() -> Option<(SpeechHandle, SpeechStream)> {
    let candidates = mock_candidates_from_env();
    let error = std::env::var("SDSC_MOCK_STT_ERROR").ok().and_then(|v| {
        let v = v.trim().to_string();
        (!v.is_empty()).then_some(v)
    });
    if candidates.is_empty() && error.is_none() {
        return None;
    }
    let delay_ms = std::env::var("SDSC_MOCK_STT_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(250);

    let (mut stop_tx, mut stop_rx) = iced::futures::channel::mpsc::channel::<()>(1);
    let handle = SpeechHandle {
        stop: Some(Box::new(move || {
            let _ = stop_tx.try_send(());
        })),
    };
    let stream = stream::channel(8, async move |mut output| {
        let _ = output.send(SpeechEvent::Started).await;
        let mut delay = Box::pin(iced::futures::FutureExt::fuse(async_std_like_sleep(
            delay_ms,
        )));
        let mut stop = Box::pin(iced::futures::FutureExt::fuse(stop_rx.next()));
        iced::futures::select! {
            _ = delay => {}
            _ = stop => {
                let _ = output.send(SpeechEvent::Stopped).await;
                return;
            }
        }
        if let Some(err) = error {
            let _ = output.send(SpeechEvent::Error(err)).await;
        } else if !candidates.is_empty() {
            let _ = output.send(SpeechEvent::ResultCandidates(candidates)).await;
        }
        let _ = output.send(SpeechEvent::Stopped).await;
    });
    Some((handle, Box::pin(stream)))
}

#[cfg(debug_assertions)]
fn mock_candidates_from_env() -> Vec<SpeechCandidate> {
    if let Ok(raw) = std::env::var("SDSC_MOCK_STT_CANDIDATES") {
        let raw = raw.trim();
        if !raw.is_empty() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
                return parse_candidates_json(&v);
            }
            // Simple delimited fallback: "one|two|three"
            return raw
                .split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|text| SpeechCandidate {
                    text: text.to_string(),
                    confidence: None,
                })
                .collect();
        }
    }
    std::env::var("SDSC_MOCK_STT_TEXT")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|text| {
            vec![SpeechCandidate {
                text,
                confidence: None,
            }]
        })
        .unwrap_or_default()
}

/// Parse replay/mock candidate JSON: either an array of candidate objects or
/// strings, or an object holding an `alternatives`/`candidates` array.
/// Debug/test-only: only the replay and mock paths feed JSON candidates.
#[cfg(any(debug_assertions, test))]
pub(crate) fn parse_candidates_json(v: &serde_json::Value) -> Vec<SpeechCandidate> {
    let arr = match v {
        serde_json::Value::Array(arr) => arr.as_slice(),
        serde_json::Value::Object(map) => map
            .get("alternatives")
            .or_else(|| map.get("candidates"))
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]),
        _ => &[],
    };
    let mut out = Vec::new();
    for item in arr {
        match item {
            serde_json::Value::String(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    out.push(SpeechCandidate {
                        text: text.to_string(),
                        confidence: None,
                    });
                }
            }
            serde_json::Value::Object(map) => {
                let Some(text) = map
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let confidence = map
                    .get("confidence")
                    .or_else(|| map.get("conf"))
                    .and_then(|v| v.as_f64());
                out.push(SpeechCandidate {
                    text: text.to_string(),
                    confidence,
                });
            }
            _ => {}
        }
    }
    out
}

#[cfg(debug_assertions)]
async fn async_std_like_sleep(ms: u64) {
    // iced runs on tokio in this app; use a thread timer bridged through a
    // oneshot so we don't depend on a tokio time feature here.
    let (tx, rx) = iced::futures::channel::oneshot::channel::<()>();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        let _ = tx.send(());
    });
    let _ = rx.await;
}

pub(crate) fn start_unavailable(reason: &str) -> (SpeechHandle, SpeechStream) {
    let reason = reason.to_string();
    let stream = stream::channel(4, async move |mut output| {
        let _ = output.send(SpeechEvent::Error(reason)).await;
        let _ = output.send(SpeechEvent::Stopped).await;
    });
    (SpeechHandle { stop: None }, Box::pin(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_candidates_json_shapes() {
        let v = serde_json::json!([{"text":"a","confidence":0.5}, "b", {"text":""}, {"nope":1}]);
        let c = parse_candidates_json(&v);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].text, "a");
        assert_eq!(c[1].text, "b");
        assert_eq!(c[1].confidence, None);
    }
}
