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
        api.recognizer_set_max_alternatives(recognizer, 3);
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

    let norm = Arc::new(Mutex::new(AudioNormState::new(
        channels,
        sample_rate as u32,
        config.sample_format(),
        channel_mode_from_env(),
        max_gain_from_env(),
    )));
    log_norm_start(&norm);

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
        Arc::clone(&norm),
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
        let candidates = json_result_candidates(final_json);
        if !candidates.is_empty() {
            let _ = event_tx.unbounded_send(SpeechEvent::ResultCandidates(candidates));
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
    norm: Arc<Mutex<AudioNormState>>,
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
            let norm = Arc::clone(&norm);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[i16], _| feed_samples(&rec, &tx, &lp, &lb, &norm, data),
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
            let norm = Arc::clone(&norm);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[f32], _| {
                        let data: Vec<i16> = data
                            .iter()
                            .map(|v| (v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                            .collect();
                        feed_samples(&rec, &tx, &lp, &lb, &norm, &data)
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
            let norm = Arc::clone(&norm);
            device
                .build_input_stream(
                    &stream_config,
                    move |data: &[i32], _| {
                        let data: Vec<i16> = data.iter().map(|v| (*v >> 16) as i16).collect();
                        feed_samples(&rec, &tx, &lp, &lb, &norm, &data)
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
    norm: &Arc<Mutex<AudioNormState>>,
    data: &[i16],
) {
    let mono = {
        let mut norm = match norm.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        norm.process(data)
    };

    if !mono.is_empty() {
        let mut sum_sq = 0.0f32;
        for s in &mono {
            let f = *s as f32 / i16::MAX as f32;
            sum_sq += f * f;
        }
        let rms = (sum_sq / mono.len() as f32).sqrt();
        // Post-gain meter so animation matches what Vosk receives.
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
            let candidates = json_result_candidates(result_json);
            if !candidates.is_empty() {
                if let Ok(mut last) = last_partial.lock() {
                    last.clear();
                }
                let _ = tx.unbounded_send(SpeechEvent::ResultCandidates(candidates));
            }
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelMode {
    AutoDominant,
    Average,
    Fixed(usize),
}

impl ChannelMode {
    fn parse(raw: &str) -> Self {
        let raw = raw.trim().to_ascii_lowercase();
        match raw.as_str() {
            "auto" | "dominant" | "" => Self::AutoDominant,
            "average" | "avg" | "mix" => Self::Average,
            "left" | "l" => Self::Fixed(0),
            "right" | "r" => Self::Fixed(1),
            _ => raw
                .parse::<usize>()
                .map(Self::Fixed)
                .unwrap_or(Self::AutoDominant),
        }
    }
}

#[derive(Debug, Clone)]
struct AudioNormState {
    channels: usize,
    sample_rate: u32,
    sample_format: String,
    mode: ChannelMode,
    selected_channel: usize,
    window_target_frames: usize,
    window_frames: usize,
    window_sum_sq: Vec<f64>,
    switch_candidate: Option<usize>,
    switch_windows: u8,
    gain: f32,
    max_gain: f32,
    target_rms: f32,
    noise_floor_rms: f32,
}

impl AudioNormState {
    fn new(
        channels: u16,
        sample_rate: u32,
        sample_format: cpal::SampleFormat,
        mode: ChannelMode,
        max_gain: f32,
    ) -> Self {
        let channels = (channels as usize).max(1);
        let selected_channel = match mode {
            ChannelMode::Fixed(ch) if ch < channels => ch,
            _ => 0,
        };
        let window_target_frames = ((sample_rate.max(1) as usize) * 300 / 1000).max(1);
        Self {
            channels,
            sample_rate,
            sample_format: format!("{sample_format:?}"),
            mode,
            selected_channel,
            window_target_frames,
            window_frames: 0,
            window_sum_sq: vec![0.0; channels],
            switch_candidate: None,
            switch_windows: 0,
            gain: 1.0,
            max_gain: max_gain.clamp(1.0, 64.0),
            target_rms: 0.10,
            noise_floor_rms: 0.002,
        }
    }

    fn process(&mut self, data: &[i16]) -> Vec<i16> {
        if self.channels <= 1 {
            let mut mono = data.to_vec();
            self.update_gain_and_apply(&mut mono);
            return mono;
        }

        let ch = self.channels;
        let mut mono = Vec::with_capacity(data.len() / ch + 1);
        for frame in data.chunks_exact(ch) {
            for (idx, sample) in frame.iter().enumerate() {
                let f = *sample as f64 / i16::MAX as f64;
                if let Some(sum) = self.window_sum_sq.get_mut(idx) {
                    *sum += f * f;
                }
            }
            self.window_frames += 1;

            let sample = match self.mode {
                ChannelMode::Average => {
                    let sum: i32 = frame.iter().map(|s| *s as i32).sum();
                    (sum / ch as i32) as i16
                }
                ChannelMode::Fixed(idx) => *frame.get(idx).unwrap_or(&frame[0]),
                ChannelMode::AutoDominant => *frame.get(self.selected_channel).unwrap_or(&frame[0]),
            };
            mono.push(sample);

            if self.window_frames >= self.window_target_frames {
                self.finish_window();
            }
        }

        // Keep any trailing partial frame's first channel sample to avoid dropping
        // audio in pathological cases; real device buffers should align.
        let rem = data.chunks_exact(ch).remainder();
        if !rem.is_empty() {
            let sample = match self.mode {
                ChannelMode::Average => {
                    let sum: i32 = rem.iter().map(|s| *s as i32).sum();
                    (sum / rem.len() as i32) as i16
                }
                ChannelMode::Fixed(idx) => *rem.get(idx).unwrap_or(&rem[0]),
                ChannelMode::AutoDominant => *rem.get(self.selected_channel).unwrap_or(&rem[0]),
            };
            mono.push(sample);
        }

        self.update_gain_and_apply(&mut mono);
        mono
    }

    fn finish_window(&mut self) {
        let frames = self.window_frames.max(1) as f64;
        let rms: Vec<f32> = self
            .window_sum_sq
            .iter()
            .map(|sum_sq| ((*sum_sq / frames).sqrt()) as f32)
            .collect();
        let pre_gain_rms = rms.get(self.selected_channel).copied().unwrap_or(0.0);

        if self.mode == ChannelMode::AutoDominant && rms.len() > 1 {
            let mut best_idx = self.selected_channel.min(rms.len() - 1);
            let mut best_rms = rms.get(best_idx).copied().unwrap_or(0.0);
            for (idx, value) in rms.iter().copied().enumerate() {
                if value > best_rms {
                    best_idx = idx;
                    best_rms = value;
                }
            }
            let selected_rms = rms.get(self.selected_channel).copied().unwrap_or(0.0);
            // Switch only when the other channel is clearly louder (>= ~6 dB)
            // and the signal is above the noise floor for two consecutive windows.
            let dominant_margin = selected_rms * 2.0 + 0.003;
            let above_noise = best_rms >= self.noise_floor_rms;
            if best_idx != self.selected_channel && best_rms > dominant_margin && above_noise {
                if self.switch_candidate == Some(best_idx) {
                    self.switch_windows = self.switch_windows.saturating_add(1);
                } else {
                    self.switch_candidate = Some(best_idx);
                    self.switch_windows = 1;
                }
                if self.switch_windows >= 2 {
                    let from = self.selected_channel;
                    self.selected_channel = best_idx;
                    self.switch_candidate = None;
                    self.switch_windows = 0;
                    log_channel_switch(from, best_idx, &rms);
                }
            } else {
                self.switch_candidate = None;
                self.switch_windows = 0;
            }
        }

        let selected_rms = rms
            .get(self.selected_channel)
            .copied()
            .unwrap_or(pre_gain_rms);
        log_window(self, &rms, selected_rms);

        self.window_sum_sq.fill(0.0);
        self.window_frames = 0;
    }

    fn update_gain(&mut self, pre_gain_rms: f32) {
        if pre_gain_rms < self.noise_floor_rms {
            // Drift gently back toward unity in silence.
            self.gain = lerp(self.gain, 1.0, 0.05).clamp(1.0, self.max_gain);
            return;
        }
        let desired = (self.target_rms / pre_gain_rms).clamp(1.0, self.max_gain);
        let alpha = if desired > self.gain { 0.12 } else { 0.20 };
        self.gain = lerp(self.gain, desired, alpha).clamp(1.0, self.max_gain);
    }

    fn update_gain_and_apply(&mut self, mono: &mut [i16]) {
        if mono.is_empty() {
            return;
        }
        let mut sum_sq = 0.0f32;
        for s in mono.iter() {
            let f = *s as f32 / i16::MAX as f32;
            sum_sq += f * f;
        }
        let pre_gain_rms = (sum_sq / mono.len() as f32).sqrt();
        // Adapt gain from the actual mono signal. This keeps mono responsive and
        // also covers post-switch multichannel buffers between window boundaries.
        self.update_gain(pre_gain_rms);

        let gain = self.gain;
        if (gain - 1.0).abs() < 0.01 {
            return;
        }
        for s in mono.iter_mut() {
            let scaled = (*s as f32 * gain).round();
            *s = scaled.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

fn lerp(current: f32, target: f32, alpha: f32) -> f32 {
    current + (target - current) * alpha
}

fn channel_mode_from_env() -> ChannelMode {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("SDSC_STT_CHANNEL_MODE") {
            return ChannelMode::parse(&raw);
        }
    }
    ChannelMode::AutoDominant
}

fn max_gain_from_env() -> f32 {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("SDSC_STT_MAX_GAIN")
            && let Ok(v) = raw.trim().parse::<f32>()
        {
            return v.clamp(1.0, 64.0);
        }
    }
    20.0
}

fn log_norm_start(norm: &Arc<Mutex<AudioNormState>>) {
    #[cfg(debug_assertions)]
    {
        if let Ok(norm) = norm.lock() {
            crate::platform::app_log::info(format!(
                "stt.audio: start rate={} channels={} format={} mode={:?} selected={} window_frames={} target_rms={:.3} max_gain={:.1}",
                norm.sample_rate,
                norm.channels,
                norm.sample_format,
                norm.mode,
                norm.selected_channel,
                norm.window_target_frames,
                norm.target_rms,
                norm.max_gain,
            ));
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = norm;
    }
}

fn log_channel_switch(from: usize, to: usize, rms: &[f32]) {
    #[cfg(debug_assertions)]
    {
        crate::platform::app_log::info(format!(
            "stt.audio: channel switch {} -> {} rms={:?}",
            from,
            to,
            rms.iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>()
        ));
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (from, to, rms);
    }
}

fn log_window(state: &AudioNormState, rms: &[f32], pre_gain_rms: f32) {
    #[cfg(debug_assertions)]
    {
        // Periodic-ish: log only when there is meaningful signal or gain is active.
        if pre_gain_rms < 0.0005 && state.gain <= 1.01 {
            return;
        }
        crate::platform::app_log::info(format!(
            "stt.audio: rms={:?} selected={} pre={:.4} gain={:.2} post~={:.4}",
            rms.iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>(),
            state.selected_channel,
            pre_gain_rms,
            state.gain,
            (pre_gain_rms * state.gain).min(1.0),
        ));
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (state, rms, pre_gain_rms);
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

fn json_result_candidates(ptr: *const std::ffi::c_char) -> Vec<crate::speech::SpeechCandidate> {
    if ptr.is_null() {
        return Vec::new();
    }
    let Ok(s) = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str() else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else {
        return Vec::new();
    };
    crate::speech::parse_result_candidates(&v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(channels: u16, mode: ChannelMode) -> AudioNormState {
        AudioNormState::new(channels, 16_000, cpal::SampleFormat::I16, mode, 20.0)
    }

    fn frame(channels: usize, values: &[i16]) -> Vec<i16> {
        assert_eq!(channels, values.len());
        values.to_vec()
    }

    #[test]
    fn mono_passthrough_applies_gain_when_quiet() {
        let mut st = state(1, ChannelMode::AutoDominant);
        let input = vec![100i16; 320]; // 20ms at 16kHz
        let out = st.process(&input);
        assert_eq!(out.len(), input.len());
        assert!(st.gain > 1.0);
        assert!(out[0] > input[0]);
    }

    #[test]
    fn dominant_channel_selects_left_for_left_only_stereo() {
        let mut st = state(2, ChannelMode::AutoDominant);
        let mut data = Vec::new();
        for _ in 0..(16_000 * 7 / 10) {
            data.extend_from_slice(&frame(2, &[1200, 0]));
        }
        let out = st.process(&data);
        assert_eq!(out.len(), data.len() / 2);
        assert_eq!(st.selected_channel, 0);
        let max = out.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        assert!(max > 1200);
    }

    #[test]
    fn dominant_channel_selects_right_for_right_only_stereo() {
        let mut st = state(2, ChannelMode::AutoDominant);
        let mut data = Vec::new();
        for _ in 0..(16_000 * 7 / 10) {
            data.extend_from_slice(&frame(2, &[0, 1500]));
        }
        let out = st.process(&data);
        assert_eq!(st.selected_channel, 1);
        let max = out.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        assert!(max > 1500);
    }

    #[test]
    fn average_mode_preserves_legacy_behavior_shape() {
        let mut st = state(2, ChannelMode::Average);
        let mut data = Vec::new();
        for _ in 0..1000 {
            data.extend_from_slice(&frame(2, &[1000, 0]));
        }
        let out = st.process(&data);
        assert_eq!(out.len(), 1000);
    }

    #[test]
    fn fixed_channel_mode_uses_requested_channel() {
        let mut st = state(2, ChannelMode::Fixed(1));
        st.max_gain = 1.0;
        st.gain = 1.0;
        let data = vec![100, 200, 100, 200, 100, 200, 100, 200];
        let out = st.process(&data);
        assert_eq!(out, vec![200, 200, 200, 200]);
    }

    #[test]
    fn hysteresis_prevents_flap() {
        let mut st = state(2, ChannelMode::AutoDominant);
        let mut left = Vec::new();
        for _ in 0..(16_000 * 7 / 10) {
            left.extend_from_slice(&frame(2, &[1200, 0]));
        }
        st.process(&left);
        assert_eq!(st.selected_channel, 0);

        let mut right_one_window = Vec::new();
        for _ in 0..(16_000 * 3 / 10) {
            right_one_window.extend_from_slice(&frame(2, &[0, 2000]));
        }
        st.process(&right_one_window);
        assert_eq!(st.selected_channel, 0);

        let mut right_second_window = Vec::new();
        for _ in 0..(16_000 * 3 / 10) {
            right_second_window.extend_from_slice(&frame(2, &[0, 2000]));
        }
        st.process(&right_second_window);
        assert_eq!(st.selected_channel, 1);
    }

    #[test]
    fn gain_is_clamped() {
        let mut st = state(1, ChannelMode::AutoDominant);
        st.max_gain = 4.0;
        let input = vec![10i16; 1600];
        let out = st.process(&input);
        assert!(st.gain <= 4.0);
        assert!(st.gain >= 1.0);
        let max = out.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        assert!(max <= (10.0_f32 * 4.0).ceil() as u16 + 1);
    }

    #[test]
    fn loud_signal_does_not_over_amplify() {
        let mut st = state(1, ChannelMode::AutoDominant);
        let input = vec![30000i16; 1600];
        let out = st.process(&input);
        assert!(st.gain <= 1.5);
        let clipped = out.iter().filter(|v| **v == i16::MAX).count();
        assert!(clipped < out.len());
    }

    #[test]
    fn channel_mode_parse() {
        assert_eq!(ChannelMode::parse("auto"), ChannelMode::AutoDominant);
        assert_eq!(ChannelMode::parse("average"), ChannelMode::Average);
        assert_eq!(ChannelMode::parse("left"), ChannelMode::Fixed(0));
        assert_eq!(ChannelMode::parse("right"), ChannelMode::Fixed(1));
        assert_eq!(ChannelMode::parse("1"), ChannelMode::Fixed(1));
        assert_eq!(ChannelMode::parse("bogus"), ChannelMode::AutoDominant);
    }
}
