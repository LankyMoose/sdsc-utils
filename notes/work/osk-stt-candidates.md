# OSK speech-to-text: candidate selection layer (replace auto-commit)

<!-- check-docs: allow-missing -->

**Status:** implemented (needs real-mic QA) · **Last verified:** 2026-12-05  
**When to read:** redesigning OSK dictation to stop auto-committing final results, adding a candidate/alternatives picker UI, or changing Vosk recognizer output handling.  
**Contracts:** [shell.md](../agent/shell.md), [navigation.md](../agent/navigation.md), [rendering.md](../agent/rendering.md), [testing.md](../agent/testing.md)  
**Related:** [speech-dlc.md](speech-dlc.md) (runtime/model DLC, Vosk backend, current dictation UX baseline)

## Problem

Current OSK dictation (`Mic` key) auto-commits the best final transcription to the active host via the OSK session (`apply_osk_text`). This produces poor results when recognition is uncertain and gives users no chance to reject or pick a better alternative. Users want dictation to be deliberate: start dictation, see candidate transcripts ranked by confidence, then choose whether to insert one (or discard).

## Goals

- **One-shot flow**: clicking **Mic** in the OSK enters a dedicated **STT candidate layer** that **replaces the keyboard grid**. The user dictates once, STT processes/provides candidates, the user selects a candidate or cancels, then dictation turns off and the OSK returns to the regular keyboard layer.
- Show a **ranked list of candidate transcripts** (best first). “Confidence” ordering follows Vosk’s reported scores/alternatives ordering as available; the UI must not imply calibrated probability.
- **No automatic commit** of the top result. The user must explicitly choose a candidate to insert, or explicitly **cancel/discard**.
- STT output must be able to **end without committing text** (discard) — inserting text is an explicit action.
- Work with the existing OSK session model (`OskSession`: `insert_text` / `backspace` / `enter` / `on_close`) and **do not** require changing session semantics beyond the new “commit this chosen string” path initiated by the STT layer.
- Preserve accessibility via controller navigation (D-pad, Cross confirm, Circle/Esc-style cancel) consistent with [navigation.md](../agent/navigation.md) and current OSK input routing.

## Non-goals (this work order)

- Replacing Vosk with another engine.
- Cloud/online dictation; remains local DLC model as in [speech-dlc.md](speech-dlc.md).
- Full NLU/correction editor beyond candidate list selection (separate follow-up if needed).
- Changes to Home Settings speech install UX except where required for debug/testing hooks.

## Current baseline (code)

| Area | Role |
|------|------|
| `src/ui/osk/mod.rs` | `OskState` (dictation status, hypothesis, level), `view()` renders QWERTY grid + status + hints. Mic key is `OskKey::Mic` in the bottom row. |
| `src/app/osk.rs` | `toggle_osk_dictation` / `start_osk_dictation` / `stop_osk_dictation`; `on_osk_speech` maps `SpeechEvent::{Started,Hypothesis,Result,Level,Error,Stopped}` to UI state. **`Result` currently auto-commits** via `apply_osk_text(&text)`. |
| `src/speech/mod.rs` | `SpeechEvent { Started, Hypothesis(String), Result(String), Level(f32), Error(String), Stopped }`, `SpeechHandle`, `start()`. |
| `src/speech/backend.rs` | Vosk+cpal backend: sets words/partial words, reads final JSON via `json_text` (extracts top `text` only). Also parses partial via `json_partial` (`partial` field). |
| `src/speech/vosk_ffi.rs` | Dynamic FFI includes `vosk_recognizer_set_max_alternatives` in practice? **Check:** not currently wrapped. Need to add. |
| `src/app/browser/replay.rs` | Debug replay supports `osk.dictation` events (`text`, `hypothesis`, `error`, `started`, `stopped`) for injecting speech events. |

**Key behavioral constraint today:** “final results commit only” means `Result` is inserted immediately. The new design replaces that with candidate presentation.

## Proposed UX (controller-first)

1. **Enter STT layer (one-shot start)**
   - User presses **Mic** on the regular OSK keyboard. That initializes voice input and switches the OSK to the **STT candidate layer** (keyboard grid replaced).
   - If dictation is unavailable, show the error in the STT layer with a clear way back to the keyboard layer.
   - Preserve `host_label` and OSK window chrome; hints adapt to STT actions.

2. **Listening state**
   - Show live feedback: Listening/Processing status, mic level meter, and live hypothesis (transient “hearing…” preview, not committed).
   - **Circle** (or explicit Cancel action) cancels the one-shot dictation: stop recognition, discard, return to regular keyboard layer.
   - **Stop/listen boundary**: dictation runs until Vosk finalizes an utterance (endpoint) or the user cancels. If we support explicit user stop, it should finalize/review the current capture rather than silently dropping it (implementation detail; default to endpoint-finalized review).

