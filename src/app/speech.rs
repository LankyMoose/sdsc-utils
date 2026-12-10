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
        let rt_dir = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &runtimes,
        );
        self.home_state.speech_runtime_ready = rt_dir
            .as_ref()
            .is_some_and(|dir| crate::speech::sherpa_paths::validate_runtime_dir(dir));
        let model_dir = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_model_file(&data),
            &models,
        );
        self.home_state.speech_model_ready = model_dir
            .as_ref()
            .and_then(|dir| crate::speech::sherpa_paths::find_model_files(dir))
            .is_some();
        // Update comparison against the last Home-open manifest check. A
        // newer runtime version or a different model id offers Update on the
        // Dictation tile; without a fetched manifest there is nothing newer.
        let (runtime_stale, model_stale) = self.speech_update_available();
        self.home_state.speech_runtime_stale = runtime_stale;
        self.home_state.speech_model_stale = model_stale;
        self.home_state.speech_update_ready =
            self.home_state.speech_ready() && (runtime_stale || model_stale);
        // Display metadata for the Dictation Info popup: installed versions
        // when ready, else builtin values (no network).
        self.home_state.speech_runtime_version = rt_dir
            .as_ref()
            .and_then(|dir| installed_runtime_version(dir))
            .or_else(|| Some(builtin_runtime_manifest().version));
        let builtin_model = builtin_model_manifest();
        self.home_state.speech_model_label = Some(builtin_model.label.clone());
        self.home_state.speech_model_size = builtin_model.files.iter().map(|f| f.size).sum();
        self.home_state.speech_runtime_size = builtin_runtime_manifest().size;
    }

    /// Fetch both speech DLC manifests off the UI thread (Home open), the
    /// same way the engine check feeds the Browser update badge. Builtins
    /// resolve with no I/O; loopback/QA env URLs are fetched.
    #[cfg(feature = "speech")]
    pub(crate) fn check_speech_manifests(&mut self) -> Task<Message> {
        self.speech_manifest_generation = self.speech_manifest_generation.wrapping_add(1);
        let generation = self.speech_manifest_generation;
        Task::perform(
            async move {
                crate::app::spawn_blocking(|| {
                    (resolve_runtime_manifest(), resolve_model_manifest())
                })
                .await
            },
            move |result| match result {
                Ok((runtime, model)) => Message::SpeechManifestsReady {
                    generation,
                    runtime,
                    model,
                },
                Err(err) => {
                    let err = err.to_string();
                    Message::SpeechManifestsReady {
                        generation,
                        runtime: Err(err.clone()),
                        model: Err(err),
                    }
                }
            },
        )
    }

    #[cfg(not(feature = "speech"))]
    pub(crate) fn check_speech_manifests(&mut self) -> Task<Message> {
        Task::none()
    }

    pub(crate) fn on_speech_manifests_ready(
        &mut self,
        generation: u64,
        runtime: Result<crate::speech::install::RuntimeManifest, String>,
        model: Result<crate::speech::install::SherpaModelManifest, String>,
    ) -> Task<Message> {
        if generation != self.speech_manifest_generation {
            return Task::none();
        }
        match runtime {
            Ok(manifest) => self.speech_runtime_manifest = Some(manifest),
            Err(err) => crate::platform::app_log::warn(format!(
                "speech: runtime manifest check failed: {err}"
            )),
        }
        match model {
            Ok(manifest) => self.speech_model_manifest = Some(manifest),
            Err(err) => crate::platform::app_log::warn(format!(
                "speech: model manifest check failed: {err}"
            )),
        }
        self.sync_speech_status();
        Task::none()
    }

    /// Installed-vs-remote comparison for the Dictation update badge.
    /// Runtime versions compare dotted-numeric (shared with the engine
    /// feed); models have no versions, so any id change is the update.
    /// Unknown installed markers mean "no update", never a forced reinstall.
    fn speech_update_available(&self) -> (bool, bool) {
        let data = crate::persist::paths::data_dir();
        let runtimes = crate::speech::sherpa_paths::runtimes_dir(&data);
        let installed_runtime = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &runtimes,
        )
        .and_then(|dir| installed_runtime_version(&dir));
        let runtime_stale = match (&self.speech_runtime_manifest, installed_runtime) {
            (Some(remote), Some(current)) => {
                crate::domain::version::version_is_newer(&remote.version, &current)
            }
            _ => false,
        };
        let models = crate::speech::sherpa_paths::models_dir(&data);
        let installed_model = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_model_file(&data),
            &models,
        )
        .and_then(|dir| installed_model_id(&dir));
        let model_stale = match (&self.speech_model_manifest, installed_model) {
            (Some(remote), Some(current)) => {
                !remote.id.trim().is_empty() && remote.id.trim() != current
            }
            _ => false,
        };
        (runtime_stale, model_stale)
    }

    /// Install speech dictation as one two-step action: engine runtime first,
    /// then the speech model ("download both, then install both" as a single
    /// Install). Steps run back-to-back; consent covers both up front.
    #[cfg(feature = "speech")]
    pub(crate) fn start_speech_full_install(&mut self) -> Task<Message> {
        if self.home_state.speech_installing.is_some() {
            return Task::none();
        }
        let fail = |app: &mut App, err: String| {
            app.home_state.speech_install_error = Some(err.clone());
            app.home_state.speech_installing = None;
            app.home_state.speech_full_install = false;
            app.home_state.speech_update_install = false;
            crate::platform::app_log::warn(format!("speech install: {err}"));
            Task::none()
        };
        let (runtime, runtime_consent) =
            match resolve_speech_manifest(crate::ui::home::SpeechInstallKind::Runtime) {
                Ok(v) => v,
                Err(err) => return fail(self, err),
            };
        let (model, model_consent) =
            match resolve_speech_manifest(crate::ui::home::SpeechInstallKind::Model) {
                Ok(v) => v,
                Err(err) => return fail(self, err),
            };
        if self.home_state.speech_ready() && !self.home_state.speech_update_ready {
            return Task::none();
        }
        // Update mode: the stack reads ready, but a fetched manifest is
        // newer, so both steps reinstall as one action.
        let updating = self.home_state.speech_ready() && self.home_state.speech_update_ready;
        if (runtime_consent || model_consent) && !self.home_state.speech_model_consent_armed {
            let runtime_mb =
                (speech_manifest_size(&runtime) as f64 / (1024.0 * 1024.0)).round() as u64;
            let model_mb = (speech_manifest_size(&model) as f64 / (1024.0 * 1024.0)).round() as u64;
            let msg = format!(
                "Download speech engine (runtime {} ~{runtime_mb} MB) + model ({} ~{model_mb} MB, SHA-256 verified). Press Confirm again to install.",
                speech_manifest_id(&runtime),
                speech_manifest_id(&model),
            );
            crate::platform::app_log::info(
                "speech: full install needs confirmation (runtime + model)",
            );
            self.home_state.speech_install_error = Some(msg);
            self.home_state.speech_model_consent_armed = true;
            return Task::none();
        }
        self.home_state.speech_model_consent_armed = false;
        self.home_state.speech_full_install = true;
        self.home_state.speech_update_install = updating;
        if !self.home_state.speech_runtime_ready || updating {
            self.launch_speech_install(crate::ui::home::SpeechInstallKind::Runtime, runtime)
        } else {
            self.launch_speech_install(crate::ui::home::SpeechInstallKind::Model, model)
        }
    }

    /// Slim builds carry no STT backend: installing a payload the build can
    /// never run is refused up front, mirroring the engine fallback.
    #[cfg(not(feature = "speech"))]
    pub(crate) fn start_speech_full_install(&mut self) -> Task<Message> {
        self.home_state.speech_install_error =
            Some("This build has no speech dictation support".to_string());
        Task::none()
    }

    /// Remove the speech stack: clear the current pointers first (a
    /// still-loaded runtime DLL cannot block "removal"), then delete the
    /// versioned directories best-effort. Leftovers are reaped by the next
    /// install's versioned naming; pointers already read as not-installed.
    pub(crate) fn start_speech_uninstall(&mut self) -> Task<Message> {
        if self.home_state.speech_installing.is_some() {
            return Task::none();
        }
        let data = crate::persist::paths::data_dir();
        let runtimes = crate::speech::sherpa_paths::runtimes_dir(&data);
        let models = crate::speech::sherpa_paths::models_dir(&data);
        let rt_dir = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &runtimes,
        );
        let model_dir = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_model_file(&data),
            &models,
        );
        let _ = std::fs::remove_file(crate::speech::sherpa_paths::current_runtime_file(&data));
        let _ = std::fs::remove_file(crate::speech::sherpa_paths::current_model_file(&data));
        for dir in rt_dir.into_iter().chain(model_dir) {
            if let Err(err) = std::fs::remove_dir_all(&dir) {
                crate::platform::app_log::warn(format!(
                    "speech uninstall: cannot remove {}: {err}",
                    dir.display()
                ));
            }
        }
        self.home_state.speech_full_install = false;
        self.home_state.speech_update_install = false;
        crate::platform::app_log::info("speech: uninstalled runtime + model");
        self.sync_speech_status();
        Task::none()
    }

    fn launch_speech_install(
        &mut self,
        kind: crate::ui::home::SpeechInstallKind,
        manifest_kind: SpeechManifest,
    ) -> Task<Message> {
        if self.home_state.speech_installing.is_some() {
            return Task::none();
        }
        // Manifests resolve and consent gates in `start_speech_full_install`;
        // the chained second step reuses the up-front consent.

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
        let options = crate::dlc::InstallOptions {
            download_limit_kbps: limit,
            cancel,
        };

        let (progress_tx, progress_rx) =
            iced::futures::channel::mpsc::unbounded::<crate::dlc::InstallProgress>();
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
                            Err(crate::dlc::InstallError::Cancelled) => {
                                SpeechInstallOutcome::Cancelled { kind }
                            }
                            Err(crate::dlc::InstallError::Failed(err)) => {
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
                            Err(crate::dlc::InstallError::Cancelled) => {
                                SpeechInstallOutcome::Cancelled { kind }
                            }
                            Err(crate::dlc::InstallError::Failed(err)) => {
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
        progress: crate::dlc::InstallProgress,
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
                // Full flow, step 1 done: chain step 2 (consent was given up
                // front for both steps). Update mode reinstalls both steps
                // even though the stack reads ready.
                if self.home_state.speech_full_install
                    && (!self.home_state.speech_model_ready
                        || self.home_state.speech_update_install)
                {
                    match resolve_speech_manifest(crate::ui::home::SpeechInstallKind::Model) {
                        Ok((manifest, _)) => {
                            return self.launch_speech_install(
                                crate::ui::home::SpeechInstallKind::Model,
                                manifest,
                            );
                        }
                        Err(err) => {
                            self.home_state.speech_full_install = false;
                            self.home_state.speech_update_install = false;
                            self.home_state.speech_install_error = Some(err.clone());
                            crate::platform::app_log::warn(format!("speech install: {err}"));
                            return Task::none();
                        }
                    }
                }
                self.home_state.speech_full_install = false;
                self.home_state.speech_update_install = false;
            }
            SpeechInstallOutcome::Cancelled { .. } => {
                self.home_state.speech_full_install = false;
                self.home_state.speech_update_install = false;
                self.home_state.speech_installing = None;
                self.home_state.speech_install_error = None;
                self.home_state.speech_install_progress =
                    crate::ui::home::EngineProgress::default();
                self.sync_speech_status();
                crate::platform::app_log::info("speech: install cancelled");
            }
            SpeechInstallOutcome::Failed { error, .. } => {
                self.home_state.speech_full_install = false;
                self.home_state.speech_update_install = false;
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

/// Resolve one install step's manifest (override-aware). The bool reports
/// whether the default-manifest consent gate applies.
fn resolve_speech_manifest(
    kind: crate::ui::home::SpeechInstallKind,
) -> Result<(SpeechManifest, bool), String> {
    match kind {
        crate::ui::home::SpeechInstallKind::Runtime => {
            speech_runtime_manifest().map(|(m, consent)| (SpeechManifest::Runtime(m), consent))
        }
        crate::ui::home::SpeechInstallKind::Model => {
            speech_model_manifest().map(|(m, consent)| (SpeechManifest::Model(m), consent))
        }
    }
}

/// Typed runtime-manifest fetch for the Home-open update check.
#[cfg(feature = "speech")]
fn resolve_runtime_manifest() -> Result<crate::speech::install::RuntimeManifest, String> {
    match resolve_speech_manifest(crate::ui::home::SpeechInstallKind::Runtime)? {
        (SpeechManifest::Runtime(manifest), _) => Ok(manifest),
        _ => Err("runtime manifest resolved a model".to_string()),
    }
}

/// Typed model-manifest fetch for the Home-open update check.
#[cfg(feature = "speech")]
fn resolve_model_manifest() -> Result<crate::speech::install::SherpaModelManifest, String> {
    match resolve_speech_manifest(crate::ui::home::SpeechInstallKind::Model)? {
        (SpeechManifest::Model(manifest), _) => Ok(manifest),
        _ => Err("model manifest resolved a runtime".to_string()),
    }
}

/// Installed runtime version: the install receipt first (`runtime.json`),
/// then the versioned directory name (preinstall staging writes no
/// receipt). A same-version reinstall can leave a `-<n>` collision suffix;
/// that misparse offers at most one harmless update, and the update itself
/// writes a receipt that ends it.
fn installed_runtime_version(dir: &std::path::Path) -> Option<String> {
    let from_receipt = std::fs::read_to_string(dir.join("runtime.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|value| value.get("version")?.as_str().map(str::to_string))
        .filter(|version| !version.trim().is_empty());
    from_receipt
        .or_else(|| {
            dir.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("runtime-"))
                .map(str::to_string)
        })
        .filter(|version| !version.trim().is_empty())
}

/// Installed model id: the install receipt first (`model.json`), then the
/// versioned directory name (preinstall staging writes no receipt).
fn installed_model_id(dir: &std::path::Path) -> Option<String> {
    let from_receipt = std::fs::read_to_string(dir.join("model.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|value| value.get("id")?.as_str().map(str::to_string))
        .filter(|id| !id.trim().is_empty());
    from_receipt.or_else(|| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
    })
}

/// Display id for consent/progress copy ("v2.0.3" / model id).
#[cfg(feature = "speech")]
fn speech_manifest_id(manifest: &SpeechManifest) -> String {
    match manifest {
        SpeechManifest::Runtime(m) => format!("v{}", m.version),
        SpeechManifest::Model(m) => m.id.clone(),
    }
}

/// Total download size for consent/progress copy.
#[cfg(feature = "speech")]
fn speech_manifest_size(manifest: &SpeechManifest) -> u64 {
    match manifest {
        SpeechManifest::Runtime(m) => m.size,
        SpeechManifest::Model(m) => m.files.iter().map(|f| f.size).sum(),
    }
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

fn map_speech_progress(progress: crate::dlc::InstallProgress) -> crate::ui::home::EngineProgress {
    use crate::dlc::InstallProgress as P;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sdsc-speech-test-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn runtime_version_prefers_receipt_then_dir_name() {
        let root = scratch("runtime");
        let dir = root.join("runtime-2.0.3");
        std::fs::create_dir_all(&dir).unwrap();
        // No receipt: versioned directory name.
        assert_eq!(installed_runtime_version(&dir).as_deref(), Some("2.0.3"));
        // Receipt wins over the directory name.
        std::fs::write(dir.join("runtime.json"), r#"{"version": "9.9.9"}"#).unwrap();
        assert_eq!(installed_runtime_version(&dir).as_deref(), Some("9.9.9"));
        // Empty receipt version falls back to the directory name.
        std::fs::write(dir.join("runtime.json"), r#"{"version": "  "}"#).unwrap();
        assert_eq!(installed_runtime_version(&dir).as_deref(), Some("2.0.3"));
        // Non-runtime directories never claim a version.
        assert_eq!(installed_runtime_version(&root), None);
    }

    #[test]
    fn model_id_prefers_receipt_then_dir_name() {
        let root = scratch("model");
        let dir = root.join("zipformer-en-06-26-left128");
        std::fs::create_dir_all(&dir).unwrap();
        // No receipt (preinstall staging): directory name.
        assert_eq!(
            installed_model_id(&dir).as_deref(),
            Some("zipformer-en-06-26-left128")
        );
        // Receipt wins over the directory name.
        std::fs::write(dir.join("model.json"), r#"{"id": "qa-model"}"#).unwrap();
        assert_eq!(installed_model_id(&dir).as_deref(), Some("qa-model"));
        // Empty receipt id falls back to the directory name.
        std::fs::write(dir.join("model.json"), r#"{"id": ""}"#).unwrap();
        assert_eq!(
            installed_model_id(&dir).as_deref(),
            Some("zipformer-en-06-26-left128")
        );
    }
}
