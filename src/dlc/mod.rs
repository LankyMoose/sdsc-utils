//! Managed-app DLC plumbing shared by every installer.
//!
//! Engine and speech DLCs download, verify, and extract payloads the same
//! way; only manifests, validation, and versioned-store layout differ per
//! DLC. This module hosts the shared transfer/extract core so the two
//! installer stacks cannot drift apart again.

pub mod extract;
pub mod transfer;

pub use extract::{extract_tar_bz2, extract_zip};
pub use transfer::{
    InstallError, InstallOptions, InstallProgress, check_cancel, copy_dir, download,
    sha256_file_with_progress,
};
