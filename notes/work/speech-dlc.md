# Speech service (Vosk DLC)

<!-- check-docs: allow-missing -->

**Status:** SUPERSEDED by [onnx-pivot.md](onnx-pivot.md) — Vosk backend removed 2026-12-09. Kept for DLC/engine-choice history only; do not implement from this note. **Last verified:** 2026-12-04
**When to read:** historical reference for the WinRT→Vosk pivot and the DLC install-pattern design (download/sha/zip/progress/cancel) that `src/speech/install.rs` types preserve.
**Contracts:** [browser.md](../agent/browser.md), [shell.md](../agent/shell.md), [navigation.md](../agent/navigation.md), [testing.md](../agent/testing.md)

## Problem

The system OSK needs controller-first dictation. A WinRT `Windows.Media.SpeechRecognition` prototype exists on `browser/osk-stt`, but it requires MSIX package identity for recognition results (unpackaged dev builds start capture but never emit results) and ties STT to Windows-only privacy/COM behavior. We want STT to work as a local, DLC-installed service with no WinRT fallback.

## Decisions

- **No WinRT fallback.** Remove the WinRT recognizer path and Windows speech-recognition/privacy/AppCapability/COM STT code. No `ms-settings:privacy-speech` STT flow.
- **Speech is a service, not platform.** Move STT out of `src/platform/speech.rs` into a `src/speech/` service (OSK-consumer shape, like OSK/app service ownership; `platform` remains OS integration primitives).
- **Vosk backend, dynamic loading.** Use Vosk through a small internal dynamic `LoadLibrary`/`GetProcAddress` FFI wrapper over the ~10 C API functions we need. Do not link `vosk-sys`/`vosk` at load time; no build-time `libvosk.lib` requirement for the DLC path.
- **Separate DLC payloads.** Runtime DLLs and language models are installed/updated separately. Runtime is small/stable code; models are large language data with independent licensing/update cadence.
- **APPDATA DLC first, normalize under `lib\`.** Versioned installs live under `%APPDATA%\sdsc-utils\lib\...` (e.g. `lib\vosk\...`, and normalize CEF’s local store under `lib\cef\...`). Manifests/sha256/progress/cancel/atomic current pointers. Defer MSIX optional speech package until the flow is proven. Clean-slate layout; no migration/compat for pre-release `cef-engine-*` paths.
- **Real mic-level feedback.** Because cpal owns the input callback, compute RMS/peak level from captured samples and expose a throttled level signal for OSK dictation animation.

## Supersedes / current branch state

This supersedes the earlier WinRT OSK STT work order (removed; see git history) as the active direction. The `browser/osk-stt` branch currently contains WinRT prototype commits (`platform::speech`, OSK Mic key, debug mock/replay, packaging mic capability, hypothesis UI). Useful pieces to preserve during the pivot: OSK dictation UX/state machine, `SpeechEvent`-style app wiring, debug `SDSC_MOCK_STT_*` and replay `osk.dictation`, bulk text commit path, and tests. WinRT-specific implementation/capabilities/settings flows are removed.

## Proposed layout

```text
src/speech/
  mod.rs            # service API: start(), SpeechEvent, SpeechHandle, status, level
  vosk.rs           # dynamic libvosk loader + recognizer backend
  runtime.rs        # runtime resolver/validation
  model.rs          # model resolver/validation/metadata
  install.rs        # APPDATA DLC install: runtime/model manifests, sha256, zip, progress/cancel

%APPDATA%\sdsc-utils\lib\
  cef\                          # normalized CEF store
    runtimes\<version>\         # or keep CEF's versioned layout; exact naming TBD
    current.json / pointer
  vosk\
    runtimes\<version>\
      libvosk.dll
      libgcc_s_seh-1.dll
      libstdc++-6.dll
      libwinpthread-1.dll
      runtime.json
    current-runtime.json
    models\<model-id>\
      am/ conf/ graph/ ivector/ ...
      model.json
    current-model.json
```

Exact names may be tuned; keep each engine under its own `lib\<engine>\...` folder. No migration/compat for pre-release `cef-engine-*` layouts.

## Plan

### 1. Remove WinRT STT prototype
- Delete `Windows.Media.SpeechRecognition` backend, speech-privacy handling, `AppCapability` mic prompt used only for WinRT STT, package-identity STT gate, and unused Windows crate features.
- Keep OSK dictation UI/state and `SpeechEvent`-style service contract. Keep debug mock env + replay.

### 2. Speech service + dynamic Vosk loader
- Create `src/speech/` service API consumed by `src/app/osk.rs`; no `platform::speech`.
- Implement a small FFI/function-pointer table for the needed Vosk C calls. Load `libvosk.dll` by resolved full path; never call before loaded.
- Backend emits `Started`, `Hypothesis`, `Result`, `Error`, `Stopped`; also exposes a throttled mic level for UI animation.

### 3. Runtime and model resolvers (separate)
- Runtime resolver: `SDSC_VOSK_RUNTIME_DIR` dev override, then APPDATA current runtime. Validate required DLLs.
- Model resolver: `SDSC_VOSK_MODEL_PATH` dev override, then APPDATA current model. Validate model structure (`am/final.mdl`, `conf/model.conf`, etc.).
- Clear actionable status/errors: runtime missing, model missing, mic unavailable, load failure.

### 4. DLL search / CEF coexistence
- Resolve MinGW deps from the runtime dir. Do not use process-global `SetDllDirectoryW` replacement.
- Prefer additive DLL directory configuration (`AddDllDirectory` / process DLL search config) and audit `src/browser/cef_backend.rs` so CEF and Vosk do not clobber each other.

### 5. APPDATA DLC install/manage
- Separate runtime and model manifests/downloads. Zip + sha256 + progress + cancel + download cap reuse where sensible.
- Versioned install dirs, atomic current pointer, stale cleanup. No MSIX speech package in first pass.
- Show size/license/source before model download. Default first model candidate: `vosk-model-small-en-us-0.15`.
- **Normalize CEF store under `lib\cef\`**: move CEF local store paths under `lib\cef\...`; update resolver/install/uninstall/cleanup paths and tests. Clean-slate, no pre-release migration.

### 6. OSK UX and mic-level animation
- Dictation toggle remains intentional; no auto-start. Final results commit through the existing OSK host session path.
- Use real cpal input levels (RMS/peak, throttled/smoothed) to animate dictation icon while listening. No fake animation.
- Mic unavailable/denied is reported clearly; normal OS mic access still applies.

## Affected areas

- `src/speech/` (new service), `src/app/osk.rs`, `src/ui/osk/`, `src/app/mod.rs` message wiring.
- Remove/replace `src/platform/speech.rs` and WinRT STT-specific Windows features in `Cargo.toml`.
- `src/browser/cef_backend.rs`, `src/browser/engine_install.rs`, app/browser install wiring - normalize CEF local store under `lib\cef\...` (clean-slate).
- `packaging/AppxManifest.xml` - revisit mic capability only as needed for actual capture/runtime packaging; remove WinRT-speech-only assumptions.
- `notes/agent/browser.md`, `notes/agent/shell.md`, `notes/agent/testing.md` when behavior lands.

## Risks / checks

- **Dynamic FFI ownership:** pin to the Vosk C API version shipped; keep wrapper small and tested.
- **DLL dependency loading:** libvosk's MinGW DLLs must be discoverable; validate on clean machines.
- **Model size/licensing:** explicit download consent/metadata; no silent large downloads.
- **No WinRT fallback:** missing runtime/model must degrade to clear "Not installed" / actionable error, not silent capture.
- **CI:** keep debug mock/replay path; do not require real mic/model in normal CI.
