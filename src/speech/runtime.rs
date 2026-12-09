//! Vosk runtime resolution and validation.
//!
//! The runtime is a directory containing `libvosk.dll` and its MinGW
//! dependencies. It is resolved from an explicit dev override or the APPDATA
//! DLC store under `lib/vosk/runtimes/<version>`.

use std::path::{Path, PathBuf};

const RUNTIME_FILES: &[&str] = &[
    "libvosk.dll",
    "libwinpthread-1.dll",
    "libgcc_s_seh-1.dll",
    "libstdc++-6.dll",
];

fn vosk_lib_dir(data: &Path) -> PathBuf {
    data.join("lib").join("vosk")
}

pub fn runtimes_dir(data: &Path) -> PathBuf {
    vosk_lib_dir(data).join("runtimes")
}

pub fn current_runtime_file(data: &Path) -> PathBuf {
    vosk_lib_dir(data).join("current-runtime.txt")
}

pub fn resolve_runtime_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SDSC_VOSK_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        if validate_runtime_dir(&dir) {
            return Some(dir);
        }
    }
    let data = crate::persist::paths::data_dir();
    let pointer = current_runtime_file(&data);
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
    let runtimes = runtimes_dir(&data);
    if !path.starts_with(&runtimes) {
        return None;
    }
    validate_runtime_dir(&path).then_some(path)
}

pub fn validate_runtime_dir(dir: &Path) -> bool {
    dir.is_dir() && RUNTIME_FILES.iter().all(|name| dir.join(name).is_file())
}

pub fn runtime_status() -> RuntimeStatus {
    if let Some(dir) = std::env::var_os("SDSC_VOSK_RUNTIME_DIR") {
        let dir = PathBuf::from(dir);
        return if validate_runtime_dir(&dir) {
            RuntimeStatus::Ready(dir)
        } else {
            RuntimeStatus::Invalid(dir)
        };
    }
    let data = crate::persist::paths::data_dir();
    let pointer = current_runtime_file(&data);
    match std::fs::read_to_string(&pointer) {
        Ok(raw) if !raw.trim().is_empty() => {
            let raw = raw.trim();
            let path = PathBuf::from(raw);
            let path = if path.is_absolute() {
                path
            } else {
                data.join(path)
            };
            if validate_runtime_dir(&path) {
                RuntimeStatus::Ready(path)
            } else {
                RuntimeStatus::Invalid(path)
            }
        }
        _ => RuntimeStatus::NotInstalled,
    }
}

#[derive(Debug, Clone)]
pub enum RuntimeStatus {
    NotInstalled,
    Ready(PathBuf),
    Invalid(PathBuf),
}
