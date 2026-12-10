# Universal input in the shell window (retire the overlay HWND)

<!-- check-docs: allow-missing -->

**Status:** open · **Last verified:** 2026-12-11 (buffered default + per-app immediate opt-in landed)
**When to read:** moving universal keyboard/dictation out of the dedicated
overlay window into the single shell HWND, changing shell activation,
backdrop, or topmost behavior for input, or touching the PS
suspend/resume path.
**Contracts:** [shell.md](../agent/shell.md) (one HWND, one backdrop owner,
no per-screen windows), [browser.md](../agent/browser.md) (universal
buffer/clipboard/paste, `page_blur` guard), [navigation.md](../agent/navigation.md)
(pad transport is action-first; overlay owns no new subscriptions),
[rendering.md](../agent/rendering.md) (pull clocks, shader-backdrop rules),
[testing.md](../agent/testing.md) (QA matrix).
**Related:** [../reference/logs.md](../reference/logs.md) (trace lanes),
[speech-dlc.md](speech-dlc.md) (history only).

## Problem

Universal input (Home Keyboard/Dictation tiles) renders in a **distinct
overlay HWND**: a bottom-centered 980×360 transparent window, topmost,
no-activate (`src/app/data_input.rs`: `create_data_input_window`,
`show_overlay_without_activate`). The shell window sits hidden behind it.

That split is the source of the whole universal focus dance:

- There is **no shared darkened background**. The overlay is transparent to
  the desktop; the shell scrim is down because Home is closed. The card
  floats over whatever was underneath instead of over our own dimmed shell.
- Showing the overlay requires its **own topmost band management**
  (re-assert `AlwaysOnTop` on open/show/resume) next to the shell's
  `shell_level_task` topmost band — two z-order owners that can disagree.
- Dismiss/resume is a cross-window protocol: PS parks the session into a
  stash (`SuspendedDataInput`), hides one window, and a later PS re-shows
  it (`data_input.suspend/resume`). Circle has to reopen Home as a separate
  step because closing the overlay leaves no shell visible.
- Focus must be *avoided* rather than owned: the overlay exists so the
  game underneath never loses focus (auto-paste restores + Ctrl+V into it).
  Every shell focus fallback (`force_shell_foreground`, 250 ms present +
  300 ms focus fallbacks) is a loaded gun pointed at the session.

Desired end state: universal input renders **inside the single shell HWND**
— card over the shell's own darkened backdrop — with focus moved within
that one window. The shell's existing topmost band then covers input for
free, and Circle/PS/Home become in-window state changes instead of a
two-window protocol.

## Goals

- Universal keyboard and dictation render in the shell window (a shell
  mode or a shell-owned input layer — see decision 3). No overlay-window
  create/show/hide on the universal path.
- The shell scrim stays up behind the card (darkened background, not
  desktop transparency). Backdrop click dismisses, matching the one-backdrop
  contract (click outside == PS).
- Preserve the behaviors the overlay window exists for:
  - The game underneath must not take a focus-loss event while typing
    (no-activate presentation of the shell window for the session;
    decide the exact mechanism — decision 1).
  - Auto-paste still restores the pre-shell foreground and sends Ctrl+V.
  - `page_blur` guard, suggestion strip, caret, shift, layer toggle,
    dictation worker lifecycle, and the PS suspend/resume semantics
    (suspend keeps draft/caret/suggestions/focus; resume restores verbatim
    with topmost re-asserted — re-assert becomes a no-op if the shell band
    already covers it).
- Trace parity: `osk.open/close`, `osk.text`, `osk.enter`,
  `data_input.suspend/resume`, `data_input.universal.copy/paste` keep
  their names and meanings so `logs.py`, `qa_universal_osk.py`, and
  `qa_speech_activate.py` keep working (update only what the window change
  forces: `osk.screenshot` capture target, offscreen geometry). Immediate
  input adds `data_input.universal.send` (per-key, additive) and skips the
  auto-paste leg (keys already landed); quiet runs keep the full legacy
  `copy → close → paste` chain.
- No new iced subscriptions; the pull-model surface keeps owning redraw.

## Non-goals (this work order)

- Field sessions (browser page/URL, launcher manual-add) stay on the
  overlay HWND until universal proves the pattern. Two window paths
  temporarily coexist; do not regress field flows.
- ~~Changing universal commit semantics~~ — superseded 2026-12-10 by user
  decision, then re-scoped 2026-12-11: buffered is the default (draft, OK
  commits, dismiss drops); immediate is a per-app opt-in (`OskDelivery`,
  R3 toggle, Settings default). Quiet runs always buffer. The 12-column
  grid is unchanged.
- A new consent gate, new DLC work, or STT backend changes.

## Current baseline (code)

