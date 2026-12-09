//! Sherpa-onnx STT backend scaffold (single-candidate mode).
//!
//! Sherpa exposes 1-best results only (no n-best API), so finalized output
//! maps to a one-item [`crate::speech::SpeechCandidate`] list through the
//! existing explicit-commit layer. Ranked alternatives stay Vosk-only until
//! the benchmark decides (see `notes/work/onnx-pivot.md`).
//!
//! The real worker (dynamic `sherpa-onnx-c-api.dll` loading, float32/16 kHz
//! audio path, built-in endpoint polling) lands in a follow-up slice; this
//! scaffold only wires the `SDSC_STT_BACKEND=sherpa` selector so the seam
//! compiles and degrades with an actionable error in all profiles.

use crate::speech::{SpeechHandle, SpeechStream};
use std::path::PathBuf;

pub fn start_sherpa(_runtime_dir: PathBuf, _model_dir: PathBuf) -> (SpeechHandle, SpeechStream) {
    crate::platform::app_log::warn("speech: sherpa backend not yet implemented");
    crate::speech::start_unavailable(
        "Sherpa speech backend is not implemented yet. Unset SDSC_STT_BACKEND to use Vosk.",
    )
}
