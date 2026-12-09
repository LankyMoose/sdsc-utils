# ONNX pivot (sherpa-onnx STT + predictive text)

<!-- check-docs: allow-missing -->

**Status:** proposed · **Last verified:** 2026-12-09
**When to read:** replacing or supplementing the Vosk STT backend with sherpa-onnx, adding ONNX-based predictive text to the OSK, or changing shared ONNX Runtime DLC/loader infrastructure.
**Contracts:** [browser.md](../agent/browser.md), [navigation.md](../agent/navigation.md), [testing.md](../agent/testing.md)
**Related:** [speech-dlc.md](speech-dlc.md) (Vosk baseline this supersedes only on engine choice), [osk-stt-candidates.md](osk-stt-candidates.md) (one-shot candidate UX, engine-agnostic), [speech-mic-normalization.md](speech-mic-normalization.md) (capture path, engine-agnostic)

## Problem

OSK dictation works on Vosk, but the engine choice is narrow and there is no path to predictive text for users who don't want dictation. ONNX Runtime could serve both: sherpa-onnx for STT plus a separate ONNX language model for word/next-word prediction. This note is the spike-then-slice plan. Vosk stays until sherpa beats it on the benchmark below.

## Decisions

- **Vosk is the baseline, not dead code.** Keep it working behind a backend selector until sherpa lands and proves out. Benchmark before switching defaults.
- **One runtime, two services.** Share `onnxruntime.dll` packaging/loading where practical, but STT and predictive text are independent services with independent install state. Predict must work with no mic and no STT runtime installed.
- **Dynamic loading, same as Vosk.** No build-time link for DLC runtimes (`LoadLibrary`/`GetProcAddress` from the resolved DLC dir, additive `AddDllDirectory`, never process-global `SetDllDirectoryW` replacement). Re-audit `src/browser/cef_backend.rs` coexistence on every loader change.
- **Backends independently selectable.** `SDSC_STT_BACKEND=vosk|sherpa` in debug; Settings default in release. Predictive backend selectable separately (lexicon first, ONNX LM second).
- **Shared model management, backend-specific runtimes.** Reuse `src/speech/install.rs` primitives (download, sha256, zip, progress, cancel, rate limit, versioned dirs, current pointers). Manifests gain per-architecture file lists — sherpa models are not single-dir like Vosk (`am/final.mdl` + `conf/model.conf`).
- **Clean-slate layout, no migration.** Same rule as `speech-dlc.md`: no compat shims for pre-release `lib/vosk` or `cef-engine-*` paths.
- **No auto-commit, same as STT candidates.** Predictive suggestions follow the candidate UX contract: explicit commit only, Circle dismisses.

## Current baseline (code)

| Area | Role, and what survives the pivot |
|---|---|
| `src/speech/mod.rs` | `SpeechEvent::{Loading,Started,Hypothesis,ResultCandidates,Level,Error,Stopped}` stays stable; sherpa maps onto it. |
| `src/speech/backend.rs` | Vosk+cpal worker; `AudioNormState` (dominant-channel + AGC) and `speech-last-capture.wav` debug dump are engine-agnostic — reuse. |
| `src/speech/vosk_ffi.rs` | Dynamic FFI pattern to copy for the sherpa C API loader. |
| `src/speech/runtime.rs` / `model.rs` | `lib/vosk/runtimes/<ver>`, `lib/vosk/models/<id>` + `MODEL_CATALOG`; generalize to `lib/stt/<engine>/...`. |
| `src/speech/install.rs` | DLC install primitives; reuse for ORT + sherpa + LM payloads. |
| `src/app/osk.rs` / `src/ui/osk/` | One-shot `SttCandidates` layer; suggestion strip for predict goes in `Keyboard` mode, not this layer. |
| `src/app/speech.rs` / `src/ui/home/` | Runtime/model install/manage rows; gain a backend selector. |
| `scripts/install_qa_web.py` / `scripts/logs.py` | Per-session appdata + `--session` lookup; extend tokens for `stt.*` / `predict.*` / `ort.load`. |

