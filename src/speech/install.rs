//! APPDATA DLC install/manage for speech runtime and model.
//!
//! Separate payloads: runtime DLLs (small, stable) and language models (large,
//! language-specific). Both are versioned under `%APPDATA%/sdsc-utils/lib/vosk`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const REPORT_INTERVAL: Duration = Duration::from_millis(100);
const THROTTLE_SLICE: Duration = Duration::from_millis(25);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallProgress {
    Starting,
    Downloading { received: u64, total: Option<u64> },
    Verifying { done: u64, total: u64 },
    Extracting { done: u64, total: u64 },
    Finishing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Install cancelled"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

#[derive(Clone)]
pub struct InstallOptions {
    pub download_limit_kbps: Arc<AtomicU32>,
    pub cancel: Arc<AtomicBool>,
}

impl InstallOptions {
    pub fn new(download_limit_kbps: u32, cancel: Arc<AtomicBool>) -> Self {
        Self {
            download_limit_kbps: Arc::new(AtomicU32::new(download_limit_kbps)),
            cancel,
        }
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), InstallError> {
    if cancel.load(AtomicOrdering::Relaxed) {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}

struct RateLimiter {
    limit_kbps: Arc<AtomicU32>,
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    fn new(limit_kbps: Arc<AtomicU32>) -> Self {
        Self {
            limit_kbps,
            tokens: 0.0,
            last: Instant::now(),
        }
    }

    fn throttle(&mut self, bytes: u64, cancel: &AtomicBool) -> Result<(), InstallError> {
        loop {
            check_cancel(cancel)?;
            let kbps = self.limit_kbps.load(AtomicOrdering::Relaxed);
            if kbps == 0 {
                self.tokens = 0.0;
                self.last = Instant::now();
                return Ok(());
            }
            let rate = f64::from(kbps) * 1024.0;
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
            self.last = now;
            self.tokens = (self.tokens + elapsed * rate).min(rate);
            let need = bytes as f64;
            if self.tokens >= need {
                self.tokens -= need;
                return Ok(());
            }
            let remaining = Duration::from_secs_f64((need - self.tokens) / rate);
            std::thread::sleep(remaining.min(THROTTLE_SLICE));
        }
    }
}

fn download(
    url: &str,
    dest: &Path,
    limit_kbps: Arc<AtomicU32>,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<(), InstallError> {
    let local_path = url.strip_prefix("file:///").map(PathBuf::from).or_else(|| {
        let p = PathBuf::from(url);
        if p.is_file() { Some(p) } else { None }
    });
    if let Some(path) = local_path {
        return copy_local_file(&path, dest, limit_kbps, cancel, progress);
    }

    let response = ureq::get(url)
        .header("User-Agent", "sdsc-utils")
        .config()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .build()
        .call()
        .map_err(|e| InstallError::Failed(format!("download failed: {e}")))?;
    let expected = response.body().content_length();
    progress(InstallProgress::Downloading {
        received: 0,
        total: expected,
    });
    let mut reader = response.into_body().into_reader();
    let mut file = std::fs::File::create(dest)
        .map_err(|e| InstallError::Failed(format!("create archive: {e}")))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut limiter = RateLimiter::new(limit_kbps);
    let mut received = 0u64;
    let mut last_report = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| InstallError::Failed(format!("download read: {e}")))?;
        if n == 0 {
            break;
        }
        received += n as u64;
        if received > MAX_ARCHIVE_BYTES {
            return Err(InstallError::Failed(
                "Speech archive is unexpectedly large".to_string(),
            ));
        }
        file.write_all(&buf[..n])
            .map_err(|e| InstallError::Failed(format!("download write: {e}")))?;
        limiter.throttle(n as u64, cancel)?;
        if last_report.elapsed() >= REPORT_INTERVAL {
            progress(InstallProgress::Downloading {
                received,
                total: expected,
            });
            last_report = Instant::now();
        }
    }
    progress(InstallProgress::Downloading {
        received,
        total: expected,
    });
    Ok(())
}

fn copy_local_file(
    src: &Path,
    dest: &Path,
    limit_kbps: Arc<AtomicU32>,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<(), InstallError> {
    let expected = std::fs::metadata(src).ok().map(|m| m.len());
    progress(InstallProgress::Downloading {
        received: 0,
        total: expected,
    });
    let mut reader = std::fs::File::open(src)
        .map_err(|e| InstallError::Failed(format!("open local archive: {e}")))?;
    let mut file = std::fs::File::create(dest)
        .map_err(|e| InstallError::Failed(format!("create archive: {e}")))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut limiter = RateLimiter::new(limit_kbps);
    let mut received = 0u64;
    let mut last_report = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| InstallError::Failed(format!("read local archive: {e}")))?;
        if n == 0 {
            break;
        }
        received += n as u64;
        file.write_all(&buf[..n])
            .map_err(|e| InstallError::Failed(format!("write archive: {e}")))?;
        limiter.throttle(n as u64, cancel)?;
        if last_report.elapsed() >= REPORT_INTERVAL {
            progress(InstallProgress::Downloading {
                received,
                total: expected,
            });
            last_report = Instant::now();
        }
    }
    progress(InstallProgress::Downloading {
        received,
        total: expected,
    });
    Ok(())
}

fn sha256_file_with_progress(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<String, InstallError> {
    let total = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    progress(InstallProgress::Verifying { done: 0, total });
    let mut file = std::fs::File::open(path)
        .map_err(|e| InstallError::Failed(format!("open archive: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    let mut last_report = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = file
            .read(&mut buf)
            .map_err(|e| InstallError::Failed(format!("hash read: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_report.elapsed() >= REPORT_INTERVAL {
            progress(InstallProgress::Verifying { done, total });
            last_report = Instant::now();
        }
    }
    progress(InstallProgress::Verifying { done, total });
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn extract_zip(
    archive: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<(), InstallError> {
    let file = std::fs::File::open(archive)
        .map_err(|e| InstallError::Failed(format!("open archive: {e}")))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| InstallError::Failed(format!("read archive: {e}")))?;
    let total_bytes: u64 = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|entry| entry.size()))
        .sum();
    progress(InstallProgress::Extracting {
        done: 0,
        total: total_bytes,
    });
    let mut done = 0u64;
    let mut last_report = Instant::now();
    for i in 0..zip.len() {
        check_cancel(cancel)?;
        let mut entry = zip
            .by_index(i)
            .map_err(|e| InstallError::Failed(format!("archive entry {i}: {e}")))?;
        let Some(path) = entry.enclosed_name() else {
            return Err(InstallError::Failed(format!(
                "archive entry {i} escapes the install directory"
            )));
        };
        let out = dest.join(path);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| InstallError::Failed(format!("create dir: {e}")))?;
        } else {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| InstallError::Failed(format!("create dir: {e}")))?;
            }
            let mut out_file = std::fs::File::create(&out)
                .map_err(|e| InstallError::Failed(format!("create file: {e}")))?;
            std::io::copy(&mut entry, &mut out_file)
                .map_err(|e| InstallError::Failed(format!("extract file: {e}")))?;
        }
        done += entry.size();
        if last_report.elapsed() >= REPORT_INTERVAL {
            progress(InstallProgress::Extracting {
                done,
                total: total_bytes,
            });
            last_report = Instant::now();
        }
    }
    progress(InstallProgress::Extracting {
        done: total_bytes.max(done),
        total: total_bytes.max(done),
    });
    Ok(())
}

fn find_runtime_root(root: &Path) -> Option<PathBuf> {
    if crate::speech::runtime::validate_runtime_dir(root) {
        return Some(root.to_path_buf());
    }
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = find_runtime_root(&path)
        {
            return Some(found);
        }
    }
    None
}

