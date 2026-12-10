# Shell, Home, and Launcher — current contract

**Status:** current · **Last verified:** 2026-12-09 (Home Keyboard/Dictation tiles, pre-shell foreground)
**When to read:** changing the shared fullscreen window, PS/Circle screen
behavior, Home, Launcher, focus recovery, the shell cursor, the backdrop, toast
hosting, screen transitions, or shell-level raw-key routing.
**Owns:** `src/app/shell.rs`, `src/app/home.rs`, `src/app/launcher.rs`,
`src/ui/home/`, `src/ui/launcher/`, `src/ui/layout.rs`,
`src/ui/cursor_hide.rs`, `src/ui/toast/`
**Deep detail:** [launcher-immersive.md](../reference/launcher-immersive.md),
[toast-troubleshooting.md](../reference/toast-troubleshooting.md)
**Open work:** [browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md)
(remaining compositor/pixel proof), [ui-refresh.md](../work/ui-refresh.md)
(theme phases)

## The one-window model

Home, Browser, and Launcher are **full-screen peers in one physical shell
HWND**. `src/app/shell.rs` owns the window; `home_window` / `browser_window` /
`launcher_window` are aliases for the active mode only.

- PS is a **hide/resume toggle**. While a shell screen owns the pad, PS hides
  the warm window to the desktop; the next PS shows the same window and mode.
  No create/destroy, no deferred resume. A PS-suspended universal input
  session resumes verbatim instead (draft, caret, suggestions intact).
- Circle from Launcher returns Home. In Browser, Circle opens the tabs view;
  a second Circle returns Home. Home is never an overlay on a running managed
  app.
- Mode switches happen in place: `ShellAnim` fades the outgoing card out, then
  the queued `pending_shell_mode` enters the next screen. `ShellBackdrop` is the
  one scrim timeline for that window.
- Input priority is **Home → Browser → Launcher**. The active screen owns its
  own pad bank; do not let a lower screen see presses.
- Shell-level raw keyboard dispatch lives in `on_shell_raw_key` (`app/shell.rs`):
  it routes by active shell mode to Home, Browser, or Launcher key handlers.
- The shell is **topmost in every mode while visible**. Raw show/hide bypasses
  winit's visible flag, so the present pass uses the Win32
  `force_shell_foreground` (not `window::gain_focus`). A 250 ms lost-present
  fallback re-presents, and a 300 ms focus fallback re-focuses. Do not remove
  either fallback or revert to `gain_focus`.
- Keep the **warm HWND**. A hidden shell must hold its hidden/exit pose, never
  fall back to a settled `full` pose in the warm surface. The generation gate,
  draw epoch, and hidden render state landed in `88768a5`; the remaining
  Windows compositor/pixel-proof work is tracked in
  [browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md).

Do not reintroduce a window per screen, a second backdrop owner, or a second
toast host.

## Screen behavior

### Home

Home is the PS hub and app switcher. It is a full-screen peer of Launcher and
Browser, not an overlay on top of them.

- The card is compact and icon-first: branding header, Launcher/Browser/
  Keyboard/Dictation tiles, and action hints. The controllers live in the right-hand dock. The Browser
  tile stays visible; a missing engine shows an inline Install state, and
  Triangle opens its actions/Info popup. The Dictation tile mirrors the
  Browser tile exactly when its DLC is missing: dimmed tile + download
  badge, `Install` first in its menu, `Not installed` status (`tile_dimmed`
  covers both; Keyboard is the only always-live tile). Circle/Esc on the
  info view steps back to the app's action menu with Info refocused
  (Cross is inert there); menu and info entry/exit each own exactly one
  Action cue.
- Home opens on PS, on auto-open, from Circle out of Launcher, or from Circle in
  the Browser tabs view.
- Home is raised above Settings/popup while visible. The shared shell itself is
  kept in the **topmost band in every mode** (`shell_level_task`), and the toast
  is raised last above every shell surface, so a borderless game cannot cover
  Launcher/Browser either. Topmost still loses to exclusive-fullscreen scanout
  (best-effort only).
