# ONNX pivot (sherpa-onnx STT + predictive text)

<!-- check-docs: allow-missing -->

**Status:** in progress · **Last verified:** 2026-12-09
**When to read:** changing the sherpa STT backend, adding ONNX-based predictive text to the OSK, or changing shared ONNX Runtime DLC/loader infrastructure.
**Contracts:** [browser.md](../agent/browser.md), [navigation.md](../agent/navigation.md), [testing.md](../agent/testing.md)
**Related:** [speech-dlc.md](speech-dlc.md) (superseded Vosk work order; DLC/engine-choice history only), [osk-stt-candidates.md](osk-stt-candidates.md) (one-shot candidate UX, engine-agnostic), [speech-mic-normalization.md](speech-mic-normalization.md) (capture path, engine-agnostic)

## Problem

OSK dictation needs an offline engine with a path to predictive text for users who don't want dictation. ONNX Runtime serves both: sherpa-onnx for STT plus a separate ONNX language model for word/next-word prediction. The Vosk backend was removed 2026-12-09 (no benchmark gate — product decision); sherpa-onnx is now the only STT engine.

## Decisions

- **Single backend: sherpa-onnx.** Vosk removed (engine, FFI, resolvers, install UI). No backend selector, no `SDSC_STT_BACKEND`.
- **One runtime, two services.** Share `onnxruntime.dll` packaging/loading where practical, but STT and predictive text are independent services with independent install state. Predict must work with no mic and no STT runtime installed.
- **Dynamic loading.** No build-time link for DLC runtimes (`LoadLibrary`/`GetProcAddress` from the resolved DLC dir, additive `AddDllDirectory`, never process-global `SetDllDirectoryW` replacement). Re-audit `src/browser/cef_backend.rs` coexistence on every loader change.
- **Shared model management, backend-specific runtimes.** Reuse `src/speech/install.rs` primitives (download, sha256, zip, progress, cancel, rate limit, versioned dirs, current pointers). Manifests gain per-architecture file lists — sherpa models are file sets (encoder/decoder/joiner + `tokens.txt`), not single dirs.
- **Clean-slate layout, no migration.** No compat shims for pre-release `lib/vosk` or `cef-engine-*` paths.
- **No auto-commit, same as STT candidates.** Predictive suggestions follow the candidate UX contract: explicit commit only, Circle dismisses.
- **Single-candidate sherpa (decided 2026-12-09).** Sherpa exposes 1-best only; finalized output maps to a one-item `ResultCandidates` list. No n-best emulation via re-decode.
- **OSK context carries hotwords (landed 2026-12-09).** `request_osk_open` takes the session's `OskContext { kind, hotwords }` (URL bar: spoken history domains). Hotwords flow into `speech::start` → per-session `speech-hotwords.txt` (uppercased) → beam search; empty list keeps greedy. Field kind (`text`/`url`) is recorded + traced for future per-kind behavior.</atem: ...
[truncated 560 chars]

## Current baseline (code)

| Area | Role |
|---|---|
| `src/speech/mod.rs` | Stable `SpeechEvent` API (`Loading/Started/Hypothesis/Result/ResultCandidates/Level/Error/Stopped`); mock + replay paths. |
| `src/speech/audio.rs` | Engine-agnostic capture: `AudioNormState` (dominant-channel + AGC), meter, `speech-last-capture.wav` dump. |
| `src/speech/sherpa_ffi.rs` | Dynamic sherpa-onnx C API loader (verified against v2.0.3 exports). |
| `src/speech/backend_sherpa.rs` | Streaming worker: cpal → resample 16 kHz float32 → decode/endpoint loop → hypothesis + single-candidate results. |
| `src/speech/sherpa_paths.rs` | Env-based runtime/model resolution + validation (APPDATA DLC wiring pending). |
| `src/speech/install.rs` | Generic DLC primitives only (types + contract shapes); engine wiring re-added by the DLC slice. |
| `src/app/osk.rs` / `src/ui/osk/` | One-shot `SttCandidates` layer; suggestion strip in `Keyboard` mode. |
| `src/predict/` | `Predictor::suggest` over the embedded ESDB-derived lexicon (`words.txt`). |
| `scripts/install_qa_web.py` / `scripts/logs.py` | Per-session appdata + `--session` lookup; `stt.*` / `predict.*` / `ort.load` tokens. |