fn find_model_root(root: &Path) -> Option<PathBuf> {
    if crate::speech::model::validate_model_dir(root) {
        return Some(root.to_path_buf());
    }
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = find_model_root(&path)
        {
            return Some(found);
        }
    }
    None
}

fn copy_dir(src: &Path, dst: &Path, cancel: &AtomicBool) -> Result<(), InstallError> {
    for entry in
        std::fs::read_dir(src).map_err(|e| InstallError::Failed(format!("read dir: {e}")))?
    {
        check_cancel(cancel)?;
        let entry = entry.map_err(|e| InstallError::Failed(format!("read dir entry: {e}")))?;
        let path = entry.path();
        let out = dst.join(entry.file_name());
        if path.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| InstallError::Failed(format!("create dir: {e}")))?;
            copy_dir(&path, &out, cancel)?;
        } else {
            std::fs::copy(&path, &out)
                .map_err(|e| InstallError::Failed(format!("copy file: {e}")))?;
        }
    }
    Ok(())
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

pub fn install_runtime(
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
    let vosk = data.join("lib").join("vosk");
    let staging = vosk.join("staging-runtime");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| InstallError::Failed(format!("create staging dir: {e}")))?;

    let archive = staging.join("runtime.zip");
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
        extract_zip(&archive, &staging, &options.cancel, &mut progress)?;
        let _ = std::fs::remove_file(&archive);
        check_cancel(&options.cancel)?;
        progress(InstallProgress::Finishing);

        let Some(runtime) = find_runtime_root(&staging) else {
            return Err(InstallError::Failed(
                "Downloaded package does not contain a Vosk runtime".to_string(),
            ));
        };
        let runtimes = crate::speech::runtime::runtimes_dir(&data);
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
        if !crate::speech::runtime::validate_runtime_dir(&target) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(InstallError::Failed(
                "Installed files do not form a valid Vosk runtime".to_string(),
            ));
        }
        write_text_file(
            &crate::speech::runtime::current_runtime_file(&data),
            &target.to_string_lossy(),
        )?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

