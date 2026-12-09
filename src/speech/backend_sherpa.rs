//! Sherpa-onnx streaming STT backend (single-candidate mode).
//!
//! Runs on a dedicated worker thread: loads the sherpa runtime/model, opens
//! the default input device via cpal, and feeds resampled float32 audio to an
//! online transducer recognizer. Sherpa exposes 1-best results only (no n-best
//! API), so finalized output maps to a one-item `ResultCandidates` list through
//! the existing explicit-commit layer (single candidate: sherpa exposes
//! 1-best only; see `notes/work/onnx-pivot.md`).
//!
//! Capture/normalization/metering reuse the engine-agnostic `audio::AudioNormState`;
//! only the final resample step (device rate to 16 kHz float32) is sherpa-specific.

use crate::speech::audio;
use crate::speech::sherpa_ffi::{
    SherpaApi, SherpaOnnxOnlineRecognizer, SherpaOnnxOnlineRecognizerConfig,
};
use crate::speech::sherpa_paths::SherpaModelFiles;
use crate::speech::{SpeechCandidate, SpeechEvent, SpeechHandle, SpeechStream};
use iced::futures::{SinkExt, StreamExt};
use iced::stream;
use std::ffi::{CString, c_int};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Sample rate the bundled transducer models expect.
const MODEL_SAMPLE_RATE: u32 = 16_000;
/// Feature dimension the bundled transducer models expect.
const MODEL_FEATURE_DIM: i32 = 80;
/// ONNX Runtime threads for the recognizer (spike default; tune in benchmark).
const NUM_THREADS: i32 = 2;

/// Pool of one: the most recently used recognizer, handed out exclusively.
/// A worker takes it at session start and returns it at session end; at most
/// one owner exists at a time, so no sharing hazards. A model switch or a
/// second concurrent session simply creates (and later replaces) it.
static RECOGNIZER_CACHE: OnceLock<Mutex<Option<CachedRecognizer>>> = OnceLock::new();

struct CachedRecognizer {
    dir: PathBuf,
    /// Normalized hotwords the recognizer was built with. Beam search bakes
    /// them in at creation, so a cached recognizer is only reusable for the
    /// same hotword set.
    hotwords: Vec<String>,
    api: SherpaApi,
    recognizer: *const SherpaOnnxOnlineRecognizer,
}

// Raw pointers cross threads only inside the pool or a single worker;
// the pool hands out exclusive ownership, never shared use.
unsafe impl Send for CachedRecognizer {}

fn cache() -> &'static Mutex<Option<CachedRecognizer>> {
    RECOGNIZER_CACHE.get_or_init(|| Mutex::new(None))
}

fn take_cached(
    dir: &Path,
    hotwords: &[String],
) -> Option<(SherpaApi, *const SherpaOnnxOnlineRecognizer)> {
    let mut guard = cache().lock().ok()?;
    let cached = guard.as_ref()?;
    if cached.dir != dir || cached.hotwords != hotwords {
        return None;
    }
    let cached = guard.take()?;
    Some((cached.api, cached.recognizer))
}

fn put_cached(
    dir: PathBuf,
    hotwords: Vec<String>,
    api: SherpaApi,
    recognizer: *const SherpaOnnxOnlineRecognizer,
) {
    let evicted = cache().lock().ok().and_then(|mut guard| {
        guard.replace(CachedRecognizer {
            dir,
            hotwords,
            api,
            recognizer,
        })
    });
    if let Some(old) = evicted {
        crate::platform::app_log::info("speech: sherpa evicting stale cached recognizer");
        unsafe {
            old.api.recognizer_destroy(old.recognizer);
        }
    }
}

/// Load the configured model in the background so the first dictation
/// session finds it warm. No-op when nothing is configured or the pool
/// already holds it.
pub fn prewarm(runtime_dir: PathBuf, model: SherpaModelFiles) {
    let hit = cache()
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|c| c.dir == model.dir))
        .unwrap_or(false);
    if hit {
        return;
    }
    std::thread::Builder::new()
        .name("sdsc-osk-sherpa-prewarm".into())
        .spawn(move || match create_recognizer(&runtime_dir, &model, &[]) {
            Ok((api, recognizer)) => {
                crate::platform::app_log::info("speech: sherpa prewarm ready");
                put_cached(model.dir, Vec::new(), api, recognizer);
            }
            Err(err) => {
                crate::platform::app_log::warn(format!("speech: prewarm failed: {err}"));
            }
        })
        .ok();
}

