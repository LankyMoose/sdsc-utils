# Rendering and visual motion — current contract

**Status:** current · **Last verified:** 2026-12-09 (DataInput pull-model rename)
**When to read:** adding a per-window clock, animated widget, cursor/scroll
consumer, shader, theme token, transition, or transparency/backend behavior.
**Owns:** `src/ui/pull.rs`, `src/ui/motion.rs`, `src/ui/theme.rs`,
`src/ui/shader/`, `src/ui/backdrop.rs`, `src/ui/browser/cursor_surface.rs`,
`src/platform/wgpu_diag.rs`, `src/platform/redraw_stats.rs`
**Open work:** [ui-refresh.md](../work/ui-refresh.md),
[browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md)
**Deep detail:** [tracing.md](../reference/tracing.md),
[wgpu-atlas-crash.md](../reference/wgpu-atlas-crash.md)

## Pull model

Anything that is a function of elapsed time is advanced from `now` on that
surface's clock. Input edges carry **discrete actions** and **wake-ups** only;
they are not the integrator for analog state.

| Concern | Owner | Don't |
|---|---|---|
| Latest pad value | `InputHub` snapshot (`latest_reading`) | Reconstruct held state from the edge stream |
| Button taps / PS / mode changes | `InputEvent` edge stream | Send analog samples as UI messages |
| Pose, decay, velocity, ken-burns | Surface clock (`FrameDemand`) | Accumulate `dt` in an app message handler |
| Window placement / union size | One geometry helper | Duplicate constants between create/remount |
| Discrete surface updates | `Message` | Repaint globally at 60 Hz |

Primitives:

- `ui::pull::FrameDemand` — `Idle` / `Now` / `At(Instant)`; maps to
  `Shell::request_redraw*`, shader `Action`, or canvas `Action`. Use it for
  every per-window clock request.
- `ui::motion::Timeline` — wall-clock segment with pause support; pose is
  derived, never accumulated.
- `InputHub::latest_reading(max_age)` — preferred live pad reading. A stale
  snapshot is neutral.
- `HoldTracker::progress_at(now)` — release decay derived from `released_at`;
  `NavBank::hold_progress(now)` pulls it without mutating.
- `ui::layout::toast_window_size()` — single source for toast create/remount;
  the union window must stay tall enough for both slide extremes.
- `ui::browser::cursor_surface::CursorSurface` — owns the Browser cursor clock:
  pulls the latest pad snapshot, advances `CursorHandle`, sends CEF
  pointer/scroll commands, and requests vsync redraws only while the ring pose
  changes (or a docked stick is inside the break-grace window).

Frame clocks:

- Widgets: `FrameDemand::next(now).request(shell)` while moving, then `Idle`.
- Shader/canvas: `FrameDemand::...into_program()` / `into_canvas()`.
- App-level `iced::time::every` is only for real global state (the session tick)
  or a window whose **entire** surface is animating. Prefer a widget clock so
  hidden windows never subscribe.
- Gate a hold/cursor clock on the model's own activity (`needs_frames`,
  `hold_animating`), not on raw pad edges.
- Warm hidden windows still get `view` builds. Return cheap empty content when
  the surface is closed (data input) instead of rebuilding its full layout.
- Overlays shown with raw `ShowWindow(SW_SHOWNOACTIVATE)` must hide with raw
  `host::hide` (`hide_overlay_without_activate`); `set_mode(Hidden)` no-ops
  because winit still thinks the window is hidden. Event-driven close helpers
  must **return** the hide `Task`; never `let _ = close_data_input(...)`.

## Cursor integration

- D-pad cursor nudges reset the clock at the jump and integrate at most
  `browser::cursor::MAX_CURSOR_DT` (32 ms). A canvas waking from idle must not
  treat the pre-press gap as flight progress.
- The Browser D-pad repeat is 180 ms, longer than the 150 ms nudge, so a held
  direction lands each hop instead of retargeting mid-flight.
- Continuous cursor/scroll state comes from the latest HID snapshot, never from
  reconstructed `PadInput` edges.
- The pull-model data input and Browser cursor must keep `msg.pad_input` /
  `msg.browser_frame` at 0 while input is merely held.

## Shader and layer rules

- **Shader primitives are backdrop-only.** `iced::widget::shader` primitives
  render after quads within a layer and blend with `REPLACE`; never put one
  inside a card next to borders/content.
- Card fills must be `Background` colors/gradients so they clip, fade, and
  transform with the card.
