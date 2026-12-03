//! Vosk+cpal speech recognition backend.
//!
//! Runs on a dedicated worker thread: loads Vosk runtime/model, opens the
//! default input device via cpal, feeds audio to the recognizer, and emits
//! `SpeechEvent`s. Mic level is computed from captured samples and emitted as
//! throttled `SpeechEvent::Level` events for UI animation.

use crate::speech::vosk_ffi::VoskApi;
use crate::speech::{SpeechEvent, SpeechHandle, SpeechStream};
use iced::futures::{SinkExt, StreamExt};
use iced::stream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub fn start_vosk(runtime_dir: PathBuf, model_dir: PathBuf) -> (SpeechHandle, SpeechStream) {
    use iced::futures::channel::mpsc as iced_mpsc;

    let (event_tx, mut event_rx) = iced_mpsc::unbounded::<SpeechEvent>();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);

    let worker = std::thread::Builder::new()
        .name("sdsc-osk-vosk".into())
        .spawn(move || {
            if let Err(err) = run(event_tx.clone(), thread_stop, runtime_dir, model_dir) {
                let _ = event_tx.unbounded_send(SpeechEvent::Error(err));
            }
            let _ = event_tx.unbounded_send(SpeechEvent::Stopped);
        });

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
        drop(worker);
    });

    (handle, Box::pin(stream))
}

fn run(
    event_tx: iced::futures::channel::mpsc::UnboundedSender<SpeechEvent>,
    stop: Arc<AtomicBool>,
    runtime_dir: PathBuf,
    model_dir: PathBuf,
) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let api = VoskApi::load(&runtime_dir)?;
    api.set_log_level(-1);

    let model_path = model_dir.to_string_lossy();
    let c_model = std::ffi::CString::new(model_path.as_ref())
        .map_err(|_| "invalid model path".to_string())?;
    let model = unsafe { api.model_new(c_model.as_ptr()) };
    if model.is_null() {
        return Err(format!(
            "failed to load Vosk model from {}",
            model_dir.display()
        ));
    }

    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "no default input device found".to_string())?;
    let config = device
        .default_input_config()
        .map_err(|e| format!("default input config failed: {e}"))?;
    let sample_rate = config.sample_rate().0 as f32;
    let channels = config.channels();

    let recognizer = unsafe { api.recognizer_new(model, sample_rate) };
    if recognizer.is_null() {
        unsafe { api.model_free(model) };
        return Err("failed to create Vosk recognizer".to_string());
    }
    unsafe {
        api.recognizer_set_words(recognizer, 1);
        api.recognizer_set_partial_words(recognizer, 1);
    }

    let recognizer = Arc::new(Mutex::new(RecognizerHandle {
        api: api.clone(),
        ptr: recognizer,
    }));
    let model = ModelHandle {
        api: api.clone(),
        ptr: model,
    };
    let _model_guard = model; // freed on drop at end

    let level_bits = Arc::new(AtomicU32::new(0f32.to_bits()));
    let last_partial = Arc::new(Mutex::new(String::new()));

    let err_tx = event_tx.clone();
    let err_fn = move |err| {
        let _ = err_tx.unbounded_send(SpeechEvent::Error(format!("audio stream error: {err}")));
    };

    let stream = build_input_stream(
        &device,
        &config,
        Arc::clone(&recognizer),
        event_tx.clone(),
        Arc::clone(&last_partial),
        Arc::clone(&level_bits),
        channels,
        err_fn,
    )?;

    stream
        .play()
        .map_err(|e| format!("failed to start input stream: {e}"))?;
    let _ = event_tx.unbounded_send(SpeechEvent::Started);

    let mut last_level_emit = std::time::Instant::now();
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if last_level_emit.elapsed() >= std::time::Duration::from_millis(50) {
            let level = f32::from_bits(level_bits.load(Ordering::Relaxed));
            let _ = event_tx.unbounded_send(SpeechEvent::Level(level.clamp(0.0, 1.0)));
            last_level_emit = std::time::Instant::now();
        }
    }

    drop(stream);

    if let Ok(rec) = recognizer.lock() {
        let final_json = unsafe { rec.api.recognizer_final_result(rec.ptr) };
        if let Some(text) = json_text(final_json)
            && !text.trim().is_empty()
        {
            let _ = event_tx.unbounded_send(SpeechEvent::Result(text));
        }
    }

    Ok(())
}

struct RecognizerHandle {
    api: VoskApi,
    ptr: *mut crate::speech::vosk_ffi::VoskRecognizer,
}
unsafe impl Send for RecognizerHandle {}

