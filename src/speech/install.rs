//! APPDATA DLC install/manage for speech runtime and model.
//!
//! Separate payloads: runtime DLLs (small, stable) and language-specific
//! model file sets, versioned under `%APPDATA%/sdsc-utils/lib/sherpa/`.
//!
//! Transfer plumbing (throttled download, verify, extract, progress) lives in
//! the shared [`crate::dlc`] core; this module keeps the sherpa manifests,
//! validation, and versioned store.

use crate::dlc::{
    InstallError, InstallOptions, InstallProgress, check_cancel, copy_dir, download,
    extract_tar_bz2, sha256_file_with_progress,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeManifest {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelManifest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub source: String,
}

/// One file of a sherpa model payload, downloaded and verified individually.
/// Sherpa models ship as loose files (no signed bundle), so each file carries
/// its own URL + SHA-256 (HF per-blob hashes).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

/// Sherpa model manifest: id + file set + license metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SherpaModelManifest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub files: Vec<ManifestFile>,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub source: String,
}

/// Find a directory (root or nested) containing `marker_file`. Archives
/// often wrap the payload one level deep; this keeps installs working
/// without hardcoding the wrapper name.
fn find_dir_with_file(root: &Path, marker_file: &str) -> Option<PathBuf> {
    if root.join(marker_file).is_file() {
        return Some(root.to_path_buf());
    }
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = find_dir_with_file(&path, marker_file)
        {
            return Some(found);
        }
    }
    None
}