pub fn start_sherpa(
    runtime_dir: PathBuf,
    model: SherpaModelFiles,
    hotwords: &[String],
) -> (SpeechHandle, SpeechStream) {
    use iced::futures::channel::mpsc as iced_mpsc;

    let (event_tx, mut event_rx) = iced_mpsc::unbounded::<SpeechEvent>();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let hotwords = hotwords.to_vec();

    let worker = std::thread::Builder::new()
        .name("sdsc-osk-sherpa".into())
        .spawn(move || {
            if let Err(err) = run(event_tx.clone(), thread_stop, runtime_dir, model, hotwords) {
                crate::platform::app_log::warn(format!("speech: sherpa worker error: {err}"));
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

/// Build a recognizer for the given runtime + model, loading the model fresh.
/// Callers should prefer the pool (`take_cached`) and fall back here.
fn create_recognizer(
    runtime_dir: &Path,
    model: &SherpaModelFiles,
    hotwords: &[String],
) -> Result<(SherpaApi, *const SherpaOnnxOnlineRecognizer), String> {
    let api = SherpaApi::load(runtime_dir)?;
    crate::platform::app_log::info(format!(
        "speech: sherpa c-api version {}",
        api.version_str()
    ));

    // CString storage must outlive recognizer_create; the recognizer copies
    // what it needs during creation.
    let c_encoder = path_cstring(&model.encoder)?;
    let c_decoder = path_cstring(&model.decoder)?;
    let c_joiner = path_cstring(&model.joiner)?;
    let c_tokens = path_cstring(&model.tokens)?;
    let c_provider = CString::new("cpu").map_err(|e| e.to_string())?;

    // Hotwords bias decoding toward contextual phrases (game titles, history
    // domains). The model vocabulary is uppercase-only, so normalize here.
    // Beam search is required for hotwords; greedy stays the default otherwise.
    // hotwords_score is a spike default — tune against false boosts.
    let hotword_lines = normalize_hotwords(hotwords);
    let mut c_hotwords_path: Option<CString> = None;
    let mut decoding = "greedy_search";
    if !hotword_lines.is_empty() {
        let path = crate::persist::paths::data_dir().join("speech-hotwords.txt");
        match std::fs::write(&path, hotword_lines.join("\n") + "\n") {
            Ok(()) => {
                crate::platform::app_log::info(format!(
                    "speech: sherpa hotwords={} file={} decoding=modified_beam_search",
                    hotword_lines.len(),
                    path.display()
                ));
                match path_cstring(&path) {
                    Ok(c) => {
                        c_hotwords_path = Some(c);
                        decoding = "modified_beam_search";
                    }
                    Err(err) => {
                        crate::platform::app_log::warn(format!(
                            "speech: hotwords path invalid, falling back to greedy: {err}"
                        ));
                    }
                }
            }
            Err(err) => {
                crate::platform::app_log::warn(format!(
                    "speech: hotwords write failed, falling back to greedy: {err}"
                ));
            }
        }
    }
    let c_decoding = CString::new(decoding).map_err(|e| e.to_string())?;
    let _keepalive = [
        &c_encoder,
        &c_decoder,
        &c_joiner,
        &c_tokens,
        &c_provider,
        &c_decoding,
    ];

    let mut config: SherpaOnnxOnlineRecognizerConfig = unsafe { std::mem::zeroed() };
    config.feat_config.sample_rate = MODEL_SAMPLE_RATE as c_int;
    config.feat_config.feature_dim = MODEL_FEATURE_DIM;
    config.model_config.transducer.encoder = c_encoder.as_ptr();
    config.model_config.transducer.decoder = c_decoder.as_ptr();
    config.model_config.transducer.joiner = c_joiner.as_ptr();
    config.model_config.tokens = c_tokens.as_ptr();
    config.model_config.num_threads = NUM_THREADS;
    config.model_config.provider = c_provider.as_ptr();
    config.decoding_method = c_decoding.as_ptr();
    config.max_active_paths = 4;
    config.hotwords_file = c_hotwords_path
        .as_ref()
        .map(|c| c.as_ptr())
        .unwrap_or(std::ptr::null());
    config.hotwords_score = 1.5;
    config.enable_endpoint = 1;

    // Spike defaults for dictation; tune against live dictation feel.
    config.rule1_min_trailing_silence = 2.0;
    config.rule2_min_trailing_silence = 1.0;
    config.rule3_min_utterance_length = 20.0;

    let recognizer = unsafe { api.recognizer_create(&config) };
    if recognizer.is_null() {
        return Err("failed to create Sherpa online recognizer".to_string());
    }
    Ok((api, recognizer))
}

fn run(
    event_tx: iced::futures::channel::mpsc::UnboundedSender<SpeechEvent>,
    stop: Arc<AtomicBool>,
    runtime_dir: PathBuf,
    model: SherpaModelFiles,
    hotwords: Vec<String>,
) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let _ = event_tx.unbounded_send(SpeechEvent::Loading(
        "Loading Sherpa speech model...".to_string(),
    ));
    crate::platform::app_log::info(format!(
        "speech: sherpa loading runtime={} model={}",
        runtime_dir.display(),
        model.dir.display()
    ));
    let (api, recognizer) = match take_cached(&model.dir, &normalize_hotwords(&hotwords)) {
        Some((api, recognizer)) => {
            crate::platform::app_log::info("speech: sherpa reusing cached recognizer");
            (api, recognizer)
        }
        None => create_recognizer(&runtime_dir, &model, &hotwords)?,
    };
    let stream = unsafe { api.stream_create(recognizer) };
    if stream.is_null() {
        unsafe { api.recognizer_destroy(recognizer) };
        return Err("failed to create Sherpa online stream".to_string());
    }
    let session = SherpaSession {
        api: api.clone(),
        recognizer,
        stream,
    };

    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "no default input device found".to_string())?;
    let device_name = device.name().unwrap_or_else(|_| "<unknown>".to_string());
    let config = device
        .default_input_config()
        .map_err(|e| format!("default input config failed: {e}"))?;
    let device_rate = config.sample_rate().0;
    let channels = config.channels();
    crate::platform::app_log::info(format!(
        "speech: sherpa input device='{}' rate={} channels={} format={:?} (resampled to {})",
        device_name,
        device_rate,
        channels,
        config.sample_format(),
        MODEL_SAMPLE_RATE,
    ));

    let level_bits = Arc::new(AtomicU32::new(0f32.to_bits()));
    let last_hypothesis = Arc::new(Mutex::new(String::new()));
    let emitted_final = Arc::new(AtomicBool::new(false));
    let capture_buf: Arc<Mutex<Vec<i16>>> = Arc::new(Mutex::new(Vec::new()));
    let audio_queue: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));

    let norm = Arc::new(Mutex::new(audio::AudioNormState::new(
        channels,
        device_rate,
        config.sample_format(),
        audio::channel_mode_from_env(),
        audio::max_gain_from_env(),
    )));
    audio::log_norm_start(&norm);

    let err_tx = event_tx.clone();
    let err_fn = move |err| {
        let _ = err_tx.unbounded_send(SpeechEvent::Error(format!("audio stream error: {err}")));
    };

    let cpal_stream = build_input_stream(
        &device,
        &config,
        Arc::clone(&audio_queue),
        Arc::clone(&level_bits),
        Arc::clone(&norm),
        Arc::clone(&capture_buf),
        device_rate,
        err_fn,
    )?;

    cpal_stream
        .play()
        .map_err(|e| format!("failed to start input stream: {e}"))?;
    crate::platform::app_log::info("speech: sherpa capture started");
    let _ = event_tx.unbounded_send(SpeechEvent::Started);

    let mut last_level_emit = std::time::Instant::now();
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(50));

        let chunk: Vec<f32> = match audio_queue.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => Vec::new(),
        };
        if !chunk.is_empty() {
            unsafe {
                api.stream_accept_waveform(
                    stream,
                    MODEL_SAMPLE_RATE as c_int,
                    chunk.as_ptr(),
                    chunk.len() as c_int,
                );
            }
        }
        // Decode only while the stream reports ready: the C API aborts the
        // process when Decode runs with fewer frames than the chunk needs.
        while unsafe { api.stream_is_ready(recognizer, stream) } != 0 {
            unsafe {
                api.stream_decode(recognizer, stream);
            }
        }

        let text = read_result_text(&api, recognizer, stream);
        if !text.trim().is_empty() {
            let mut last = last_hypothesis.lock().unwrap_or_else(|e| e.into_inner());
            if *last != text {
                crate::platform::app_log::info(format!(
                    "speech: sherpa partial: {}",
                    audio::truncate_for_log(&text, 120)
                ));
                *last = text.clone();
                let _ = event_tx.unbounded_send(SpeechEvent::Hypothesis(text));
            }
        }

        if unsafe { api.stream_is_endpoint(recognizer, stream) } != 0 {
            let final_text = read_result_text(&api, recognizer, stream);
            if !final_text.trim().is_empty() {
                emitted_final.store(true, Ordering::SeqCst);
                if let Ok(mut last) = last_hypothesis.lock() {
                    last.clear();
                }
                let _ =
                    event_tx.unbounded_send(SpeechEvent::ResultCandidates(vec![SpeechCandidate {
                        text: final_text,
                        // Sherpa 1-best carries no confidence; review UI shows
                        // rank only.
                        confidence: None,
                    }]));
            }
            unsafe {
                api.stream_reset(recognizer, stream);
            }
        }

        if last_level_emit.elapsed() >= std::time::Duration::from_millis(50) {
            let level = f32::from_bits(level_bits.load(Ordering::Relaxed));
            let _ = event_tx.unbounded_send(SpeechEvent::Level(level.clamp(0.0, 1.0)));
            last_level_emit = std::time::Instant::now();
        }
    }

    drop(cpal_stream);

    audio::save_capture_wav(&capture_buf, device_rate);

    if !emitted_final.load(Ordering::SeqCst) {
        unsafe {
            api.stream_input_finished(stream);
            for _ in 0..5 {
                let mut decoded = false;
                while api.stream_is_ready(recognizer, stream) != 0 {
                    api.stream_decode(recognizer, stream);
                    decoded = true;
                }
                if !decoded {
                    break;
                }
            }
        }
        let final_text = read_result_text(&api, recognizer, stream);
        if !final_text.trim().is_empty() {
            emitted_final.store(true, Ordering::SeqCst);
            let _ = event_tx.unbounded_send(SpeechEvent::ResultCandidates(vec![SpeechCandidate {
                text: final_text,
                confidence: None,
            }]));
        }
    } else {
        crate::platform::app_log::info(
            "speech: sherpa skipping stop flush (endpoint result already emitted)",
        );
    }
    crate::platform::app_log::info("speech: sherpa session stopped");
    session.return_to_pool(model.dir, normalize_hotwords(&hotwords));

    Ok(())
}

