//! Vosk model resolution and validation.
//!
//! Models are language data directories, installed separately from the runtime.
//! Resolved from an explicit dev override or the APPDATA DLC store under
//! `lib/vosk/models/<model-id>`.

use std::path::{Path, PathBuf};

fn vosk_lib_dir(data: &Path) -> PathBuf {
    data.join("lib").join("vosk")
}

pub fn models_dir(data: &Path) -> PathBuf {
    vosk_lib_dir(data).join("models")
}

pub fn current_model_file(data: &Path) -> PathBuf {
    vosk_lib_dir(data).join("current-model.txt")
}

pub fn resolve_model_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SDSC_VOSK_MODEL_PATH") {
        let dir = PathBuf::from(dir);
        if validate_model_dir(&dir) {
            return Some(dir);
        }
    }
    let data = crate::persist::paths::data_dir();
    let pointer = current_model_file(&data);
    let raw = std::fs::read_to_string(pointer).ok()?;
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
    let models = models_dir(&data);
    if !path.starts_with(&models) {
        return None;
    }
    validate_model_dir(&path).then_some(path)
}

pub fn validate_model_dir(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("am").join("final.mdl").is_file()
        && dir.join("conf").join("model.conf").is_file()
}

pub fn model_status() -> ModelStatus {
    if let Some(dir) = std::env::var_os("SDSC_VOSK_MODEL_PATH") {
        let dir = PathBuf::from(dir);
        return if validate_model_dir(&dir) {
            ModelStatus::Ready(dir)
        } else if dir.exists() {
            ModelStatus::Invalid(dir)
        } else {
            ModelStatus::NotFound(dir)
        };
    }
    let data = crate::persist::paths::data_dir();
    let pointer = current_model_file(&data);
    match std::fs::read_to_string(&pointer) {
        Ok(raw) if !raw.trim().is_empty() => {
            let raw = raw.trim();
            let path = PathBuf::from(raw);
            let path = if path.is_absolute() {
                path
            } else {
                data.join(path)
            };
            if validate_model_dir(&path) {
                ModelStatus::Ready(path)
            } else {
                ModelStatus::Invalid(path)
            }
        }
        _ => ModelStatus::NotInstalled,
    }
}

#[derive(Debug, Clone)]
pub enum ModelStatus {
    NotInstalled,
    Ready(PathBuf),
    Invalid(PathBuf),
    NotFound(PathBuf),
}
