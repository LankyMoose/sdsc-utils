//! Speech dictation DLC install/manage handlers (sherpa).
//!
//! Built-in manifests point at the verified sherpa 2.0.3 shared-MT runtime
//! archive and the 06-26 left128 int8 model file set (SHA-256 pinned at
//! download time; re-verify on version bumps). `SDSC_SHERPA_*` env vars
//! override manifests/URLs for local QA. Consent is always required before a
//! default-manifest download (size/license/source shown first).

use crate::app::{App, Message};
use iced::Task;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechInstallOutcome {
    Installed {
        kind: crate::ui::home::SpeechInstallKind,
        path: PathBuf,
    },
    Cancelled {
        kind: crate::ui::home::SpeechInstallKind,
    },
    Failed {
        kind: crate::ui::home::SpeechInstallKind,
        error: String,
    },
}

impl App {
    pub(crate) fn sync_speech_status(&mut self) {
        let data = crate::persist::paths::data_dir();
        let runtimes = crate::speech::sherpa_paths::runtimes_dir(&data);
        let models = crate::speech::sherpa_paths::models_dir(&data);
        self.home_state.speech_runtime_ready = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &runtimes,
        )
        .is_some_and(|d| crate::speech::sherpa_paths::validate_runtime_dir(&d));
        self.home_state.speech_model_ready = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_model_file(&data),
            &models,
        )
        .and_then(|d| crate::speech::sherpa_paths::find_model_files(&d))
        .is_some();
    }

    pub(crate) fn start_speech_runtime_install(&mut self) -> Task<Message> {
        self.start_speech_install(crate::ui::home::SpeechInstallKind::Runtime)
    }

    pub(crate) fn start_speech_model_install(&mut self) -> Task<Message> {
        self.start_speech_install(crate::ui::home::SpeechInstallKind::Model)
    }

    fn start_speech_install(&mut self, kind: crate::ui::home::SpeechInstallKind) -> Task<Message> {
        if self.home_state.speech_installing.is_some() {
            return Task::none();
        }
        let (manifest_kind, needs_consent) = match kind {
            crate::ui::home::SpeechInstallKind::Runtime => match speech_runtime_manifest() {
                Ok((m, from_default)) => (SpeechManifest::Runtime(m), from_default),
                Err(err) => {
                    self.home_state.speech_install_error = Some(err.clone());
                    self.home_state.speech_installing = None;
                    crate::platform::app_log::warn(format!("speech install: {err}"));
                    return Task::none();
                }
            },
            crate::ui::home::SpeechInstallKind::Model => match speech_model_manifest() {
                Ok((m, from_default)) => (SpeechManifest::Model(m), from_default),
                Err(err) => {
                    self.home_state.speech_install_error = Some(err.clone());
                    self.home_state.speech_installing = None;
                    crate::platform::app_log::warn(format!("speech install: {err}"));
                    return Task::none();
                }
            },
        };

        if needs_consent && !self.home_state.speech_model_consent_armed {
            let msg = match &manifest_kind {
                SpeechManifest::Runtime(m) => {
                    let mb = (m.size as f64 / (1024.0 * 1024.0)).round() as u64;
                    format!(
                        "Download sherpa speech engine v{} ({mb} MB, Apache-2.0/MIT, {}). Press Confirm again to install.",
                        m.version, m.url
                    )
                }
                SpeechManifest::Model(m) => {
                    let total: u64 = m.files.iter().map(|f| f.size).sum();
                    let mb = (total as f64 / (1024.0 * 1024.0)).round() as u64;
                    format!(
                        "Download {} ({mb} MB, {}, {}). {} files, SHA-256 verified. Press Confirm again to install.",
                        m.id,
                        if m.license.is_empty() {
                            "license unknown"
                        } else {
                            &m.license
                        },
                        if m.source.is_empty() {
                            "source unknown"
                        } else {
                            &m.source
                        },
                        m.files.len(),
                    )
                }
            };
            crate::platform::app_log::info(format!(
                "speech: install needs confirmation kind={kind:?}"
            ));
            self.home_state.speech_install_error = Some(msg);
            self.home_state.speech_model_consent_armed = true;
            return Task::none();
        }
        self.home_state.speech_model_consent_armed = false;

        self.home_state.speech_install_error = None;
        self.home_state.speech_installing = Some(kind);
        self.home_state.speech_install_progress = crate::ui::home::EngineProgress {
            phase: crate::ui::home::EnginePhase::Preparing,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        };
        match &manifest_kind {
            SpeechManifest::Runtime(m) => {
                crate::platform::app_log::info(format!(
                    "speech: runtime install started version={} url={}",
                    m.version, m.url,
                ));
            }
            SpeechManifest::Model(m) => {
                crate::platform::app_log::info(format!(
                    "speech: model install started id={} files={}",
                    m.id,
                    m.files.len(),
                ));
            }
        }

        self.speech_install_generation = self.speech_install_generation.wrapping_add(1);
        let generation = self.speech_install_generation;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.speech_install_cancel = std::sync::Arc::clone(&cancel);
        let limit = self.install_policy.handle();
        let options = crate::speech::install::InstallOptions {
            download_limit_kbps: limit,
            cancel,
        };

        let (progress_tx, progress_rx) =
            iced::futures::channel::mpsc::unbounded::<crate::speech::install::InstallProgress>();
        let progress_task =
            Task::stream(progress_rx).map(move |progress| Message::SpeechInstallProgress {
                generation,
                progress,
            });

        let install = Task::perform(
            async move {
                crate::app::spawn_blocking(move || match manifest_kind {
                    SpeechManifest::Runtime(m) => {
                        let mut sink = |p| {
                            let _ = progress_tx.unbounded_send(p);
                        };
                        match crate::speech::install::install_sherpa_runtime(&m, options, &mut sink)
                        {
                            Ok(path) => SpeechInstallOutcome::Installed { kind, path },
                            Err(crate::speech::install::InstallError::Cancelled) => {
                                SpeechInstallOutcome::Cancelled { kind }
                            }
                            Err(crate::speech::install::InstallError::Failed(err)) => {
                                SpeechInstallOutcome::Failed { kind, error: err }
                            }
                        }
                    }
                    SpeechManifest::Model(m) => {
                        let mut sink = |p| {
                            let _ = progress_tx.unbounded_send(p);
                        };
                        match crate::speech::install::install_sherpa_model(&m, options, &mut sink) {
                            Ok(path) => SpeechInstallOutcome::Installed { kind, path },
                            Err(crate::speech::install::InstallError::Cancelled) => {
                                SpeechInstallOutcome::Cancelled { kind }
                            }
                            Err(crate::speech::install::InstallError::Failed(err)) => {
                                SpeechInstallOutcome::Failed { kind, error: err }
                            }
                        }
                    }
                })
                .await
            },
            move |result| Message::SpeechInstallDone {
                generation,
                outcome: match result {
                    Ok(outcome) => outcome,
                    Err(err) => SpeechInstallOutcome::Failed {
                        kind,
                        error: err.to_string(),
                    },
                },
            },
        );
        Task::batch([progress_task, install])
    }

    pub(crate) fn cancel_speech_install(&mut self) -> Task<Message> {
        if self.home_state.speech_installing.is_none() {
            return Task::none();
        }
        crate::platform::app_log::info("speech: install cancel requested");
        self.speech_install_cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.home_state.speech_install_progress.phase = crate::ui::home::EnginePhase::Cancelling;
        Task::none()
    }

    pub(crate) fn on_speech_install_progress(
        &mut self,
        generation: u64,
        progress: crate::speech::install::InstallProgress,
    ) -> Task<Message> {
        if generation != self.speech_install_generation
            || self.home_state.speech_installing.is_none()
        {
            return Task::none();
        }
        self.home_state.speech_install_progress = map_speech_progress(progress);
        Task::none()
    }

    pub(crate) fn on_speech_install_done(
        &mut self,
        generation: u64,
        outcome: SpeechInstallOutcome,
    ) -> Task<Message> {
        if generation != self.speech_install_generation {
            return Task::none();
        }
        crate::speech::prewarm_current_model();
        self.home_state.speech_model_consent_armed = false;
        match outcome {
            SpeechInstallOutcome::Installed { kind, path } => {
                self.home_state.speech_installing = None;
                self.home_state.speech_install_error = None;
                self.home_state.speech_install_progress =
                    crate::ui::home::EngineProgress::default();
                self.sync_speech_status();
                crate::platform::app_log::info(format!(
                    "speech: {:?} installed at {}",
                    kind,
                    path.display()
                ));
            }
            SpeechInstallOutcome::Cancelled { .. } => {
                self.home_state.speech_installing = None;
                self.home_state.speech_install_error = None;
                self.home_state.speech_install_progress =
                    crate::ui::home::EngineProgress::default();
                self.sync_speech_status();
                crate::platform::app_log::info("speech: install cancelled");
            }
            SpeechInstallOutcome::Failed { error, .. } => {
                self.home_state.speech_installing = None;
                self.home_state.speech_install_progress =
                    crate::ui::home::EngineProgress::default();
                self.home_state.speech_install_error = Some(error.clone());
                self.sync_speech_status();
                crate::platform::app_log::warn(format!("speech: install failed: {error}"));
            }
        }
        Task::none()
    }
}

