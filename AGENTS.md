# AGENTS — SDSC Utils

## Read this first

- **This file** — universal rules and routing. Read it every session.
- **`notes/agent/*.md`** — current subsystem contracts. Read only the contract(s)
  matching your task; they are normative for that subsystem.
- **`notes/reference/*.md`** — living deep-dives and tooling. Open only when a
  contract links you there.
- **`notes/work/*.md`** — open/deferred work. Plans, not current behavior.
- **Git history** — landed work orders, fixed bugs, superseded designs. Removed
  notes are not current guidance.

If a task spans subsystems, read each matching contract. Do not load unrelated
contracts or history.

## Quick commands

| Action | Command |
|---|---|
| Full CI (docs → fmt → clippy → test → build, debug + release) | `bash scripts/ci.sh` |
| Format check only | `cargo fmt --all -- --check` |
| Clippy (all targets, fail on warnings) | `cargo clippy --all-targets -- -D warnings` |
| Run all tests | `cargo test --all-targets` |
| Debug build (every binary) | `cargo build` |
| Release build | `cargo build --release` |
| Run app (tray + HID + UI, one process) | `cargo run` |
| UI-only check (no CEF compile) | `cargo check --no-default-features` |
| List connected controllers | `sdsc-utils --list-controllers` |
| Where are the logs/traces? | `python scripts/logs.py paths` |
| Search logs + trace lanes | `python scripts/logs.py find "cursor dock"` |
| Search code without rg/grep | `python scripts/search.py "pattern" src --regex` |
| Latest trace digest | `python scripts/logs.py summary` |
| Latest session action timeline | `python scripts/logs.py timeline` |
| Home pixel QA | `python scripts/qa_home_visual.py` |
| Browser pixel QA | `python scripts/qa_browser_visual.py` |
| Tabs-view QA | `python scripts/qa_browser_grid.py` |
| Idle-redraw QA | `python scripts/qa_idle_redraw.py --scenario osk --assert` |

The full QA matrix, automation env, and trace commands are in
[`notes/agent/testing.md`](notes/agent/testing.md).

## Logs and traces

- `app.log` is the human-readable INFO/WARN/ERROR stream on every build.
  `hid-trace.log` and most `ui-diag`/`hid-diag` detail are debug-only; trace
  defaults to `full` in debug and `actions` in release.
- Do not infer paths from `--trace-path`: trace lanes live under
  `<data>/trace/session-<id>/`, while `app.log` is in the log dir (different on
  macOS/Linux). Run `python scripts/logs.py paths`.
- Use `python scripts/logs.py` for tail/search/timeline/flow. Never assume
  `rg`, `grep`, `jq`, `tail`, or shell path expansion.
- Full path rules, build matrix, lane map, and symptom index:
  [`notes/reference/logs.md`](notes/reference/logs.md).

## Project shape

- **Single package, no workspace.** Root `Cargo.toml` is one crate
  (`sdsc-utils`): a library (`src/lib.rs`, crate name `sdsc_utils`) plus two
  binaries in `src/bin/`. Plain `cargo build` builds all binaries; `cargo run`
  runs the whole app.
- **`src/`** — all app code. One process: tray, HID worker, session, and iced UI.
- **`build.rs`** — rasterizes the DualSense SVG and embeds the Windows `.exe`
  icon; delay-loads `libcef.dll`.
- **`notes/`** — current contracts, references, and open work (index:
  [`notes/README.md`](notes/README.md)).
- **`packaging/`** — MSIX and BrowserEngine optional package; **`scripts/`** —
  CI and QA; **`assets/`** — icons, sounds, README screenshots.

**Branch layout:** `main` is the released line. `browser/main` is the integration
line for the Home/Browser/shell work. Land changes on `browser/main`.

## Terminology

- **Shell** — the one physical fullscreen HWND hosting Home, Browser, or
  Launcher. One window, not one per screen.
- **Launcher** — the fullscreen game console (`src/ui/launcher/`,
  `src/app/launcher.rs`). Prefs use the `launcher_*` prefix; `Start` is not a
  screen name.
- **Home** — the PS hub / app switcher (`src/ui/home/`, `src/app/home.rs`). A
  full-screen peer of Launcher/Browser, never an overlay on them. Registry type
  is `HomeApps`; managed-app identity is `ManagedApp`.
- **Default page** — the Browser start URL (`BROWSER_DEFAULT_URL`). "Home" never
  refers to a browser page.

## Build and verify

**Always: fmt → clippy → test → build** for Rust changes. This is the CI order
and the pre-push hook order; `scripts/ci.sh` also runs `check_docs.py` first.