struct SherpaSession {
    api: SherpaApi,
    recognizer: *const crate::speech::sherpa_ffi::SherpaOnnxOnlineRecognizer,
    stream: *const crate::speech::sherpa_ffi::SherpaOnnxOnlineStream,
}
unsafe impl Send for SherpaSession {}

impl SherpaSession {
    /// Hand the recognizer back to the pool instead of destroying it.
    /// The stream is always destroyed; only the expensive recognizer is kept.
    fn return_to_pool(mut self, dir: PathBuf, hotwords: Vec<String>) {
        unsafe {
            if !self.stream.is_null() {
                self.api.stream_destroy(self.stream);
                self.stream = std::ptr::null();
            }
        }
        let recognizer = std::mem::replace(&mut self.recognizer, std::ptr::null());
        if !recognizer.is_null() {
            put_cached(dir, hotwords, self.api.clone(), recognizer);
        }
        // `self` drops here with null handles: nothing left to free.
    }
}

impl Drop for SherpaSession {
    fn drop(&mut self) {
        unsafe {
            if !self.stream.is_null() {
                self.api.stream_destroy(self.stream);
            }
            if !self.recognizer.is_null() {
                self.api.recognizer_destroy(self.recognizer);
            }
        }
    }
}

fn path_cstring(path: &std::path::Path) -> Result<CString, String> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("invalid path: {}", path.display()))
}