enum SpeechManifest {
    Runtime(crate::speech::install::RuntimeManifest),
    Model(crate::speech::install::SherpaModelManifest),
}

/// Built-in sherpa runtime: 2.0.3 Windows x64 shared-MT lib archive.
/// SHA-256 pinned from the release asset (re-verify on version bumps).
fn builtin_runtime_manifest() -> crate::speech::install::RuntimeManifest {
    crate::speech::install::RuntimeManifest {
        version: "2.0.3".to_string(),
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.3/sherpa-onnx-v2.0.3-win-x64-shared-MT-Release-lib.tar.bz2".to_string(),
        sha256: "61a0b0371b54554c65068f994c83de482e78928fa9d0b7dfb7c35a451595e7fb".to_string(),
        size: 8551938,
    }
}

/// Built-in model: streaming Zipformer en-06-26, left-128 chunk, int8.
/// Per-file HF LFS SHA-256, verified 2026-12-10.
fn builtin_model_manifest() -> crate::speech::install::SherpaModelManifest {
    use crate::speech::install::ManifestFile;
    let base = "https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-en-2023-06-26/resolve/main";
    crate::speech::install::SherpaModelManifest {
        id: "zipformer-en-06-26-left128".to_string(),
        label: "English (US) streaming, small".to_string(),
        language: "en-us".to_string(),
        files: vec![
            ManifestFile {
                name: "encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx".to_string(),
                url: format!("{base}/encoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx"),
                sha256: "563fde436d16cf7607cf408cd6b30909819d03162652ef389c2450ced3f45ac1"
                    .to_string(),
                size: 71083163,
            },
            ManifestFile {
                name: "decoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx".to_string(),
                url: format!("{base}/decoder-epoch-99-avg-1-chunk-16-left-128.int8.onnx"),
                sha256: "98da299f471e38bb4e1a8df579b8cc9122d6039576a77e357b3c60f17dd83b02"
                    .to_string(),
                size: 1307236,
            },
            ManifestFile {
                name: "joiner-epoch-99-avg-1-chunk-16-left-128.int8.onnx".to_string(),
                url: format!("{base}/joiner-epoch-99-avg-1-chunk-16-left-128.int8.onnx"),
                sha256: "d944208d660d67c8d72cd2acaeac971fa5ceb8c80e76c1968148846fedd6e297"
                    .to_string(),
                size: 259335,
            },
            ManifestFile {
                name: "tokens.txt".to_string(),
                url: format!("{base}/tokens.txt"),
                sha256: "49e3c2646595fd907228b3c6787069658f67b17377c60aeb8619c4551b2316fb"
                    .to_string(),
                size: 5048,
            },
        ],
        license: "Apache-2.0".to_string(),
        source: "https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-en-2023-06-26"
            .to_string(),
    }
}