## Proposed layout

```text
src/speech/
  mod.rs            # stable SpeechEvent API (unchanged)
  audio.rs          # shared capture: norm/AGC/meter/capture-wav
  sherpa_ffi.rs     # dynamic sherpa-onnx C API loader
  backend_sherpa.rs # streaming worker (same thread model as the old Vosk worker)
  sherpa_paths.rs   # env resolution + validation (APPDATA DLC wiring pending)
  install.rs        # generic DLC primitives (types + contract shapes)
src/predict/
  mod.rs            # Predictor::suggest facade
  lexicon.rs        # v1: ESDB-derived wordlist, no model
  words.txt         # embedded lexicon (attribution header inside)
  # ort_lm.rs       # v2: quantized small LM via shared ORT loader (pending)

%APPDATA%\sdsc-utils\lib\
  ort\runtimes\<ver>\        # onnxruntime.dll (shared)
  stt\sherpa\runtimes\<ver>\ # sherpa-onnx-c-api.dll
  stt\sherpa\models\<id>\    # encoder/decoder/joiner .onnx + tokens.txt + config
  predict\models\<id>\       # separate LM payload (pending)
```

Exact names TBD; each engine keeps its own `lib\<area>\...` folder.

## Plan

### 0. Spike (landed)

- ~~sherpa shared-MT vs. static~~ → shared-MT confirmed (8.2 MB, no MSVC redist); `/MT` satisfied.
- ~~Candidate STT models~~ → Zipformer en-06-26 int8 left-128 (~73 MB, Apache-2.0); rejects documented in findings.
- ~~Endpointing/VAD, hypothesis/n-best~~ → endpoint built in; no n-best → single-candidate decision.
- ~~`sherpa_onnx` crate vs. raw C-API~~ → raw C-API dynamic loading; dedicated worker thread.
- ~~Predict LM candidates~~ → v1 lexicon, no model; sherpa has no text-prediction path.

### 1. Backend seam (landed)

- `audio.rs` extracted (shared capture); sherpa-only `start()`; `SpeechEvent` unchanged. Mock env + `osk.dictation` replay keep working.

### 2. Shared ORT loader + sherpa backend (worker + hotwords + prewarm landed; loader pending)

- `backend_sherpa.rs` worker: `Loading` → `Started` → `Hypothesis`/`ResultCandidates`/`Level`/`Error`/`Stopped`, reusing `AudioNormState`.
- `SDSC_SHERPA_*` env overrides for local QA.
- Contextual hotwords: OSK sessions supply phrases; non-empty list switches the session to `modified_beam_search` with a `hotwords_score` spike default of 1.5, else greedy. Tuning (score, per-line boosts, beam CPU cost, false-boost QA) is deferred to a dedicated hotwords spike.
- Recognizer pool + prewarm: single-slot cache keyed by (model dir, normalized hotwords); sessions take on start and return on stop. `prewarm_current_model()` runs on OSK open and after installs.
- Pending: shared `ort\runtimes\<ver>\onnxruntime.dll` convergence + `AddDllDirectory` handling and CEF coexistence audit.

### 3. DLC + Settings (landed 2026-12-10)