| Area | Role today |
|---|---|
| `src/app/data_input.rs` | Overlay lifecycle (`create/show/hide`), `SystemDataInput` + `suspended` stash, `entry_preset`, `commit_universal_and_close`, PS dismiss/resume, `apply_data_input_enter`, paste scheduling |
| `src/ui/data_input/surface.rs`, `mod.rs::view()` | The card itself: buffer field, suggestion strip, normalized grid. Pure iced `Element` — host-agnostic and movable |
| `src/ui/layout.rs` | Overlay no-activate/topmost helpers (`show_overlay_without_activate`, `hide_overlay_without_activate`, `overlay_platform_specific`, `WS_EX_NOACTIVATE`/`SW_SHOWNOACTIVATE` via `platform::host`/`win32`) |
| `src/app/shell.rs` + `src/app/home.rs` | One shell HWND, `ShellBackdrop` (single owner), present gate + 250 ms / focus 300 ms fallbacks, `force_shell_foreground`, `ps_resume`, `open_home_inner` (captures pre-shell foreground, clears suspended stash) |
| `src/platform/host.rs`, `win32.rs` | No-activate show/hide primitives the overlay relies on |
| Trace/QA | `osk.open/close/enter/text`, `data_input.suspend/resume`, `osk.screenshot` capture, `pad.ps` replay chord, `qa_universal_osk.py`, `qa_speech_activate.py`, `install-qa.md` console sessions |

## Proposed shape (not a final design)

1. **Shell-window no-activate presentation for universal sessions.** When a
   universal session opens, show the *shell* window with the overlay
   treatment (no-activate + topmost, no foreground steal) instead of
   creating the overlay HWND. On close/resume-to-Home, restore normal
   shell activation. The load-bearing unknown is what the present gate,
   the focus fallbacks, and the toast z-order do when the shell is shown
   but must not activate — spike this first (decision 1).
2. **Input as a shell layer, not a screen.** Render the data-input card as
   a shell-owned layer above a dimmed Home-like backdrop (backdrop stays
   up; backdrop click == PS dismiss per contract). Open question whether
   this is a `ShellScreen::Input` mode or a mode-independent layer like
   the toast overlay (decision 3).
3. **Retire the universal overlay path.** `request_data_input` with a
   preset renders in-shell; field presets keep the overlay window. The
   PS stash can likely shrink to a visibility flag once there is only one
   window to hide/show — but keep the state-restore semantics until the
   pixel proof lands.
4. **Paste/focus path.** Re-verify: pre-shell foreground capture (today in
   `open_home_inner` when nothing is visible), restore + Ctrl+V on commit,
   clipboard fallback. A shell window that never activates should make
   this *more* robust, not less — prove it against a real game window,
   not just the sandbox.
5. **QA + docs.** Retarget `osk.screenshot`/offscreen geometry to the shell
   window, keep trace names, extend `qa_speech_activate.py` (real
   fixtures) with a suspend/resume leg, update `shell.md` (the one-HWND
   invariant gets *stronger*, not weaker), and close this note when the
   overlay window serves field flows only.

## Risks (explicit)

- **Focus fallback steals foreground mid-session.** The 300 ms fallback
  and `force_shell_foreground` exist to recover a lost shell; during a
  no-activate universal session they must stay quiet. If they cannot be
  scoped, the migration is unsafe — this is the go/no-go spike.
- **Present gate / first-present pose.** The gate expects a reveal arm;
  reusing an already-presented shell should bypass it, but verify —
  a stuck gate means a black frame where the card should be.
- **Toast z-order.** The toast raises last above the shell; an input layer
  must not end up *under* a Resting toast or *over* it inconsistently.
- **CEF interplay.** Universal opens from Home with the engine hidden,
  but prove the engine window (separate process) never steals topmost
  during a session.
- **Exclusive-fullscreen games.** Topmost is best-effort there today;
  single-window changes nothing, but do not claim otherwise.
- **Debug-quiet offscreen QA.** Shots and `move_offscreen` target HWNDs;
  retarget carefully or the matrix goes blind.
- **Two paths during migration.** Field keeps the overlay while universal
  moves in-shell; `SystemDataInput.window` vs shell-window ownership must
  stay unambiguous (assert it: universal must never allocate `window`).

## Verification

- Pixel proof: card over the darkened shell scrim (no desktop bleed),
  entrance pose frozen, before/after suspend/resume, Home return on
  Circle. New shots, not assertions on old ones.
- Foreground proof: log the foreground HWND before open, during typing,
  and after Done — the game must never lose it (this is the test the
  overlay window exists to pass; the migration must pass it too).
- Trace parity: `osk.open → text* → suspend → resume → enter →
  universal.copy → close → paste` for the commit path; suspend/resume
  without copy for the cancel path.
- Full matrix green (`scripts/ci.sh` + the QA matrix in
  [testing.md](../agent/testing.md)), plus a *manual* game-focus pass:
  open universal over a real game, type, PS, resume, OK, confirm the
  paste lands in the game and the game never paused.
- `python scripts/check_docs.py` after moving/renaming notes or symbols.

## Suggested implementation slices