3. **Candidate review**
   - When STT produces finalized alternatives (see Data model), stop active capture and present candidates ordered by **confidence descending** (best first).
   - Each row: transcript text; optional subtle rank/confidence indicator. Avoid false precision (Vosk n-best scores are not normalized probabilities).
   - Focus starts on top candidate.
   - **D-pad Up/Down**: move selection. **Cross**: commit selected candidate via `OskSession::insert_text(...)`, then **turn dictation off and return to regular keyboard layer**. **Circle**: discard, turn dictation off, return to regular keyboard layer. No text is inserted on cancel.

4. **Empty / failure cases**
   - No speech detected / empty final: show “No speech recognized” with **Retry** (start a new one-shot dictation in the same STT layer) and **Back to keyboard**.
   - Speech service error: show error with **Retry** (if sensible) and **Back to keyboard**.
   - Any exit from the STT layer (commit, cancel, back) leaves dictation **off** and returns to the normal QWERTY keyboard.

5. **Layer lifecycle**
   - One-shot means: one Mic press = one dictation session = one review/exit. After commit or cancel, user is back on the regular OSK keyboard; pressing Mic again starts a fresh one-shot session.
   - Closing OSK window (`close_osk`, window closed, host change) stops dictation and clears candidate state.

## Data model (proposed)

Extend speech events/results to carry alternatives.

### `SpeechEvent` changes (`src/speech/mod.rs`)

Introduce a structured candidate:

```rust
pub struct SpeechCandidate {
    pub text: String,
    /// Optional score from engine; ordering is best-first when present.
    /// May be unnormalized (Vosk n-best). `None` if unavailable.
    pub confidence: Option<f64>,
}
```

Option A (minimal change, backward compatible in spirit): add a new variant
```rust
ResultCandidates { candidates: Vec<SpeechCandidate>, is_final: bool }
```
and deprecate/phase out auto-committing `Result(String)` for the new flow, OR emit both during migration (not recommended). Prefer **single path**: when alternatives are enabled, emit `ResultCandidates { candidates, is_final: true }` for finalized multi-candidate results; still allow `Hypothesis(String)` for partials.

Option B: keep `Result(String)` as “committed text” only when user confirms — but that reverses semantics. Avoid.

**Recommendation:** `SpeechEvent::ResultCandidates { candidates: Vec<SpeechCandidate> }` for finalized output that must be reviewed. `Hypothesis(String)` remains for live preview. `Started/Level/Error/Stopped` unchanged.

Also consider `SpeechEvent::NoSpeech` or represent via empty candidates + state — but explicit is clearer.

### Vosk backend (`src/speech/backend.rs`, `vosk_ffi.rs`)

- Add `vosk_recognizer_set_max_alternatives(recognizer, max: c_int)`. Wrap in `VoskApi`.
- Call with a small `N` (e.g. `3..=5`) when entering recognition for the candidate layer. **Recommendation:** `max_alternatives = 3` for one-shot dictation sessions so we get n-best alternatives when available.
- Parse Vosk JSON:
  - If result contains `alternatives` array: map each to `SpeechCandidate { text, confidence: Some(conf) }` (as provided). Sort defensively by `confidence` descending when values are present and comparable; if missing, preserve engine order.
  - If result contains only `text` (MBR/default path, or N-best disabled): emit a single-candidate list `[{text, confidence: None}]`.
  - Partial: continue emitting `Hypothesis` from `partial` field as today (not a candidate list).
- Handle empty `text` / whitespace: treat as no candidates / no speech signal.

**Confidence caveat (must document in UI copy/logs):** Vosk n-best scores are not guaranteed normalized probabilities; ordering is best-effort ranking.

### OSK UI state (`src/ui/osk/mod.rs`)

Add state for the STT layer, e.g.:

```rust
pub enum OskViewMode {
    Keyboard,
    SttCandidates,
}

pub struct SttCandidateUi {
    pub candidates: Vec<SpeechCandidate>,
    pub selected: usize,
    pub phase: SttPhase, // Listening | Reviewing | Error | NoSpeech
}
```

Integrate into `OskState`: `view_mode`, `stt: Option<SttCandidateUi>` (or embedded fields). Reset on close/stop; clear on every one-shot exit back to keyboard.

### View rendering (`src/ui/osk/mod.rs`)

- When `view_mode == SttCandidates`, render a candidate list panel instead of `qwerty_body(...)`:
  - Header: “Dictation” + host label + status.
  - List: rows with selection highlight (reuse `theme` focus styles). Show rank; truncate/wrap long text (`Wrapping::Word`, test overflow).
  - Footer hints: e.g. “D-pad Select · Cross Insert · Circle Cancel/Back”.
  - Show mic level and live hypothesis while `phase == Listening`. When `Reviewing`, show “Choose a result”.
- Keep overlay size/position behavior consistent with current OSK windowing (no focus steal).

### App flow (`src/app/osk.rs`)

