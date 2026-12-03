# Browser engine — deep detail

**Status:** current · **Last verified:** 2026-11-30 (`ea74ac7`)

**When to read:** working on the CEF backend, engine seam, frame path,
DOM/cursor internals, build prerequisites, or engine packaging. The normative
contract is [browser.md](../agent/browser.md).

## Decision

- Standalone Browser window + open web + no DRM → CEF offscreen rendered as
  an iced texture. CEF was chosen over a `wry`/WebView2 child HWND because
  the native child draws above the iced/wgpu canvas (toasts, idle/sleep
  veils, and overlay surfaces cannot composite over it) and WebView2 is
  Windows-only. One CEF API gives one `OnPaint` → `FrameSlot` path.
- Servo was the phase-0/1 backend. Chromium's real TLS/HTTP2 fingerprint and
  V8 environment are required for managed bot challenges; Servo could not
  pass them. Servo, its build prerequisites, `fetch.rs`, and the reader
  fallback are gone. `--no-default-features` is now a UI-only iteration
  build; a missing engine shows the install state, never a text page.
- CEF ships as runtime files (`libcef.dll`, `*.pak`, `locales/`,
  ANGLE/SwiftShader) in the optional package's `cef\`, the `%APPDATA%` store,
  or a legacy portable sidecar. A literal single `.exe` is impossible; new
  standalone/portable packages are exe-only and let the catalog install the
  engine. The exe delay-loads `libcef.dll`, so a bundle with no engine is
  runnable and the catalog can install it (and attach CEF) without a restart.

## Layout

- `src/browser/engine.rs` — engine seam: `EngineCommand` down,
  `EngineEvent` up, `EngineHandle` channel pair. The UI depends only on this
  seam.
- `src/browser/cef_backend.rs` — CEF worker. `CefInitialize` runs on the
  main thread; Windows uses CEF's multi-threaded message loop. One async OSR
  `Browser` per tab; `on_paint` swizzles BGRA → RGBA into the tab's
  `FrameSlot`. Covers navigate/tabs/resize/visibility/suspend/back/forward/
  reload/mouse/key/wheel/click-at/DOM reseed. `--type=` helpers re-exec the
  exe and run `CefExecuteProcess` before argument parsing. Popups are denied
  entirely (`window.open` / `target=_blank` do nothing). Canonical history comes from
  `CefBrowserHost::GetNavigationEntries` and is projected into the UI stack;
  reload uses `CefBrowser::Reload`. Favicons come from
  `DisplayHandler::on_favicon_urlchange` and
  CEF `BrowserHost::DownloadImage`; bookmarks with no page visit yet prefetch
  the site's conventional `/favicon.ico` through the same path.
- `src/browser/dom.rs` — DOM target query JS. CEF polls it from the page's
  V8 context through a renderer-process message bridge; the browser process
  parses the JSON. Stable per-document ids, viewport boxes, visibility,
  overflow clipping, scroll truth, document extent, and autofocus id. The
  500px cursor cull always keeps a target sharing the cursor's row/column
  band per direction, scored by its **nearest edge** (not its centre); a
  full-row container that spans the cursor is never a directional step and
  cannot starve the real next target in that direction.
- `src/browser/cursor.rs` — controller cursor: analog free point, magnet
  dock with hysteresis/break-free, D-pad flights, unified page+header space,
  row-locked horizontals, R2 turbo.
- `src/browser/frame_slot.rs` + `src/ui/browser/browser_frame.rs` — per-tab
  latest RGBA; a custom `iced_wgpu` primitive uploads unseen generations into
  one stable texture (`queue.write_texture`). No per-frame image handles.
- `src/browser/tabs.rs`, `src/browser/bookmarks.rs` — tab constants and the
  persisted `bookmarks.json` store. Tabs are not restored across restarts;
  engine state never crosses a restart.
- `src/browser/nav.rs` — address-bar funnel (`normalize_url`,
  `resolve_navigate_target`).