## Proposed layout

```text
src/inference/
  ort_loader.rs     # shared onnxruntime.dll loader + DLL-directory config
src/speech/
  mod.rs            # stable SpeechEvent API (unchanged)
  backend_vosk.rs   # current backend.rs, renamed
  backend_sherpa.rs # new: sherpa C-API worker thread (same thread model as start_vosk)
  runtime.rs        # lib/stt/<engine>/runtimes/<ver>
  model.rs          # lib/stt/<engine>/models/<id>, per-arch manifests
src/predict/
  mod.rs            # suggest(prefix, context) -> PredictCandidates
  lexicon.rs        # v1: local frequency trie, no model
  ort_lm.rs         # v2: quantized small LM via ort_loader

%APPDATA%\sdsc-utils\lib\
  ort\runtimes\<ver>\        # onnxruntime.dll (shared)
  stt\sherpa\runtimes\<ver>\ # sherpa-onnx-c-api.dll
  stt\sherpa\models\<id>\    # encoder/decoder/joiner .onnx + tokens.txt + config
  predict\models\<id>\       # separate LM payload
```

Exact names TBD; each engine keeps its own `lib\<area>\...` folder.

## Plan

### 0. Spike (timeboxed, scratch branch)

- sherpa shared-MT (`~24MB`) vs. static (`~242MB` class): confirm shared-MT + `/MT` CRT agreement with the existing CEF `/MT` requirement.
- Candidate STT models: small streaming int8 Zipformer vs. SenseVoice/Paraformer/Whisper-tiny — size/accuracy/CPU on min-spec, offline, Apache-2.0 (or compatible) licensing.
- Endpointing/VAD behavior vs. Vosk (drives candidate-layer timing), hypothesis/n-best shape vs. current `max_alternatives=3`.
- `sherpa_onnx` crate vs. raw C-API dynamic loading; thread model (dedicated worker, no `tokio` in app code, no global `iced::time::every`).
- Linux story for the same loader pattern; MSIX optional-package deferral (same as Vosk: APPDATA first).
- Predict LM candidates: quantized small LM size/quality/licensing; confirm sherpa itself provides no text-prediction path.

### 1. Backend seam (keep Vosk green)

- Rename `backend.rs` → `backend_vosk.rs`; introduce backend trait + `SDSC_STT_BACKEND` selector; `start()` dispatches, `SpeechEvent` unchanged.
- Unit tests for sherpa JSON → `SpeechCandidate` mapping mirror `parse_result_candidates` tests. Mock env + `osk.dictation` replay keep working for both backends.

### 2. Shared ORT loader + sherpa backend (flagged)

- `ort_loader.rs` with `AddDllDirectory` handling and CEF coexistence audit.
- `backend_sherpa.rs` worker: `Loading` → `Started` → `Hypothesis`/`ResultCandidates`/`Level`/`Error`/`Stopped`, reusing `AudioNormState` and prewarm/model-cache semantics.
- Debug `SDSC_SHERPA_*` env overrides mirroring `SDSC_VOSK_*`.

### 3. DLC + Settings

- ORT runtime + sherpa runtime/model manifests, versioned dirs, current pointers, stale cleanup. Consent copy for size/license/source and unverified-hash case (same pattern as the Vosk consent flow).
- Home Settings: backend selector + per-engine runtime/model rows; readiness surfaces through the OSK dictation path as today.

### 4. Predictive text v1 (no ONNX required)

- `lexicon.rs` + suggestion strip in OSK `Keyboard` mode; D-pad moves, Cross commits via `OskSession::insert_text`, Circle dismisses; works with STT uninstalled.
- Mock env (`SDSC_PREDICT_MOCK_*`), replay steps, `predict.*` trace tokens.

### 5. Predictive LM v2 (ONNX)

- `ort_lm.rs` behind the predict-backend selector; separate model DLC under `lib/predict/models/<id>`; size/license consent; independent degradation.

### 6. Docs + contracts

