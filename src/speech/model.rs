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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub language: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    pub license: &'static str,
    pub source: &'static str,
}

pub const MODEL_CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: "vosk-model-small-en-us-0.15",
        label: "English US small (40 MB)",
        language: "en-us",
        url: "https://alphacephei.com/vosk/models/vosk-model-small-en-us-0.15.zip",
        sha256: "30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498",
        size: 41_205_931,
        license: "Apache-2.0",
        source: "https://alphacephei.com/vosk/models",
    },
    ModelSpec {
        id: "vosk-model-en-us-0.22-lgraph",
        label: "English US medium lgraph (128 MB)",
        language: "en-us",
        url: "https://alphacephei.com/vosk/models/vosk-model-en-us-0.22-lgraph.zip",
        sha256: "",
        size: 128_000_000,
        license: "Apache-2.0",
        source: "https://alphacephei.com/vosk/models",
    },
    ModelSpec {
        id: "vosk-model-en-us-0.22",
        label: "English US large (1.8 GB)",
        language: "en-us",
        url: "https://alphacephei.com/vosk/models/vosk-model-en-us-0.22.zip",
        sha256: "",
        size: 1_800_000_000,
        license: "Apache-2.0",
        source: "https://alphacephei.com/vosk/models",
    },
    ModelSpec {
        id: "vosk-model-small-en-us-zamia-0.5",
        label: "English US small Zamia (49 MB)",
        language: "en-us",
        url: "https://alphacephei.com/vosk/models/vosk-model-small-en-us-zamia-0.5.zip",
        sha256: "",
        size: 49_000_000,
        license: "LGPL-3.0",
        source: "https://alphacephei.com/vosk/models",
    },
];

pub fn catalog_model(id: &str) -> Option<&'static ModelSpec> {
    MODEL_CATALOG.iter().find(|m| m.id == id)
}

pub fn installed_model_id(data: &Path) -> Option<String> {
    let pointer = current_model_file(data);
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
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
}

pub fn installed_model_ids(data: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let dir = models_dir(data);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return ids;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if validate_model_dir(&path)
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            ids.push(name.to_string());
        }
    }
    ids.sort();
    ids
}

pub fn set_current_model(id: &str) -> Result<PathBuf, String> {
    let data = crate::persist::paths::data_dir();
    let path = models_dir(&data).join(id);
    if !validate_model_dir(&path) {
        return Err(format!("Model is not installed: {id}"));
    }
    std::fs::create_dir_all(vosk_lib_dir(&data)).map_err(|e| format!("create vosk dir: {e}"))?;
    std::fs::write(current_model_file(&data), path.to_string_lossy().as_bytes())
        .map_err(|e| format!("write current model: {e}"))?;
    Ok(path)
}