- Use one shared backdrop (`ui::backdrop::backdrop()` / `with_backdrop`) rather
  than flat fills or a second ambient owner.
- The demo/utility backdrop is frozen (or ~2 fps); full-motion ambient is
  Launcher-only. Do not run continuous ambient in popup/Settings.
- Glass islands: `theme::immersive_island_radius` (`darken(BASE_BG, 0.55) @
  0.58`, hairline `LINE @ 0.28`, large radii, concentric nesting). Separation is
  spacing/islands, not rules.
- Selection is a neutral wash (`INK @ 0.05`) + bold title, not accent fill.
- Type: 18 px+ titles, muted 13 px meta; hierarchy from size/weight/color, not
  a new font.
- Hints use PS face glyphs in floating capsules; shared widgets live in
  `src/ui/face/`.
- Icon dimming uses `Svg::opacity`; the rasterizer ignores SVG tint alpha.

## Reduced motion

Launcher Settings → Immersive → **Reduced motion** (`System` default / `On` /
`Off`, persisted as `reduced_motion` in `prefs.json`).

- Policy is **movement vs opacity**: movement snaps (travel/slide offsets to 0,
  zoom scales to 1, chase durations to 0) while opacity fades/dims/veils keep
  their clocks.
- Gated: compact carousel, immersive strip chase/position rail, settings drawer,
  position-bar show/hide slide, layout-transition travel, chrome-status reflow,
  backdrop ken-burns pose, face-glyph press glide.
- Untouched: enter/exit veils, cold black, idle/sleep dims, art crossfades,
  spinners, toast slide-in.
- Per-OS probe (`motion::system_animations_enabled`): Windows reads
  `SPI_GETCLIENTAREAANIMATION`; failure falls back to full motion. macOS/Linux
  report animations off, so `System` means reduced motion there. `Off` always
  animates; `On` always reduces.

## Backend and transparency

- Windows boot sets `WGPU_BACKEND=vulkan,dx12` when unset. Vulkan is preferred;
  DX12 is the fallback. A user `WGPU_BACKEND` always wins.
- `wgpu_diag::alpha_composite()` predicts whether transparent windows will
  composite. `true` → transparent windows, custom radius,
  `CornerPreference::DoNotRound`. `false` → opaque windows,
  `CornerPreference::Round` (DWM; Windows 11 only).
- After any window-surface change, re-run Settings → Diagnostics → window stress
  test and check `app.log` for `PANIC` / atlas lines. See
  [wgpu-atlas-crash.md](../reference/wgpu-atlas-crash.md).
- The OSR texture is `Rgba8Unorm` (not sRGB); iced's target is plain Unorm.
- Transparent windows under DX12 can go black; Vulkan-first is the chosen
  mitigation. Do not change backend preference without a visual + stress test.

## Idle verification

Log paths and the full symptom index are in
[logs.md](../reference/logs.md). `SDSC_DEBUG_REDRAW=1` writes `ui-redraw:`
snapshots to `app.log`; search them with
`python scripts/logs.py find "ui-redraw" --source app`.

```bash
python scripts/qa_idle_redraw.py --scenario osk
python scripts/qa_idle_redraw.py --scenario toast
python scripts/qa_idle_redraw.py --scenario launcher --assert
python scripts/qa_idle_redraw.py --scenario browser --assert
python scripts/qa_browser_cursor.py
```

`SDSC_DEBUG_REDRAW=1` makes `src/platform/redraw_stats.rs` log per-window
`view.*`, `redraw.*`, and `msg.*` counters every 2 s. Compare the last two
snapshots; a static surface should show 0 messages/redraws, not a low-rate tick.

## Checklist for a new animated surface

1. Can the pose be derived from `started + now`? Use `Timeline`.
2. Does it need continuous input? Read the latest snapshot, not edges.
3. Does it need a redraw? Request `FrameDemand` from the widget/program.
4. Is it hidden? Do not subscribe or request frames.
5. Does it own a window? Derive create, remount, and hit-test geometry from one
   helper.
6. Add an idle QA assertion and a "held input with no new edges" unit test.

## Do not regress

- No new global `iced::time::every` for visual-only work.
- No `dt` accumulation in message handlers; pose is derived.
- No shader primitive inside a card.
- No second backdrop owner; no continuous utility ambient.
- No cursor integration from `PadInput` edges; cap at `MAX_CURSOR_DT`.
- No removal of the 500 ms cursor-hide tick; it owns pointer hiding, not page
  paint.
- Reduced motion snaps movement, keeps opacity.
