//! Shared DLC download/verify/copy plumbing.
//!
//! One throttled, cancellable, progress-reporting implementation serves the
//! engine zip, the sherpa runtime tarball, and per-file model payloads.
//! `file://` URLs and plain local paths copy straight through so loopback QA
//! fixtures never need an HTTP server for the transfer itself.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const MAX_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const REPORT_INTERVAL: Duration = Duration::from_millis(100);
const THROTTLE_SLICE: Duration = Duration::from_millis(25);

/// Live install phase (download/verify/extract). Both DLC managers map this
/// onto their own progress tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallProgress {
    Starting,
    Downloading { received: u64, total: Option<u64> },
    Verifying { done: u64, total: u64 },
    Extracting { done: u64, total: u64 },
    Finishing,
}

/// A cooperative install cancel is not a failure; the caller restores the
/// prior state and clears staging.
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
    /// `0` = unlimited; otherwise cap the download at this many KB/s. The
    /// atomic is shared with Home Settings, so a change applies at the next
    /// chunk boundary of a live download.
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

impl Default for InstallOptions {
    fn default() -> Self {
        Self::new(0, Arc::new(AtomicBool::new(false)))
    }
}

pub fn check_cancel(cancel: &AtomicBool) -> Result<(), InstallError> {
    if cancel.load(AtomicOrdering::Relaxed) {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}

/// Token-bucket limiter over the download. The cap is read from a shared
/// atomic on every chunk, so Home Settings changes apply to a live download.
/// Sleeping stays in short slices so Cancel is immediate even at a low cap.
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
            // One second of burst absorbs scheduler jitter without letting a
            // long idle period bank unlimited tokens.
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

pub fn download(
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
                "Downloaded archive is unexpectedly large".to_string(),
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

pub fn sha256_file_with_progress(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<String, InstallError> {
    use sha2::Digest;

    let total = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    progress(InstallProgress::Verifying { done: 0, total });
    let mut file = std::fs::File::open(path)
        .map_err(|e| InstallError::Failed(format!("open archive: {e}")))?;
    let mut hasher = sha2::Sha256::new();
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

pub fn copy_dir(src: &Path, dst: &Path, cancel: &AtomicBool) -> Result<(), InstallError> {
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