- Home Settings owns Auto open, UI sound/haptics, and the standalone app-install
  download cap. Auto open is not a Launcher-drawer setting.
- **Auto-open** targets Home: pref `auto_open` (`Never`/`Bluetooth`/`Any`,
  default `Any`), toast-first latch (`AfterToast::OpenHome`), one-miss hold,
  short-arrival suppression, PS-chord suppression, and `WindowClosed` retry.
  Intentional power-off skips the next connect cooldown only when that pad was
  the sole live controller. See
  [toast-troubleshooting.md](../reference/toast-troubleshooting.md).
- **Pre-shell foreground:** when Home opens over a hidden shell, the current
  foreground HWND is remembered. Universal commits restore it and auto-paste
  (legacy quiet path); immediate universal input restores it per keystroke
  instead and types directly. If no shell/overlay owns the screen the paste
  is skipped and the clipboard stays available for a manual paste.
- Home is controller/keyboard only. Clicking the backdrop acts like Circle.

### Launcher

Launcher opens directly as a borderless primary-monitor cover.

- The reopen chord is fixed **PS**; while open, another PS release closes it.
  Circle/Escape closes after unwinding modals/drawer. A successful game launch
  closes Launcher so a topmost cover cannot sit above the game.
- Enter ceremony: paint the cover under a solid veil, lift the veil after splash
  art syncs or the 3 s art-hold timeout, then ease ambient → splash. Do not
  re-black the chrome after it becomes ready.
- Immersive idle/sleep: a shared activity stamp drives dim then full black.
  While asleep, pad input may only start wake; nav/launch/cancel/haptics/sounds
  stay gated until active and the dim transition completes.
- Launcher Settings is an in-window right-hand `WidthReveal` drawer. Overlay
  priority: settings → manual_add → replace_confirm → edit → close. Only the
  active surface lights face/Options hints (`HintPressOwner`).
- The Launcher view **never scales or resizes** during a shell transition; it
  fades only (black veil driven by the shared panel alpha).
- Art pipeline: selected hero/list first, then selected backdrop, then near
  strip heroes, then prefetch. A superseded job is kept and run next; close
  cancels jobs but keeps caches. Process exit wipes caches.
- The full entertainment clock (ambient/ken-burns, chrome status, idle) is
  detailed in [launcher-immersive.md](../reference/launcher-immersive.md).

## Backdrop, cursor, and focus

- **One backdrop contract.** A click outside the active card performs the same
  action as PS: dismiss the current shell screen to the desktop. It never
  closes an inner settings/modal panel. This applies to Home, Home settings,
  Browser page, Browser tabs, and Launcher.
- **One cursor state.** `shell_cursor_hidden` is applied by
  `ui::cursor_hide::force_cursor` to Home, Browser, and Launcher. Mouse activity
  (`ShellCursorActivity`) shows it; a 2 Hz `ShellCursorTick` hides it after
  `SHELL_CURSOR_IDLE_HIDE`. Never unhide in a screen mode-switch path;
  `shell_opening` and the switch helpers keep it hidden across swaps.
- Hiding the warm shell for the desktop restores the pointer during the exit
  fade (or immediately for Launcher). The HWND is never destroyed for a shell
  transition, so there is no `ShowCursor(FALSE)` teardown leak.
- Automated sessions never hide the host cursor.
- Focus recovery: raise/focus the shell first, then the toast. Do not raise the
  toast every frame; event-driven raises only (placement, Resting, shell
  open/focus).

## Toast hosting

The toast is part of the shell surface contract, not a separate window stack.

- **Do not demote** the toast to `HWND_NOTOPMOST` when Home/Settings/popup are
  open.
- **Do not raise** the toast every `ToastFrame`; that causes z-order churn and
  present starvation.