- Home Settings speech rows re-added: engine + model rows with status/install/cancel/progress, consent-before-download. No model picker (single default model).
- `install_sherpa_runtime` (shared-MT tarball, pinned SHA-256) + `install_sherpa_model` (per-file download with HF SHAs) under `lib/sherpa/...`, versioned dirs, `current-*` pointers, stale cleanup on replace.
- Sherpa resolution order: `SDSC_SHERPA_*` env override, then APPDATA DLC store.
- Pending: shared `ort\runtimes\<ver>\` convergence (runtime currently ships ORT inside the sherpa payload); `AddDllDirectory` handling and CEF coexistence audit.

### 4. Predictive text v1 (no ONNX required)

- `lexicon.rs` + suggestion strip in OSK `Keyboard` mode (landed): D-pad moves, Cross commits the remainder via `OskSession::insert_text`, Circle dismisses; works with STT uninstalled. ESDB-derived `words.txt` (74k, attribution header).
- Game-word overlay (landed): `Predictor::set_overlay` fed from the games catalog on every OSK open, recency-ordered (`game_words` normalizes titles, drops numeral fragments). Overlay ranks before the static list, deduped, capped at 512 words. Purely local titles.
- `predict.*` trace tokens (landed: `osk.predict.suggest`, `osk.predict.commit`).
- Mock env / replay extension for predict: pending (predictor is deterministic; no mock needed yet).

### 5. Predictive LM v2 (ONNX)

- `ort_lm.rs` behind the predict-backend selector; separate model DLC under `lib/predict/models/<id>`; size/license consent; independent degradation.

### 6. Docs + contracts

- When behavior lands: move durable rules into `browser.md` (OSK/packaging), `navigation.md` (suggestion-strip mapping, only if stable contract), `testing.md` (QA matrix additions). Delete or narrow this note per the one-canonical-home rule.

## Benchmark (sherpa tuning; Vosk removed 2026-12-09, no gate)

- Real-mic QA on the known-bad left-only quiet mic (post-gain meter must match STT input).
- Transcript quality before/after on the same `speech-last-capture.wav` inputs.
- Endpoint timing into `Reviewing`, n-best usefulness (3 vs. 5), partial stability.
- Cold start / `prewarm` cost, steady-state CPU/RAM, 50MB vs. 128MB+ model tiers.
- `stt.audio:*` channel-switch/gain sanity (stable selection, gain not pegged).

### Ground rules (added 2026-12-09, from live mic QA)

- Compare transcripts **case-insensitively**: Zipformer 06-26's BPE vocabulary is uppercase-only (LibriSpeech convention; verified in `tokens.txt`). Casing is model vocabulary, not an accuracy signal.
- Never naive-lowercase in the backend: it mangles acronyms/proper nouns and hides engine output. Casing/punctuation restoration belongs to a sherpa text-processing follow-up (`rule_fsts`/`rule_fars`/punctuation model + DLC consent), not the STT path.

## Risks / checks

- **Two ORT copies:** must converge on one `ort\runtimes\<ver>`; audit at packaging and at load (`ort.load` trace with resolved paths).
- **Manifest sprawl:** per-architecture file validation, not a single `am/final.mdl` check.
- **Build time:** no new CMake/native build dep on the critical path if avoidable; sccache-friendly, batch `Cargo.toml`/profile edits (fingerprint cost, same as CEF guidance).
- **Noise/clipping regressions:** gain/limiter behavior is shared — re-verify mono + stereo after the seam rename.
- **CI:** `bash scripts/ci.sh` (fmt → clippy → test → build, debug + release); `--no-default-features` UI-only build must still compile with STT uninstalled; mock/replay paths keep CI mic-free.

## Open questions

1. ~~Side-by-side long-term or sherpa-only?~~ Decided 2026-12-09: sherpa-only, Vosk removed (no benchmark gate).
2. Model-size ceiling for default install (73 MB Zipformer vs. 44 MB en-20M fallback)?
3. Predict scope v1: word-complete only (landed), or next-word too?
4. Languages beyond en-us for either service, and who curates the catalog?
5. Hotwords tuning is deferred to a dedicated spike (score default, per-line boost syntax, beam CPU cost, false-boost QA set). Mechanism landed; do not tune inline.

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

## Dropped Vosk (2026-12-09)

Product decision, no benchmark gate: Vosk removed outright, sherpa-onnx is the only STT engine. Deleted `backend_vosk.rs`, `vosk_ffi.rs`, Vosk resolvers (`runtime.rs`, `model.rs` with `MODEL_CATALOG`), `app/speech.rs`, and the Home Settings speech install/manage UI. `src/speech/audio.rs` keeps the shared capture path (norm/AGC/meter/capture-wav); `install.rs` is reduced to manifest/progress/error/option types pending sherpa DLC wiring. Sherpa resolves via `SDSC_SHERPA_*` env only until step 3 re-adds Settings install rows; OSK dictation degrades to actionable "not configured" errors. No `SDSC_STT_BACKEND` selector, no prewarm/model cache yet (sherpa reloads the model per session — cold-start cost to measure).
