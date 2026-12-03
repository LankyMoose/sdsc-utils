# Work order: browser frame cadence + shell reveal presentation

**Status:** partially landed (`88768a5`) · **Last verified:** 2026-11-30 (`8e0d7f5`)
**Baseline:** `60c943a` (investigation) · **Landed:** `88768a5` (2026-11-28)
**When to read:** fixing Browser frame cadence with an idle cursor, or a
first-visible PS frame that shows a settled pose before the entrance.
**Contracts:** [browser.md](../agent/browser.md),
[shell.md](../agent/shell.md), [rendering.md](../agent/rendering.md),
[testing.md](../agent/testing.md).
**Out of scope:** phase 3 security, ad filtering, tab-state refactors, unrelated
shell feedback.

## Current state

Landed in `88768a5`:

- **BF-1:** `EngineEvent::FrameReady` wakes the UI on CEF paints;
  `qa_idle_redraw.py` asserts an animated page presents at display rate.
- **RV-2:** generation-tagged `ShellRedraw`, hidden render state, draw epoch,
  one entrance-clock start at arm, and the pre-arm/stale-generation tests.
- **QA:** repeated-PS QA asserts `source=redraw`, matching generation, and
  `draw_epoch > arm_draw`.

Remaining:

- If hardware still shows the stale composited surface after the gate, add one
  Windows compositor flush/cloak step around `show_shell_at_cover` (e.g.
  `DwmFlush` after paint, before the cover move). Exact placement is not
  settled.
- Add a first-visible **pixel** capture; the current QA is log-derived and
  cannot prove what was composited.

## 1. Symptoms

1. Browser page animation/video drops to a few fps when the pad cursor is
   idle. Cursor movement restores smoothness, which masks the frame-delivery
   bug.
2. A PS open sometimes presents the previous settled shell frame for one
   frame, then resets and plays the entrance. The existing REV-1 trace and
   `qa_browser_grid.py` pass because they assert handler-computed values, not
   the presented frame.

## 2. Findings (pre-`88768a5`, historical)

These describe the tree at the time of the investigation. Keep them for
rationale; do not treat the line refs as current code.

### BF: CEF paints do not wake the UI

- `SdscRenderHandler::on_paint` only writes `FrameSlot`
  (`src/browser/cef_backend.rs:867-905`). It never emits an `EngineEvent`.
- `EngineEvent::Frame` exists but production code never constructs it. Its UI
  branch (`src/app/launcher.rs:1488`) is dead.
- `BrowserFrameProgram::update` only notices a newer slot generation when a
  redraw already happened (`src/ui/browser/browser_frame.rs:420-433`). Its
  `FrameDemand::Now` self-request is not a wake source; one phase miss parks
  the page until the next unrelated message.
- While visible, `ShellCursorTick` fires every 500 ms
  (`src/app/mod.rs:1807-1810`). Every message redraws every window, so an idle
  page effectively presents at ~2-3 Hz. Cursor motion masks it because
  `CursorSurface` requests vsync redraws (`src/ui/browser/cursor_surface.rs:119-138`).
- Measured: `qa_idle_redraw.py --scenario browser` (`window_s=2.001`) showed
  `view.browser=5`, `redraw.browser=5`, `msg.browser_frame=0`, `msg.other=4`,
  `msg.tick=1`. The page clock is unrelated messages, not CEF paints.
- QA gap: `qa_idle_redraw.py:190-203` treats the nonexistent browser 60 Hz
  frame clock as accepted and only requires `msg.browser_frame == 0`; a
  frozen or 2 Hz page passes.

### RV: the reveal gate proves an event, not a presented entrance frame

- `on_shell_show_now` starts the entrance and primes offscreen
  (`src/app/shell.rs:42-85`).
- `on_shell_reveal_armed` restarts the entrance clock
  (`src/app/shell.rs:114-126`), so prime and gate use different clocks.
- `ShellRedraw` is not generation-tagged (`src/app/mod.rs:239-246`,
  `1701-1711`). A redraw queued before the arm can satisfy the new show under
  rapid PS.
- `on_shell_redraw` presents on any `RedrawRequested` while armed
  (`src/app/shell.rs:130-135`). iced broadcasts `RedrawRequested` before
  `present()` (`iced_winit-0.14.1 src/lib.rs:973-988`), so the event is not a
  composition guarantee.
- `on_shell_present` logs `anim.frame(now)` at message-handling time
  (`src/app/shell.rs:149-184`). That pose is not necessarily the pose in the
  pixels that were drawn, presented, or composited.
- **The warm surface is left holding a settled frame, not the hidden exit
  frame.** `finish_home_close` / `finish_browser_window_close` /
  `finish_launcher_close` clear `*_shell_anim` before the raw hide runs
  (`src/app/home.rs:593-608`, `src/app/browser/lifecycle.rs`,
  `src/app/launcher.rs:4665-4680`). With the anim `None`, the view falls back
  to `PanelVisual::full()` / `ShellFrame::full()`
  (`src/app/mod.rs:1948-1951`, `1986-1989`; Launcher branch ~`2085-2100`).
  Every message requests a redraw for every window, so the same update that
  clears the animation can draw/present the full pose before or while the
  hide task runs. That full frame becomes the warm surface contents.