- `src/browser/keys.rs` — iced → engine keyboard mapping.
- `src/ui/browser/state.rs` / `view.rs` — panel state + standalone-window
  rendering and `BrowserMessage`. The header is one centred row inside the
  16:9 card: `‹ L1` · URL well · `R1 ›`. Each history cluster is one capsule
  holding just the bumper key and its chevron; the chevron uses the dim label
  color and both dim together when the action is unavailable. SVG tint alpha
  is ignored by the rasterizer, so icon dimming uses `Svg::opacity`.
  The URL well is 420–680px wide; equal side slots keep it centred with an 8px
  gap to each capsule. `BrowserPanel` owns the URL draft/edit state; the page
  starts below a 44px row + 1px rule.
- `src/ui/browser/grid.rs` — tabs view: pure card/bookmark layout,
  frozen visual order, star overlay, and the FLIP transition over the existing
  per-tab `FrameSlot` texture. The engine viewport is never resized; the card
  aspect is the live page aspect, so content does not reflow or stretch.
- `src/app/browser/` — `BrowserAppState`, window lifecycle, replay/trace, grid, input, install, and runtime `impl App` methods.
  pad/key routing, URL editor (Browser URL OSK host), tab operations, grid
  reducer, and `BrowserMessage` reducer. Tab open/switch/close helpers live
  beside the Launcher browser glue (`open_browser_tab`, `activate_browser_tab`,
  `close_browser_tab`).

## Build prerequisites (Windows)

CEF's `cef-dll-sys` downloads its binary distribution (~427 MB) into
`OUT_DIR` on first build; set `CEF_PATH` to share it. It builds
`libcef_dll_wrapper` with CMake + Ninja, so both must be on `PATH`
(winget `Kitware.CMake`, `Ninja-build.Ninja`).

`libcef_dll_wrapper` is compiled with the static MSVC CRT (`/MT`) — CEF's
sandbox also requires it — so `.cargo/config.toml` sets
`target-feature=+crt-static` for Windows targets. Do not flip Windows back to
the dynamic CRT without changing the CEF wrapper build too.

## Feature flag

`cef-engine = ["dep:cef"]`, **on by default**. Plain `cargo run` / `cargo
test` / CI builds CEF. UI-only iteration uses `cargo check` /
`cargo run --no-default-features` (no CEF compile; Browser tile shows the
install state). The MSRV job also uses `--no-default-features` because the
CEF toolchain needs the pinned compiler.

## Runtime paths

- `CefSettings.root_cache_path` / `log_file`: `<data dir>/cef/`. Profile
  cookies (including Cloudflare clearance) persist there.
- CEF resources/locales: the distribution directory resolved by
  `cef::sys::get_cef_dir()` (`CEF_PATH` or build `OUT_DIR` for dev).
- Packaging (phase 5): the optional `BrowserEngine` MSIX stores CEF under
  `cef\`. New standalone/portable packages are exe-only and install the engine
  into the `%APPDATA%\sdsc-utils` DLC store. The resolver checks the package
  path, the APPDATA store, then a legacy sidecar before the build directory.

## Known gaps

- **Sandbox off**: `CefSettings.no_sandbox = 1` in the dev backend; enabling
  it needs the Windows bootstrap/helper path and the static CRT (already in
  place).
- **History is canonical**: `GetNavigationEntries` snapshots replace the
  URL-change inference; the UI stack is a projection. Selector jumps resolve
  the CDP entry id and call `Page.navigateToHistoryEntry` (exact index,
  skippable entries addressable, forward tail preserved); L1/R1 remains one
  `GoBack`/`GoForward` step. Favicons use CEF `DownloadImage` for HTTP(S)
  (Chromium cache/network stack; `is_favicon` disables cookies), with the
  local `favicon.rs` decoder as the `data:`/failure fallback and
  `/favicon.ico` fallback.
- **Accelerated OSR not wired**: L1 CPU `OnPaint` only; `OnAcceleratedPaint`
  shared-texture import is the L2 performance step.
- **macOS/Linux untested** for the CEF backend.
- [wgpu-atlas-crash.md](wgpu-atlas-crash.md) Crash D (display sleep → surface
  loss → PS button → atlas panic) remains a separate recovery gap.
