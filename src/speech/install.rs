//! APPDATA DLC install/manage contract for speech payloads (types only).
//!
//! Generic manifest, progress, error, and option types shared by engine
//! runtimes and model payloads. The download / SHA-256 / zip / progress /
//! cancel machinery was Vosk-wired and removed with the Vosk backend; the
//! sherpa DLC slice re-adds it driven by sherpa manifests (see
//! `notes/work/onnx-pivot.md`). Shapes below are unchanged on purpose so the
//! DLC slice plugs back in without touching call sites.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32};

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