fn speech_runtime_manifest() -> Result<(crate::speech::install::RuntimeManifest, bool), String> {
    if let Ok(url) = std::env::var("SDSC_SHERPA_RUNTIME_MANIFEST_URL") {
        let url = url.trim().to_string();
        if !url.is_empty() {
            let text = fetch_manifest_text(&url)?;
            let m: crate::speech::install::RuntimeManifest = serde_json::from_str(&text)
                .map_err(|e| format!("runtime manifest parse failed: {e}"))?;
            return Ok((m, false));
        }
    }
    let url = std::env::var("SDSC_SHERPA_RUNTIME_URL").unwrap_or_default();
    let url = url.trim().to_string();
    if !url.is_empty() {
        let sha256 = resolve_sha256(&url, "SDSC_SHERPA_RUNTIME_SHA256")?;
        return Ok((
            crate::speech::install::RuntimeManifest {
                version: std::env::var("SDSC_SHERPA_RUNTIME_VERSION").unwrap_or_default(),
                url,
                sha256,
                size: 0,
            },
            false,
        ));
    }
    Ok((builtin_runtime_manifest(), true))
}

fn speech_model_manifest() -> Result<(crate::speech::install::SherpaModelManifest, bool), String> {
    if let Ok(url) = std::env::var("SDSC_SHERPA_MODEL_MANIFEST_URL") {
        let url = url.trim().to_string();
        if !url.is_empty() {
            let text = fetch_manifest_text(&url)?;
            let m: crate::speech::install::SherpaModelManifest = serde_json::from_str(&text)
                .map_err(|e| format!("model manifest parse failed: {e}"))?;
            return Ok((m, false));
        }
    }
    Ok((builtin_model_manifest(), true))
}