```bash
bash scripts/ci.sh
# or individually:
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build
```

- `scripts/ci.sh` also runs release clippy and build because
  `cfg(debug_assertions)` compiles out whole items that debug compiles.
- Toolchain is pinned in `rust-toolchain.toml`; CI pins the same version
  explicitly. `rust-version` (1.89) is only the MSRV floor — never float or
  "sync" the pins to it. Bump both pins deliberately, run `scripts/ci.sh`, then
  commit.
- `.githooks/pre-commit` formats staged `.rs` files; `.githooks/pre-push` runs
  `scripts/ci.sh`. Bypass only with `--no-verify`.
- GitHub CI runs only on merges to `main`/`master`, release tags (`v*`), or
  manual dispatch. Branches and PRs never trigger it; day-to-day verification
  is local via the pre-push hook (`scripts/ci.sh`).
- `cef-engine` and `speech` are the default features. CEF needs CMake + Ninja
  on `PATH`; its distribution downloads to `OUT_DIR` (~427 MB; `CEF_PATH`
  shares it). The `speech` feature is the sherpa STT backend; without it the
  Dictation tile reports that the build has no support (install/manage UI
  stays, recognition degrades). `--no-default-features` is the UI-only
  iteration build. Locally, `sccache` (`RUSTC_WRAPPER=sccache`) makes repeat
  builds much faster; batch `Cargo.toml`/profile edits because each set
  invalidates fingerprints once.

## Universal invariants

- **Single instance with takeover.** The app enforces one run via the
  `single-instance` crate. A fresh tray launch terminates the predecessor and
  takes over; only the internal `--replace` child waits for a gracefully exiting
  parent (`src/platform/prev_instance.rs`). Own new GUI windows correctly.
- **No async runtime.** iced runs its executor on Tokio (the `tokio` feature);
  app code uses iced `Task`/`Subscription` plus the dedicated HID worker thread.
  Do not add an explicit Tokio dependency or blocking `hidapi` I/O on the UI
  executor.
- **No telemetry.** All data stays local: `prefs.json`, `controllers.json`,
  `analytics.json`, `app.log`.
- **Debug-only code is gated by `cfg(debug_assertions)`**, not a Cargo feature.
  Release builds compile it out; do not make release logging noisy or expensive.
- **Agent commands are portable.** Use one checked-in invocation (`cargo`,
  `git`, `python scripts/...`, `bash scripts/ci.sh`). Do not document `rg`,
  `grep`, `sed`, `awk`, `jq`, `find`, `head`, `tail`, pipes, or shell variable
  expansion; put filtering in Python. `scripts/check_docs.py` enforces this.
- **One physical shell HWND.** Home/Browser/Launcher are modes, not windows.
  Mode switches happen in place; the warm window is hidden/resumed by PS. See
  [`notes/agent/shell.md`](notes/agent/shell.md).
- **High-frequency visuals are per-window pull clocks**, not global
  subscriptions. No new `iced::time::every` for visual-only work. See
  [`notes/agent/rendering.md`](notes/agent/rendering.md).
- **Pad transport is action-first.** Taps/holds publish immediately; analog is
  change-gated from the latest snapshot. PS fires on release only. Do not add
  per-surface edge detection or reconstruct held state from edges. See
  [`notes/agent/controller.md`](notes/agent/controller.md) and
  [`notes/agent/navigation.md`](notes/agent/navigation.md).
- **Platform dependencies are target-scoped.** `tray-icon` differs per OS;
  Windows uses `windows`/`winreg` and `hidapi`; Linux needs `libhidapi`/udev
  rules. Windows boot prefers Vulkan with DX12 fallback
  (`WGPU_BACKEND=vulkan,dx12`) unless the user set the variable.

## Codebase map

