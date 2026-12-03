# App Launcher/Browser module split

**Status:** open · **Last verified:** 2026-12-03
**When to read:** changing Browser or Launcher app-layer code in `src/app/launcher.rs` / `src/app/browser.rs`, or refactoring `impl App` module boundaries.
**Contracts:** [browser.md](../agent/browser.md), [shell.md](../agent/shell.md), [testing.md](../agent/testing.md)

## Problem

Browser app logic is split across `src/app/launcher.rs` and `src/app/browser.rs`
with no clear responsibility boundary. The file names and module comment make the
problem worse: `launcher.rs` is documented as "Launcher core reducer...", but it
contains substantial Browser/engine/session logic.

This is a maintainability and ownership problem, not just a naming nit. Browser
fixes currently require searching both files, and Launcher changes risk touching
Browser behavior (and vice versa).

## Evidence

- `src/app/launcher.rs:1-3` still describes itself as a Launcher reducer, but
  it implements many Browser methods.
- Both files contain large `impl App` blocks: `src/app/launcher.rs` (~5087 lines)
  and `src/app/browser.rs` (~4982 lines).
- Browser/engine/session methods currently in `launcher.rs` include viewport
  sync, browser session open/surface close, tab open/activate/close, engine
  resume/theme sync, navigation/history/reload, raw key routing, cursor click,
  D-pad jump, debug shots, scroll, frame slot handling, and `on_engine_event`.
- Browser methods currently in `browser.rs` include replay/trace/history-travel
  helpers, grid behavior, `on_browser_message`, text insert/backspace/enter,
  pointer injection, browser window open/close, browser/grid pad handling, and
  URL edit/commit/cancel.
- `BrowserAppState` is defined in `src/app/browser.rs`, while `App` owns
  `browser: browser::BrowserAppState` in `src/app/mod.rs`. The state ownership is
  browser-oriented, but behavior is split across files.
- `on_browser_raw_key` in `src/app/launcher.rs` is Browser-named and
  Launcher-located but actually dispatches raw keys for Home/Browser/Launcher
  windows (`src/app/mod.rs` calls it for shell raw key routing). It is a
  shell-level dispatcher, not Browser- or Launcher-only behavior.

## Goal

Make app-layer module boundaries match ownership:

- `src/app/browser.rs` owns Browser app behavior (or is split into focused
  browser submodules if needed).
- `src/app/launcher.rs` owns Launcher app behavior.
- Shared shell/app coordination stays in `mod.rs`/`shell.rs` only where it is
  genuinely cross-screen.

This should be behavior-preserving.

## Suggested migration

1. **Inventory and classify methods.** Build a clear map of `impl App` methods in
   `launcher.rs` and `browser.rs`: Browser-only, Launcher-only, and truly shared.
   Use call sites and state access (`self.browser.*`, `self.launcher_state.*`) to
   guide the split.
2. **Move Browser methods out of `launcher.rs`.** Start with obvious Browser
   engine/session/tab/navigation/event methods currently in `launcher.rs`.
   Preserve visibility (`pub(crate)`), signatures, and behavior.
3. **Keep Launcher-focused responsibilities in `launcher.rs`.** Launcher
   message handling, selection, edit/manual-add, art/steam/library, running
   session/badge, and launcher-specific pad/input behavior should remain
   Launcher-owned.
4. **Relocate/rename shell-level dispatchers.** `on_browser_raw_key` should be
   renamed and moved to an explicit shell/app routing location (or clearly
   documented shared location) so raw-key routing ownership matches behavior.
5. **Avoid a new god file.** If `browser.rs` becomes too large after the move,
   split by responsibility (e.g. window/session, navigation/tabs, input/replay,
   engine events) while keeping clear module docs and ownership.
6. **Update docs and comments as part of the move.** Module docs, stale
   comments, and codebase map entries must describe the new reality before the
   work is considered done.

## Documentation requirements

This refactor is not complete until documentation is accurate:

- Update module-level `//!` docs in touched `src/app/*.rs` files so file
  responsibilities are truthful.
- Update `AGENTS.md` codebase map if app module responsibilities change.
- Update relevant notes in `notes/agent/` if contracts/ownership references move
  or become stale (at minimum check `browser.md`, `shell.md`, `testing.md`).
- Update or remove any stale references found by `python scripts/check_docs.py`.
- If a move exposes a durable invariant, record it in the owning contract, not
  only in this work note.

## Verification

- `bash scripts/ci.sh`
- Manual/QA smoke as relevant to touched behavior:
  - `python scripts/qa_browser_visual.py`
  - `python scripts/qa_browser_grid.py`
  - `python scripts/qa_browser_input.py`
  - `python scripts/qa_browser_actions.py`
  - Launcher smoke/manual checks if launcher-owned paths moved
- `python scripts/check_docs.py`

## Risks

- **Behavior regressions during moves.** Even mechanical moves can change import
  visibility, cfg gating, or method resolution. Keep diffs behavior-preserving
  and run full CI.
- **Cross-screen coordination confusion.** Some methods touch both Browser and
  Launcher/shell state. Do not force an artificial boundary; put truly shared
  coordination in an explicit shared location and document why.
- **Docs drifting again.** A file move without doc updates recreates the same
  problem. Treat doc updates as required acceptance criteria.