pub fn install_model(
    manifest: &ModelManifest,
    options: InstallOptions,
    mut progress: impl FnMut(InstallProgress),
) -> Result<PathBuf, InstallError> {
    progress(InstallProgress::Starting);
    check_cancel(&options.cancel)?;
    let url = manifest.url.trim();
    let expected = manifest.sha256.trim();
    let id = manifest.id.trim();
    if url.is_empty() {
        return Err(InstallError::Failed(
            "Speech model download URL is not configured".to_string(),
        ));
    }
    if id.is_empty() {
        return Err(InstallError::Failed(
            "Speech model id is missing".to_string(),
        ));
    }
    let data = crate::persist::paths::data_dir();
    let vosk = data.join("lib").join("vosk");
    let staging = vosk.join("staging-model");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)
        .map_err(|e| InstallError::Failed(format!("create staging dir: {e}")))?;

    let archive = staging.join("model.zip");
    let result = (|| -> Result<PathBuf, InstallError> {
        download(
            url,
            &archive,
            Arc::clone(&options.download_limit_kbps),
            &options.cancel,
            &mut progress,
        )?;
        let actual = sha256_file_with_progress(&archive, &options.cancel, &mut progress)?;
        if !expected.is_empty() && !actual.eq_ignore_ascii_case(expected) {
            return Err(InstallError::Failed(format!(
                "Speech model hash mismatch (expected {expected}, got {actual})"
            )));
        }
        extract_zip(&archive, &staging, &options.cancel, &mut progress)?;
        let _ = std::fs::remove_file(&archive);
        check_cancel(&options.cancel)?;
        progress(InstallProgress::Finishing);

        let Some(model) = find_model_root(&staging) else {
            return Err(InstallError::Failed(
                "Downloaded package does not contain a Vosk model".to_string(),
            ));
        };
        let models = crate::speech::model::models_dir(&data);
        std::fs::create_dir_all(&models)
            .map_err(|e| InstallError::Failed(format!("create models dir: {e}")))?;
        let target = models.join(id);
        if target.exists() {
            let _ = std::fs::remove_dir_all(&target);
        }
        if model == staging {
            std::fs::rename(&staging, &target)
                .map_err(|e| InstallError::Failed(format!("install model: {e}")))?;
        } else {
            std::fs::create_dir_all(&target)
                .map_err(|e| InstallError::Failed(format!("create target dir: {e}")))?;
            copy_dir(&model, &target, &options.cancel)?;
            let _ = std::fs::remove_dir_all(&staging);
        }
        if !crate::speech::model::validate_model_dir(&target) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(InstallError::Failed(
                "Installed files do not form a valid Vosk model".to_string(),
            ));
        }
        let meta = serde_json::json!({
            "id": manifest.id,
            "language": manifest.language,
            "license": manifest.license,
            "source": manifest.source,
            "size": manifest.size,
        });
        write_text_file(
            &target.join("model.json"),
            &serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )?;
        write_text_file(
            &crate::speech::model::current_model_file(&data),
            &target.to_string_lossy(),
        )?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}
