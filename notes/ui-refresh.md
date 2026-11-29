# UI refresh (1.7.0): immersive language everywhere

**Status:** in progress. **When to read:** restyling popup, Settings, toasts; theme tokens; window corners/transparency. Index: [README.md](README.md).

Goal: bring the tray popup, Settings (configure), toasts up to the visual language of Launcher ([launcher-immersive.md](launcher-immersive.md)) without regressing its behavior.

## Locked decisions

1. **Backend: Vulkan preferred, DX12 fallback.** `WGPU_BACKEND=vulkan,dx12` is set at boot when unset (`src/platform/wgpu_diag.rs`, `PREFERRED_BACKENDS`). wgpu-core inits HALs Vulkan → DX12 and stable-sorts adapters by device type, so Vulkan wins for the same GPU; if Vulkan is absent or cannot present to the surface, `request_adapter` falls through to DX12 itself. A user `WGPU_BACKEND` always wins. Boot predicts the selected backend with the same sort (no surface) and exposes `wgpu_diag::alpha_composite()`. Grep: `wgpu-diag: predicted adapter`.
   - `alpha_composite() == true` → transparent windows, custom radius, `CornerPreference::DoNotRound`.
   - `false` (DX12/GL fallback) → opaque windows + `CornerPreference::Round` (DWM; Windows 11 only, Windows 10 stays square). Same in-window glass; only the outer corners differ.
   - Must re-run Settings → Diagnostics → window stress test (debug builds) after each window-surface change; check `app.log` for `PANIC` / atlas lines ([wgpu-image-atlas-crash.md](wgpu-image-atlas-crash.md)).
2. **Window sizes may grow.** Settings ~720×520 (from 420×400); Launcher may grow too.
3. **Font:** keep iced's default font. Hierarchy comes from size/weight/color only.
4. **Utility-window backdrop: nearly static.** Ambient shader with frozen (or ~2 fps) time in popup / Settings; no continuous redraw from idle utility windows. Full-motion ambient stays Launcher-only.
5. **Per-window clocks (refresh work order).** High-frequency visuals own a pull-model widget clock (`Shell::request_redraw_at` / canvas/shader `Action::request_redraw_at`) instead of a global iced subscription: Launcher ambient (`AmbientProgram::animate`) and ken-burns (`BackdropArt`), Browser cursor/scroll (`BrowserAppState::needs_frames`), toast slide, OSK input (`OskSurface`), and spinners. A global `time::every` still rebuilds every window, so keep those for real state only. Idle checks: `python scripts/qa_idle_redraw.py --assert`.

## Immersive language (source of truth)

- Backdrop: `AmbientProgram` + `VignetteProgram` (`src/ui/shader/`), never flat fills.
- Glass islands: `theme::immersive_island_radius` — `darken(BASE_BG, 0.55) @ 0.58`, hairline `LINE @ 0.28`, large radii, concentric nesting (inner = outer − pad).
- Separation by spacing/islands; no rules or list separators.
- Selection: neutral wash (`INK @ 0.05`) + bold title, not accent fill.
- Type: 18px+ titles, muted 13px meta; strong size contrast.
- Motion: ease-in-out veils, `WidthReveal`, staggered slide-in/out chips, crossfades; 32 ms frame-dt cap.
- Hints: PS face glyphs in floating capsules.

## Reduced motion

Launcher settings → Immersive → **Reduced motion** (`System` default / `On` / `Off`, persisted as `reduced_motion` in `prefs.json`, `snake_case`). Policy: **movement vs opacity**. When the effective gate is on, all *movement* snaps — travel/slide offsets to 0 (`motion::movement_offset`), zoom scales to 1 (`motion::movement_scale`), chase durations to 0 — while *opacity* (fades, dims, veils, position-bar `OPACITY_MS`, popup stagger fades) keeps its clocks. Gated today: compact carousel (`request_slide` snap), immersive strip chase (`STRIP_ANIM_MS`, incl. the position-rail section chase), settings drawer (`DRAWER_ANIM_MS`; compact modal already instant), position-bar show/hide slide (`FADE_MS`; `OPACITY_MS` kept), layout-transition travel (fade kept, nav unblocks), chrome-status stack reflow + `ExitRight` travel (`CHROME_STATUS_EXIT_TRAVEL_PX`; exit fade kept), backdrop ken-burns pose (frozen at Cover/centered; selection crossfade kept), face-glyph press glide (snapped, end states identical). Untouched by design: enter/exit veils, cold black, idle/sleep dims, art crossfades, spinners, toast slide-in (functional: carries the card into view).

Per-OS probe (`motion::system_animations_enabled`): Windows reads the real toggle — Settings → Accessibility → "Show animations" via `SystemParametersInfo(SPI_GETCLIENTAREAANIMATION)`; a failed probe falls back to full motion so an API error can never freeze the UI. macOS/Linux have no equivalent probe and report animations **off**, so `System` means reduced motion there. `Off` always animates; `On` always reduces. State carries the resolved bool (`State::reduced_motion`, synced per-update + per LauncherFrame + on snapshot/apply via `sync_reduced_motion`, which also settles in-flight chases when enabling).

## Legacy gaps (pre-refresh)

`RADIUS` 2 / `RADIUS_SM` 1 (0 on chips, toasts, tabs); 1px `framed` LINE outline + header rules + list separators; flat `BASE_BG`/`CONTENT`; accent-blue selection (tabs/chips @ 28%); stock checkbox/slider/pick_list/scrollbar; 12–14px type; no motion outside the toast slide; Settings 420×400 with a 120px sidebar; Launcher prefs duplicated between `configure/mod.rs` and `start/settings.rs`.

## Screenshot / review tooling (debug builds)