fn now_stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_text_file(path: &Path, content: &str) -> Result<(), InstallError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| InstallError::Failed(format!("create dir {}: {e}", parent.display())))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content.as_bytes())
        .map_err(|e| InstallError::Failed(format!("write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| InstallError::Failed(format!("rename {}: {e}", path.display())))
}

pub fn install_sherpa_runtime(
    manifest: &RuntimeManifest,
    options: InstallOptions,
    mut progress: impl FnMut(InstallProgress),
) -> Result<PathBuf, InstallError> {
    progress(InstallProgress::Starting);
    check_cancel(&options.cancel)?;
    let url = manifest.url.trim();
    let expected = manifest.sha256.trim();
    if url.is_empty() || expected.is_empty() {
        return Err(InstallError::Failed(
            "Speech runtime download is not configured".to_string(),
        ));
    }
    let data = crate::persist::paths::data_dir();
    let staging = crate::speech::sherpa_paths::lib_dir(&data).join("staging-runtime");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| InstallError::Failed(format!("create staging dir: {e}")))?;

    let archive = staging.join("runtime.tar.bz2");
    let result = (|| -> Result<PathBuf, InstallError> {
        download(
            url,
            &archive,
            Arc::clone(&options.download_limit_kbps),
            &options.cancel,
            &mut progress,
        )?;
        let actual = sha256_file_with_progress(&archive, &options.cancel, &mut progress)?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(InstallError::Failed(format!(
                "Speech runtime hash mismatch (expected {expected}, got {actual})"
            )));
        }
        extract_tar_bz2(&archive, &staging, &options.cancel, &mut progress)?;
        let _ = std::fs::remove_file(&archive);
        check_cancel(&options.cancel)?;
        progress(InstallProgress::Finishing);

        let Some(runtime) = find_dir_with_file(&staging, "sherpa-onnx-c-api.dll") else {
            return Err(InstallError::Failed(
                "Downloaded package does not contain a sherpa runtime".to_string(),
            ));
        };
        let runtimes = crate::speech::sherpa_paths::runtimes_dir(&data);
        std::fs::create_dir_all(&runtimes)
            .map_err(|e| InstallError::Failed(format!("create runtimes dir: {e}")))?;
        let version = manifest.version.trim();
        let name = if version.is_empty() {
            format!("runtime-{}", now_stamp())
        } else {
            format!("runtime-{version}")
        };
        let mut target = runtimes.join(&name);
        let mut i = 1u32;
        while target.exists() {
            target = runtimes.join(format!("{name}-{i}"));
            i += 1;
        }
        if runtime == staging {
            std::fs::rename(&staging, &target)
                .map_err(|e| InstallError::Failed(format!("install runtime: {e}")))?;
        } else {
            std::fs::create_dir_all(&target)
                .map_err(|e| InstallError::Failed(format!("create target dir: {e}")))?;
            copy_dir(&runtime, &target, &options.cancel)?;
            let _ = std::fs::remove_dir_all(&staging);
        }
        if !crate::speech::sherpa_paths::validate_runtime_dir(&target) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(InstallError::Failed(
                "Installed files do not form a valid sherpa runtime".to_string(),
            ));
        }
        // Install receipt for the update check (mirrors `model.json`).
        let meta = serde_json::json!({ "version": manifest.version });
        write_text_file(
            &target.join("runtime.json"),
            &serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )?;
        write_text_file(
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &target.to_string_lossy(),
        )?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

pub fn install_sherpa_model(
    manifest: &SherpaModelManifest,
    options: InstallOptions,
    mut progress: impl FnMut(InstallProgress),
) -> Result<PathBuf, InstallError> {
    progress(InstallProgress::Starting);
    check_cancel(&options.cancel)?;
    let id = manifest.id.trim();
    if id.is_empty() {
        return Err(InstallError::Failed(
            "Speech model id is missing".to_string(),
        ));
    }
    if manifest.files.is_empty() {
        return Err(InstallError::Failed(
            "Speech model has no files to download".to_string(),
        ));
    }
    let data = crate::persist::paths::data_dir();
    let staging = crate::speech::sherpa_paths::lib_dir(&data).join("staging-model");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| InstallError::Failed(format!("create staging dir: {e}")))?;
    let result = (|| -> Result<PathBuf, InstallError> {
        let total = manifest
            .files
            .iter()
            .map(|f| f.size)
            .try_fold(0u64, |a, s| a.checked_add(s));
        let mut received = 0u64;
        progress(InstallProgress::Downloading { received: 0, total });
        for file in &manifest.files {
            check_cancel(&options.cancel)?;
            let name = file.name.trim().replace('\\', "/");
            if name.is_empty() || name.starts_with('/') || name.contains("..") || name.contains('/')
            {
                return Err(InstallError::Failed(format!(
                    "Unsafe file name in model manifest: {}",
                    file.name
                )));
            }
            let dest = staging.join(&name);
            download(
                file.url.trim(),
                &dest,
                Arc::clone(&options.download_limit_kbps),
                &options.cancel,
                &mut progress,
            )?;
            let actual = sha256_file_with_progress(&dest, &options.cancel, &mut progress)?;
            let expected = file.sha256.trim();
            if !expected.is_empty() && !actual.eq_ignore_ascii_case(expected) {
                return Err(InstallError::Failed(format!(
                    "Speech model hash mismatch for {} (expected {expected}, got {actual})",
                    file.name
                )));
            }
            received = received.saturating_add(
                std::fs::metadata(&dest)
                    .map(|m| m.len())
                    .unwrap_or(file.size),
            );
            progress(InstallProgress::Downloading { received, total });
        }
        check_cancel(&options.cancel)?;
        progress(InstallProgress::Finishing);

        if crate::speech::sherpa_paths::find_model_files(&staging).is_none() {
            return Err(InstallError::Failed(
                "Downloaded files do not form a valid sherpa model".to_string(),
            ));
        }
        let models = crate::speech::sherpa_paths::models_dir(&data);
        std::fs::create_dir_all(&models)
            .map_err(|e| InstallError::Failed(format!("create models dir: {e}")))?;
        let target = models.join(id);
        if target.exists() {
            let _ = std::fs::remove_dir_all(&target);
        }
        std::fs::rename(&staging, &target)
            .map_err(|e| InstallError::Failed(format!("install model: {e}")))?;
        if crate::speech::sherpa_paths::find_model_files(&target).is_none() {
            let _ = std::fs::remove_dir_all(&target);
            return Err(InstallError::Failed(
                "Installed files do not form a valid sherpa model".to_string(),
            ));
        }
        let meta = serde_json::json!({
            "id": manifest.id,
            "language": manifest.language,
            "license": manifest.license,
            "source": manifest.source,
            "files": manifest.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
        });
        write_text_file(
            &target.join("model.json"),
            &serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )?;
        write_text_file(
            &crate::speech::sherpa_paths::current_model_file(&data),
            &target.to_string_lossy(),
        )?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sdsc-install-test-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            name
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn find_dir_with_file_prefers_root_then_nested() {
        let root = scratch("find-root");
        std::fs::write(root.join("sherpa-onnx-c-api.dll"), b"fake").unwrap();
        assert_eq!(
            find_dir_with_file(&root, "sherpa-onnx-c-api.dll"),
            Some(root.clone())
        );
        let _ = std::fs::remove_file(root.join("sherpa-onnx-c-api.dll"));
        let nested = root.join("wrapper").join("inner");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("sherpa-onnx-c-api.dll"), b"fake").unwrap();
        assert_eq!(
            find_dir_with_file(&root, "sherpa-onnx-c-api.dll"),
            Some(nested.clone())
        );
        assert_eq!(find_dir_with_file(&root, "missing.dll"), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