fn fetch_manifest_text(url: &str) -> Result<String, String> {
    let local = url.strip_prefix("file:///").map(PathBuf::from).or_else(|| {
        let p = PathBuf::from(url);
        if p.is_file() { Some(p) } else { None }
    });
    if let Some(path) = local {
        return std::fs::read_to_string(&path)
            .map_err(|e| format!("read manifest {}: {e}", path.display()));
    }
    let response = ureq::get(url)
        .header("User-Agent", "sdsc-utils")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .call()
        .map_err(|e| format!("manifest request failed: {e}"))?;
    response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("manifest read failed: {e}"))
}

fn resolve_sha256(url: &str, env_name: &str) -> Result<String, String> {
    use sha2::Digest;
    let sha = std::env::var(env_name).unwrap_or_default();
    let sha = sha.trim().to_string();
    if !sha.is_empty() && !sha.eq_ignore_ascii_case("auto") {
        return Ok(sha);
    }
    let local = url.strip_prefix("file:///").map(PathBuf::from).or_else(|| {
        let p = PathBuf::from(url);
        if p.is_file() { Some(p) } else { None }
    });
    let Some(path) = local else {
        return Err(format!(
            "{env_name} is required (or set to auto for a local file)"
        ));
    };
    let mut file =
        std::fs::File::open(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn map_speech_progress(
    progress: crate::speech::install::InstallProgress,
) -> crate::ui::home::EngineProgress {
    use crate::speech::install::InstallProgress as P;
    use crate::ui::home::{EnginePhase, EngineProgress};
    match progress {
        P::Starting => EngineProgress {
            phase: EnginePhase::Preparing,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        },
        P::Downloading { received, total } => EngineProgress {
            phase: EnginePhase::Downloading,
            fraction: total.filter(|t| *t > 0).map(|t| received as f32 / t as f32),
            bytes_done: received,
            bytes_total: total,
            rate_bps: None,
        },
        P::Verifying { done, total } => EngineProgress {
            phase: EnginePhase::Verifying,
            fraction: (total > 0).then_some(done as f32 / total as f32),
            bytes_done: done,
            bytes_total: Some(total),
            rate_bps: None,
        },
        P::Extracting { done, total } => EngineProgress {
            phase: EnginePhase::Installing,
            fraction: (total > 0).then_some(done as f32 / total as f32),
            bytes_done: done,
            bytes_total: Some(total),
            rate_bps: None,
        },
        P::Finishing => EngineProgress {
            phase: EnginePhase::Finishing,
            fraction: Some(1.0),
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        },
    }
}