- When behavior lands: move durable rules into `browser.md` (OSK/packaging), `navigation.md` (suggestion-strip mapping, only if stable contract), `testing.md` (QA matrix additions). Delete or narrow this note per the one-canonical-home rule.

## Benchmark (Vosk vs. sherpa, before switching defaults)

- Real-mic QA on the known-bad left-only quiet mic (post-gain meter must match STT input).
- Transcript quality before/after on the same `speech-last-capture.wav` inputs.
- Endpoint timing into `Reviewing`, n-best usefulness (3 vs. 5), partial stability.
- Cold start / `prewarm` cost, steady-state CPU/RAM, 50MB vs. 128MB+ model tiers.
- `stt.audio:*` channel-switch/gain sanity (stable selection, gain not pegged).

### Ground rules (added 2026-12-09, from live mic QA)

- Compare transcripts **case-insensitively**: Zipformer 06-26's BPE vocabulary is uppercase-only (LibriSpeech convention; verified in `tokens.txt`), Vosk small-en emits lowercase. Casing is model vocabulary, not an accuracy signal.
- Never naive-lowercase in the backend: it mangles acronyms/proper nouns and hides engine output. Casing/punctuation restoration belongs to a sherpa text-processing follow-up (`rule_fsts`/`rule_fars`/punctuation model + DLC consent), not the STT path.

## Risks / checks

- **Two ORT copies:** must converge on one `ort\runtimes\<ver>`; audit at packaging and at load (`ort.load` trace with resolved paths).
- **Manifest sprawl:** per-architecture file validation, not a single `am/final.mdl` check.
- **Build time:** no new CMake/native build dep on the critical path if avoidable; sccache-friendly, batch `Cargo.toml`/profile edits (fingerprint cost, same as CEF guidance).
- **Noise/clipping regressions:** gain/limiter behavior is shared — re-verify mono + stereo after the seam rename.
- **CI:** `bash scripts/ci.sh` (fmt → clippy → test → build, debug + release); `--no-default-features` UI-only build must still compile with STT uninstalled; mock/replay paths keep CI mic-free.

## Open questions

1. Side-by-side long-term or sherpa-only after benchmark? (Recommendation: side-by-side behind Settings until real-mic QA closes.)
2. Model-size ceiling for default install (40MB small vs. 128MB+ tier)?
3. Predict scope v1: word-complete only, or next-word too? (Recommendation: word-complete first.)
4. Languages beyond en-us for either service, and who curates the catalog?

## Spike findings (models, 2026-12-09)