1. **Spike (go/no-go):** shell-window no-activate show behind a debug flag;
   log foreground HWND across open/type/suspend/resume/commit; report what
   the present gate and focus fallbacks do. Timeboxed — if the fallbacks
   cannot be scoped, stop and record why.
   **Spike result (2026-12-10, landed behind `SDSC_DEBUG_UNIVERSAL_IN_SHELL=1`,
   default off):** GO with manual legs remaining. Universal presets render as
   an input layer in the Home shell window (scrim + card, backdrop click
   suspends like PS); the overlay HWND is never allocated on this path
   (debug-asserted) and field flows are untouched. Hide-then-show is required
   for focus parity — an in-place switch keeps the stolen Home foreground, so
   the spike snap-hides the closing Home before the no-activate show (exit-fade
   skip is spike UX debt). The prime/arm/present gate runs on open and resume;
   `on_shell_present` / `on_shell_focus_fallback` skip the foreground steal
   while the session is live (fallback suppression is implemented but quiet-mode
   QA disables fallbacks, so it needs a non-quiet manual proof; QA also takes
   the quiet offscreen show path, not the real `show_shell_at_cover`
   no-activate path). Trace parity holds: `data_input.shell_foreground`
   (stage + HWND + shell id) at open/present/suspend/resume/commit/close/paste;
   headless full flow proven (`qqq` + suspend/resume verbatim + OK commit +
   `universal.copy`/`paste` restored, stable HWND, 1920x1080 `osk-shot`). Still
   open: manual game pass (real cover path, fallback suppression, paste into a
   game, exclusive-fullscreen best-effort), Circle-to-Home headless leg, and the
   exit-fade vs snap-hide decision.
   **Backdrop fix (2026-12-10):** the Home->OSK swap keeps the window visible
   with `shell_opening` armed, so `close_home` raises instead of exiting and
   `switch_shell_mode` re-claims Full from Full — no dip. The earlier
   snap-hide experiment is reverted; pre-shell capture is gated on
   `shell_hidden` so the swap never stores the shell as the game.
   **Immediate input (2026-12-10, user decision, now the default):**
   universal sessions send every key via `SendInput` (Unicode text, VK for
   Backspace/Enter/arrows) after restoring the pre-shell game to the
   foreground — real keyboard emulation, no buffering. OK/Enter submits
   (sends Return) + closes; Circle/PS/Esc leave typed text; caret keys move
   the game's caret too; dictation commits type as well. The commit copy
   stays as a manual fallback but auto-paste is skipped (it would
   duplicate). Quiet/automated runs and non-Windows keep the legacy buffer
   path and never inject (headless QA unchanged). Needs a real-game manual
   pass (per mode): buffered focus steal + commit paste; immediate focus
   restore per key, keys landing in chat, no fallback steal.
   **Buffered default + per-app immediate (2026-12-11, user decision):**
   immediate reverts to opt-in — `OskDelivery` (`domain/osk.rs`) resolves
   per app (exe-basename override from the pre-shell HWND, else the global
   `universal_input_default`; quiet/non-Windows always buffer). Buffered
   steals focus (overlay shows activating; in-shell keeps the foreground
   path); immediate keeps no-activate + per-key restore. R3 flips the mode
   in-card and persists the override (global default when the app is
   unknown); flipping buffered→immediate parks the draft as a pinned
   suggestion chip (typing discards it, flipping back restores it);
   immediate mode omits the buffer row. Browser hosts stay Immediate
   (live), Launcher stays Buffered. Home Settings → Text input owns the
   default dropdown + overrides clear.
2. **Backdrop + dismiss:** scrim stays up for universal; backdrop click ==
   PS dismiss; Circle/PS/Home flows unchanged in meaning.
3. **Session wiring:** preset opens render in-shell; `suspended` shrinks
   toward a visibility flag; `show_data_input_window` becomes shell-show
   for universal (field keeps the overlay path).
4. **Paste/focus hardening:** re-prove restore + Ctrl+V against a real
   game window; keep the clipboard fallback.
5. **QA + docs + cleanup:** retarget screenshots, extend the activate
   script with a suspend/resume leg, update `shell.md`/`browser.md`,
   remove universal's overlay-window use (keep the code for field).

## Open questions

1. **Mechanism for no-activate shell:** `WS_EX_NOACTIVATE` on the shared
   HWND for the session duration, or a separate topmost scrim/card window
   (which would just be the overlay again under a new name)?
2. **Mode vs layer:** `ShellScreen::Input` mode, or a mode-independent
   input layer like the toast overlay? (Favors layer: Home stays the
   "screen" underneath for Circle-to-Home and auto-open accounting.)
3. **Field flows:** migrate later in a follow-up, or keep the overlay
   HWND permanently for field input?
4. **Which games actually pause on focus loss?** The load-bearing reason
   for no-activate — name one to test against, or downgrade the
   requirement to "don't steal focus on open" and simplify.
5. **Pre-shell capture point:** `open_home_inner` captures when nothing is
   visible — with the shell reused, does the capture point move to
   session open? (It must still be the *game*, never the shell itself.)
