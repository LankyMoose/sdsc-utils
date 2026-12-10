//! Sherpa runtime/model resolution and validation.
//!
//! The runtime is a directory holding `sherpa-onnx-c-api.dll` plus the ONNX
//! Runtime DLLs. Models are streaming-transducer file sets (encoder, decoder,
//! joiner, `tokens.txt`) resolved as a group so chunk-variant filenames keep
//! working. Resolution order: explicit dev override (`SDSC_SHERPA_*`), then
//! the versioned APPDATA DLC store under `lib/sherpa/`.

use std::path::{Path, PathBuf};

/// DLC library root for sherpa payloads.
pub fn lib_dir(data: &Path) -> PathBuf {
    data.join("lib").join("sherpa")
}

pub fn runtimes_dir(data: &Path) -> PathBuf {
    lib_dir(data).join("runtimes")
}

pub fn models_dir(data: &Path) -> PathBuf {
    lib_dir(data).join("models")
}

pub fn current_runtime_file(data: &Path) -> PathBuf {
    lib_dir(data).join("current-runtime.txt")
}

pub fn current_model_file(data: &Path) -> PathBuf {
    lib_dir(data).join("current-model.txt")
}

/// Read a current-pointer file. Relative entries resolve against the data
/// dir; absolute entries must stay inside `scope_dir` (no escape).
pub(crate) fn read_pointer(data: &Path, file: &Path, scope_dir: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(file).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        data.join(path)
    };
    path.starts_with(scope_dir).then_some(path)
}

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
    if let Some(dir) = std::env::var_os("SDSC_SHERPA_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        return if validate_runtime_dir(&dir) {
            Ok(dir)
        } else {
            Err(format!(
                "Sherpa runtime invalid (need sherpa-onnx-c-api.dll + onnxruntime.dll): {}",
                dir.display()
            ))
        };
    }
    let data = crate::persist::paths::data_dir();
    let runtimes = runtimes_dir(&data);
    if let Some(dir) = read_pointer(&data, &current_runtime_file(&data), &runtimes)
        && validate_runtime_dir(&dir)
    {
        return Ok(dir);
    }
    Err("Speech runtime is not installed. Install it from the Dictation tile on Home.".to_string())
}

pub fn resolve_model_files() -> Result<SherpaModelFiles, String> {
    if let Some(dir) = std::env::var_os("SDSC_SHERPA_MODEL_DIR") {
        let dir = PathBuf::from(dir);
        return find_model_files(&dir).ok_or_else(|| {
            format!(
                "Sherpa model incomplete (need encoder*.onnx + decoder*.onnx + joiner*.onnx + tokens.txt): {}",
                dir.display()
            )
        });
    }
    let data = crate::persist::paths::data_dir();
    let models = models_dir(&data);
    if let Some(dir) = read_pointer(&data, &current_model_file(&data), &models)
        && let Some(files) = find_model_files(&dir)
    {
        return Ok(files);
    }
    Err("Speech model is not installed. Install it from the Dictation tile on Home.".to_string())
}

/// Installed runtime version (versioned directory name), if any.
pub fn installed_runtime_version(data: &Path) -> Option<String> {
    let dir = read_pointer(data, &current_runtime_file(data), &runtimes_dir(data))?;
    dir.file_name()?.to_str().map(str::to_string)
}

/// Installed model id (versioned directory name), if any.
pub fn installed_model_id(data: &Path) -> Option<String> {
    let dir = read_pointer(data, &current_model_file(data), &models_dir(data))?;
    dir.file_name()?.to_str().map(str::to_string)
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

    fn write_pointer(file: &Path, content: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }

    #[test]
    fn pointer_resolves_relative_and_absolute_inside_scope() {
        let data = scratch("appdata");
        let scope = runtimes_dir(&data);
        std::fs::create_dir_all(scope.join("2.0.3")).unwrap();
        let file = current_runtime_file(&data);
        write_pointer(&file, "lib/sherpa/runtimes/2.0.3");
        assert_eq!(
            read_pointer(&data, &file, &scope),
            Some(scope.join("2.0.3"))
        );
        let abs = scope.join("2.0.3").to_string_lossy().into_owned();
        write_pointer(&file, &abs);
        assert_eq!(
            read_pointer(&data, &file, &scope),
            Some(scope.join("2.0.3"))
        );
        assert_eq!(installed_runtime_version(&data), Some("2.0.3".to_string()));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn pointer_rejects_empty_and_escapes() {
        let data = scratch("appdata-escape");
        let scope = runtimes_dir(&data);
        std::fs::create_dir_all(&scope).unwrap();
        let file = current_runtime_file(&data);
        write_pointer(&file, "   ");
        assert_eq!(read_pointer(&data, &file, &scope), None);
        write_pointer(&file, "lib/other/2.0.3");
        assert_eq!(read_pointer(&data, &file, &scope), None);
        write_pointer(&file, "../escape");
        assert_eq!(read_pointer(&data, &file, &scope), None);
        assert_eq!(installed_runtime_version(&data), None);
        let _ = std::fs::remove_dir_all(&data);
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
