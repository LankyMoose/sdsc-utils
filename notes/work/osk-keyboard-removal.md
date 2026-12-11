# Work order: retire the OSK keyboard, keep STT dictation

**Status:** landed · **Last verified:** 2026-12-11
**When to read:** removing the controller keyboard grid from system data
input, changing what the overlay shows, or touching dictation entry points.
**Contracts:** [browser.md](../agent/browser.md) (system data input),
[shell.md](../agent/shell.md) (Home tiles, focus), [navigation.md](../agent/navigation.md)
(pad transport, cue ownership), [testing.md](../agent/testing.md) (QA matrix).
**Related:** [universal-input-shell-window.md](universal-input-shell-window.md)
(superseded by this pivot; implementation archived on the keyboard branch),
[osk-stt-candidates.md](osk-stt-candidates.md) (one-shot STT, no auto-commit),
[onnx-pivot.md](onnx-pivot.md) (sherpa-only STT).

## Why

The controller keyboard keeps growing scope (grid nav rework, per-key
injection, per-app delivery modes, stash/reconcile semantics) — a 6mo+
feature standing in front of a browser release. Dictation already stands
on its own: backend, DLC, install/update UI, overlay card, and commit
flow all work without the grid. So: archive the keyboard whole on a
branch, strip `browser/main` to dictation-only input, ship the browser.

## Branch strategy

1. Push `feature/onscreen-keyboard` at `04664fc` **before** stripping —
   grid, immediate mode, stash, R3, per-app resolution, `OskDelivery`,
   all preserved verbatim for a later return.
2. Strip on `browser/main` per this note. Net effect: dictation-only
   data input, legacy overlay behavior, no `SendInput` anywhere.

## Stays (STT inventory — untouched)

- `src/speech/` entirely: sherpa backend, worker lifecycle, install and
  DLC manifests, loopback fixtures, `qa_speech_activate.py`,
  `qa_speech_install.py`, `qa_speech_seed_fixtures.py`.
- `src/dlc/` (shared with engine installs) and the dictation DLC manifests.
- Overlay window + `DataInputState` shell + suspend/resume stash +
  `UniversalDataInputSession` (dictation commit only).
- `osk.open/close/enter`, `osk.dictation.*`, `osk.stt.*` trace names the
  speech scripts assert.
- Pre-shell foreground capture + restore + auto-paste on commit.
- Home Dictation tile, its install/update/info flows.
- `src/predict/` module itself — Launcher's game-title overlay
  (`game_words`) needs it. Only the strip's consumption is cut, which
  also keeps it warm for the planned URL-bar history autocomplete
  (`set_overlay` + `suggest()` need no new machinery).

## Goes (file-by-file)

- `ui/data_input/qwerty.rs` (whole file); `KeyboardState`; strip,
  suggestion, `stashed`, `take/set_typed`, `strip_len` helpers; footer and
  mode chip; key badges.
- `ModeSelectState`, `DataInputMethod`, `DataInputMode::{ModeSelect,
  Keyboard}` — collapse to direct-dictation state (no preset param on
  `request_data_input`, no chooser UI, no `back_to_select`).
- `app/data_input.rs`: keyboard taps, caret L/R, suggestion commit, R3
  flip, `universal_live`, `send_immediate_*`, `show_overlay_activating`
  branches (back to unconditional no-activate), in-shell spike entirely
  (`open_universal_in_shell`, shell show/suspend/resume branches,
  focus-suppression branches, shell raw-key close, pad-routing carve-out),
  schedule-paste skip, `take/set_buffered_text` + `delivery()` trait
  methods, `universal_buffered_overlay`, `reassert_shell_focus_for_buffered`.
- `domain/osk.rs`; `persist/prefs.rs` delivery fields + helpers;
  `focus::send_text/send_virtual_key/exe_basename_for_hwnd`; win32
  `SendInput` FFI + `clear_noactivate_exstyle`/`SW_SHOW`; host
  `set_activating`/`show_activating`; layout `show_overlay_activating`.
- Home Keyboard tile + universal-keyboard open path (APPS index reshuffle
  + test updates); `SETTINGS_TEXT_INPUT` / `SETTINGS_INPUT_OVERRIDES`
  rows, `InputDelivery` choice, `osk_default` state (full revert).
- Replay `"key"`/mouse auto-close branches (keep the injection itself —
  explicit synthetic test-driver actions); delete `on_data_input_key` +
  `keyboard_close_reason` (+ BrowserUrl override).
- QA: delete `qa_osk_visual`, `qa_browser_osk`, `qa_universal_osk`,
  `qa_launcher_osk`; audit `qa_browser_flows`/`qa_browser_input` for
  chooser-dependent legs.
- Session contract shrinks to `{label, context, commit_candidate,
  on_close}`: `BrowserPageDataInputSession` becomes a dictation host
  (commit inserts into the CEF field); a `universal: bool` on state
  replaces `entry_preset` for suspend-vs-close and Circle→Home routing.

## Decisions (locked)

- **Dictation commit is legacy copy + auto-paste only.** No `SendInput`
  on main; the branch keeps the send variant if games ever need it.
- **Overlay stays legacy no-activate for dictation.** The
  buffered-activates change was keyboard-motivated; not carried over.
- **Field entry: direct-dictation for the Browser page only.** URL
  Triangle opens the well for physical-keyboard editing (no dictation
  session there; second Triangle commits); Launcher manual-add fields are
  physical-keyboard-only via the modal `ManualAddTitle`/`ManualAddArgs`
  hardware-key path until a future input method.
- **Dismiss policy: dictation keeps every legacy path byte-for-byte**
  (mouse/keyboard/IME closes stay). The prior dismiss-removal plan died
  with the keyboard; nothing asserts otherwise after the QA deletions.
- **No per-app anything on main.** R3, stash, resolver, overrides all
  live on the branch only.

## Verification

`fmt → clippy → test → build` (expect heavy but mechanical test fallout:
qwerty/strip/stash/view/settings/tile-index), then the reduced QA matrix:
`qa_speech_activate` (real fixtures), `qa_speech_install`,
`qa_browser_visual`/`qa_browser_grid`, `qa_home_visual` (tile removal
changes the card — inspect the PNG), `check_docs.py`. No in-shell flag
runs; that path is deleted.
