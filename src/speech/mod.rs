//! OSK dictation speech service.
//!
//! Speech is a product service consumed by the OSK, not an OS integration
//! primitive. Backends emit [`SpeechEvent`]s on a stream; the app maps them
//! into iced messages without blocking the UI.
//!
//! Real STT is provided by a dynamically-loaded engine DLC (Vosk by default;
//! `backend_sherpa` scaffold selectable via `SDSC_STT_BACKEND=sherpa` in
//! debug/test builds). Debug builds support mock injection via
//! `SDSC_MOCK_STT_*` env vars and replay `osk.dictation`.

#[cfg(any(debug_assertions, test))]
mod backend_sherpa;
mod backend_vosk;
pub mod install;
pub mod model;
pub mod runtime;
#[cfg(any(debug_assertions, test))]
mod sherpa_ffi;
#[cfg(any(debug_assertions, test))]
pub mod sherpa_paths;
mod vosk_ffi;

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

/// Start dictation. Returns a handle to stop it and a stream of events.
/// The stream ends after `Stopped` or a terminal error.
pub fn start() -> (SpeechHandle, SpeechStream) {
    #[cfg(debug_assertions)]
    if let Some(mock) = mock_from_env() {
        return mock;
    }
    start_real()
}

fn start_real() -> (SpeechHandle, SpeechStream) {
    #[cfg(any(debug_assertions, test))]
    if use_sherpa() {
        return start_sherpa_real();
    }
    start_vosk_real()
}

/// Sherpa selector. Debug/test builds honor `SDSC_STT_BACKEND=sherpa`;
/// release builds always use Vosk.
#[cfg(any(debug_assertions, test))]
fn use_sherpa() -> bool {
    matches!(
        std::env::var("SDSC_STT_BACKEND").as_deref(),
        Ok(v) if v.trim().eq_ignore_ascii_case("sherpa")
    )
}

fn start_vosk_real() -> (SpeechHandle, SpeechStream) {
    let runtime = match runtime::runtime_status() {
        runtime::RuntimeStatus::Ready(dir) => dir,
        runtime::RuntimeStatus::NotInstalled => {
            crate::platform::app_log::warn("speech: start failed: runtime not installed");
            return start_unavailable(
                "Speech runtime is not installed. Install the speech engine in Settings.",
            );
        }
        runtime::RuntimeStatus::Invalid(dir) => {
            crate::platform::app_log::warn(format!(
                "speech: start failed: runtime invalid at {}",
                dir.display()
            ));
            return start_unavailable(&format!("Speech runtime is invalid: {}", dir.display()));
        }
    };
    let model = match model::model_status() {
        model::ModelStatus::Ready(dir) => dir,
        model::ModelStatus::NotInstalled => {
            crate::platform::app_log::warn("speech: start failed: model not installed");
            return start_unavailable(
                "Speech model is not installed. Install a speech model in Settings.",
            );
        }
        model::ModelStatus::Invalid(dir) => {
            crate::platform::app_log::warn(format!(
                "speech: start failed: model invalid at {}",
                dir.display()
            ));
            return start_unavailable(&format!("Speech model is invalid: {}", dir.display()));
        }
        model::ModelStatus::NotFound(dir) => {
            crate::platform::app_log::warn(format!(
                "speech: start failed: model not found at {}",
                dir.display()
            ));
            return start_unavailable(&format!("Speech model not found: {}", dir.display()));
        }
    };
    crate::platform::app_log::info(format!(
        "speech: starting vosk runtime={} model={}",
        runtime.display(),
        model.display()
    ));
    backend_vosk::start_vosk(runtime, model)
}

#[cfg(any(debug_assertions, test))]
fn start_sherpa_real() -> (SpeechHandle, SpeechStream) {
    let runtime = match sherpa_paths::resolve_runtime_dir() {
        Ok(dir) => dir,
        Err(err) => {
            crate::platform::app_log::warn(format!("speech: sherpa start failed: {err}"));
            return start_unavailable(&err);
        }
    };
    let model = match sherpa_paths::resolve_model_files() {
        Ok(files) => files,
        Err(err) => {
            crate::platform::app_log::warn(format!("speech: sherpa start failed: {err}"));
            return start_unavailable(&err);
        }
    };
    crate::platform::app_log::info(format!(
        "speech: starting sherpa runtime={} model={}",
        runtime.display(),
        model.dir.display()
    ));
    backend_sherpa::start_sherpa(runtime, model)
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

/// Parse a Vosk final result JSON value into ranked candidates.
/// Supports `{"alternatives":[...]}` and MBR `{"text":"..."}` shapes.
pub(crate) fn parse_result_candidates(v: &serde_json::Value) -> Vec<SpeechCandidate> {
    if let Some(alts) = v.get("alternatives") {
        let mut candidates = parse_candidates_json(alts);
        // Vosk n-best order is usually best-first, but sort defensively when
        // confidence is present.
        if candidates.iter().any(|c| c.confidence.is_some()) {
            candidates.sort_by(|a, b| {
                b.confidence
                    .partial_cmp(&a.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        return candidates;
    }
    // MBR / plain text result
    let text = v
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Vec::new();
    }
    // If words carry confidences, compute a rough average for display/debug.
    let confidence = average_word_confidence(v);
    vec![SpeechCandidate { text, confidence }]
}

fn average_word_confidence(v: &serde_json::Value) -> Option<f64> {
    let result = v.get("result")?.as_array()?;
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for word in result {
        if let Some(conf) = word.get("conf").and_then(|v| v.as_f64()) {
            sum += conf;
            count += 1;
        }
    }
    (count > 0).then_some(sum / count as f64)
}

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

#[allow(dead_code)]
/// Preload the currently configured Vosk model in the background so the first
/// dictation session doesn't pay the full model-load cost.
pub fn prewarm_current_model() {
    let runtime = match runtime::runtime_status() {
        runtime::RuntimeStatus::Ready(dir) => dir,
        _ => return,
    };
    let model = match model::model_status() {
        model::ModelStatus::Ready(dir) => dir,
        _ => return,
    };
    backend_vosk::prewarm_model(runtime, model);
}

pub fn clear_model_cache() {
    backend_vosk::clear_model_cache();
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
    fn parse_alternatives_ranked() {
        let v = serde_json::json!({
            "alternatives": [
                {"text": "hello world", "confidence": 0.9},
                {"text": "hello word", "confidence": 0.4},
                {"text": "hello ward", "confidence": 0.6}
            ]
        });
        let c = parse_result_candidates(&v);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].text, "hello world");
        assert_eq!(c[1].text, "hello ward");
        assert_eq!(c[2].text, "hello word");
    }

    #[test]
    fn parse_mbr_text_result() {
        let v = serde_json::json!({"text": "hello world", "result": [{"conf": 0.8, "word":"hello"}, {"conf": 1.0, "word":"world"}]});
        let c = parse_result_candidates(&v);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].text, "hello world");
        assert!((c[0].confidence.unwrap() - 0.9).abs() < 0.001);
    }

    #[test]
    fn parse_empty_or_noise() {
        assert!(parse_result_candidates(&serde_json::json!({"text": ""})).is_empty());
        assert!(parse_result_candidates(&serde_json::json!({"text": "   "})).is_empty());
        assert!(parse_result_candidates(&serde_json::json!({"alternatives": []})).is_empty());
        assert!(parse_result_candidates(&serde_json::json!({"partial": "hi"})).is_empty());
    }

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