- `show_shell_offscreen` / `show_shell_at_cover` show and move the warm HWND,
  invalidating after the move (`src/ui/layout.rs:293-315`, `324-360`). Even
  though the offscreen prime draws an entrance pose, the previous settled
  surface can be composited during/until the new frame is presented.
- QA gap: `qa_browser_grid.py:476-502` only checks
  `source=redraw` and an alpha parsed from the handler log. It cannot detect a
  pre-arm redraw, a full-pose frame left in the warm surface, or a stale
  composited surface.

## 3. Locked rules

1. **No new global timers or global subscriptions.** CEF paints wake the UI
   event-driven. No 60 Hz `time::every`, no `window::frames()`.
2. **Keep `FrameSlot` as the pixel path.** Do not copy RGBA through messages
   again. The wake is a lightweight fact (`tab`, `generation`), not pixels.
3. **One reveal epoch.** Each show has one `shell_reveal_generation`. All
   reveal messages carry it and stale generations are ignored.
4. **The first visible frame is a frame drawn after that show's arm.** A
   redraw that was already queued/armed before the arm must not satisfy the
   gate.
5. **One entrance clock start per show.** Do not start the entrance in
   `on_shell_show_now` and restart it at arm. Start it once when the gate is
   armed; the offscreen prime may draw a non-entrance pose because it is not
   visible.
6. **The shell never renders a full pose while hidden or after exit.** Keep a
   distinct closed/hidden render state (or hold the exit frame at hidden) until
   the entrance takes over. Clearing an animation must not fall back to `full`.
7. **The trace/QA must describe the drawn frame**, not `anim.frame(now)` in a
   later message handler.
8. Preserve: one shell HWND, 300 ms focus fallback, topmost/foreground
   behavior, reduced motion, the 500 ms cursor-hide tick, and the existing PS
   release semantics.
9. Smallest stable diff. No adjacent screen/animation refactors.

## 4. Work items

### BF-1 - CEF frame-ready wake — landed (`88768a5`)

Landed: `EngineEvent::FrameReady`, the `frame_ready_should_wake` guard, and the
animated-page display-rate assertion in `qa_idle_redraw.py`. The checklist below
is the landed design, kept for reference.

- Files: `src/browser/cef_backend.rs` (`on_paint`, `TabContext`),
  `src/browser/engine.rs` (`EngineEvent`), `src/app/launcher.rs`
  (`on_engine_event`), `src/ui/browser/browser_frame.rs` (remove reliance on
  the self-request loop, keep the generation upload).
- Add `EngineEvent::FrameReady { tab: TabId, generation: u64 }` (or an
  equivalent lightweight control event).
- In `on_paint`, after `frame.write(...)`, emit `FrameReady` only when the tab
  is active and the shell is visible (the existing paint guard already checks
  this). Send at CEF paint cadence; do not send the buffer.
- In `on_engine_event`, for the active tab with an open Browser session,
  request `invalidate_browser_window()`. Ignore background/closed tabs.
- Keep the shader generation check for upload dedupe, but it must no longer be
  the only reason a redraw happens.
- Do not emit on `paint=popup` or for background tabs.
- Unit test: a slot write + `FrameReady` path requests an invalidation; a
  background tab does not.

### RV-2 - reveal epoch and drawn-frame gate — mostly landed (`88768a5`)

Landed: generation-tagged `ShellRedraw`, hidden render state, draw epoch,
one entrance-clock start at arm, and the pre-arm/stale-generation tests.
Remaining: the Windows compositor flush/cloak contingency and a pixel proof.

- Files: `src/app/shell.rs`, `src/app/mod.rs` (messages/subscription),
  `src/ui/home/mod.rs` (`ShellAnim`/`ShellFrame`), `src/ui/layout.rs`.
- Add the reveal generation to `ShellRedraw(id, generation)`; the raw listener
  captures the generation current at subscription time, and
  `on_shell_redraw` ignores mismatches.
- **Add a true hidden render state for the shell.** `finish_*_close` must not
  clear the animation and let the view fall back to `full`. Hold the exit frame
  at hidden (or add a `ShellRenderState::Hidden`) until the next entrance, and
  make the offscreen prime draw that hidden/entrance pose. Clearing animation
  state must never render a settled frame into the warm surface.
- Remove `start_shell_enter` from `on_shell_show_now`. In
  `on_shell_reveal_armed`, reset the clock once and record
  `shell_reveal_arm_draw = current shell draw epoch`.
- Record a shell draw epoch and the `ShellFrame` pose actually used by
  `view_inner` for the shell (interior mutability on `App` is fine; this is
  debug/diagnostic state). Increment the epoch per shell view build.
