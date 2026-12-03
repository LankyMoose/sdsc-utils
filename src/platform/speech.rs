//! OSK dictation speech recognition.
//!
//! Windows uses WinRT `Windows.Media.SpeechRecognition` in a dedicated worker.
//! Other platforms report unavailable. Events are delivered as a stream so the
//! app can map them into iced messages without blocking the UI.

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
    #[cfg(windows)]
    {
        start_windows()
    }
    #[cfg(not(windows))]
    {
        start_unavailable("speech recognition is not available on this platform")
    }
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
    // iced runs on tokio in this app; tokio time is available through
    // the runtime. Use a simple async timer via iced's futures compat.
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

#[cfg(windows)]
static PREV_SPEECH_WORKER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);

#[cfg(windows)]
fn start_windows() -> (SpeechHandle, SpeechStream) {
    use iced::futures::StreamExt;
    use iced::futures::channel::mpsc as iced_mpsc;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let (event_tx, mut event_rx) = iced_mpsc::unbounded::<SpeechEvent>();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);

    // Serialize workers to avoid WinRT recognizer start/stop races.
    // Serialize workers to avoid WinRT recognizer start/stop races.
    {
        let mut slot = PREV_SPEECH_WORKER.lock().ok();
        let previous = slot.as_mut().and_then(|s| s.take());
        let worker_tx = event_tx.clone();
        let worker = std::thread::Builder::new()
            .name("sdsc-osk-stt".into())
            .spawn(move || {
                if let Some(prev) = previous {
                    let _ = prev.join();
                }
                if thread_stop.load(Ordering::SeqCst) {
                    let _ = worker_tx.unbounded_send(SpeechEvent::Stopped);
                    return;
                }
                if let Err(err) = run_windows_recognizer(worker_tx.clone(), thread_stop) {
                    let _ = worker_tx.unbounded_send(SpeechEvent::Error(err));
                }
                let _ = worker_tx.unbounded_send(SpeechEvent::Stopped);
            });
        match worker {
            Ok(w) => {
                if let Some(s) = slot.as_mut() {
                    **s = Some(w);
                }
            }
            Err(err) => {
                let _ = event_tx.unbounded_send(SpeechEvent::Error(format!(
                    "speech worker spawn failed: {err}"
                )));
                let _ = event_tx.unbounded_send(SpeechEvent::Stopped);
            }
        }
    }

    let stop_flag_for_handle = Arc::clone(&stop_flag);
    let handle = SpeechHandle {
        stop: Some(Box::new(move || {
            stop_flag_for_handle.store(true, Ordering::SeqCst);
        })),
    };

    let stream = stream::channel(32, async move |mut output| {
        while let Some(event) = event_rx.next().await {
            let terminal = matches!(event, SpeechEvent::Stopped);
            let _ = output.send(event).await;
            if terminal {
                break;
            }
        }
        stop_flag.store(true, Ordering::SeqCst);
    });

    (handle, Box::pin(stream))
}

