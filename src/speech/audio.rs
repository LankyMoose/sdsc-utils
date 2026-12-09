//! Shared speech-audio capture helpers (engine-agnostic).
//!
//! Dominant-channel selection, software gain/AGC with limiter, post-gain
//! metering, and debug capture dump. Used by every STT backend worker so mic
//! behavior stays identical across engines.

use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelMode {
    AutoDominant,
    #[cfg(any(debug_assertions, test))]
    Average,
    #[cfg(any(debug_assertions, test))]
    Fixed(usize),
}

#[cfg(any(debug_assertions, test))]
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

/// Pick one mono sample from an interleaved multichannel frame.
/// Release builds only ship `AutoDominant`; the debug/test-only
/// `Average`/`Fixed` modes live in the debug/test build of this helper.
#[cfg(not(any(debug_assertions, test)))]
fn channel_sample(_mode: ChannelMode, frame: &[i16], selected: usize, _divisor: usize) -> i16 {
    *frame.get(selected).unwrap_or(&frame[0])
}

#[cfg(any(debug_assertions, test))]
fn channel_sample(mode: ChannelMode, frame: &[i16], selected: usize, divisor: usize) -> i16 {
    match mode {
        ChannelMode::Average => {
            let sum: i32 = frame.iter().map(|s| *s as i32).sum();
            (sum / divisor as i32) as i16
        }
        ChannelMode::Fixed(idx) => *frame.get(idx).unwrap_or(&frame[0]),
        ChannelMode::AutoDominant => *frame.get(selected).unwrap_or(&frame[0]),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AudioNormState {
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
    /// Minimum RMS to treat as possible speech for gain ramp-up.
    speech_rms: f32,
    /// Throttle periodic audio stats logging.
    windows_since_log: u32,
}

impl AudioNormState {
    pub(crate) fn new(
        channels: u16,
        sample_rate: u32,
        sample_format: cpal::SampleFormat,
        mode: ChannelMode,
        max_gain: f32,
    ) -> Self {
        let channels = (channels as usize).max(1);
        #[cfg(any(debug_assertions, test))]
        let selected_channel = match mode {
            ChannelMode::Fixed(ch) if ch < channels => ch,
            _ => 0,
        };
        #[cfg(not(any(debug_assertions, test)))]
        let selected_channel = {
            let _ = mode;
            0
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
            gain: 2.0,
            max_gain: max_gain.clamp(1.0, 64.0),
            target_rms: 0.08,
            noise_floor_rms: 0.0008,
            speech_rms: 0.0015,
            windows_since_log: 0,
        }
    }

    pub(crate) fn process(&mut self, data: &[i16]) -> Vec<i16> {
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

            let sample = channel_sample(self.mode, frame, self.selected_channel, ch);
            mono.push(sample);

            if self.window_frames >= self.window_target_frames {
                self.finish_window();
            }
        }

        // Keep any trailing partial frame's first channel sample to avoid dropping
        // audio in pathological cases; real device buffers should align.
        let rem = data.chunks_exact(ch).remainder();
        if !rem.is_empty() {
            let sample = channel_sample(self.mode, rem, self.selected_channel, rem.len());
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
            // Switch only when the other channel is clearly louder.
            // Use a small absolute margin so quiet-but-real mic channels can win.
            let dominant_margin = selected_rms * 2.0 + 0.001;
            let min_signal = 0.0015_f32;
            let selected_dead = selected_rms < 0.0005;
            let above_noise = best_rms >= min_signal;
            if best_idx != self.selected_channel
                && above_noise
                && (best_rms > dominant_margin || selected_dead)
            {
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
            self.gain = lerp(self.gain, 1.0, 0.04).clamp(1.0, self.max_gain);
            return;
        }
        if pre_gain_rms < self.speech_rms {
            // Ambiguous low-level signal: hold gain to avoid pumping noise up.
            return;
        }
        let desired = (self.target_rms / pre_gain_rms).clamp(1.0, self.max_gain);
        let alpha = if desired > self.gain { 0.10 } else { 0.18 };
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

pub(crate) fn channel_mode_from_env() -> ChannelMode {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("SDSC_STT_CHANNEL_MODE") {
            return ChannelMode::parse(&raw);
        }
    }
    ChannelMode::AutoDominant
}

pub(crate) fn max_gain_from_env() -> f32 {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("SDSC_STT_MAX_GAIN")
            && let Ok(v) = raw.trim().parse::<f32>()
        {
            return v.clamp(1.0, 64.0);
        }
    }
    16.0
}

pub(crate) fn log_norm_start(norm: &Arc<Mutex<AudioNormState>>) {
    if let Ok(norm) = norm.lock() {
        crate::platform::app_log::info(format!(
            "stt.audio: start rate={} channels={} format={} mode={:?} selected={} window_ms=300 target_rms={:.3} speech_rms={:.4} noise_rms={:.4} max_gain={:.1}",
            norm.sample_rate,
            norm.channels,
            norm.sample_format,
            norm.mode,
            norm.selected_channel,
            norm.target_rms,
            norm.speech_rms,
            norm.noise_floor_rms,
            norm.max_gain,
        ));
    }
}

fn log_channel_switch(from: usize, to: usize, rms: &[f32]) {
    crate::platform::app_log::info(format!(
        "stt.audio: channel switch {} -> {} rms=[{}]",
        from,
        to,
        rms.iter()
            .map(|v| format!("{v:.4}"))
            .collect::<Vec<_>>()
            .join(",")
    ));
}

fn log_window(state: &mut AudioNormState, rms: &[f32], pre_gain_rms: f32) {
    state.windows_since_log = state.windows_since_log.saturating_add(1);
    let active = pre_gain_rms >= state.noise_floor_rms || state.gain > 1.05;
    // Log first window, then every ~3s while active or ~9s otherwise.
    let every = if active { 10 } else { 30 };
    let first = state.windows_since_log == 1;
    if !first && state.windows_since_log < every {
        return;
    }
    if !first {
        state.windows_since_log = 0;
    }
    crate::platform::app_log::info(format!(
        "stt.audio: rms=[{}] selected={} pre={:.4} gain={:.2} post~={:.4}",
        rms.iter()
            .map(|v| format!("{v:.4}"))
            .collect::<Vec<_>>()
            .join(","),
        state.selected_channel,
        pre_gain_rms,
        state.gain,
        (pre_gain_rms * state.gain).min(1.0),
    ));
}

pub(crate) fn save_capture_wav(capture_buf: &Arc<Mutex<Vec<i16>>>, sample_rate: u32) {
    let samples = match capture_buf.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    if samples.is_empty() || sample_rate == 0 {
        return;
    }
    let path = crate::persist::paths::data_dir().join("speech-last-capture.wav");
    if let Err(err) = write_wav_i16_mono(&path, sample_rate, &samples) {
        crate::platform::app_log::warn(format!("speech: failed to save capture wav: {err}"));
        return;
    }
    crate::platform::app_log::info(format!(
        "speech: saved capture wav {} ({} samples, {} Hz, {:.2}s)",
        path.display(),
        samples.len(),
        sample_rate,
        samples.len() as f32 / sample_rate as f32
    ));
}

fn write_wav_i16_mono(
    path: &std::path::Path,
    sample_rate: u32,
    samples: &[i16],
) -> Result<(), String> {
    use std::io::Write;
    let mut f =
        std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let data_len = (samples.len() * 2) as u32;
    let byte_rate = sample_rate * 2;
    let block_align: u16 = 2;
    let bits_per_sample: u16 = 16;
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36u32 + data_len).to_le_bytes());
    header.extend_from_slice(b"WAVE");
    header.extend_from_slice(b"fmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&sample_rate.to_le_bytes());
    header.extend_from_slice(&byte_rate.to_le_bytes());
    header.extend_from_slice(&block_align.to_le_bytes());
    header.extend_from_slice(&bits_per_sample.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data_len.to_le_bytes());
    f.write_all(&header)
        .map_err(|e| format!("write header: {e}"))?;
    let mut buf = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    f.write_all(&buf)
        .map_err(|e| format!("write samples: {e}"))?;
    Ok(())
}

pub(crate) fn truncate_for_log(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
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
        // RMS ~0.0061: quiet speech, above speech gate.
        let input = vec![200i16; 320]; // 20ms at 16kHz
        let out = st.process(&input);
        assert_eq!(out.len(), input.len());
        assert!(st.gain > 1.0);
        assert!(out[0] > input[0]);
    }

    #[test]
    fn gain_does_not_ramp_on_ambiguous_noise() {
        let mut st = state(1, ChannelMode::AutoDominant);
        st.gain = 2.0;
        // RMS ~0.0010: above noise floor but below speech gate.
        let input = vec![33i16; 320];
        let _out = st.process(&input);
        assert!((st.gain - 2.0).abs() < 0.01, "gain={}", st.gain);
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
        // Loud but not near-clipping input so gain behavior is observable.
        let input = vec![20000i16; 1600];
        for _ in 0..10 {
            let _ = st.process(&input);
        }
        assert!(st.gain <= 1.5, "gain={}", st.gain);
        assert!(st.gain >= 1.0, "gain={}", st.gain);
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
