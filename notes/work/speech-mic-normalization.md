# Speech mic normalization (dominant channel + gain)

<!-- check-docs: allow-missing -->

**Status:** implemented (needs real-mic QA) · **Last verified:** 2026-12-05  
**When to read:** investigating poor STT accuracy, quiet mic input, left-only/right-only stereo mics, or changing the Vosk/cpal audio capture path.  
**Contracts:** [testing.md](../agent/testing.md)  
**Related:** [speech-dlc.md](speech-dlc.md), [osk-stt-candidates.md](osk-stt-candidates.md)

## Problem

Real-world dictation quality is poor in some setups. Observed symptom: very low mic level reaching STT, and the mic provides signal on only the left channel. The current capture path likely attenuates left-only stereo input and does not apply any software gain before feeding Vosk.

## Current behavior (code evidence)

`src/speech/audio.rs` (shared capture; formerly `backend.rs`):

- **Downmix:** `feed_samples` converts capture to mono. If `channels > 1`, it averages all channels per frame: `(sum / ch as i32) as i16`. For a left-only stereo device (right channel near silence), this halves amplitude (~-6 dB).
- **No STT gain:** the mono buffer is passed directly to `vosk_recognizer_accept_waveform_s`. No AGC or software gain is applied.
- **UI meter only:** RMS is computed from the downmixed mono signal and scaled as `(rms * 4.0).clamp(0.0, 1.0)` for `SpeechEvent::Level`. This is display-only; it does not change audio sent to Vosk. Because it is computed after averaging, a left-only stereo source also appears quieter in the meter.
- **Format conversion:** cpal `F32` is clamped and converted to `i16`; `I32` is shifted to `i16`; `I16` is passed through. Recognizer is created with the device default sample rate.

## Why this can hurt recognition

- Vosk small models are sensitive to low speech level / low SNR. Quiet but clean speech can transcribe poorly.
- Left-only stereo averaged with a dead right channel loses ~6 dB before recognition.
- The two issues compound: a quiet left-only mic becomes even quieter after averaging.

## Proposed fix

### 1. Dominant-channel selection (default)

Replace blind averaging with **dominant-channel selection**:

- Compute per-channel RMS (or peak) over a short rolling window (e.g. 250–500 ms), not per sample/frame.
- Select the loudest channel as the mono source when it is clearly dominant.
- Add **hysteresis** (e.g. 3–6 dB margin sustained over the window) before switching channels to avoid flapping on transient noise.
- If channels are near-equal, pick a deterministic channel (first/left) and stick with it.
- Keep `average` as a debug/fallback option only if useful; default should be auto-dominant.

Rationale: handles left-only/right-only devices well; avoids mixing dead/noisy channels. For true equal stereo speech, averaging can give a small (~3 dB) SNR gain, but that is usually negligible compared to the left-only failure mode.

### 2. Software gain / light AGC before Vosk

Apply gain to the selected mono signal **before** `recognizer_accept_waveform_s`:

- Target a reasonable speech level (e.g. around -20 to -12 dBFS RMS window, tuned empirically).
- Use smoothed gain with attack/release to avoid pumping.
- Cap maximum gain and apply a limiter/clamp to `i16` range to prevent clipping artifacts.
- Consider a noise-floor gate so silence/background noise is not amplified aggressively.
- The UI level meter should reflect the post-gain signal (or expose both pre/post gain in debug traces) so animation corresponds to what Vosk receives.

### 3. Diagnostics

Add debug trace/log fields for:

- input channels/sample format/rate
- per-channel RMS (pre-downmix)
- selected channel/mode and switch events (with hysteresis reason)
- pre-gain RMS/peak, applied gain dB, post-gain RMS/peak

These traces should make it obvious whether a mic is left-only, quiet, clipped, or switching.

## Affected areas

- `src/speech/audio.rs` — capture/downmix/gain path, meter calculation.
- `src/speech/mod.rs` — no API change required unless exposing diagnostics/config.
- `src/app/osk.rs` / `src/ui/osk/mod.rs` — only if meter semantics change or diagnostics are surfaced.
- `notes/reference/logs.md` / tracing docs — add new trace tokens if landed.

## Risks / checks

- **Clipping:** gain must clamp; avoid integer overflow and hard clipping distortion where possible.
- **Noise boost:** AGC can raise background noise; cap gain and use gentle release/gate.
- **Channel flapping:** hysteresis required; do not switch per frame.
- **Latency/CPU:** keep processing cheap in the cpal callback (simple RMS/gain math is fine).
- **Regression:** verify normal mono mics and normal stereo mics still behave well.

## QA / validation

- Unit tests for channel selection (left-only, right-only, equal channels, hysteresis/no-flap, empty/short buffers).
- Unit tests for gain limiter/clamp and smoothing bounds.
- Manual QA: compare before/after transcript quality with the affected left-only quiet mic; confirm post-gain meter reflects audibility.
- Debug trace review: confirm selected channel is stable and gain is reasonable (not pegged at max constantly).

## Implementation notes (2026-12-05)

- `src/speech/audio.rs` normalizes audio before the recognizer: dominant-channel selection (auto default), smoothed gain/AGC with limiter, and post-gain meter.
- Debug env overrides: `SDSC_STT_CHANNEL_MODE=auto|average|left|right|<index>` and `SDSC_STT_MAX_GAIN=<float>`.
- Debug logs (`stt.audio:*`) report start config, channel switches, and periodic pre/post-gain RMS.

## Open questions

1. **Auto only vs configurable:** should we expose a debug/env config for channel mode/gain target? (Recommendation: auto default, debug env override for diagnosis.)
2. **AGC sophistication:** start with simple smoothed gain + limiter; avoid complex DSP until needed.
3. **Meter source:** use post-gain level for OSK animation (matches STT input), keep pre-gain in trace.