impl Drop for RecognizerHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { self.api.recognizer_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

struct ModelHandle {
    api: VoskApi,
    ptr: *mut crate::speech::vosk_ffi::VoskModel,
}
unsafe impl Send for ModelHandle {}

impl Drop for ModelHandle {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { self.api.model_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    recognizer: Arc<Mutex<RecognizerHandle>>,
    event_tx: iced::futures::channel::mpsc::UnboundedSender<SpeechEvent>,
    last_partial: Arc<Mutex<String>>,
    level_bits: Arc<AtomicU32>,
    channels: u16,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, String> {
    use cpal::traits::DeviceTrait;
    let stream_config: cpal::StreamConfig = config.clone().into();
    let err_fn = Arc::new(Mutex::new(err_fn));
    let mk_err = {
        let err_fn = Arc::clone(&err_fn);
        move || {
            let err_fn = Arc::clone(&err_fn);
            move |err| {
                if let Ok(mut f) = err_fn.lock() {
                    f(err);
                }
            }
        }
    };

    let stream = match config.sample_format() {
        cpal::SampleFormat::I16 => {
            let rec = Arc::clone(&recognizer);
            let tx = event_tx.clone();
            let lp = Arc::clone(&last_partial);
            let lb = Arc::clone(&level_bits);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[i16], _| feed_samples(&rec, &tx, &lp, &lb, data, channels),
                    mk_err(),
                    None,
                )
                .map_err(|e| format!("failed to build input stream: {e}"))?
        }
        cpal::SampleFormat::F32 => {
            let rec = Arc::clone(&recognizer);
            let tx = event_tx.clone();
            let lp = Arc::clone(&last_partial);
            let lb = Arc::clone(&level_bits);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[f32], _| {
                        let data: Vec<i16> = data
                            .iter()
                            .map(|v| (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                            .collect();
                        feed_samples(&rec, &tx, &lp, &lb, &data, channels)
                    },
                    mk_err(),
                    None,
                )
                .map_err(|e| format!("failed to build input stream: {e}"))?
        }
        cpal::SampleFormat::I32 => {
            let rec = Arc::clone(&recognizer);
            let tx = event_tx.clone();
            let lp = Arc::clone(&last_partial);
            let lb = Arc::clone(&level_bits);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[i32], _| {
                        let data: Vec<i16> = data.iter().map(|v| (*v >> 16) as i16).collect();
                        feed_samples(&rec, &tx, &lp, &lb, &data, channels)
                    },
                    mk_err(),
                    None,
                )
                .map_err(|e| format!("failed to build input stream: {e}"))?
        }
        other => return Err(format!("unsupported audio sample format: {other:?}")),
    };
    Ok(stream)
}

fn feed_samples(
    recognizer: &Arc<Mutex<RecognizerHandle>>,
    tx: &iced::futures::channel::mpsc::UnboundedSender<SpeechEvent>,
    last_partial: &Arc<Mutex<String>>,
    level_bits: &Arc<AtomicU32>,
    data: &[i16],
    channels: u16,
) {
    let mono: Vec<i16> = if channels <= 1 {
        data.to_vec()
    } else {
        let ch = channels as usize;
        data.chunks_exact(ch)
            .map(|frame| {
                let sum: i32 = frame.iter().map(|s| *s as i32).sum();
                (sum / ch as i32) as i16
            })
            .collect()
    };

    if !mono.is_empty() {
        let mut sum_sq = 0.0f32;
        for s in &mono {
            let f = *s as f32 / i16::MAX as f32;
            sum_sq += f * f;
        }
        let rms = (sum_sq / mono.len() as f32).sqrt();
        // Simple curve so normal speech is visible; clamp to 0..1.
        let level = (rms * 4.0).clamp(0.0, 1.0);
        level_bits.store(level.to_bits(), Ordering::Relaxed);
    }

    let Ok(rec) = recognizer.lock() else {
        return;
    };
    let accepted = unsafe {
        rec.api
            .recognizer_accept_waveform_s(rec.ptr, mono.as_ptr(), mono.len() as i32)
    };

    match accepted {
        0 => {
            let partial_json = unsafe { rec.api.recognizer_partial_result(rec.ptr) };
            if let Some(text) = json_partial(partial_json)
                && !text.trim().is_empty()
            {
                let mut last = last_partial.lock().unwrap_or_else(|e| e.into_inner());
                if *last != text {
                    *last = text.clone();
                    let _ = tx.unbounded_send(SpeechEvent::Hypothesis(text));
                }
            }
        }
        1 => {
            let result_json = unsafe { rec.api.recognizer_result(rec.ptr) };
            if let Some(text) = json_text(result_json)
                && !text.trim().is_empty()
            {
                if let Ok(mut last) = last_partial.lock() {
                    last.clear();
                }
                let _ = tx.unbounded_send(SpeechEvent::Result(text));
            }
        }
        _ => {}
    }
}

fn json_partial(ptr: *const std::ffi::c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().ok()?;
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    v.get("partial")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn json_text(ptr: *const std::ffi::c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().ok()?;
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    v.get("text")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}
