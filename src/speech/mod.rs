//! OSK dictation speech service.
//!
//! Speech is a product service consumed by the OSK, not an OS integration
//! primitive. Backends emit [`SpeechEvent`]s on a stream; the app maps them
//! into iced messages without blocking the UI.
//!
//! Real STT is provided by a dynamically-loaded Vosk runtime/model DLC (see
//! `notes/work/speech-dlc.md`). Debug builds support mock injection via
//! `SDSC_MOCK_STT_*` env vars and replay `osk.dictation`.

mod backend;
pub mod install;
pub mod model;
pub mod runtime;
mod vosk_ffi;

use iced::futures::{SinkExt, Stream, StreamExt};
use iced::stream;
use std::pin::Pin;

/// Events emitted by the speech recognition worker.
#[derive(Debug, Clone)]
pub enum SpeechEvent {
    /// Recognizer is listening.
    Started,
    /// Partial hypothesis (UI may display, but must not commit).
    Hypothesis(String),
    /// Final recognized text; safe to commit through the OSK host contract.
    Result(String),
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
    let runtime = match runtime::runtime_status() {
        runtime::RuntimeStatus::Ready(dir) => dir,
        runtime::RuntimeStatus::NotInstalled => {
            return start_unavailable(
                "Speech runtime is not installed. Install the speech engine in Settings.",
            );
        }
        runtime::RuntimeStatus::Invalid(dir) => {
            return start_unavailable(&format!("Speech runtime is invalid: {}", dir.display()));
        }
    };
    let model = match model::model_status() {
        model::ModelStatus::Ready(dir) => dir,
        model::ModelStatus::NotInstalled => {
            return start_unavailable(
                "Speech model is not installed. Install a speech model in Settings.",
            );
        }
        model::ModelStatus::Invalid(dir) => {
            return start_unavailable(&format!("Speech model is invalid: {}", dir.display()));
        }
        model::ModelStatus::NotFound(dir) => {
            return start_unavailable(&format!("Speech model not found: {}", dir.display()));
        }
    };
    backend::start_vosk(runtime, model)
}

#[cfg(debug_assertions)]
fn mock_from_env() -> Option<(SpeechHandle, SpeechStream)> {
    let text = std::env::var("SDSC_MOCK_STT_TEXT").ok()?;
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let delay_ms = std::env::var("SDSC_MOCK_STT_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(250);
    let error = std::env::var("SDSC_MOCK_STT_ERROR").ok().and_then(|v| {
        let v = v.trim().to_string();
        (!v.is_empty()).then_some(v)
    });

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
        } else {
            let _ = output.send(SpeechEvent::Result(text)).await;
        }
        let _ = output.send(SpeechEvent::Stopped).await;
    });
    Some((handle, Box::pin(stream)))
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
fn start_unavailable(reason: &str) -> (SpeechHandle, SpeechStream) {
    let reason = reason.to_string();
    let stream = stream::channel(4, async move |mut output| {
        let _ = output.send(SpeechEvent::Error(reason)).await;
        let _ = output.send(SpeechEvent::Stopped).await;
    });
    (SpeechHandle { stop: None }, Box::pin(stream))
}