#[cfg(windows)]
fn request_microphone_access() -> Result<(), String> {
    use windows::Security::Authorization::AppCapabilityAccess::{
        AppCapability, AppCapabilityAccessStatus,
    };
    use windows::core::h;

    let capability = AppCapability::Create(h!("microphone"))
        .map_err(|e| format!("microphone capability check failed: {e}"))?;
    let status = capability
        .RequestAccessAsync()
        .map_err(|e| format!("microphone permission request failed: {e}"))?
        .get()
        .map_err(|e| format!("microphone permission request failed: {e}"))?;

    match status {
        AppCapabilityAccessStatus::Allowed => Ok(()),
        AppCapabilityAccessStatus::DeniedByUser | AppCapabilityAccessStatus::DeniedBySystem => {
            let _ = std::process::Command::new("explorer.exe")
                .arg("ms-settings:privacy-microphone")
                .spawn();
            Err("Microphone access denied. Opened Windows Settings > Privacy & security > Microphone.".to_string())
        }
        AppCapabilityAccessStatus::NotDeclaredByApp => {
            // Unpackaged/dev builds may not have package capability declaration;
            // let SpeechRecognizer report a clearer error if mic is truly unavailable.
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn map_speech_error(context: &str, err: windows::core::Error) -> String {
    const SPERR_SPEECH_PRIVACY_POLICY_NOT_ACCEPTED: u32 = 0x8004_5509;
    let code = err.code().0 as u32;
    if code == SPERR_SPEECH_PRIVACY_POLICY_NOT_ACCEPTED {
        let _ = std::process::Command::new("explorer.exe")
            .arg("ms-settings:privacy-speech")
            .spawn();
        return "Online speech recognition is disabled. Opened Windows Settings > Privacy & security > Speech to enable it.".to_string();
    }
    format!("{context}: {err}")
}

#[cfg(windows)]
fn run_windows_recognizer(
    event_tx: iced::futures::channel::mpsc::UnboundedSender<SpeechEvent>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::SpeechRecognition::{
        SpeechContinuousRecognitionCompletedEventArgs,
        SpeechContinuousRecognitionResultGeneratedEventArgs, SpeechContinuousRecognitionSession,
        SpeechRecognitionHypothesisGeneratedEventArgs, SpeechRecognitionQualityDegradingEventArgs,
        SpeechRecognitionResultStatus, SpeechRecognizer, SpeechRecognizerStateChangedEventArgs,
    };

    // Initialize MTA on this worker thread. SpeechRecognizer/WinRT async ops
    // are fine on MTA.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }

    let packaged = crate::platform::packaged::is_packaged();
    crate::platform::trace::event(
        crate::platform::trace::Lane::Platform,
        "osk.dictation.package_identity",
    )
    .field("packaged", packaged)
    .emit();
    if !packaged {
        return Err(
            "Speech recognition requires MSIX package identity (packaged or sparse package). Unpackaged dev builds may start capture but receive no recognition results."
                .to_string(),
        );
    }

    request_microphone_access()?;

    let recognizer = SpeechRecognizer::new().map_err(|e| format!("recognizer init failed: {e}"))?;
    if let Ok(lang) = recognizer.CurrentLanguage()
        && let Ok(tag) = lang.LanguageTag()
    {
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "osk.dictation.language",
        )
        .field("tag", tag.to_string_lossy())
        .emit();
    }

    let session = recognizer
        .ContinuousRecognitionSession()
        .map_err(|e| format!("continuous session unavailable: {e}"))?;

    // State changes help diagnose silent-start/no-result cases.
    {
        recognizer
            .StateChanged(&TypedEventHandler::<
                SpeechRecognizer,
                SpeechRecognizerStateChangedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref()
                    && let Ok(state) = args.State()
                {
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.dictation.recognizer_state",
                    )
                    .field("state", format!("{state:?}"))
                    .emit();
                }
                Ok(())
            }))
            .map_err(|e| format!("state handler failed: {e}"))?;
    }

    // Quality degradation helps diagnose silent/no-result sessions.
    {
        recognizer
            .RecognitionQualityDegrading(&TypedEventHandler::<
                SpeechRecognizer,
                SpeechRecognitionQualityDegradingEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref() {
                    let problem = args.Problem().ok();
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.dictation.quality_degrading",
                    )
                    .field("problem", format!("{problem:?}"))
                    .emit();
                }
                Ok(())
            }))
            .map_err(|e| format!("quality handler failed: {e}"))?;
    }

    // Hypothesis events: UI status only, never committed.
    {
        let tx = event_tx.clone();
        recognizer
            .HypothesisGenerated(&TypedEventHandler::<
                SpeechRecognizer,
                SpeechRecognitionHypothesisGeneratedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref()
                    && let Ok(hypothesis) = args.Hypothesis()
                    && let Ok(text) = hypothesis.Text()
                {
                    let text = text.to_string_lossy();
                    if !text.trim().is_empty() {
                        let _ = tx.unbounded_send(SpeechEvent::Hypothesis(text));
                    }
                }
                Ok(())
            }))
            .map_err(|e| format!("hypothesis handler failed: {e}"))?;
    }

    // Final results.
    {
        let tx = event_tx.clone();
        session
            .ResultGenerated(&TypedEventHandler::<
                SpeechContinuousRecognitionSession,
                SpeechContinuousRecognitionResultGeneratedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref()
                    && let Ok(result) = args.Result()
                {
                    let status = result.Status().ok();
                    let text = result.Text().ok().map(|t| t.to_string_lossy());
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.dictation.result_generated",
                    )
                    .field("status", format!("{status:?}"))
                    .field("len", text.as_ref().map(|t| t.chars().count()).unwrap_or(0))
                    .emit();
                    if status == Some(SpeechRecognitionResultStatus::Success)
                        && let Some(text) = text
                        && !text.trim().is_empty()
                    {
                        let _ = tx.unbounded_send(SpeechEvent::Result(text));
                    }
                }
                Ok(())
            }))
            .map_err(|e| format!("result handler failed: {e}"))?;
    }

    // Completed: errors or session end.
    {
        let tx = event_tx.clone();
        let stop2 = std::sync::Arc::clone(&stop);
        session
            .Completed(&TypedEventHandler::<
                SpeechContinuousRecognitionSession,
                SpeechContinuousRecognitionCompletedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref()
                    && let Ok(status) = args.Status()
                {
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.dictation.completed",
                    )
                    .field("status", format!("{status:?}"))
                    .emit();
                    // Success/UserCanceled/Timeout are normal end conditions.
                    let msg = match status {
                        SpeechRecognitionResultStatus::Success
                        | SpeechRecognitionResultStatus::UserCanceled
                        | SpeechRecognitionResultStatus::PauseLimitExceeded => None,
                        SpeechRecognitionResultStatus::MicrophoneUnavailable => {
                            let _ = std::process::Command::new("explorer.exe")
                                .arg("ms-settings:privacy-microphone")
                                .spawn();
                            Some("Microphone unavailable. Opened Windows Settings > Privacy & security > Microphone.".to_string())
                        }
                        SpeechRecognitionResultStatus::NetworkFailure => {
                            Some("Network failure".to_string())
                        }
                        SpeechRecognitionResultStatus::AudioQualityFailure => {
                            Some("Audio quality failure".to_string())
                        }
                        SpeechRecognitionResultStatus::GrammarCompilationFailure
                        | SpeechRecognitionResultStatus::GrammarLanguageMismatch => {
                            Some(format!("Speech grammar error: {status:?}"))
                        }
                        SpeechRecognitionResultStatus::TopicLanguageNotSupported => {
                            Some("Speech language not supported".to_string())
                        }
                        SpeechRecognitionResultStatus::Unknown => {
                            if !stop2.load(Ordering::SeqCst) {
                                Some("Speech recognition ended unexpectedly".to_string())
                            } else {
                                None
                            }
                        }
                        _ => {
                            if !stop2.load(Ordering::SeqCst) {
                                Some(format!("Speech recognition ended: {status:?}"))
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(msg) = msg {
                        let _ = tx.unbounded_send(SpeechEvent::Error(msg));
                    }
                }
                Ok(())
            }))
            .map_err(|e| format!("completed handler failed: {e}"))?;
    }

    // Compile default dictation constraints.
    let compile = recognizer
        .CompileConstraintsAsync()
        .map_err(|e| map_speech_error("compile constraints failed", e))?
        .get()
        .map_err(|e| map_speech_error("compile constraints failed", e))?;
    let compile_status = compile
        .Status()
        .map_err(|e| format!("compile status failed: {e}"))?;
    crate::platform::trace::event(
        crate::platform::trace::Lane::Platform,
        "osk.dictation.compile",
    )
    .field("status", format!("{compile_status:?}"))
    .emit();
    if compile_status != windows::Media::SpeechRecognition::SpeechRecognitionResultStatus::Success {
        return Err(format!("speech compilation failed: {compile_status:?}"));
    }

    session
        .StartAsync()
        .map_err(|e| map_speech_error("start recognition failed", e))?
        .get()
        .map_err(|e| map_speech_error("start recognition failed", e))?;

    let _ = event_tx.unbounded_send(SpeechEvent::Started);

    // Wait until stopped. The handle sets stop flag; OSK close/drop also
    // sets it through the stream guard.
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // Best-effort stop/cancel.
    if let Ok(op) = session.StopAsync() {
        let _ = op.get();
    } else if let Ok(op) = session.CancelAsync() {
        let _ = op.get();
    }

    Ok(())
}
