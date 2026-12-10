//! Shared DLC archive extractors.
//!
//! The engine ships a zip; the sherpa runtime ships a `.tar.bz2` (releases
//! have no zips). Both report `InstallProgress::Extracting` with real
//! totals and refuse entries that escape the install directory.

use super::transfer::{InstallError, InstallProgress, MAX_ARCHIVE_BYTES, check_cancel};
use std::path::{Path, PathBuf};
use std::time::Instant;

const REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

pub fn extract_zip(
    archive: &Path,
    dest: &Path,
    cancel: &std::sync::atomic::AtomicBool,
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

/// Extract a `.tar.bz2` runtime archive. Two passes over the file: the bzip2
/// stream is not seekable, so totals come from a header-only first pass and
/// files are written on the second.
pub fn extract_tar_bz2(
    archive: &Path,
    dest: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &mut impl FnMut(InstallProgress),
) -> Result<(), InstallError> {
    use std::path::Component;

    let total_bytes: u64 = {
        let file = std::fs::File::open(archive)
            .map_err(|e| InstallError::Failed(format!("open archive: {e}")))?;
        let mut ar = tar::Archive::new(bzip2::read::BzDecoder::new(file));
        let mut total = 0u64;
        for entry in ar
            .entries()
            .map_err(|e| InstallError::Failed(format!("read archive: {e}")))?
        {
            let entry =
                entry.map_err(|e| InstallError::Failed(format!("read archive entry: {e}")))?;
            let size = entry
                .header()
                .size()
                .map_err(|e| InstallError::Failed(format!("read archive entry size: {e}")))?;
            total = total.saturating_add(size);
        }
        total
    };
    if total_bytes > MAX_ARCHIVE_BYTES {
        return Err(InstallError::Failed(
            "Downloaded archive is unexpectedly large".to_string(),
        ));
    }
    progress(InstallProgress::Extracting {
        done: 0,
        total: total_bytes,
    });
    let file = std::fs::File::open(archive)
        .map_err(|e| InstallError::Failed(format!("open archive: {e}")))?;
    let mut ar = tar::Archive::new(bzip2::read::BzDecoder::new(file));
    let mut done = 0u64;
    let mut last_report = Instant::now();
    for entry in ar
        .entries()
        .map_err(|e| InstallError::Failed(format!("read archive: {e}")))?
    {
        check_cancel(cancel)?;
        let mut entry =
            entry.map_err(|e| InstallError::Failed(format!("read archive entry: {e}")))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let rel: PathBuf = entry
            .path()
            .map_err(|e| InstallError::Failed(format!("bad archive path: {e}")))?
            .into_owned();
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, Component::Prefix(_) | Component::ParentDir))
        {
            return Err(InstallError::Failed(
                "archive entry escapes the install directory".to_string(),
            ));
        }
        let out = dest.join(&rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| InstallError::Failed(format!("create dir: {e}")))?;
        }
        entry
            .unpack(&out)
            .map_err(|e| InstallError::Failed(format!("extract file: {e}")))?;
        let written = std::fs::metadata(&out)
            .map(|m| m.len())
            .unwrap_or_else(|_| entry.header().size().unwrap_or(0));
        done = done.saturating_add(written);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn extract_tar_bz2_round_trip() {
        let scratch = std::env::temp_dir().join(format!(
            "sdsc-dlc-test-{}-{}-tar",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("scratch dir");
        let archive = scratch.join("runtime.tar.bz2");
        let file_bytes = b"fake dll bytes".to_vec();
        let nested_bytes = b"nested model".to_vec();
        {
            let f = std::fs::File::create(&archive).unwrap();
            let enc = bzip2::write::BzEncoder::new(f, bzip2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(file_bytes.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "payload.dll", &file_bytes[..])
                .unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(nested_bytes.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "models/m/tokens.txt", &nested_bytes[..])
                .unwrap();
            let enc = builder.into_inner().unwrap();
            enc.finish().unwrap();
        }
        let dest = scratch.join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let cancel = AtomicBool::new(false);
        let mut last = (0u64, 0u64);
        extract_tar_bz2(&archive, &dest, &cancel, &mut |p| {
            if let InstallProgress::Extracting { done, total } = p {
                last = (done, total);
            }
        })
        .expect("extract");
        assert_eq!(std::fs::read(dest.join("payload.dll")).unwrap(), file_bytes);
        assert_eq!(
            std::fs::read(dest.join("models/m/tokens.txt")).unwrap(),
            nested_bytes
        );
        // Final report carries full totals: 14 + 12 bytes across both files.
        assert_eq!(last, (26, 26));
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