- While a full-screen host (Launcher/Home) is visible, hide the toast HWND and
  draw the same card inside the host (`immersive_toast_overlay`). On host close,
  remount/show the HWND at the fixed target position.
- The toast HWND is fixed at `placement.target_y`; the slide is a draw-time
  content offset driven by the machine's wall clock. `ToastFrame` is subscribed
  only while the machine is not resting. Expiry is the one-shot
  `ToastDismiss(generation)` task.
- Reuse one toast HWND; on handoff skip hide and remount (±1 px resize +
  `RedrawWindow`). `PlaceToast` is generation-guarded.
- Toast phases: `Placing → SlidingIn → Resting → SlidingOut`. Placing is
  event-only; there is no placing wall-clock failsafe. Do not put the toast on
  another thread.
- Auto-open is immediate: the session strips the Connected card on 0→1
  auto-open and opens Home at once. The `AfterToast::OpenHome` latch remains as
  a second layer for service-race leftovers. A mid-toast 1→0 clears the latch.
- See [toast-troubleshooting.md](../reference/toast-troubleshooting.md) for the
  z-order/remount/connect-race history.

## Cues and transitions

- Cue semantics, one-cue-per-action, and domain-silence rules are defined in
  [navigation.md](navigation.md). Shell reducers route through
  `App::apply_move_outcome` / `apply_action_outcome` / `apply_nav_cue`; never
  call `play_ui_cue` directly.
- **One screen-transition routine.** Home, Browser, and Launcher enter/exit
  through one shell path. The outgoing card fades before the incoming card
  enters. Preserve the warm HWND, topmost/foreground fallback, and one backdrop
  owner.
- Home settings dropdowns are overlays: opening one must not move any row or
  the card. Reuse the Launcher settings overlay/geometry pattern.
- The first visible shell frame must be the entrance pose; a redraw queued
  before the reveal arm must not satisfy the gate. The gate/draw-epoch/hidden
  state landed in `88768a5`; the remaining compositor/pixel proof is in
  [browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md).

## Diagnostics

Start with [logs.md](../reference/logs.md); resolve paths with
`python scripts/logs.py paths`.

- Shell/Home/Launcher transitions: `app.log` tokens `ui-diag: shell`,
  `ui-diag: PS`, `ui-diag: home open|close`, `shell first present`,
  `shell switch`, `shell reveal armed`, `ui-diag: launcher`.
- `platform.jsonl` carries `screen.home`/`screen.resume` and replay lifecycle.
- Toast hosting tokens are in
  [toast-troubleshooting.md](../reference/toast-troubleshooting.md).
- F9 layout boxes and F10 Browser target/frame dumps are debug-only; F10 shots
  land in `<data>/shots/` with a matching `shot saved` line.

## Verification

```bash
python scripts/qa_home_visual.py          # Home card, settings, frozen entrance
python scripts/qa_browser_visual.py       # Browser page after shell changes
python scripts/qa_browser_grid.py         # tabs view / card transitions
python scripts/qa_idle_redraw.py --scenario launcher --assert
```

- Inspect the PNGs the scripts print, including transition frames.
- `SDSC_DEBUG_SHELL_PROGRESS=0.5` freezes the shell entrance at that pose for a
  deterministic capture.
- F9 toggles layout boxes; F10 starts the Browser target correlator and frame
  dumps. Both are debug-only and non-persisted.

## Do not regress

- One shell HWND, one backdrop owner, no per-screen windows.
- PS release-only semantics (`ChordReleaseDetector` + `consume_ps_release`);
  a held sample can never toggle a screen.
- 250 ms present + 300 ms focus fallbacks and `force_shell_foreground` for the
  shell.
- Warm hidden surface holds the hidden/exit pose, not a settled frame.
- Toast topmost/raise-last rules, event-driven raises, one HWND, no second
  toast thread.
- The shell cursor state stays hidden across mode switches.
- Launcher fade-only during shell transitions; Home/Browser card motion stays.
- Reduced motion snaps movement but keeps opacity fades.
