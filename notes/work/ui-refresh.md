# UI refresh — remaining phases

**Status:** in progress · **Last verified:** 2026-11-30 (`ea74ac7`)
**When to read:** restyling the tray popup, Settings, toasts, or finishing the
1.7 immersive-language pass. Current theme/motion/backend rules are in
[rendering.md](../agent/rendering.md); do not re-derive them here.

## Landed

- Vulkan-first backend with DX12 fallback + `alpha_composite()` prediction.
- Motion/reveal/token foundations: `ui::motion`, `ui::reveal`, `theme` radius /
  type scale / glass / selection tokens, shared face glyphs, frozen utility
  backdrop.
- Home overlay (full-cover scrim, compact icon-first card, app actions).
- Launcher single fullscreen stage (compact carousel removed).

## Remaining

1. **Window chrome** — drop the `framed` outline + header rule; apply the corner
   strategy from `alpha_composite()`; backdrop + spacing. Re-run the window
   stress test after surface changes.
2. **Tray popup** — dock-style glass rows (bigger ring, 18 px title, muted meta),
   pin toggle replacing the Remember checkbox, quieter actions, empty state,
   staggered row entrance.
3. **Toasts** — rounded glass card, accent glow instead of the 3 px rail,
   optional dwell bar; align with the immersive composite toast.
4. **Settings** — ~720×520, floating glass sidebar with icons + pill selection,
   grouped glass cards, toggles/sliders, lightbar editor polish (rounded bar,
   round handles, tinted controller preview); share rows with Launcher settings.
5. **Polish** — icon stroke consistency, hover/press micro-motion, focus rings,
   README screenshots, CHANGELOG.

## Risks

- GPU/power from backdrops in background windows; keep utility ambient frozen or
  ~2 fps.
- Per-window shader pipelines + atlas creation; re-check the atlas crash
  scenario after each surface change.
- DWM rounding is absent on Windows 10; custom radius needs alpha.
- `src/ui/launcher/view.rs` is large; keep refactors separate from restyles.
- `clippy -D warnings` is active; no unjustified allows.

## Verification

Inspect the PNGs from `qa_home_visual.py`, `qa_browser_visual.py`,
`qa_osk_visual.py`, and `qa_idle_redraw.py`. Visual work is not proved by
`cargo test`.
