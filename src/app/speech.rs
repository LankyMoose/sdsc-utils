//! Speech dictation DLC install/manage handlers.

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
        self.home_state.sync_speech_status();
    }

    pub(crate) fn select_speech_model(&mut self, id: &str) -> Task<Message> {
        match crate::speech::model::set_current_model(id) {
            Ok(path) => {
                self.home_state.speech_selected_model_id = id.to_string();
                self.home_state.speech_install_error = None;
                self.home_state.speech_model_consent_armed = false;
                self.sync_speech_status();
                crate::speech::clear_model_cache();
                crate::speech::prewarm_current_model();
                crate::platform::app_log::info(format!(
                    "speech: model selected current id={id} path={}",
                    path.display()
                ));
            }
            Err(err) => {
                self.home_state.speech_install_error = Some(err.clone());
                crate::platform::app_log::warn(format!("speech: model select failed: {err}"));
            }
        }
        Task::none()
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
        let manifest = match kind {
            crate::ui::home::SpeechInstallKind::Runtime => speech_runtime_manifest(),
            crate::ui::home::SpeechInstallKind::Model => {
                speech_model_manifest(&self.home_state.speech_selected_model_id)
            }
        };
        let manifest = match manifest {
            Ok(m) => m,
            Err(err) => {
                self.home_state.speech_install_error = Some(err.clone());
                self.home_state.speech_installing = None;
                crate::platform::app_log::warn(format!("speech install: {err}"));
                return Task::none();
            }
        };

        if kind == crate::ui::home::SpeechInstallKind::Model
            && !self.home_state.speech_model_consent_armed
            && let SpeechManifest::Model(m) = &manifest
        {
            let needs_consent = speech_model_uses_default_source() || m.sha256.trim().is_empty();
            if needs_consent {
                let mb = (m.size as f64 / (1024.0 * 1024.0)).round() as u64;
                let verify = if m.sha256.trim().is_empty() {
                    "SHA256 not configured (unverified)"
                } else {
                    "SHA256 verified"
                };
                let msg = format!(
                    "Download {} ({mb} MB, {}, {}). {}. Press Confirm again to install.",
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
                    verify,
                );
                crate::platform::app_log::info(format!(
                    "speech: model install needs confirmation id={} mb={mb} sha256={}",
                    m.id,
                    if m.sha256.trim().is_empty() {
                        "none"
                    } else {
                        "configured"
                    }
                ));
                self.home_state.speech_install_error = Some(msg);
                self.home_state.speech_model_consent_armed = true;
                return Task::none();
            }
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
        match &manifest {
            SpeechManifest::Runtime(m) => {
                crate::platform::app_log::info(format!(
                    "speech: runtime install started version={} url={} sha256={}",
                    m.version,
                    m.url,
                    if m.sha256.trim().is_empty() {
                        "none"
                    } else {
                        "configured"
                    }
                ));
            }
            SpeechManifest::Model(m) => {
                crate::platform::app_log::info(format!(
                    "speech: model install started id={} lang={} url={} size={} sha256={}",
                    m.id,
                    m.language,
                    m.url,
                    m.size,
                    if m.sha256.trim().is_empty() {
                        "none"
                    } else {
                        "configured"
                    }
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
                crate::app::spawn_blocking(move || match manifest {
                    SpeechManifest::Runtime(m) => {
                        let mut sink = |p| {
                            let _ = progress_tx.unbounded_send(p);
                        };
                        match crate::speech::install::install_runtime(&m, options, &mut sink) {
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
                        match crate::speech::install::install_model(&m, options, &mut sink) {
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
        self.home_state.speech_model_consent_armed = false;
        match outcome {
            SpeechInstallOutcome::Installed { kind, path } => {
                self.home_state.speech_installing = None;
                self.home_state.speech_install_error = None;
                self.home_state.speech_install_progress =
                    crate::ui::home::EngineProgress::default();
                self.sync_speech_status();
                if matches!(kind, crate::ui::home::SpeechInstallKind::Model) {
                    crate::speech::prewarm_current_model();
                }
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
    Model(crate::speech::install::ModelManifest),
}

fn speech_runtime_manifest() -> Result<SpeechManifest, String> {
    if let Ok(url) = std::env::var("SDSC_VOSK_RUNTIME_MANIFEST_URL") {
        let url = url.trim().to_string();
        if !url.is_empty() {
            let text = fetch_manifest_text(&url)?;
            let m: crate::speech::install::RuntimeManifest = serde_json::from_str(&text)
                .map_err(|e| format!("runtime manifest parse failed: {e}"))?;
            return Ok(SpeechManifest::Runtime(m));
        }
    }
    let url = std::env::var("SDSC_VOSK_RUNTIME_URL").unwrap_or_default();
    let url = url.trim().to_string();
    if url.is_empty() {
        // Built-in default: official Vosk win64 runtime. Separate from model.
        return Ok(SpeechManifest::Runtime(
            crate::speech::install::RuntimeManifest {
                version: "0.3.45".to_string(),
                url: "https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-win64-0.3.45.zip"
                    .to_string(),
                sha256: "f1dcc9cca460630f81ea8f71794f69c80bed6556d2a4e6237b5785e1d2dff34b"
                    .to_string(),
                size: 14_882_445,
            },
        ));
    }
    let sha256 = resolve_sha256(&url, "SDSC_VOSK_RUNTIME_SHA256")?;
    Ok(SpeechManifest::Runtime(
        crate::speech::install::RuntimeManifest {
            version: std::env::var("SDSC_VOSK_RUNTIME_VERSION").unwrap_or_default(),
            url,
            sha256,
            size: 0,
        },
    ))
}

fn speech_model_manifest(selected_model_id: &str) -> Result<SpeechManifest, String> {
    if let Ok(url) = std::env::var("SDSC_VOSK_MODEL_MANIFEST_URL") {
        let url = url.trim().to_string();
        if !url.is_empty() {
            let text = fetch_manifest_text(&url)?;
            let m: crate::speech::install::ModelManifest = serde_json::from_str(&text)
                .map_err(|e| format!("model manifest parse failed: {e}"))?;
            return Ok(SpeechManifest::Model(m));
        }
    }
    let url = std::env::var("SDSC_VOSK_MODEL_URL").unwrap_or_default();
    let url = url.trim().to_string();
    if !url.is_empty() {
        let sha256 = resolve_sha256(&url, "SDSC_VOSK_MODEL_SHA256").unwrap_or_default();
        let id = std::env::var("SDSC_VOSK_MODEL_ID").unwrap_or_else(|_| "vosk-model".to_string());
        return Ok(SpeechManifest::Model(
            crate::speech::install::ModelManifest {
                id,
                language: std::env::var("SDSC_VOSK_MODEL_LANGUAGE").unwrap_or_default(),
                url,
                sha256,
                size: 0,
                license: std::env::var("SDSC_VOSK_MODEL_LICENSE").unwrap_or_default(),
                source: std::env::var("SDSC_VOSK_MODEL_SOURCE").unwrap_or_default(),
            },
        ));
    }

    let spec = crate::speech::model::catalog_model(selected_model_id)
        .copied()
        .unwrap_or(crate::speech::model::MODEL_CATALOG[0]);
    Ok(SpeechManifest::Model(
        crate::speech::install::ModelManifest {
            id: spec.id.to_string(),
            language: spec.language.to_string(),
            url: spec.url.to_string(),
            sha256: spec.sha256.to_string(),
            size: spec.size,
            license: spec.license.to_string(),
            source: spec.source.to_string(),
        },
    ))
}

fn speech_model_uses_default_source() -> bool {
    let manifest_url = std::env::var("SDSC_VOSK_MODEL_MANIFEST_URL").unwrap_or_default();
    let model_url = std::env::var("SDSC_VOSK_MODEL_URL").unwrap_or_default();
    manifest_url.trim().is_empty() && model_url.trim().is_empty()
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
