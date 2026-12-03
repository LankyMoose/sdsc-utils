//! OSK dictation speech recognition.
//!
//! Windows uses WinRT `Windows.Media.SpeechRecognition` in a dedicated worker.
//! Other platforms report unavailable. Events are delivered as a stream so the
//! app can map them into iced messages without blocking the UI.

use iced::futures::{SinkExt, Stream};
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
    #[cfg(windows)]
    {
        start_windows()
    }
    #[cfg(not(windows))]
    {
        start_unavailable("speech recognition is not available on this platform")
    }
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

#[cfg(windows)]
fn start_windows() -> (SpeechHandle, SpeechStream) {
    // TODO: implement WinRT SpeechRecognizer continuous session.
    start_unavailable("Windows speech recognition not yet implemented")
}