- **sherpa-onnx is speech/audio-only — confirmed.** No text-in/text-out prediction API exists (C API index, PyPI feature table, README); `OnlineLMConfig`/`OfflineLMConfig` are ASR-decoding adjuncts (shallow fusion / n-best rescoring), not standalone predictors. Predictive text stays a separate plain-ORT service, as the plan already assumes.
- **STT default: `sherpa-onnx-streaming-zipformer-en-2023-06-26`, int8, one chunk variant.** ~73 MB installed (encoder 71.1 MB + decoder 1.31 MB + joiner 259 KB + `tokens.txt` + `bpe.model`), Apache-2.0, true streaming API with partials. Spike both chunk variants (left-64 / left-128), default left-128 pending benchmark. Fallback if the size ceiling is hard: `en-20M` int8 (~44 MB, same license, LibriSpeech-only training = narrower acoustics).
- **Rejected:** 06-21 (190 MB+, superseded by 06-26 at ⅓ size), Whisper-via-sherpa (offline-only, no partials — doesn't fit the streaming dictation path), SenseVoice (offline-only + non-standard FunASR license + 228 MB), streaming Paraformer (Chinese-centric, 226 MB, no timestamps), Parakeet (631 MB, offline-only).
- **Verification:** HuggingFace mirrors expose per-file LFS SHA-256 via the API JSON — pin those in the catalog manifest (fits the existing `install.rs` sha256 primitive). Avoid the GitHub `asr-models` tarballs: no published checksums.
- **Quality signal (unverified):** one third-party on-device benchmark reports streaming Zipformer (71 MB) at substantially lower WER than `vosk-model-small-en-us-0.15` in the same size class. Reproduce in our own benchmark (§Benchmark) — not proof.
- **Predict v1: frequency-trie/lexicon, no model** (~1–5 MB wordlist, no download, no consent, no mic/ORT dependency). v2 candidates both carry integration tax (tokenizer + autoregressive KV-cache loop, likely ORT-GenAI-style): Xenova distilgpt2 merged-quantized (~85 MB, license unresolved — verify upstream before shipping) or SmolLM2-135M q4f16 (~118 MB, Apache-2.0 but over the ~100 MB ceiling). Matches the "word-complete first" scope: neither beats a trie enough on a D-pad keyboard to justify v1 complexity.
- Pending: loader/integration-path findings (shared vs static, /MT CRT, Rust crate vs C-API dynamic loading) — second spike report.

## Spike findings (integration, 2026-12-09; upstream v2.0.3)

- **Raw C-API dynamic loading wins; the Rust crate is out.** `sherpa-onnx` 2.0.3 (Apache-2.0, publisher `csukuangfj`) defaults to static linking and its `-sys` `build.rs` downloads a prebuilt archive at build time and emits `rustc-link-lib` — incompatible with the APPDATA DLC model (versioned dirs, consent-gated download, `AddDllDirectory` coexistence, hermetic build). Clone the `vosk_ffi.rs` `LoadLibrary`/`GetProcAddress` pattern into a `sherpa_ffi.rs` instead (~12 functions: create/destroy recognizer+stream, accept-waveform, ready/decode/get-result/destroy-result, is-endpoint/reset/input-finished, version).
- **Shared-MT satisfies the /MT invariant.** `sherpa-onnx-v2.0.3-win-x64-shared-MT-Release-lib.tar.bz2` (8.2 MB) holds `sherpa-onnx-c-api.dll` + `onnxruntime.dll` + `onnxruntime_providers_shared.dll` (`cxx-api.dll` unneeded), no MinGW runtime DLLs, and per upstream docs shared+MT depends only on `onnxruntime.dll` + `KERNEL32.dll` — no MSVC redist. Preload the two ORT DLLs by full path first, then the C-API DLL (same preload-by-path trick as Vosk's MinGW deps). Linux x64 shared-lib is 9.6 MB (`libonnxruntime.so`, `libsherpa-onnx-c-api.so`, `libsherpa-onnx-cxx-api.so`).
- **⚠️ No n-best — the biggest UX gap (decision gate).** Both online and offline recognizer results carry a single `text`; header grep finds no n-best/lattice API. `max_active_paths` widens the beam but output stays 1-best. The `osk-stt-candidates` ranked-candidate UX cannot be fed by sherpa directly: options are (a) single-candidate display under sherpa, or (b) keep Vosk for ranked alternatives. Do NOT start Settings UI work until this is decided.
- **Audio contract differs from Vosk:** sherpa takes float32 `[-1,1]` (Vosk: int16); bundled models expect 16 kHz mono 80-dim fbank — the worker must convert and resample against the `AudioNormState` rate. `AudioNormState` itself is engine-agnostic and reusable.
- **Endpointing is built in** (`enable_endpoint=1` + trailing-silence rules, host polls `IsEndpoint` then `Reset`) — no VAD model required. Standalone Silero/Ten VAD is a separate host-driven API, not wired into the online path.
- **Licenses clean:** sherpa-onnx Apache-2.0, ONNX Runtime MIT.
- **Open verification items for the prototype:** `dumpbin /exports` undecorated C names for `GetProcAddress`; `onnxruntime_providers_shared.dll` load order; `num_threads`/`provider="cpu"` + greedy vs `modified_beam_search` tuning on min-spec CPU; 16 kHz resample point; Linux `dlopen` path (Vosk's Linux loader is also unimplemented — same new work).
- **Decision (2026-12-09): single-candidate sherpa.** Sherpa finalized output maps to a one-item `ResultCandidates` list through the same explicit-commit layer; Vosk stays the default for ranked alternatives until the benchmark decides. No n-best emulation via re-decode.