`SDSC_DEBUG_OPEN=popup|settings[:launcher|notifications|toast|lightbar|analytics|diagnostics]|launcher|toast` (comma-separated) opens those windows ~1.5s after boot (`Message::DebugOpen`). Setting it enables **quiet mode** (`platform::debug_quiet`); `SDSC_DEBUG_QUIET=1` also enables quiet on its own (so an automated auto-open still stays hidden): windows are created hidden, shown with `SW_SHOWNOACTIVATE` + `WS_EX_NOACTIVATE`, and placed fully outside the virtual desktop (`layout::{focus_window, show_window, move_window}` → `win32::move_offscreen`). Offscreen windows stay `WS_VISIBLE` so Win32 paints and screenshots work, but nothing is displayed. Set `SDSC_DEBUG_OFFSCREEN=0` for manual quiet QA on the first secondary monitor (`win32::move_to_secondary_monitor`). UI sounds, UI haptics, and pad input to the shell are off. Set `SDSC_DEBUG_QUIET=0` to keep the auto-open while using normal focused windows (the install QA console's manual mode). Set `SDSC_DEBUG_INPUT=1` to keep quiet placement/focus behavior but accept pad edges; `SDSC_DEBUG_INPUT=0` explicitly drops pad edges even outside quiet mode. Safe to run while a game owns the primary monitor. All window focus / move / show in `app/mod.rs` must go through those `layout` helpers (they are plain `gain_focus` / `move_to` / `set_mode(Windowed)` outside quiet mode).

Pixel proofs live in `scripts/`: `qa_browser_visual.py` (page), `qa_browser_grid.py` (tabs), and `qa_home_visual.py` (Home card, Home Settings, and a frozen entrance pose). Replay `screenshot` steps accept `target` (`home`, `browser`, `launcher`, `popup`, `settings`, `osk`), `label`, and `delay_ms`; `{"settle": false}` on the preceding step skips its settle gate. `SDSC_DEBUG_SHELL_PROGRESS=0..1` freezes the shell screen at that entrance pose for a deterministic transition frame (debug only). Shots land in `<data>/shots/shot-<label>-<ms>.png`.

## Phases

- [x] **0a Backend switch** — Vulkan-first with DX12 fallback + `alpha_composite()` prediction.
- [x] **0b Foundations (no visual change)**
  - `src/ui/motion.rs`: easing (`ease_out/in/in_out_cubic`), `progress_linear`, `advance_capped`, `MAX_FRAME_DT(_MS)` = 32, durations `FAST_MS` 100 / `BASE_MS` 280 / `SLOW_MS` 450. `start::mode` and `layout` delegate (public names kept); constants equal to a motion value now reference it. Toast slide stays 250 ms.
  - `src/ui/reveal.rs`: `WidthReveal` moved from `ui/start/`.
  - `theme.rs` tokens: `radius::{SM 8, MD 12, LG 16, XL 20, PILL}`, `type_scale::{CAPTION 11, META 13, BODY 14, TITLE 18, HEADING 24, DISPLAY 32}` (BODY kept at the app's existing 14, not 15), `GLASS_FILL`, `GLASS_HAIRLINE`, `SELECT_WASH`. `glass(radius)` / `glass_row(selected, radius)` are the shared island + row styles; `immersive_island*` delegate. Legacy `RADIUS`/`RADIUS_SM` remain for unconverted chrome.
  - Form-control styles (defined, applied from Phase 1+): `theme::toggle` (iced `toggler`), `theme::slider`, `theme::pick_list` + `theme::pick_list_menu`, `theme::scrollbar`. Launcher settings drawer also uses stock `toggler`/`slider`, so both settings surfaces adopt these together.
  - `src/ui/backdrop.rs`: `backdrop()` / `with_backdrop(content)` — ambient at `FROZEN_TIME` 0.0 (immersive's first frame, breath mid-swing) + vignette `VIGNETTE_STRENGTH` 0.35 (immersive stage uses 0.55). No continuous redraw.
  - **Shared now:** face-glyph hints live in `src/ui/face/` (message-generic) and are reused by Launcher, Launcher Settings, and Home controller dock rows. Glass *tiers* beyond `GLASS_FILL` get defined in Phase 1 once they can be judged on screen.
- [ ] **1 Window chrome** — drop `framed` outline + header rule; corner strategy per `alpha_composite()`; backdrop + spacing. Stress-test.
- [ ] **2 Tray popup** — dock-style glass rows (bigger ring, 18px title, muted meta), pin toggle replaces Remember checkbox, quieter actions, empty state, staggered row entrance.
- [ ] **3 Toasts** — rounded glass card, accent glow instead of 3px rail, optional dwell bar; align with immersive composite toast ([windows-toast.md](windows-toast.md)).
- [x] **Home overlay** — full-cover dim scrim, centered compact card,
  icon-first tiles (large glyph + title, no subtitles, no header/X), app
  management grid with per-app Install/Uninstall/Info popup and dimmed
  uninstalled entries. Launcher/Browser are mutually exclusive.
- [ ] **4 Settings** — ~720×520, floating glass sidebar with icons + pill selection, grouped glass cards, toggles/sliders, lightbar editor polish (rounded bar, round handles, tinted controller preview); share rows with `start/settings.rs`.
- [x] **5 Launcher** (compact removed; single fullscreen console stage — superseded).
- [ ] **6 Polish** — icon stroke consistency, hover/press micro-motion, focus rings, README screenshots, CHANGELOG.

## Risks

GPU/power from backdrops in background windows (hence nearly static); per-window shader pipelines + atlas creation; DWM rounding absent on Windows 10; `clippy -D warnings`; `start/view.rs` (~8.6k lines; `list.rs` split out) refactors kept separate from restyles.
