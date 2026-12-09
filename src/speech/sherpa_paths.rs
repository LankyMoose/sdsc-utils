//! Sherpa runtime/model resolution and validation (spike: env-only).
//!
//! The runtime is a directory holding `sherpa-onnx-c-api.dll` plus the ONNX
//! Runtime DLLs. Models are streaming-transducer file sets (encoder, decoder,
//! joiner, `tokens.txt`) resolved as a group so chunk-variant filenames keep
//! working. Both resolve from explicit dev overrides for now; APPDATA DLC
//! store wiring is a follow-up slice (see `notes/work/onnx-pivot.md`).
//! Mirrors the `SDSC_VOSK_*` override conventions.

use std::path::{Path, PathBuf};

/// Resolved streaming-transducer model file set.
#[derive(Debug, Clone)]
pub struct SherpaModelFiles {
    pub dir: PathBuf,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
}

pub fn validate_runtime_dir(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("sherpa-onnx-c-api.dll").is_file()
        && dir.join("onnxruntime.dll").is_file()
}

fn find_one(dir: &Path, prefix: &str, suffix: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut found: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name()?.to_str()?;
        if name.starts_with(prefix) && name.ends_with(suffix) && path.is_file() {
            // Deterministic pick if several chunk variants sit side by side.
            if found
                .as_ref()
                .is_none_or(|best: &PathBuf| best.file_name().and_then(|n| n.to_str()) > Some(name))
            {
                found = Some(path);
            }
        }
    }
    found
}

/// Locate the transducer file set in `dir`. Returns `None` unless encoder,
/// decoder, joiner (matched by `encoder*`/`decoder*`/`joiner*` + `.onnx`) and
/// `tokens.txt` are all present, so mixed chunk variants never half-load.
pub fn find_model_files(dir: &Path) -> Option<SherpaModelFiles> {
    if !dir.is_dir() {
        return None;
    }
    let encoder = find_one(dir, "encoder", ".onnx")?;
    let decoder = find_one(dir, "decoder", ".onnx")?;
    let joiner = find_one(dir, "joiner", ".onnx")?;
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    Some(SherpaModelFiles {
        dir: dir.to_path_buf(),
        encoder,
        decoder,
        joiner,
        tokens,
    })
}

pub fn resolve_runtime_dir() -> Result<PathBuf, String> {
    match std::env::var_os("SDSC_SHERPA_RUNTIME_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if validate_runtime_dir(&dir) {
                Ok(dir)
            } else {
                Err(format!(
                    "Sherpa runtime invalid (need sherpa-onnx-c-api.dll + onnxruntime.dll): {}",
                    dir.display()
                ))
            }
        }
        None => Err(
            "Sherpa runtime is not configured. Set SDSC_SHERPA_RUNTIME_DIR to a directory \
             holding sherpa-onnx-c-api.dll + onnxruntime.dll."
                .to_string(),
        ),
    }
}

pub fn resolve_model_files() -> Result<SherpaModelFiles, String> {
    match std::env::var_os("SDSC_SHERPA_MODEL_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            find_model_files(&dir).ok_or_else(|| {
                format!(
                    "Sherpa model incomplete (need encoder*.onnx + decoder*.onnx + joiner*.onnx + tokens.txt): {}",
                    dir.display()
                )
            })
        }
        None => Err(
            "Sherpa model is not configured. Set SDSC_SHERPA_MODEL_DIR to a streaming \
             transducer model directory."
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sdsc-sherpa-test-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            name
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn touch(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), b"fake").expect("touch file");
    }

    #[test]
    fn runtime_validation_needs_both_dlls() {
        let dir = scratch("runtime");
        assert!(!validate_runtime_dir(&dir));
        touch(&dir, "sherpa-onnx-c-api.dll");
        assert!(!validate_runtime_dir(&dir));
        touch(&dir, "onnxruntime.dll");
        assert!(validate_runtime_dir(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_validation_rejects_missing_dir() {
        let dir = scratch("runtime-missing").join("nope");
        assert!(!validate_runtime_dir(&dir));
    }

    #[test]
    fn model_files_match_chunk_variant_names() {
        let dir = scratch("model");
        touch(&dir, "encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx");
        touch(&dir, "decoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx");
        touch(&dir, "joiner-epoch-99-avg-1-chunk-16-left-128.int8.onnx");
        touch(&dir, "tokens.txt");
        let found = find_model_files(&dir).expect("model files");
        assert!(
            found
                .encoder
                .ends_with("encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx")
        );
        assert!(found.tokens.ends_with("tokens.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_files_reject_partial_sets() {
        let dir = scratch("model-partial");
        touch(&dir, "encoder-foo.onnx");
        touch(&dir, "decoder-foo.onnx");
        touch(&dir, "tokens.txt");
        // joiner missing
        assert!(find_model_files(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_files_reject_missing_dir() {
        let dir = scratch("model-missing").join("nope");
        assert!(find_model_files(&dir).is_none());
    }
}