- `on_shell_redraw` presents only when the recorded draw epoch is strictly
  greater than `shell_reveal_arm_draw`; otherwise ignore and wait for the next
  redraw (arm already invalidated). This rejects pre-arm redraws and stale
  generations.
- `on_shell_present` logs the recorded frame pose/epoch, not
  `anim.frame(now)`. The first-present log must include generation, draw epoch,
  scale, offset, and alpha.
- If the first on-monitor pixels still show the old surface after the epoch
  gate, add one Windows compositor flush/cloak step around
  `show_shell_at_cover` (e.g. `DwmFlush` on the window task after paint, before
  the cover move). Do not replace the gate with a timer.
- Keep Launcher's internal veil, Home/Browser entrance, and reduced-motion
  behavior. They remain subordinate to the one show epoch.
- Unit test: a pre-arm redraw/generation cannot present; a post-arm drawn frame
  can; a stale generation cannot present a newer show.
- Unit test: after an exit completes and the window is hidden, the last view
  built for the shell uses the hidden pose, not `full`.

### QA-1 - prove the actual contracts — partially landed (`88768a5`)

Landed: browser animated-page rate assertion and the shell
generation/draw-epoch assertions. Remaining: a first-visible pixel capture; the
current shell check is still log-derived.

- Files: `scripts/qa_browser_grid.py`, `scripts/qa_idle_redraw.py`, plus a
  small new animated-page QA if needed.
- Browser: load a local page with `requestAnimationFrame` and a visible
  counter; with no pad/keyboard/mouse input, assert the Browser window
  presents/redraws at display rate for >= 1 s (e.g. `redraw.browser >= 45/s`)
  while `msg.browser_frame` is absent or only carries wake events. A static
  page must still idle.
- Shell: extend the PS stress block to assert every first-present line has
  `source=redraw`, the current reveal generation, and a draw epoch greater
  than the arm epoch. Fail on fallback, stale generation, or pre-arm draw.
- Add a first-visible-frame pixel check if cheap (window screenshot immediately
  after present or a monitor capture). If not automated, record the exact
  drawn-frame pose and require a manual visual confirmation of one PS cycle.
- QA remains offscreen/synthetic and must not drive OS input.

## 5. Acceptance

Landed:

- Browser animation presents at display rate with no cursor movement or input,
  and the static idle page still does not spin.
- Repeated PS open/close rejects pre-arm/stale generations; the warm hidden
  surface holds the hidden pose.
- No new global timer, subscription, window, or IPC process. One shell HWND
  and one backdrop owner preserved.
- Debug/release clippy, tests, builds, and the UI-only 1.89 MSRV check pass.
- Browser grid/flows/actions/popup QA and OSK/idle QA pass offscreen.

Remaining:

- A first-visible pixel capture proves the composited entrance frame. The
  current shell QA only proves the generation/draw-epoch log contract.
- If hardware still shows a stale surface after the gate, add the Windows
  compositor flush/cloak step and re-verify.

## 6. Verification

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build
bash scripts/ci.sh
python scripts/qa_browser_grid.py
python scripts/qa_browser_flows.py
python scripts/qa_browser_actions.py
python scripts/qa_browser_popup.py
python scripts/qa_idle_redraw.py --scenario browser --assert
# new animated-page frame-rate QA
```

## 7. Risks / do-not-regress

- Do not turn CEF frame delivery back into an RGBA message or a global 60 Hz
  subscription.
- Do not remove the 500 ms cursor tick; it owns pointer hiding, not page paint.
- Do not let a background tab or hidden shell wake the visible page.
- Do not present on fallback/stale generation; keep the 250 ms present and
  300 ms focus fallbacks as safety nets only.
- Do not let `None` mean `full` for a hidden/closed shell; that is the stale
  settled-frame bug.
- Preserve the warm HWND, topmost/foreground fallback, reduced motion, and
  Launcher fade-only behavior.
- Keep changes confined to the files above; no security, tab-model, or adblock
  work in this pass.

## 8. References (pre-fix line numbers)

- `src/browser/cef_backend.rs:867` - `on_paint` writes `FrameSlot` only.
- `src/browser/engine.rs:297` / `648` - dead `Frame` event and emit path.
- `src/ui/browser/browser_frame.rs:420` - shader update depends on a redraw.
- `src/app/mod.rs:1807` - 2 Hz `ShellCursorTick` while a shell screen is visible.
- `src/app/shell.rs:42` / `114` / `130` / `138` - show, arm, redraw gate, present.
- `src/app/home.rs:593`, `src/app/browser/lifecycle.rs`,
  `src/app/launcher.rs:4665` - exit completion clears the anim before hide.
- `src/app/mod.rs:1948` / `1986` - view fallback from `None` is `full`.
- `src/app/mod.rs:1701` - raw redraw listener without generation.
- `src/ui/layout.rs:293` / `324` - offscreen prime and cover move.
- `scripts/qa_browser_grid.py:476` - log-only reveal assertion.
- `scripts/qa_idle_redraw.py:190` - browser idle assertion hole.
