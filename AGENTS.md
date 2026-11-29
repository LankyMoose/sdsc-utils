# AGENTS — SDSC Utils

## Quick commands

| Action | Command |
|---|---|
| Run fmt + clippy + test + build (full CI) | `bash scripts/ci.sh` |
| Format check only | `cargo fmt --all -- --check` |
| Clippy (all targets, fail on warnings) | `cargo clippy --all-targets -- -D warnings` |
| Run all tests | `cargo test --all-targets` |
| Debug build (every binary) | `cargo build` |
| Release build | `cargo build --release` |
| Run (tray + HID + UI, one process) | `cargo run` |
| UI-only check (no engine) | `cargo check --no-default-features` |
| List connected controllers | `sdsc-utils --list-controllers` |
| Bluetooth-control spike (report 0x08, ON/OFF) | `sdsc-utils --bt-control <serial> on\|off [--over usb\|bt]` |
| Latest session action timeline | `sdsc-utils --trace-last` |
| Follow one causal flow | `sdsc-utils --trace-follow <flow-id>` |
| Replay a browser flow in a sandbox | `sdsc-utils --trace-replay <session> --flow <flow-id>` |
| Install/update QA console | `python scripts/install_qa_web.py --open` (see `notes/install-qa.md`) |
| Browser input QA (synthetic, no OS input) | `python scripts/qa_browser_input.py` |
| Browser action QA (Back/Forward/Reload) | `python scripts/qa_browser_actions.py` |
| Browser popup-denial QA (synthetic, no OS input) | `python scripts/qa_browser_popup.py` |
| Browser realistic-flow QA (search/click/back/URL/Circle) | `python scripts/qa_browser_flows.py` |
| Browser cursor nudge QA (D-pad flights, clock) | `python scripts/qa_browser_cursor.py` |
| Idle-redraw QA (OSK/toast/Launcher/Browser) | `python scripts/qa_idle_redraw.py --scenario osk --assert` |
| System OSK QA (simple QWERTY) | `python scripts/qa_browser_osk.py` |
| System OSK visual QA (full-width card + focus) | `python scripts/qa_osk_visual.py` |
| Launcher Settings OSK proof QA | `python scripts/qa_launcher_osk.py` |
| Browser pixel QA (render smoke test) | `python scripts/qa_browser_visual.py` |
| Home pixel QA (card + Home Settings + frozen transition) | `python scripts/qa_home_visual.py` |
| Browser tabs-view QA (plus card, row, star, bookmarks) | `python scripts/qa_browser_grid.py` |
| Browser tabs row QA (scroll into view, focus/carry-over) | `python scripts/qa_browser_grid_scroll.py` |

## Project structure