/// Normalize hotwords for the recognizer: trim, uppercase (the model
/// vocabulary is uppercase-only), drop empties and duplicates.
fn normalize_hotwords(hotwords: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for h in hotwords {
        let h = h.trim().to_uppercase();
        if h.is_empty() || !seen.insert(h.clone()) {
            continue;
        }
        out.push(h);
    }
    out
}

fn read_result_text(
    api: &SherpaApi,
    recognizer: *const crate::speech::sherpa_ffi::SherpaOnnxOnlineRecognizer,
    stream: *const crate::speech::sherpa_ffi::SherpaOnnxOnlineStream,
) -> String {
    unsafe {
        let r = api.stream_get_result(recognizer, stream);
        if r.is_null() {
            return String::new();
        }
        let text = if (*r).text.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr((*r).text)
                .to_string_lossy()
                .into_owned()
        };
        api.result_destroy(r);
        text
    }
}

#[allow(clippy::too_many_arguments)]
fn build_input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<Mutex<Vec<f32>>>,
    level_bits: Arc<AtomicU32>,
    norm: Arc<Mutex<audio::AudioNormState>>,
    capture_buf: Arc<Mutex<Vec<i16>>>,
    device_rate: u32,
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

    let mk_feed = |queue: Arc<Mutex<Vec<f32>>>,
                   level_bits: Arc<AtomicU32>,
                   norm: Arc<Mutex<audio::AudioNormState>>,
                   capture_buf: Arc<Mutex<Vec<i16>>>| {
        move |data: &[i16], _: &_| {
            feed_sherpa(&norm, &queue, &level_bits, &capture_buf, data, device_rate)
        }
    };

    let stream = match config.sample_format() {
        cpal::SampleFormat::I16 => {
            let feed = mk_feed(queue, level_bits, norm, capture_buf);
            device
                .build_input_stream(&stream_config, feed, mk_err(), None)
                .map_err(|e| format!("failed to build input stream: {e}"))?
        }
        cpal::SampleFormat::F32 => {
            let queue = Arc::clone(&queue);
            let level_bits = Arc::clone(&level_bits);
            let norm = Arc::clone(&norm);
            let capture_buf = Arc::clone(&capture_buf);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[f32], _: &_| {
                        let data: Vec<i16> = data
                            .iter()
                            .map(|v| (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                            .collect();
                        feed_sherpa(&norm, &queue, &level_bits, &capture_buf, &data, device_rate)
                    },
                    mk_err(),
                    None,
                )
                .map_err(|e| format!("failed to build input stream: {e}"))?
        }
        cpal::SampleFormat::I32 => {
            let queue = Arc::clone(&queue);
            let level_bits = Arc::clone(&level_bits);
            let norm = Arc::clone(&norm);
            let capture_buf = Arc::clone(&capture_buf);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[i32], _: &_| {
                        let data: Vec<i16> = data.iter().map(|v| (*v >> 16) as i16).collect();
                        feed_sherpa(&norm, &queue, &level_bits, &capture_buf, &data, device_rate)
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

#[allow(clippy::too_many_arguments)]
fn feed_sherpa(
    norm: &Arc<Mutex<audio::AudioNormState>>,
    queue: &Arc<Mutex<Vec<f32>>>,
    level_bits: &Arc<AtomicU32>,
    capture_buf: &Arc<Mutex<Vec<i16>>>,
    data: &[i16],
    device_rate: u32,
) {
    let mono = {
        let mut norm = match norm.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        norm.process(data)
    };

    if mono.is_empty() {
        return;
    }
    if let Ok(mut cap) = capture_buf.lock() {
        cap.extend_from_slice(&mono);
    }
    // Post-gain meter so animation matches what the recognizer receives.
    let mut sum_sq = 0.0f32;
    for s in &mono {
        let f = *s as f32 / i16::MAX as f32;
        sum_sq += f * f;
    }
    let rms = (sum_sq / mono.len() as f32).sqrt();
    level_bits.store((rms * 4.0).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);

    let floats = resample_i16_to_f32_16k(&mono, device_rate);
    if let Ok(mut q) = queue.lock() {
        q.extend_from_slice(&floats);
    }
}

/// Resample post-gain mono to 16 kHz float32 in `[-1, 1]` via linear
/// interpolation. Device rate is the cpal input rate; sherpa always gets
/// 16 kHz regardless of the device.
fn resample_i16_to_f32_16k(input: &[i16], src_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 {
        return Vec::new();
    }
    if src_rate == MODEL_SAMPLE_RATE {
        return input.iter().map(|s| *s as f32 / 32768.0).collect();
    }
    let ratio = MODEL_SAMPLE_RATE as f64 / src_rate as f64;
    let out_len = ((input.len() as f64 * ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 / ratio;
        let lo = pos.floor() as usize;
        let frac = (pos - lo as f64) as f32;
        let a = input.get(lo).copied().unwrap_or(0);
        let b = input.get(lo + 1).copied().unwrap_or(a);
        out.push((a as f32 + (b as f32 - a as f32) * frac) / 32768.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_identity_at_16k() {
        let input = vec![0i16, 1000, -2000, 32767, -32768];
        let out = resample_i16_to_f32_16k(&input, 16_000);
        assert_eq!(out.len(), input.len());
        for (a, b) in input.iter().zip(out.iter()) {
            assert!(((*a as f32 / 32768.0) - *b).abs() < 1e-6);
        }
    }

    #[test]
    fn resample_upsamples_8k_to_16k() {
        let input = vec![1000i16; 160];
        let out = resample_i16_to_f32_16k(&input, 8_000);
        assert_eq!(out.len(), 320);
        for v in out {
            assert!((v - 1000.0 / 32768.0).abs() < 1e-6);
        }
    }

    #[test]
    fn resample_downsamples_48k_to_16k() {
        let input = vec![2000i16; 480];
        let out = resample_i16_to_f32_16k(&input, 48_000);
        assert_eq!(out.len(), 160);
        for v in out {
            assert!((v - 2000.0 / 32768.0).abs() < 1e-6);
        }
    }

    #[test]
    fn resample_interpolates_ramps() {
        // 8 kHz ramp 0 -> 8000 over 8 samples; 16 kHz output has 16 samples.
        let input: Vec<i16> = (0..8).map(|i| i * 1000).collect();
        let out = resample_i16_to_f32_16k(&input, 8_000);
        assert_eq!(out.len(), 16);
        // Output must be monotone and bounded by the input range.
        for w in out.windows(2) {
            assert!(w[1] >= w[0]);
        }
        assert!(out[0].abs() < 1e-6);
        assert!((out[15] - 7000.0 / 32768.0).abs() < 500.0 / 32768.0);
    }

    #[test]
    fn resample_rejects_empty_and_zero_rate() {
        assert!(resample_i16_to_f32_16k(&[], 48_000).is_empty());
        assert!(resample_i16_to_f32_16k(&[1, 2, 3], 0).is_empty());
    }

    #[test]
    fn normalize_hotwords_uppercases_and_dedupes() {
        let out = normalize_hotwords(&[
            "Elden Ring".to_string(),
            "  google dot com  ".to_string(),
            "".to_string(),
            "ELDEN RING".to_string(),
        ]);
        assert_eq!(out, vec!["ELDEN RING", "GOOGLE DOT COM"]);
    }

    #[test]
    fn resample_stays_in_unit_range() {
        let input = vec![i16::MAX, i16::MIN, 0, 12345, -12345];
        let out = resample_i16_to_f32_16k(&input, 44_100);
        assert!(!out.is_empty());
        for v in out {
            assert!(v.abs() <= 1.0);
        }
    }
}