- On Mic press in keyboard mode: start a **one-shot** dictation session, set `view_mode = SttCandidates`, `phase = Listening`, clear candidates/hypothesis.
- On `SpeechEvent::Hypothesis`: update live hypothesis display.
- On finalized `SpeechEvent::ResultCandidates { candidates }` (or equivalent): stop capture/worker (dictation session ends). If empty, phase `NoSpeech`; else store sorted candidates, phase `Reviewing`, focus top candidate.
- On `SpeechEvent::Error`: stop capture if needed, phase `Error`, show retry/back.
- On `SpeechEvent::Stopped`: if in Listening with no candidates/error, transition to `NoSpeech` or a safe back state (no dead end).
- **Commit**: take `candidates[index].text`, `apply_osk_text(&text)`, then turn dictation off, clear STT state, return to `Keyboard` mode (OSK remains open for continued editing).
- **Cancel/back**: stop dictation if running, clear STT state, turn dictation off, return to `Keyboard` mode (no insert).
- **Retry**: from NoSpeech/Error, start a fresh one-shot dictation session in the STT layer.

### Input mapping (controller)

Define concrete mapping (finalize in implementation):
- `Cross`: in `Reviewing` with a candidate focused → commit selected; in `NoSpeech`/`Error` with Retry focused → restart one-shot; otherwise no-op.
- `Circle`: cancel/back → stop dictation, discard, return to keyboard.
- `D-pad Up/Down`: move focus between candidates (Reviewing) or between Retry/Back actions (NoSpeech/Error).
- Mic key in keyboard mode is the only entry point for a new one-shot session. While in STT layer, do not expose the QWERTY grid.

Document final mapping in implementation notes; update `navigation.md` only if it becomes a stable contract.

## Debugging / testing

- **Mock speech:** extend `SDSC_MOCK_STT_*` to emit multiple candidates (e.g. `SDSC_MOCK_STT_CANDIDATES` as JSON or delimited form) and keep existing `SDSC_MOCK_STT_TEXT` as single-candidate shorthand.
- **Replay:** extend `osk.dictation` replay steps to accept `candidates: [{"text":"a","confidence":0.9}, ...]`; keep existing `text`/`hypothesis`/`error`/`started`/`stopped` support.
- **Unit tests:** Vosk JSON parsing (alternatives array, MBR single text, empty). UI state transitions (Keyboard → Listening → Reviewing → commit/cancel → Keyboard). No network/mic in CI.
- **Manual QA:** verify one-shot flow end-to-end: Mic → dictation layer → candidates → commit inserts correct text and returns to keyboard; cancel/back returns to keyboard with no insert; retry starts fresh dictation; OSK remains open after commit.
- **Tracing:** add `osk.stt.enter_layer`, `osk.stt.candidates(count)`, `osk.stt.commit(index)`, `osk.stt.cancel`, `osk.stt.retry`.

## Migration / rollout notes

- **Behavior-breaking** for dictation: no silent auto-commit. Call out in release notes.
- Keep debug mock/replay working throughout; update tests that assume `Result` auto-commits.
- If Vosk n-best confidence quality is poor on small models, still ship the user-choice flow; show rank labels when scores are missing/unreliable.

## Decisions (from discussion)

1. **One-shot flow:** Mic press starts one dictation session; after candidate commit or cancel, dictation turns off and OSK returns to the regular keyboard layer. Pressing Mic again starts a fresh one-shot session.
2. **After commit:** return to keyboard layer with OSK still open (for continued editing), no auto-close.
3. **No multi-turn accumulation:** each one-shot run is independent; candidates are cleared on exit.

## Open questions

1. **Finalization boundary:** rely on Vosk endpoint finalization by default; do we also want an explicit “Stop and review” control? (Recommendation: endpoint finalization first; add explicit stop only if needed.)
2. **Max alternatives count:** 3 vs 5. Start with 3.
3. **Confidence display:** hide numeric scores and show rank/order only (recommended, given Vosk score semantics).
4. **Hypothesis promotion:** do not promote live partial hypothesis to a selectable candidate unless finalized.

## Suggested implementation slices

1. **Data + backend plumbing:** extend `SpeechEvent`/candidate types, add `SetMaxAlternatives` to Vosk FFI, parse alternatives/MBR single-text/empty results. Unit tests for JSON parsing.
2. **OSK state + view layer:** add `SttCandidates` view mode, candidate list rendering, selection/commit/cancel/retry messages. Mock-driven first if useful.
3. **App integration:** wire speech events into one-shot flow, remove auto-commit on final result, commit selected candidate via `apply_osk_text`, always return to keyboard on exit.
4. **Mock/replay + QA:** extend env/replay, add traces, update/add tests for one-shot transitions.
5. **Polish:** hints, empty/error UX, focus restoration, wrapping/overflow, confidence-label decision.

## Implementation notes (2026-12-05)

- `SpeechEvent::ResultCandidates` + `SpeechCandidate` added; backend sets `vosk_recognizer_set_max_alternatives(3)` and parses Vosk `alternatives[]` / MBR `text` JSON into ranked candidates.
- OSK now has a one-shot STT layer (`OskViewMode::SttCandidates`): Mic enters listening, final candidates replace the keyboard grid, D-pad selects, Cross commits selected candidate, Circle cancels/back. No auto-commit.
- `SDSC_MOCK_STT_CANDIDATES` (JSON or `|`-delimited) and replay `osk.dictation.candidates` supported; legacy `text` maps to a single candidate requiring explicit commit.
- Real-mic QA still needed (confidence usefulness, endpoint timing, small-model alternatives quality).