- **Single package, no workspace.** Root `Cargo.toml` is one crate (`sdsc-utils`): a library (`src/lib.rs`, crate name `sdsc_utils`) plus two binaries in `src/bin/`.
- **`src/`** — everything lives here; see [Directory ownership](#directory-ownership) below.
- **`build.rs`** — rasterizes the DualSense SVG and embeds the `.ico` into the Windows .exe
- **`notes/`** — topic handoffs for agents (index: `notes/README.md`). Read the matching note before touching a do-not-regress area.
- **`packaging/`** — MSIX packaging; **`scripts/`** — CI checklist; **`assets/`** — icons, sounds, README screenshots.

## Branch layout

- `main` — released line.
- `browser/main` — integration line for the browser + Home work: managed-app
  Home, standalone Browser window, CEF OSR engine. Absorbed the pivot at
  `d245777` (also contains the former `browser/multi-app-suspend-spike` /
  `browser/tabs` work). Plan/handoff: `notes/browser-home-pivot.md`.
- Land changes on `browser/main`; the pivot line and the pre-split snapshot
  branch were removed once the pivot merged.


## Terminology

- **Launcher** — the fullscreen game console (`src/ui/launcher/`, `src/app/launcher.rs`). Prefs and helpers use the `launcher_*` prefix; `Start` is not a screen name.
- **Home** — the PS hub / app-switcher screen (`src/ui/home/`, `src/app/home.rs`). A full-screen peer of Launcher/Browser, never an overlay on top of them. Registry type is `HomeApps`; managed-app UI identity is `ManagedApp`. PS hides/resumes the current screen; Circle from Launcher/Browser returns Home.
- **Default page** — the Browser's start URL (`BROWSER_DEFAULT_URL`). "Home" never refers to a browser page.

## Build / test / lint ordering

**Always: fmt → clippy → test → build** (this is the CI order and the pre-push hook order).

```bash
bash scripts/ci.sh
# or individually:
cargo fmt --all -- --check     # must pass first
cargo clippy --all-targets -- -D warnings   # must pass second
cargo test --all-targets       # must pass third
cargo build                    # refreshes target/debug/*.exe (test builds don't)
```

Missing this order can cause subtle issues (clippy warnings can fmt-reformat code, breaking the `--check` gate).

## Key binaries & entrypoints

- `src/bin/sdsc-utils.rs` — the app: tray, HID, session, and iced UI in one process (the default binary). Internal `--replace` argv lets a renderer-pref reload successor retry the single-instance guard while the parent exits; a fresh launch instead terminates the predecessor and takes over (`src/platform/prev_instance.rs`).
- `src/bin/gen_msix_logos.rs` — MSIX logo generator
- Plain `cargo build` builds **all** binaries. `cargo run` runs the whole app; there is no second process to keep in sync.
- `src/lib.rs` — re-exports all internal modules (`app`, `controller`, `domain`, `games`, `persist`, `platform`, `session`, `ui`)

## Conventions & quirks

- **Battery steps**: DualSense firmware reports battery in 11 coarse steps (0–10). Percentages use the Linux mid-point mapping (step 0 → 5%, step 9 → 95%, step 10/full → 100%). See `src/controller/dualsense/battery.rs` or the README.
- **Lightbar color**: Blue → Purple → Red gradient as battery drops; reapplied on change (new pad / color-bucket flip) plus a slow ~30s backstop. Low-battery pulse (orange) when ≤5% while discharging.
- **Single instance with takeover**: the app enforces single-instance via the `single-instance` crate. A fresh tray launch terminates the running predecessor and takes over; only the internal `--replace` child waits for its gracefully-exiting parent.
- **No async runtime**: iced already runs its executor on Tokio (see the `tokio` feature in `Cargo.toml`); app code programs against iced `Task`/`Subscription` plus the dedicated HID worker thread. Do not add an explicit Tokio dependency — blocking `hidapi` I/O must stay off the UI executor (see the cutover plan discussion).
- **Windows features**: `tray-icon` builds differ per OS — root `Cargo.toml` has `[target.'cfg(windows)'.dependencies]`, `[target.'cfg(target_os = "macos")']`, `[target.'cfg(target_os = "linux")']` sections.
- **No telemetry**: All data stays local (`prefs.json`, `controllers.json`, `analytics.json`, `app.log`).
- **Git hooks** (`git config core.hooksPath .githooks`): pre-commit runs `cargo fmt --all` and re-stages staged `.rs` files; pre-push runs `scripts/ci.sh`. Bypass with `--no-verify`.
- **CI**: GitHub Actions `ci.yml` runs `bash scripts/ci.sh` on push/PR (fmt → clippy → test → build, debug + release), plus an MSRV-floor job (`cargo +1.89 check --locked --all-targets --no-default-features`) enforcing the `rust-version` claim for UI-only app code (CEF needs the pinned toolchain). CI wires `sccache` + `rust-cache` and installs CMake/Ninja for the CEF wrapper.
- **Toolchain is pinned**: `rust-toolchain.toml` names the exact compiler for local dev (rustup auto-installs it); `ci.yml` pins the same version explicitly via the dtolnay `toolchain:` input (the action defaults to floating `stable`, it does not follow the file). `rust-version` in `Cargo.toml` (1.89) is only the MSRV floor — never float or "sync" the pins to it. Bump deliberately (both pins → run `scripts/ci.sh` → commit) so new-compiler lints surface in the bump commit, not as surprise CI failures.
- **Engines**: `cef-engine` is the default feature (CEF OSR). Windows builds use the static MSVC CRT via `.cargo/config.toml` because `libcef_dll_wrapper` is `/MT`. CEF requires CMake + Ninja on `PATH`; its binary distribution downloads to `OUT_DIR` (~427 MB; set `CEF_PATH` to share). `--no-default-features` is the UI-only iteration build (Browser tile shows the engine install state; no reader fallback). The app binary delay-loads `libcef.dll` via `build.rs`, so an install with no engine still starts; the Home catalog can then install CEF and attach it in-process (see `notes/install-qa.md`). Local DLC installs are versioned (`cef-engine-<stamp>` + `cef-engine.current`); uninstall drops the pointer and defers cleanup of the still-mapped directory to the next boot, so reinstall never renames onto a locked `cef-engine\`. Each install carries `engine.json`; Home fetches `SDSC_CEF_DLC_MANIFEST_URL` on open for version/changelog/update state, install/update is cancellable, and an in-place update takes effect after restart. Home Settings owns Auto open (not the Launcher drawer), the standalone app-install download cap (live during a download and shared by every managed-app installer), and UI sound/haptic prefs; `SDSC_MSIX_ENGINE_DIR` mocks the optional package for resolver/managed tests.
- **Build speed (single exe, engine default-on)**: `cef-engine` is a default feature — plain `cargo run` builds Chromium OSR. Dev profile keeps debuginfo minimal (`line-tables-only` for our code, none for deps) because link time dominates; don't raise it. For UI-only iteration use `cargo check --no-default-features` (no CEF compile). Recommended locally: `sccache` (`cargo install sccache`, `RUSTC_WRAPPER=sccache`) — first build populates, later ones hit. Batch `Cargo.toml`/profile edits: each set invalidates fingerprints once.

## Platform-specific notes

- **Windows**: `windows` / `winreg` crates under `[target.'cfg(windows)'.dependencies]`. HID access via `hidapi`. Tray via `tray-icon` (no default features).
- **macOS**: `tray-icon` (no default features). Input monitoring may be prompted by macOS.
- **Linux**: `tray-icon` with `gtk` feature. Requires `libhidapi` / udev rules for DualSense access.
- **Graphics backend**: on Windows boot sets `WGPU_BACKEND=vulkan,dx12` (Vulkan preferred, DX12 fallback) unless the env var is already set; `wgpu_diag::alpha_composite()` reports whether transparent windows will composite. See `notes/ui-refresh.md`.
- **Developer emulator**: Always compiled in non-release builds (`cfg(debug_assertions)`) — a plain `cargo run` already has it. The fleet lives in `App::emulated_pads` and publishes through the local session. Configure groups the debug tools under a **Developer mode** caption: **Controllers** (one row per emulated pad with a chevron that expands its controls inline; `EmulatorCommand` addresses pads by serial, never row index), **Pad input**, **Diagnostics**. The fleet is **rehydrated at boot** from remembered `emu-` serials (`emulate::rehydrate`, fed by `known.remembered_disconnected(&[])`) — pads persist to `controllers.json` and come back **disconnected**, so a restart never fires a connect toast. An emulated pad carries the same **remember** pin a real controller has (`EmulatedPad.remembered`); `emulate::prune` drops a pad that is *both* unplugged and forgotten, so forgetting-then-unplugging and unplugging-then-forgetting converge on the same result. `sync_remembered_emulated` (`emulate.rs`, unit-testable without an `App`) reconciles the store: remembered pads are written, forgotten ones are actively forgotten — including pads `prune` already dropped, which is why it takes `previous` as well as `current`. **Forgetting must delete the record, not merely stop writing it**, or the pad resurrects on the next boot; that was the bug in `ce85c17`. Battery edits preview and debounce by 1s *only while the pad is connected* — a disconnected pad is not published, so it applies immediately, and unplugging cancels an armed change. A pad's charge state is **derived from its link** (`emulate::state_for`: USB charges, `Complete` at 100%; Bluetooth discharges); there is no separate `SetState` command, and `set_percent`/`set_link` re-derive so the invariant holds however the pad is edited. Release builds (`cargo build --release`) compile them out; no Cargo feature or CLI flag exists. Diagnostics also has a non-persisted "Display layout bounding boxes" toggle (F9) that outlines Launcher/drawer containers (magenta) and fixed/clamped-width elements (cyan) for layout debugging. The **Browser targets** toggle (F10) shows a cursor/dock/well/scroll correlator line on the browser card and saves frame PNGs to `shots/` under the data dir every 5s with a matching `app.log` line.

## Visual style changes

**Style work is verified with pixels, not CI.** `cargo test` proves nothing
about a card fill, focus ring, or transition pose.

- **Look at the window.** Run `python scripts/qa_home_visual.py` (Home card,
  Home Settings, frozen entrance pose) and `python scripts/qa_browser_visual.py`
  (Browser page) after any theme/shell change. Browser tabs:
  `python scripts/qa_browser_grid.py`. All are offscreen/quiet; inspect the PNGs
  they print, including the transition frame.
- **Name the layer before restyling.** "Match the popup" can mean the window
  backdrop, the card fill, the row/tile material, the selection wash, or the
  type scale. Say which one and capture the reference + target first. Do not
  restyle several surfaces before the direction is confirmed.
- **Shader primitives are backdrop-only.** `iced::widget::shader` primitives
  render *after* quads within a layer and blend with `REPLACE`; never put one
  inside a card next to borders/content. Card fills must be `Background`
  colors/gradients so they clip, fade and transform with the card.
- **Capture transitions when touching shell motion.** Replay `screenshot` steps
  accept `target` (`home`, `browser`, `launcher`, `popup`, `settings`, `osk`),
  `label`, and `delay_ms`; set `{"settle": false}` on the preceding step to skip
  its settle gate. `SDSC_DEBUG_SHELL_PROGRESS=0.5` (debug builds) freezes the
  shell screen at that entrance pose for a deterministic frame. Inspect that
  shot before calling a transition done.
- **Experiment then revert.** Visual experiments go on a branch/worktree and are
  timeboxed. If the first capture is wrong or glitchy, restore the last good
  state before trying another approach — do not layer fixes onto a bad one. Do
  not patch `capture_browser_window`/debug hooks temporarily; extend the QA
  tooling (`scripts/qa_home_visual.py` and the replay `screenshot` params)
  instead.

## Directory ownership

| Directory | Typical changes |
|---|---|
| `src/app/` | iced daemon (`App`): tray, HID worker ownership, `DeviceSession`, window lifecycle for popup / Settings / Launcher / toast / system OSK, message routing; `browser.rs` (top-level `BrowserAppState`, standalone Browser window, header/URL editor, pad/key/`BrowserMessage` routing), `osk.rs` (system OSK session/overlay/input/text routing), `actions.rs` (semantic action bindings), `home.rs` (`HomeApps` installed/active apps + Home window lifecycle/input) |
| `src/browser/` | Browser internals: engine seam + CEF OSR worker, DOM target query, controller cursor, tab/bookmark stores, stable frame texture; no reader fallback |
| `src/hosted/` | Hosted app contract v0: manifest, native surface, semantic actions, text session, OS-owned lifecycle (no widget toolkit) |
| `src/ui/osk/` | System controller keyboard: single QWERTY layout (D-pad focus, Cross type); no Browser imports |
| `src/app/actions.rs` | OS-owned semantic action bindings (Browser L1/R1/Options) + `ActionInvoked` path |
| `src/session/` | Pure device session (no windows/HWND): presence, notify, analytics, Launcher-open policy; emits `SessionEffect`s the UI applies |
| `src/controller/` | HID polling + worker (`hid/`), DualSense protocol (`dualsense/`: battery, lightbar, rumble, input, identity), known controllers, debug-only `emulate` emulation |
| `src/domain/` | Pure logic: battery colors/spectrum math, pad gestures/chords, protocol helpers |
| `src/games/` | Steam library scan, game launch, process matching |
| `src/persist/` | `prefs.json`, `controllers.json`, `analytics.json`, `steam_library.json`, paths |
| `src/platform/` | Logging, app metadata, autostart, crash-restart, device-arrival watch, file icons, MSIX (`packaged`), UI sounds, wgpu diagnostics, Win32 helpers |
| `src/ui/` | All iced views + styling: `theme.rs`, `popup/`, `configure/` (Settings), `launcher/` (fullscreen game console), `browser/` (panel state + standalone window view/`BrowserMessage`), `home/` (PS overlay tiles/selection), `toast/`, `shader/`, `percent_ring.rs`, `layout.rs` (window placement) |
| Tests | Inline `#[cfg(test)] mod tests` next to the code (no `tests/` dir) |

## Common gotchas for agents

- **Home / Browser / Launcher share one physical shell HWND.** `src/app/shell.rs` owns the one fullscreen window; `home_window` / `browser_window` / `launcher_window` are aliases for the active mode only. PS dismiss hides the warm window and the next PS shows it again (no create/destroy, no deferred resume). Mode switches happen in place; `ShellAnim` fades the outgoing card out, then the queued `pending_shell_mode` enters the next screen. `ShellBackdrop` is the one scrim timeline for that window. Do not reintroduce a window per screen or a second backdrop owner. **The shell is topmost in every mode while visible.** Raw show/hide bypasses winit's visible flag, so the present pass uses the Win32 `force_shell_foreground` (not `window::gain_focus`) to steal focus; a 300ms fallback re-presents/re-focuses if the 32ms offscreen-prime present was lost. Do not remove the fallback or revert to `gain_focus` for the shell.
- **One UI cue per action in the tabs view.** Opening/closing the grid, accepted focus moves, bookmark toggles, and closing a tab play one `play_ui_cue` (sound + haptics); a rejected move/action (list edge, empty menu, no bookmark) is consumed silently. `PadActionGate` also drops a duplicate release tap until that button is pressed again; do not rely on edge sequence numbers alone for tap dedupe. Plus-card/new-tab and bookmark navigation already cue from the open/navigate call, so their grid close is silent; selecting a card cues at the FLIP start and the late activation is silent. Do not add a second cue to the delayed transition completion. Tab close is silent at the domain layer and returns an outcome: a real close owns one `Action`, the final-tab reset owns one `Nav`.
- **Navigation policy lives in `src/domain/navigation.rs`.** `NavList` clamps at the ends (no list wraps), `MoveOutcome`/`ActionOutcome` carry the one accepted cue, and `NavDispatcher` owns the per-pad bank. Surfaces route feedback through `App::apply_move_outcome` / `apply_action_outcome` / `apply_nav_cue`; do not add `rem_euclid` or a second move cue. Browser, Home, Launcher, and the OSK pull surface all tick the dispatcher; the Games strip keeps only its linear skip/scroll logic in `view::move_selection`.
- **High-frequency visuals are per-window pull clocks, not global subscriptions.** `Shell::request_redraw_at` and widget `update` drive ambient/ken-burns (`AmbientProgram::animate`, `BackdropArt`), Browser cursor/scroll (`ui::browser::cursor_surface::CursorSurface`), the toast slide, the pull-model OSK, and spinners. Any new `iced::time::every` rebuilds every window and defeats independent refresh; use it only for real state that needs global processing. Continuous state (analog axes, hold decay, cursor velocity) is pulled from the latest HID snapshot on that window's clock, never reconstructed from `PadInput` edges. Discrete tween starts (D-pad cursor nudge) reset the cursor clock and cap integration at `browser::cursor::MAX_CURSOR_DT`, so a canvas waking from idle never inherits the pre-press gap as flight progress. Use `ui::pull::FrameDemand` for redraws and `ui::motion::Timeline` for wall-clock pose; see `notes/pull-model.md`. Measure with `SDSC_DEBUG_REDRAW=1` + `scripts/qa_idle_redraw.py` (see `notes/tracing.md`).
- **Pad transport is action-first.** Taps/holds publish immediately; analog is change-gated to display rate with a ~140ms neutral tail for stepper release. `InputHub` drops resting neutral edges, so an idle pad produces no `PadInput` messages. Do not throttle actions or remove the neutral tail. PS actions fire on the **release** edge only (`ChordReleaseDetector`): a held sample can never toggle a screen. After an open/close, `consume_ps_release` swallows the current hold so a duplicate open cannot fire a second time. Do not reintroduce press-edge PS handling; repeated held samples caused an open→close on the Launcher.
- **Automated UI runs:** use the install QA app in **Automated (offscreen)** mode (`SDSC_DEBUG_OFFSCREEN=1`, the default in quiet mode) with quiet placement (`SDSC_DEBUG_OPEN` + `SDSC_DEBUG_QUIET=1`, QA console `"automated": true` or `"controller_input": false`) and real input off (`SDSC_DEBUG_INPUT=0`, which now locks pad, keyboard, and mouse). All checked-in QA scripts apply that env and run an external `scripts/qa_offscreen.py` watcher: every visible app window must have a rect outside every monitor for the whole run, and each script fails if it was ever displayed. Manual QA launches leave **Automated** unchecked, so they open focused on the primary (`SDSC_DEBUG_QUIET=0`). Never let physical pad/keyboard/mouse drive the app during automation, never inject OS input (`SendInput`/`SendKeys`), and never focus a QA window over a game on the primary monitor. Browser input tests use synthetic replay steps (`text`, `key`, `mouse.click`, `mouse.wheel`), which call the same handlers without touching the OS. Keep automated UI minimal: quiet sessions suppress the startup toast and controller auto-open Home, and replay closes the Browser window as soon as the plan reaches `replay.done`; kill the QA process promptly after collecting traces instead of leaving windows up. `SDSC_DEBUG_OFFSCREEN=0` opts a manual quiet session back onto the secondary monitor; it is not used by the checked-in QA scripts.
- **The native cursor is one global shell state, not Launcher-only.** `shell_cursor_hidden` is applied by `ui::cursor_hide::force_cursor` to Home, Browser, and Launcher; mouse activity (`ShellCursorActivity`) shows it, and a 2 Hz `ShellCursorTick` hides it after `SHELL_CURSOR_IDLE_HIDE` on any of the three. Never unhide in a screen mode-switch path: `shell_opening` and the switch helpers keep it hidden across swaps. Hiding the warm shell for the desktop restores the pointer during the exit fade (or immediately for Launcher); the HWND is never destroyed for a shell transition, so there is no `ShowCursor(FALSE)` teardown leak. Automated sessions never hide the host cursor.

- **USB and Bluetooth links are a set, not a mode.** `ControllerStatus.links` is the pad state; keep one status per serial. Both links can be up at once, so merge them and prefer the USB reading. Never derive the BT badge from HID enumeration (the node can linger after disconnect), and when turning Bluetooth off leave the pad and its USB handle/status alone. See `notes/controller-links.md`.
- **Never HID-probe a controller that is actively being used.** "Active" means a non-resting input sample (button/stick/D-pad/trigger/bumper) within ~3s; its battery must come from the live input stream. `poll_incremental` skips both the cached-handle read and any full probe for active pads. Probes are for new/idle/ghost paths only, and failed paths use exponential backoff (first retry 1s, doubling to a 5-minute cap, so boot-time presence/lightbar/auto-open do not wait out a ghost hold). Preserve this in any poll/sampling change. Serial-less USB HID interfaces resolve their serial only by opening; `DeviceCache::resolved_paths` maps path→serial so a hot poll can still emit a status from `live_pads` without a full probe.
- **Intermittent test failure? Check shared globals before anything else.** `cargo test` runs tests on N threads in one process, so any `static`/`OnceLock`/`LazyLock` is shared. Reproduce with `--test-threads=16` in a loop rather than re-running (see `notes/flaky-tests.md`). Any test that mutates a process-global must take that global's test lock — `art_worker::shutdown()` wipes the shared `icon_cache` via `wipe_art_caches()`, and `domain::color::set_active_spectrum` swaps the process-wide `SPECTRUM`. Locks are `icon_cache::with_cache_lock` and `color::with_spectrum_lock`.
- **`cargo fmt --all -- --check` must run before `cargo clippy --all-targets -- -D warnings`**. Clippy can emit warnings that fmt would have reformatted; running fmt first avoids the "clippy fixes fmt" cycle.
- **Clippy `-D warnings` is active in CI**. Any new `#[allow(clippy::...)]` must be justified; otherwise the build will fail on PR.
- **The `single-instance` crate ensures only one run, with takeover**. A fresh launch kills the predecessor (`platform::prev_instance`) — if you add GUI windows, make sure they're owned correctly or you'll get "single instance" exits.
- **Windows .exe icon is generated from SVG at build time** via `build.rs`. If the SVG changes, the icon rebuilds automatically (rerun-if-changed is set).
- **Debug-only code is gated by `cfg(debug_assertions)`, not a Cargo feature**. The Developer emulator, HID diagnostics, and verbose logging ship in every non-release build. `scripts/ci.sh` lints *both* profiles (`--release` included) because release compiles out whole items that debug compiles — a debug-only clean build does not prove a clean release.
- **Lightbar color reassertion (change/new-pad plus a slow ~30s backstop)** means if you overwrite the lightbar via another tool (e.g., Steam Input), the app will re-apply its color. This is intentional but worth noting when debugging "stuck" colors.
- **Hot enumeration freeze**: while input is hot (`input_hot=1`, e.g. Launcher open with a stable pad), `refresh_devices()` is deferred up to `HOT_ENUM_MAX_DEFER` (20s heartbeat cap) and cold polls are gated off — plus the OS arrival watcher (Windows `CM_Register_Notification`, Linux `/dev` snapshot; see `notes/device-arrival-watch.md`) fires list-only refresh hints so newly-connected pads surface in ~1s. Pre-existing freeze documented in `notes/hot-enumeration-freeze.md`; any poll/sampling change must still be validated with a Launcher-open + second-connect test, not just tray-idle.
- **Button taps are source-side events, not reconstructed state**. `PadInterpreter` consumes ordered raw HID reports (not the merged snapshot), debounces press/release, and emits `PadAction::Tap`; `PadActionGate` dedupes UI sequence and arms pads only after rest following an owner change. Home/Browser/Launcher route these actions centrally. Do not add per-surface edge detection for face/Options/Create/L1/R1/L3/R3 taps. Analog/D-pad repeat and the Cross/Triangle hold progress meters still use the legacy per-surface bank.
- **Battery step mapping is Linux-midpoint**. Windows may report different percentages; the app maps firmware steps → percentages via the fixed mid-point formula.
- **Browser is in-process, multi-tab, and has one page header row** plus a headerless tabs view: page mode shows `‹ L1` · URL well (Triangle edits) · `R1 ›`; Circle opens a compact tabs card (~30% narrower than the page card, height driven by its content) holding a single horizontally scrollable, newest-first row of page-aspect cards (plus card first), a bookmark strip, and a footer hint island. The row reserves a scrollbar lane so overflow never shifts the cards; >3 tabs shows the bar. Popups denied. Home -> Browser opens the tabs view. **PS** dismisses the Browser to desktop and the next PS restores the same Browser mode; **Circle** from the page opens the tabs view, and Circle from the tabs view returns to Home and persists the focused card as the active tab. Closing a tab keeps the selected index (the next card slides in; closing the last card selects the new last) and cues once. Closing the last remaining tab resets it to the default page and stays in the tabs view (zero tabs is not allowed). Share/Create is unbound on the page and in the tabs view; it must not open the grid. Opening a bookmark creates a new active tab. L1/R1/Options are semantic back/forward/reload only in page mode; tap only, and L1/R1 no longer page the tabs row. Triangle opens the URL editor through the system OSK (`OskTarget::BrowserUrl`), separate from page text/IME. Tabs view: D-pad/left stick focus through the shared `NavDispatcher` (`src/domain/navigation.rs`: per-pad `NavBank` + clamp-only `NavList`/outcome policy; MENU deadzone/repeat/neutral grace/arming) with focus-scroll into view, Cross opens, Square closes, Triangle bookmarks, Down into the bookmark row. Held stick repeats from the `InputHub` snapshot on the grid's own frame tick; do not widen the Browser edge filter to compensate. No navigation list wraps: Browser tabs/bookmarks, Home tiles/actions/dock/settings, and Launcher selectors clamp and reject edges silently. Active page textures and the card shell ride draw-time FLIP/size transforms without resizing CEF or rebuilding the view per frame. Keep page cursor/D-pad/docking/IME intact. The separate `sdsc-browser` add-on process, stdio protocol, and Home add-on install were tried and reverted (see `notes/single-process-browser.md`); do not reintroduce IPC without a committed packaging requirement.
- **The OSK is a system service**: `src/ui/osk/` + `src/app/osk.rs`, topmost no-activate overlay; the Browser ships no OSK UI/layout/gesture/mode code. Cross on a page field or Triangle in the URL well opens it; real mouse/keyboard/IME/touch closes it, keyboard keys hand off (Escape consumed). One simple QWERTY layout: D-pad moves focus, Cross types the focused key; Triangle backspace, Square symbols, Options enter, Circle close. Input is pull-model: `OskSurface` polls `OskInputSlot` and runs `NavBank`; the app only gets discrete move messages plus immediate taps, so a resting pad does not repaint the OSK.

## Where to find things

- **HID driver / controller state** → `src/controller/hid/` (cadence `policy.rs`, error taxonomy `retry.rs`), `src/controller/driver.rs` (driver registry), `src/controller/model.rs` (`Serial`, `Capabilities`, `Links`), `src/controller/dualsense/`; USB+BT link model → `notes/controller-links.md`
- **Battery step → percentage math** → `src/controller/dualsense/battery.rs`
- **Battery color spectrum** → `src/domain/color.rs`; lightbar writes / reassert → `src/controller/dualsense/lightbar.rs`
- **Error type** → `src/app_error.rs` (`AppError` + `AppResult`)
- **Lightbar spectrum editor (Settings)** → `src/ui/configure/spectrum.rs`, `src/ui/configure/mod.rs`
- **Theme / shared widget styles** → `src/ui/theme.rs`; restyle plan → `notes/ui-refresh.md`
- **Shared face-button hints / rings** → `src/ui/face/` (`mod.rs` widgets, `ring.rs` SVG rings); used by Launcher, Launcher Settings, and Home controller dock rows
- **Shared UI sounds / haptics** → `src/app/feedback.rs` (global cue + pref application), `src/platform/ui_sound.rs` (audio worker); Home Settings owns the controls
- **Controller navigation / feedback policy** → `src/domain/pad.rs` (`NavStepper`/`NavBank` mechanics) and `src/domain/navigation.rs` (`NavList`/`NavDispatcher` clamp + outcome policy); work order/status → `notes/navigation-dispatcher-work-order.md`
- **Launcher / fullscreen game console** → `src/ui/launcher/` (UI), `src/games/` (Steam scan, launch); behavior → `notes/launcher-immersive.md`
- **Browser (CEF)** → `src/browser/` (engine seam, `cef_backend.rs`, DOM/cursor, nav/tab/bookmark stores) + `src/ui/browser/` (state/header/URL/page, `grid.rs` tab grid) + `src/ui/launcher/browser_frame.rs` (texture) + `src/app/browser.rs` (top-level state/URL editor/grid reducer); system OSK → `src/ui/osk/` + `src/app/osk.rs`; semantic actions → `src/app/actions.rs`; hosted contract → `src/hosted/`; Home → `src/ui/home/` + `src/app/home.rs`; contracts → `notes/browser-embedding.md`, `notes/browser-tab-grid.md`; CEF API map → `notes/cef-api.md`; Home/CEF pivot plan → `notes/browser-home-pivot.md`
- **Toasts** → `src/ui/toast/` (state machine in `machine.rs`); z-order / remount → `notes/windows-toast.md`
- **Persisted state (prefs/controllers/analytics)** → `src/persist/`
- **Single instance, tray lifecycle, crash-restart** → `src/bin/sdsc-utils.rs`, `src/platform/crash_restart.rs`
- **MSIX packaging / engine DLC** → `packaging/` (`AppxManifest.xml`, `BrowserEngine.AppxManifest.xml`, `pack-msix.ps1 -CefDir`), `src/platform/packaged.rs`, `src/browser/cef_backend.rs` (path resolver), `src/browser/engine_install.rs` (dev feed)
- **CI / clippy fmt gates** → `scripts/ci.sh`, `.github/workflows/ci.yml`
