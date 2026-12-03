# Module placement cleanup

**Status:** open · **Last verified:** 2026-12-03
**When to read:** moving shell types/helpers out of `app/home.rs`, relocating browser frame rendering primitives, or cleaning small cross-domain module placement smells.
**Contracts:** [shell.md](../agent/shell.md), [browser.md](../agent/browser.md), [rendering.md](../agent/rendering.md)
**Related:** [app-launcher-browser-split.md](app-launcher-browser-split.md)

## Problem

There are small but clear module placement smells where code lives under a domain
that does not own it. These are lower risk than the Launcher/Browser app split,
but they make ownership harder to discover and create odd cross-subsystem
dependencies.

## Cases

### 1) Shell screen identity/helpers live in `app/home.rs` (medium)

**Evidence**

- `src/app/home.rs` is documented as "Managed-app Home..." but defines shell
  coordination types/helpers: `ShellScreen`, `visible_screen`,
  `resolve_shell_backdrop_alpha`, and `close_keeps_shell_backdrop`
  (`src/app/home.rs:22-65`).
- These are used by shell/app coordination: `src/app/shell.rs` imports
  `crate::app::home::ShellScreen`; `src/app/mod.rs` stores shell mode/resume as
  `home::ShellScreen`; `launcher.rs` and `browser.rs` activate shell modes.

**Why it is wrong**

Shell screen identity and shell backdrop/visibility helpers are shell
coordination concerns. Home is a consumer of the shell, not the owner of shell
screen types.

**Desired shape**

- Move `ShellScreen` and shell-only helpers to `src/app/shell.rs` or a small
  shell-focused module/type file.
- Keep `AppId`, `HomeApps`, and Home-managed-app bookkeeping in `home.rs`.
- Update imports, module docs, and contract references so the shell owns shell
  types.

### 2) Browser frame primitive lives under `ui/launcher/` (medium)

**Evidence**

- `src/ui/launcher/browser_frame.rs` and `src/ui/launcher/browser_frame.wgsl`
  are exported by `src/ui/launcher/mod.rs`.
- Browser UI consumes them: `src/ui/browser/grid.rs` and `src/ui/browser/view.rs`
  import `crate::ui::launcher::browser_frame::BrowserFrameProgram`.
- The primitive is a browser frame/RGBA texture rendering component, not a
  Launcher-only UI element.

**Why it is wrong**

It creates an avoidable cross-subsystem dependency (`ui::browser` depending on
`ui::launcher::*`) and hides Browser rendering ownership under Launcher.

**Desired shape**

- Move the primitive to `src/ui/browser/` or a clearly shared `ui/` location if
  it becomes genuinely reused.
- Update imports, module exports, WGSL include path as needed, and any tests.
- Keep the Browser frame primitive's ownership and reuse intent explicit in docs.

## Documentation requirements

- Update module `//!` docs and codebase map entries when files move.
- Update affected contracts/references in `notes/agent/` and `notes/reference/`
  if ownership or paths change.
- Run `python scripts/check_docs.py` after moves/renames/path changes.
- Do not leave stale comments that describe old ownership after a move.

## Verification

- `bash scripts/ci.sh`
- Browser visual smoke if browser frame primitive moves:
  - `python scripts/qa_browser_visual.py`
  - `python scripts/qa_browser_grid.py`
- `python scripts/check_docs.py`

## Risks

- **Wide import churn for small moves.** `ShellScreen` moves can touch many app
  modules; keep the change mechanical and behavior-preserving.
- **Shader/path breakage.** Moving the WGSL or Rust primitive may affect include
  paths/build assumptions; rely on CI and browser QA.
- **Doc drift.** These are ownership-cleanup moves; stale docs/comments defeat
  the purpose. Treat documentation updates as required.