| Path | Owns | Start with |
|---|---|---|
| `src/app/` | iced daemon (`App`), shell/window lifecycle, message routing; `browser/` and `launcher.rs` own Browser/Launcher app behavior; `shell.rs` owns shell/raw-key routing | `mod.rs`, `shell.rs`, `browser/mod.rs` |
| `src/browser/` | CEF engine seam/worker, DOM targets, cursor, tab/bookmark stores, security | `cef_backend.rs`, `engine.rs` |
| `src/hosted/` | Hosted app contract v0: manifest, native surface, semantic actions, text session | `mod.rs` |
| `src/ui/` | All iced views/styling: `theme.rs`, `popup/`, `configure/` (Settings; lightbar editor in `spectrum.rs`), `launcher/`, `browser/`, `home/`, `osk/`, `toast/`, `shader/`, `face/` (shared hints/rings), `pull.rs`, `motion.rs` | `theme.rs` |
| `src/app_error.rs` | `AppError` + `AppResult` | `app_error.rs` |
| `src/domain/` | Pure logic: navigation policy, pad mechanics, battery color/spectrum, protocol helpers, DLC version compare | `navigation.rs`, `pad.rs`, `version.rs` |
| `src/controller/` | HID polling/worker, DualSense protocol, known controllers, debug emulator | `hid/worker.rs` |
| `src/dlc/` | Shared managed-app DLC plumbing: throttled download, verify, extract, progress/error types (`transfer.rs`, `extract.rs`); per-DLC manifests/validation stay in `src/browser/engine_install.rs` + `src/speech/install.rs` | `mod.rs` |
| `src/session/` | Pure device session (no windows/HWND): presence, notify, analytics, Launcher-open policy, `SessionEffect`s | `mod.rs` |
| `src/persist/` | `prefs.json`, `controllers.json`, `analytics.json`, `steam_library.json`, paths | `mod.rs` |
| `src/games/` | Steam library scan, launch, process matching | `mod.rs` |
| `src/platform/` | Logging, app metadata, autostart, crash-restart, device watch, file icons, MSIX, UI sounds, wgpu diagnostics, Win32 helpers | `mod.rs` |
| `src/bin/` | `sdsc-utils` app entry; `gen_msix_logos` | `sdsc-utils.rs` |
| `packaging/`, `scripts/`, `assets/` | MSIX manifests/packing, CI/QA/diagnostics scripts, icons/sounds/screenshots | `pack-msix.ps1`, `logs.py` |

Tests are inline `#[cfg(test)] mod tests` next to the code; there is no `tests/`
directory.

## Visual style changes

**Style work is verified with pixels, not CI.** `cargo test` proves nothing
about a card fill, focus ring, or transition pose.

- **Look at the window.** Run `qa_home_visual.py` and `qa_browser_visual.py`
  after any theme/shell change; Browser tabs use `qa_browser_grid.py`. All are
  offscreen/quiet; inspect the PNGs, including the transition frame.
- **Name the layer before restyling.** "Match the popup" can mean the window
  backdrop, card fill, row/tile material, selection wash, or type scale. Say
  which one and capture reference + target first.
- **Respect the layer rules in `notes/agent/rendering.md`.** Shader primitives
  are backdrop-only; card fills must be `Background` colors/gradients so they
  clip/fade/transform with the card.
- **Capture transitions.** Replay `screenshot` steps accept `target` (`home`,
  `browser`, `launcher`, `popup`, `settings`, `osk`), `label`, and `delay_ms`;
  set `{"settle": false}` on the preceding step. `SDSC_DEBUG_SHELL_PROGRESS=0.5`
  freezes the entrance pose.
- **Experiment then revert.** Visual experiments go on a branch/worktree and are
  timeboxed. If the first capture is wrong, restore the last good state before
  trying another approach. Extend QA tooling; do not patch debug hooks
  temporarily.

## Documentation maintenance

- **One canonical home per invariant.** The contract states it; references
  explain mechanics; work notes describe what is not done. Do not copy the same
  rule into all three.
- When a work order lands or a bug is fixed, move its durable rules into the
  matching contract, update the index, and delete the work note. Git history
  keeps the narrative.
- Update **Last verified** on the contract and run
  `python scripts/check_docs.py` after moving/renaming notes or changing
  documented paths/symbols.

## Routing table

| If the task touches… | Read first |
|---|---|
| Shell HWND, PS/Circle, Home, Launcher, transitions, focus, backdrop, cursor, toast hosting | [`notes/agent/shell.md`](notes/agent/shell.md) |
| Browser page, CEF, tabs/grid, bookmarks, URL/OSK, security, engine DLC | [`notes/agent/browser.md`](notes/agent/browser.md) |
| HID, battery, lightbar, USB/Bluetooth links, pad transport, emulator | [`notes/agent/controller.md`](notes/agent/controller.md) |
| Focus movement, list bounds, menus, held stick, sound/haptic cues | [`notes/agent/navigation.md`](notes/agent/navigation.md) |
| Redraw clocks, animation, shaders, theme, reduced motion, transparency | [`notes/agent/rendering.md`](notes/agent/rendering.md) |
| CI, tests, flaky tests, offscreen QA, screenshots, tracing | [`notes/agent/testing.md`](notes/agent/testing.md) |
| Logs, trace lanes, shots, “where is the log for X” | [`notes/reference/logs.md`](notes/reference/logs.md) |
| Directory/topic lookup | [Codebase map](#codebase-map) above; [`notes/README.md`](notes/README.md) for deep references |
