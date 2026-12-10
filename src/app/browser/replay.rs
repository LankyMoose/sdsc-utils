//! Browser replay, action trace, and history travel.
//!
//! Browser-owned `impl App` methods. Split from `browser/mod.rs` for
//! maintainability; behavior and signatures are unchanged.

use super::*;
use crate::app::{App, Message};
use crate::browser::engine::EngineCommand;
use iced::Task;
use std::time::Instant;

impl App {
    /// Replay driver tick. Opens the Browser surface first, validates stable
    /// preconditions, then dispatches the next semantic step through the same
    /// handlers a real action uses.
    ///
    /// Scheduling is event-driven: after a step the driver waits for the
    /// step's own signals (engine load/history settled, a window redraw, or a
    /// screenshot capture), not a fixed delay. `REPLAY_SETTLE_TIMEOUT` is a
    /// liveness backstop only.
    pub(crate) fn on_replay_step(&mut self) -> Task<Message> {
        let Some(flow) = self.replay.as_ref().map(|plan| plan.flow()) else {
            return Task::none();
        };
        if self.replay_wait.is_some() {
            if self.replay_wait_ready() {
                self.replay_wait = None;
            } else {
                // The frame/engine/capture event handlers kick us when ready.
                return Task::none();
            }
        }
        let shot_target = self
            .replay
            .as_ref()
            .and_then(|plan| plan.peek_params())
            .and_then(|params| params.get("target"))
            .and_then(serde_json::Value::as_str);
        let wants_browser = self.replay.as_ref().and_then(|plan| plan.peek_app())
            == Some("browser")
            && !shot_target.is_some_and(|target| target != "browser");
        let screen_step = self
            .replay
            .as_ref()
            .and_then(|plan| plan.peek_action())
            .is_some_and(|action| matches!(action, "screen.ps" | "screen.home"));
        if wants_browser && !screen_step && !self.browser_visible {
            // A PS deferral owns the next open; clearing it here would turn
            // the resume into a plain replay open (and emit no screen.resume).
            // A closing window owns the same transition until WindowClosed.
            if self.ps_resume_pending || self.browser_window.is_some() {
                return self
                    .replay_install_wait(
                        crate::app::browser::ReplayWait {
                            needs_browser_ready: true,
                            needs_engine: true,
                            needs_redraw: true,
                            ..Default::default()
                        },
                        REPLAY_BROWSER_WAIT,
                    )
                    .unwrap_or_else(Task::none);
            }
            let open = self.open_browser_window();
            let wait = crate::app::browser::ReplayWait {
                needs_browser_ready: true,
                needs_engine: true,
                engine_grace_until: Some(Instant::now() + REPLAY_BROWSER_GRACE),
                needs_redraw: true,
                ..Default::default()
            };
            let timeout = self.replay_install_wait(wait, REPLAY_BROWSER_WAIT);
            return match timeout {
                Some(timeout) => Task::batch([open, timeout]),
                None => Task::batch([open, Task::done(Message::ReplayStep)]),
            };
        }
        if !self.replay_prime_done {
            // A Browser restored/open before replay may still be loading its
            // default page. Let that settle (with a short start debounce) so
            // the first replay step is not superseded by the boot load.
            self.replay_prime_done = true;
            let wait = crate::app::browser::ReplayWait {
                needs_engine: true,
                engine_grace_until: Some(Instant::now() + REPLAY_NAV_GRACE),
                ..Default::default()
            };
            if let Some(timeout) = self.replay_install_wait(wait, REPLAY_SETTLE_TIMEOUT) {
                return timeout;
            }
        }
        let Some(step) = self.replay.as_mut().and_then(|plan| plan.next_step()) else {
            if !self.replay_finished {
                self.replay_finished = true;
                let wait = crate::app::browser::ReplayWait {
                    needs_engine: true,
                    engine_grace_until: Some(Instant::now() + REPLAY_FINAL_GRACE),
                    ..Default::default()
                };
                if let Some(timeout) = self.replay_install_wait(wait, REPLAY_SETTLE_TIMEOUT) {
                    return timeout;
                }
                return Task::done(Message::ReplayStep);
            }
            self.replay = None;
            self.replay_finished = false;
            self.replay_wait = None;
            crate::platform::trace::manifest("replay.done", serde_json::json!({ "flow": flow }));
            // Automated sessions must not leave the browser on screen after
            // the plan finishes. The trace is fully written before close.
            return self.close_browser_window();
        };
        if step.app == "browser" {
            let state = trace_browser_state(&self.browser.panel);
            let checks = crate::platform::trace::replay::check_requires(&step.requires, &state);
            if checks
                .iter()
                .any(|check| check.get("pass").and_then(serde_json::Value::as_bool) != Some(true))
            {
                // Best-effort replay: the target URL/index resolver below can
                // still land on the recorded entry when stack positions moved.
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "replay.mismatch",
                )
                .field("flow", flow)
                .field("app", &step.app)
                .field("action", &step.action)
                .field("checks", checks)
                .field("pre", &step.pre)
                .emit();
            }
        }
        crate::platform::trace::replay::set_replaying(true);
        let frame_before = self.browser.panel.session.frame_slot().generation();
        let title_before = self.browser.panel.title_generation;
        let task = self.replay_dispatch(&step);
        crate::platform::trace::replay::set_replaying(false);
        match self.replay_begin_settle(&step, frame_before, title_before) {
            Some(timeout) => Task::batch([task, timeout]),
            // Nothing to observe (e.g. Circle already closed the Browser):
            // continue immediately instead of waiting for a redraw that may
            // never exist.
            None => Task::batch([task, Task::done(Message::ReplayStep)]),
        }
    }

    /// Install a settle gate. Returns its timeout task, or `None` when the
    /// condition is already satisfied (the caller's `replay_kick` continues).
    pub(super) fn replay_install_wait(
        &mut self,
        mut wait: crate::app::browser::ReplayWait,
        timeout: std::time::Duration,
    ) -> Option<Task<Message>> {
        if self.replay_wait_ready_for(&wait) {
            return None;
        }
        self.replay_wait_seq = self.replay_wait_seq.wrapping_add(1);
        wait.id = self.replay_wait_seq;
        let id = wait.id;
        let grace = wait.engine_grace_until;
        self.replay_wait = Some(wait);
        let mut tasks = vec![Task::perform(crate::app::delay(timeout), move |_| {
            Message::ReplayWaitTimeout(id)
        })];
        if let Some(grace) = grace {
            let after = grace.saturating_duration_since(Instant::now());
            tasks.push(Task::perform(crate::app::delay(after), move |_| {
                Message::ReplayWaitGrace(id)
            }));
        }
        Some(Task::batch(tasks))
    }

    /// Classify the step just dispatched and install its settle gate.
    pub(super) fn replay_begin_settle(
        &mut self,
        step: &crate::platform::trace::replay::ReplayStep,
        frame_before: u64,
        title_before: u64,
    ) -> Option<Task<Message>> {
        use crate::app::browser::ReplayWait;
        // QA knob: `{"settle": false}` skips this step's gate so a following
        // `screenshot` can catch a shell entrance mid-flight
        // (`SDSC_DEBUG_SHELL_PROGRESS` freezes the pose deterministically).
        if step
            .params
            .get("settle")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            return None;
        }
        let now = Instant::now();
        let action = step.action.as_str();
        let button = step
            .params
            .get("button")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let mut wait = ReplayWait::default();
        match action {
            // Navigation/history actions already carry a pending settle guard
            // set synchronously by the dispatcher.
            "navigate" | "history.back" | "history.forward" | "history.open" | "history.pick"
            | "history.cancel" => {
                wait.needs_engine = true;
                // Wait for the new document's first paint (not just the load
                // event) so a following screenshot cannot read the old slot.
                wait.needs_frame = true;
                wait.frame_mark = frame_before;
            }
            "grid.open" | "grid.close" | "grid.activate" | "grid.new_tab" | "grid.close_tab"
            | "grid.bookmark" | "grid.focus" => {
                wait.needs_redraw = true;
                wait.needs_grid_idle = true;
            }
            "pad.tap" if button == "circle" && self.browser_visible => {
                // Page -> tabs, or tabs -> Home. Wait for the grid FLIP and
                // the shell mode switch respectively.
                wait.needs_redraw = true;
                wait.needs_grid_idle = true;
                wait.needs_shell_idle = true;
            }
            "screen.ps" | "screen.ps_burst" | "screen.home" => {
                // Resume opens the Browser asynchronously; dismiss has no
                // window to wait for.
                if self.browser_visible {
                    wait.needs_browser_ready = true;
                    wait.needs_engine = true;
                    wait.needs_redraw = true;
                }
                // Rapid replay steps must not stack PS/mode transitions on
                // top of each other; a real user sees the card settle first.
                wait.needs_shell_idle = true;
            }
            // Screenshots complete when their capture message lands.
            "screenshot" | "osk.screenshot" => {
                wait.needs_capture = true;
                wait.captures_to_finish = self.replay_capture_pending;
                if wait.captures_to_finish == 0 {
                    wait.needs_capture = false;
                }
                if action == "osk.screenshot" && self.data_input.state.open {
                    wait.needs_data_input_ready = true;
                }
                if action == "screenshot" {
                    wait.needs_current_frame = true;
                }
            }
            "osk.dictation" => {
                if self.data_input.state.open {
                    wait.needs_data_input_ready = true;
                }
            }
            // The dock action needs the post-navigation A11y set to resolve.
            "cursor.dock" => {
                wait.needs_redraw = true;
                wait.needs_focusables = true;
            }
            "wait" => {
                wait.needs_engine = true;
                wait.needs_redraw = true;
                if self.data_input.state.open {
                    wait.needs_data_input_ready = true;
                }
                // Optional hold-open floor (see `ReplayWait::not_before`).
                if let Some(ms) = step
                    .params
                    .get("duration_ms")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok()))
                {
                    let capped = ms.min(600_000);
                    if capped > 0 {
                        wait.not_before = Some(now + std::time::Duration::from_millis(capped));
                    }
                }
            }
            "key" => {
                wait.needs_redraw = true;
                let enter = step
                    .params
                    .get("key")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|key| {
                        key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return")
                    });
                if enter && self.browser_visible {
                    // Enter can start a page navigation; let ActivityChanged
                    // report it before the next step reads app state.
                    wait.needs_engine = true;
                    wait.engine_grace_until = Some(now + REPLAY_NAV_GRACE);
                }
            }
            "mouse.click" | "pad.tap" if self.browser_visible => {
                wait.needs_redraw = true;
                wait.needs_engine = true;
                wait.engine_grace_until = Some(now + REPLAY_NAV_GRACE);
                if self.browser.panel.grid.is_grid() || button == "create" {
                    wait.needs_grid_idle = true;
                }
                if self.data_input.state.open {
                    wait.needs_data_input_ready = true;
                }
            }
            "osk.open" => {
                wait.needs_redraw = true;
                wait.needs_data_input_ready = true;
            }
            // OSK input uses the shared D-pad replay path; there is no
            // split-stick/trigger surface to synthesize.
            "pad.tap" if step.app == "browser" && button == "circle" => {
                // Circle closed the Browser: there may be no window left to
                // present. Finish this step immediately.
            }
            "mouse.move" | "mouse.drag" | "mouse.wheel" => {
                wait.needs_redraw = true;
                // Selection/scroll changes must reach the page paint before
                // the next synthetic input reads the new viewport state.
                wait.needs_frame = true;
                wait.frame_mark = frame_before;
                wait.needs_title = true;
                wait.title_mark = title_before;
            }
            "text" | "ime.preedit" | "ime.commit" | "pad.stick" | "osk.close" => {
                wait.needs_redraw = true;
            }
            "pad.dir" => {
                wait.needs_redraw = true;
                if self.data_input.state.open {
                    // Replay D-pad moves dispatch synchronously (see
                    // `replay_data_input_dir`); wait for the overlay to exist
                    // so the move has a live target.
                    wait.needs_data_input_ready = true;
                } else {
                    wait.needs_cursor_idle = true;
                    // A nudge ends with a DOM reseed around the landing point.
                    // The next direction reads the freshly culled target set,
                    // so wait for that tree instead of the pre-jump one. A
                    // no-op press leaves the cursor in place and needs no
                    // reseed.
                    if self.browser.panel.cursor.snapshot().fly_to.is_some() {
                        wait.needs_focusables = true;
                        wait.focusables_after = Some(self.browser.panel.focusables_generation);
                    }
                }
            }
            _ => {
                wait.needs_redraw = true;
            }
        }
        // Launcher/manual-form steps are app-state changes; their next step
        // reads that state directly. Don't wait for a present that may not
        // exist (closing the only window) unless the step is visual.
        if step.app == "launcher"
            && !matches!(
                action,
                "wait" | "screenshot" | "osk.screenshot" | "osk.dictation"
            )
        {
            wait.needs_redraw = false;
        }
        self.replay_install_wait(wait, REPLAY_SETTLE_TIMEOUT)
    }

    /// True when the active settle gate's signals have all landed.
    pub(super) fn replay_wait_ready(&self) -> bool {
        self.replay_wait
            .as_ref()
            .is_some_and(|wait| self.replay_wait_ready_for(wait))
    }

    pub(super) fn replay_wait_ready_for(&self, wait: &crate::app::browser::ReplayWait) -> bool {
        // Duration floors hold the step even when every signal has landed.
        if wait.not_before.is_some_and(|floor| Instant::now() < floor) {
            return false;
        }
        if wait.needs_browser_ready
            && !(self.browser_visible
                && self.browser_window.is_some()
                && (self.browser_window_size.is_some() || self.browser.panel.session.has_frame()))
        {
            return false;
        }
        if wait.needs_engine {
            if wait
                .engine_grace_until
                .is_some_and(|grace| Instant::now() < grace)
            {
                return false;
            }
            if self.pending_browser_trace.is_some() || self.pending_history_travel.is_some() {
                return false;
            }
            if self.browser.panel.activity != crate::browser::engine::EngineActivity::Idle {
                return false;
            }
        }
        if wait.needs_focusables {
            let current_url = self.browser.panel.session.url();
            if self.browser.panel.focusables.is_empty()
                || self.browser.panel.focusables_url.as_deref() != Some(current_url)
                || wait
                    .focusables_after
                    .is_some_and(|mark| self.browser.panel.focusables_generation <= mark)
            {
                return false;
            }
        }
        if wait.needs_frame {
            let current = self.browser.panel.session.url();
            let slot = self.browser.panel.session.frame_slot();
            if slot.generation() <= wait.frame_mark || slot.url().as_deref() != Some(current) {
                return false;
            }
        }
        if wait.needs_current_frame {
            let current = self.browser.panel.session.url();
            if self.browser.panel.session.frame_slot().url().as_deref() != Some(current) {
                return false;
            }
        }
        if wait.needs_title && self.browser.panel.title_generation <= wait.title_mark {
            return false;
        }
        if wait.needs_data_input_ready
            && !(self.data_input.state.open
                && self.data_input.window.is_some()
                && !self.data_input.pending_show)
        {
            return false;
        }
        if wait.needs_cursor_idle && self.browser.panel.cursor.snapshot().fly_to.is_some() {
            return false;
        }
        if wait.needs_grid_idle && self.browser.panel.grid.animating() {
            return false;
        }
        if wait.needs_shell_idle && !self.shell_idle() {
            return false;
        }
        if wait.needs_redraw && !wait.redraw_seen {
            return false;
        }
        if wait.needs_capture
            && wait.captures_to_finish > 0
            && self.replay_capture_pending >= wait.captures_to_finish
        {
            return false;
        }
        true
    }

    /// Schedule the next step if the current gate is satisfied. Clears the
    /// gate here so several events arriving before the queued `ReplayStep`
    /// cannot queue duplicate step ticks.
    pub(crate) fn replay_kick(&mut self) -> Task<Message> {
        if self.replay.is_none() || self.replay_wait.is_none() {
            return Task::none();
        }
        if self.replay_wait_ready() {
            self.replay_wait = None;
            Task::done(Message::ReplayStep)
        } else {
            Task::none()
        }
    }

    pub(crate) fn replay_note_frame(&mut self) {
        if let Some(wait) = &mut self.replay_wait {
            wait.redraw_seen = true;
        }
    }

    /// Redraw subscription is only alive while a gate needs a present (or the
    /// OSK surface is draining queued replay frames and needs wake-ups).
    pub(crate) fn replay_wants_frame(&self) -> bool {
        self.replay_wait.as_ref().is_some_and(|wait| {
            (wait.needs_redraw && !wait.redraw_seen)
                || (wait.needs_cursor_idle && self.browser.panel.cursor.snapshot().fly_to.is_some())
        })
    }

    pub(crate) fn on_replay_wait_timeout(&mut self, id: u64) -> Task<Message> {
        let Some(wait) = &self.replay_wait else {
            return Task::none();
        };
        if wait.id != id {
            return Task::none();
        }
        // Duration floors outlive the liveness backstop: re-arm for the
        // remainder instead of advancing early.
        if let Some(floor) = wait.not_before {
            let remaining = floor.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                return Task::perform(crate::app::delay(remaining), move |_| {
                    Message::ReplayWaitTimeout(id)
                });
            }
        }
        let needs_engine = wait.needs_engine;
        let needs_redraw = wait.needs_redraw;
        let redraw_seen = wait.redraw_seen;
        let needs_capture = wait.needs_capture;
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "replay.settle_timeout",
        )
        .field("id", id)
        .field("needs_engine", needs_engine)
        .field("needs_redraw", needs_redraw)
        .field("redraw_seen", redraw_seen)
        .field("needs_capture", needs_capture)
        .field("pending_trace", self.pending_browser_trace.is_some())
        .field("pending_travel", self.pending_history_travel.is_some())
        .field("activity", format!("{:?}", self.browser.panel.activity))
        .emit();
        self.replay_wait = None;
        Task::done(Message::ReplayStep)
    }

    /// The navigation debounce elapsed. Re-check the gate: a load that started
    /// in the meantime keeps it closed (pending/activity), otherwise the step
    /// can advance without waiting for the liveness timeout.
    pub(crate) fn on_replay_wait_grace(&mut self, id: u64) -> Task<Message> {
        if self.replay_wait.as_ref().is_some_and(|wait| wait.id == id) {
            Task::done(Message::ReplayStep)
        } else {
            Task::none()
        }
    }

    /// A screenshot finished writing; the capture gate can close now. The app
    /// update chain then wakes the replay driver.
    pub(crate) fn on_replay_capture_done(&mut self) -> Task<Message> {
        self.replay_capture_pending = self.replay_capture_pending.saturating_sub(1);
        Task::none()
    }

    pub(super) fn replay_dispatch(
        &mut self,
        step: &crate::platform::trace::replay::ReplayStep,
    ) -> Task<Message> {
        #[cfg(debug_assertions)]
        if step.app == "launcher" {
            return self.replay_launcher_action(step);
        }
        if step.app != "browser" {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "replay.unsupported",
            )
            .field("app", &step.app)
            .field("action", &step.action)
            .emit();
            return Task::none();
        }
        match step.action.as_str() {
            "navigate" => {
                let Some(url) = step.params.get("url").and_then(serde_json::Value::as_str) else {
                    return Task::none();
                };
                self.navigate_browser_to(url.to_string())
            }
            #[cfg(debug_assertions)]
            "tab.new" => {
                let url = step.params.get("url").and_then(serde_json::Value::as_str);
                self.open_browser_tab(url.map(str::to_string))
            }
            #[cfg(debug_assertions)]
            "grid.open" => self.open_browser_grid(),
            #[cfg(debug_assertions)]
            "screen.ps" => self.ps_screen_toggle(),
            #[cfg(debug_assertions)]
            "screen.home" => self.return_to_home_screen(),
            #[cfg(debug_assertions)]
            "grid.close" => self.close_browser_grid(None),
            #[cfg(debug_assertions)]
            "grid.activate" => {
                let Some(index) = step.params.get("index").and_then(serde_json::Value::as_u64)
                else {
                    return Task::none();
                };
                let tabs = crate::ui::browser::grid::grid_tabs(
                    &self.browser.panel,
                    &self.browser.panel.grid.visual,
                );
                let Some(tab) = tabs.get(index as usize) else {
                    return Task::none();
                };
                self.browser_grid_select(tab.id)
            }
            #[cfg(debug_assertions)]
            "grid.new_tab" => {
                let url = step.params.get("url").and_then(serde_json::Value::as_str);
                if let Some(url) = url {
                    let open = self.open_browser_tab(Some(url.to_string()));
                    let id = self.browser.panel.active_tab;
                    // Opening the tab already cues; the close FLIP is silent.
                    let close = match self.close_browser_grid_with(
                        Some(id),
                        Some(crate::ui::browser::grid::GridFocus::Tab(id)),
                    ) {
                        GridCloseOutcome::Started(task) => task,
                        GridCloseOutcome::Rejected => Task::none(),
                    };
                    open.chain(close)
                } else {
                    self.browser_grid_open_plus()
                }
            }
            #[cfg(debug_assertions)]
            "grid.close_tab" => {
                let Some(index) = step.params.get("index").and_then(serde_json::Value::as_u64)
                else {
                    return Task::none();
                };
                let tabs = crate::ui::browser::grid::grid_tabs(
                    &self.browser.panel,
                    &self.browser.panel.grid.visual,
                );
                let Some(tab) = tabs.get(index as usize) else {
                    return Task::none();
                };
                self.browser_grid_close_tab(tab.id)
            }
            #[cfg(debug_assertions)]
            "grid.bookmark" => {
                let index = step
                    .params
                    .get("index")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let tabs = crate::ui::browser::grid::grid_tabs(
                    &self.browser.panel,
                    &self.browser.panel.grid.visual,
                );
                let Some(tab) = tabs.get(index as usize) else {
                    return Task::none();
                };
                self.browser_grid_toggle_bookmark(tab.id)
            }
            #[cfg(debug_assertions)]
            "grid.focus" => {
                let dir = match step.params.get("dir").and_then(serde_json::Value::as_str) {
                    Some("up") => crate::browser::cursor::JumpDir::Up,
                    Some("down") => crate::browser::cursor::JumpDir::Down,
                    Some("left") => crate::browser::cursor::JumpDir::Left,
                    Some("right") => crate::browser::cursor::JumpDir::Right,
                    _ => return Task::none(),
                };
                let (_outcome, task) = self.browser_grid_move_focus(dir);
                task
            }
            "click" => {
                let x = step.params.get("x").and_then(serde_json::Value::as_f64);
                let y = step.params.get("y").and_then(serde_json::Value::as_f64);
                let (Some(x), Some(y)) = (x, y) else {
                    return Task::none();
                };
                let tab = self.browser_tab();
                crate::platform::trace::event(crate::platform::trace::Lane::Engine, "command")
                    .field("command", "ClickAt")
                    .field("tab", tab.0)
                    .field("x", x)
                    .field("y", y)
                    .field("trusted", true)
                    .emit();
                if let Some(engine) = &self.browser.engine {
                    engine.send(EngineCommand::ClickAt {
                        tab,
                        x: x as f32,
                        y: y as f32,
                        target: None,
                        trusted: true,
                    });
                }
                Task::none()
            }
            #[cfg(debug_assertions)]
            "cursor.dock" => {
                if let Some((x, y)) = replay_point(&step.params) {
                    let panel = &mut self.browser.panel;
                    let id = panel
                        .focusables
                        .iter()
                        .find(|f| x >= f.x && x <= f.x + f.w && y >= f.y && y <= f.y + f.h)
                        .map(|f| f.id);
                    let mut cursor = panel.cursor.lock();
                    cursor.cursor.attached = id;
                    cursor.cursor.x = x;
                    cursor.cursor.y = y;
                    cursor.cursor.dock_blend = if id.is_some() { 1.0 } else { 0.0 };
                    cursor.cursor.last_dock = id.and_then(|id| {
                        panel
                            .focusables
                            .iter()
                            .find(|f| f.id == id)
                            .map(|f| (f.x, f.y, f.w, f.h))
                    });
                }
                Task::none()
            }
            #[cfg(debug_assertions)]
            "pad.stick" => {
                let x = step
                    .params
                    .get("x")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0) as f32;
                let y = step
                    .params
                    .get("y")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0) as f32;
                let mut sample = crate::domain::pad::PadSample {
                    lstick_x: x,
                    lstick_y: y,
                    stick_x: x,
                    stick_y: y,
                    ..Default::default()
                };
                sample.rstick_x = step
                    .params
                    .get("rx")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0) as f32;
                sample.rstick_y = step
                    .params
                    .get("ry")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0) as f32;
                sample.r2 = step
                    .params
                    .get("r2")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let pad = crate::domain::pad::PadId("replay".into());
                let reading = crate::ui::launcher::input::NavReading {
                    id: pad,
                    sample,
                    source: "replay",
                };
                let neutral = reading.sample.lstick_x == 0.0
                    && reading.sample.lstick_y == 0.0
                    && reading.sample.rstick_x == 0.0
                    && reading.sample.rstick_y == 0.0;
                self.input_hub
                    .set_replay_reading((!neutral).then(|| reading.clone()));
                let meta = self.input_hub.publish(
                    vec![reading.clone()],
                    crate::domain::pad::SnapshotReason::Sample,
                );
                // Synthetic replay bypasses the quiet-mode PadInput gate (it
                // is not OS input) but still runs the real edge reducer, so
                // held-stick QA exercises the same frame-demand path as a pad.
                let edge =
                    crate::domain::pad::InputEdge::from_snapshot(vec![reading], Vec::new(), &meta);
                self.on_pad_input(edge)
                    .chain(self.invalidate_browser_window())
            }
            #[cfg(debug_assertions)]
            "pad.tap" => {
                let button = match step
                    .params
                    .get("button")
                    .and_then(serde_json::Value::as_str)
                {
                    Some("cross") => PadButton::Cross,
                    Some("circle") => PadButton::Circle,
                    Some("square") => PadButton::Square,
                    Some("triangle") => PadButton::Triangle,
                    Some("l3") => PadButton::L3,
                    Some("r3") => PadButton::R3,
                    Some("l1") => PadButton::L1,
                    Some("r1") => PadButton::R1,
                    Some("l2") => PadButton::L2,
                    Some("r2") => PadButton::R2,
                    Some("options") => PadButton::Options,
                    Some("create") | Some("share") => PadButton::Create,
                    _ => return Task::none(),
                };
                self.replay_pad_tap(button)
            }
            #[cfg(debug_assertions)]
            "pad.dir" => {
                let action = match step.params.get("dir").and_then(serde_json::Value::as_str) {
                    Some("up") => NavAction::Up,
                    Some("down") => NavAction::Down,
                    Some("left") => NavAction::Left,
                    Some("right") => NavAction::Right,
                    _ => return Task::none(),
                };
                self.replay_pad_dir(action)
            }
            // Data-input uses the shared D-pad replay path; there is no
            // split-stick/trigger surface to synthesize.
            #[cfg(debug_assertions)]
            "osk.open" => self.request_data_input(Box::new(BrowserPageDataInputSession), None),
            #[cfg(debug_assertions)]
            "osk.close" => self.close_data_input("replay"),
            #[cfg(debug_assertions)]
            "osk.dictation" => {
                let event = if let Some(candidates) = step.params.get("candidates") {
                    let candidates = crate::speech::parse_candidates_json(candidates);
                    crate::speech::SpeechEvent::ResultCandidates(candidates)
                } else if let Some(text) =
                    step.params.get("text").and_then(serde_json::Value::as_str)
                {
                    crate::speech::SpeechEvent::Result(text.to_string())
                } else if let Some(text) = step
                    .params
                    .get("hypothesis")
                    .and_then(serde_json::Value::as_str)
                {
                    crate::speech::SpeechEvent::Hypothesis(text.to_string())
                } else if let Some(err) =
                    step.params.get("error").and_then(serde_json::Value::as_str)
                {
                    crate::speech::SpeechEvent::Error(err.to_string())
                } else if step
                    .params
                    .get("started")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    crate::speech::SpeechEvent::Started
                } else if step
                    .params
                    .get("stopped")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    crate::speech::SpeechEvent::Stopped
                } else {
                    return Task::none();
                };
                self.on_data_input_speech(event)
            }
            "history.back" | "history.forward" => {
                let target_url = step.params.get("url").and_then(serde_json::Value::as_str);
                let resolved = target_url.and_then(|url| {
                    self.browser
                        .panel
                        .session
                        .nav_entries()
                        .iter()
                        .position(|entry| entry.url == url)
                });
                if let Some(index) = resolved {
                    // The recorded position moved; resolve by identity.
                    self.on_browser_history_pick(index)
                } else if step.action == "history.back" {
                    self.on_browser_go_back()
                } else {
                    self.on_browser_go_forward()
                }
            }
            #[cfg(debug_assertions)]
            "text" => {
                if let Some(text) = step.params.get("text").and_then(serde_json::Value::as_str) {
                    self.replay_type_text(text)
                } else {
                    Task::none()
                }
            }
            #[cfg(debug_assertions)]
            "key" => {
                let Some(key) = step.params.get("key").and_then(serde_json::Value::as_str) else {
                    return Task::none();
                };
                let modifiers = replay_modifiers(step.params.get("modifiers"));
                // Synthetic real keyboard: close the OSK first; Escape is
                // consumed, other keys still reach the page (hand-off). An
                // Escape that cancels URL editing is not a plain hand-off.
                let escape = matches!(key.to_ascii_lowercase().as_str(), "escape" | "esc");
                let reason = if escape && self.browser.panel.url_editing {
                    "url_cancel"
                } else {
                    "keyboard"
                };
                let close = self.close_data_input(reason);
                if escape {
                    return close;
                }
                if self.launcher_modal_owns_text_input() && !self.browser_visible {
                    if key.eq_ignore_ascii_case("enter") {
                        return close.chain(self.on_launcher_confirm());
                    }
                    if key.eq_ignore_ascii_case("escape") {
                        return close.chain(self.cancel_manual_add());
                    }
                }
                let task = if let Some(task) = self.replay_press_key(key, modifiers) {
                    task
                } else if key.chars().count() == 1 {
                    self.replay_type_text(key)
                } else {
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "replay.unsupported",
                    )
                    .field("app", &step.app)
                    .field("action", &step.action)
                    .field("key", key)
                    .emit();
                    Task::none()
                };
                close.chain(task)
            }
            #[cfg(debug_assertions)]
            "wait" => {
                // A no-op replay step is also a settle pump: invalidate the
                // Browser so a just-committed navigation presents before the
                // next screenshot step.
                self.browser_window
                    .map(crate::ui::layout::invalidate_window)
                    .unwrap_or_else(Task::none)
            }
            #[cfg(debug_assertions)]
            "screenshot" => {
                use crate::app::DebugShotTarget;
                let target = step
                    .params
                    .get("target")
                    .and_then(serde_json::Value::as_str)
                    .and_then(DebugShotTarget::parse)
                    .unwrap_or(DebugShotTarget::Browser);
                let label = step
                    .params
                    .get("label")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let delay_ms = step
                    .params
                    .get("delay_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(250)
                    .min(10_000);
                self.replay_capture_pending = self.replay_capture_pending.saturating_add(1);
                // Capture one settle-delayed frame. A screenshot requested in
                // the same update as a committed navigation can still read the
                // previous presented frame. `target` lets QA capture Home/
                // Settings/popup without auto-opening the Browser.
                if target == DebugShotTarget::Browser {
                    self.browser.panel.debug_overlay = false;
                    let invalidate = self
                        .browser_window
                        .map(crate::ui::layout::invalidate_window)
                        .unwrap_or_else(Task::none);
                    invalidate.chain(Task::perform(
                        crate::app::delay(std::time::Duration::from_millis(delay_ms)),
                        |()| Message::Browser(crate::ui::browser::BrowserMessage::Capture),
                    ))
                } else {
                    let invalidate = self
                        .debug_shot_window(target)
                        .map(crate::ui::layout::invalidate_window)
                        .unwrap_or_else(Task::none);
                    invalidate.chain(Task::perform(
                        crate::app::delay(std::time::Duration::from_millis(delay_ms)),
                        move |()| Message::DebugShotCapture(target, label),
                    ))
                }
            }
            #[cfg(debug_assertions)]
            "osk.screenshot" => {
                // Same settle delay as the Browser shot. Data input is a separate
                // window: capture it directly so transparent regions and both
                // keyboard halves are visible to pixel QA. The action name is
                // wire-stable for `qa_osk_visual.py`. The shell spike captures
                // the shared shell window instead (no overlay HWND there).
                self.replay_capture_pending = self.replay_capture_pending.saturating_add(1);
                let invalidate = if self.universal_in_shell_session() {
                    self.shell_window
                        .map(crate::ui::layout::invalidate_window)
                        .unwrap_or_else(Task::none)
                } else {
                    self.data_input
                        .window
                        .map(crate::ui::layout::invalidate_window)
                        .unwrap_or_else(Task::none)
                };
                invalidate.chain(Task::perform(
                    crate::app::delay(std::time::Duration::from_millis(250)),
                    |()| Message::DataInputCapture,
                ))
            }
            #[cfg(debug_assertions)]
            "ime.preedit" => {
                let close = self.close_data_input("ime");
                if let Some(text) = step.params.get("text").and_then(serde_json::Value::as_str)
                    && let Some(id) = self.browser_window
                {
                    let task = self.on_browser_ime(
                        id,
                        iced::advanced::input_method::Event::Preedit(text.to_string(), None),
                    );
                    return close.chain(task);
                }
                close
            }
            #[cfg(debug_assertions)]
            "ime.commit" => {
                let close = self.close_data_input("ime");
                if let Some(text) = step.params.get("text").and_then(serde_json::Value::as_str)
                    && let Some(id) = self.browser_window
                {
                    let task = self.on_browser_ime(
                        id,
                        iced::advanced::input_method::Event::Commit(text.to_string()),
                    );
                    return close.chain(task);
                }
                close
            }
            #[cfg(debug_assertions)]
            "mouse.move" => {
                if self.data_input.state.open {
                    return self.close_data_input("mouse");
                }
                if let Some((x, y)) = replay_point(&step.params) {
                    self.inject_browser_move(x, y);
                }
                Task::none()
            }
            #[cfg(debug_assertions)]
            "mouse.click" => {
                if self.data_input.state.open {
                    // Real mouse input dismisses the controller-only OSK; the
                    // click does not need to reach the page.
                    return self.close_data_input("mouse");
                }
                if let Some((x, y)) = replay_point(&step.params) {
                    let count = step
                        .params
                        .get("count")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1)
                        .clamp(1, 3);
                    for _ in 0..count {
                        self.inject_browser_click(x, y, "replay");
                    }
                }
                Task::none()
            }
            #[cfg(debug_assertions)]
            "mouse.drag" => {
                if self.data_input.state.open {
                    return self.close_data_input("mouse");
                }
                let x1 = step.params.get("x1").and_then(serde_json::Value::as_f64);
                let y1 = step.params.get("y1").and_then(serde_json::Value::as_f64);
                let x2 = step.params.get("x2").and_then(serde_json::Value::as_f64);
                let y2 = step.params.get("y2").and_then(serde_json::Value::as_f64);
                if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (x1, y1, x2, y2) {
                    self.inject_browser_drag(x1 as f32, y1 as f32, x2 as f32, y2 as f32, "replay");
                }
                Task::none()
            }
            #[cfg(debug_assertions)]
            "mouse.wheel" => {
                if self.data_input.state.open {
                    return self.close_data_input("mouse");
                }
                if let Some((x, y)) = replay_point(&step.params) {
                    let dx = step
                        .params
                        .get("dx")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0);
                    let dy = step
                        .params
                        .get("dy")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0);
                    self.inject_browser_wheel(x, y, dx as i32, dy as i32, "replay");
                }
                Task::none()
            }
            _ => {
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "replay.unsupported",
                )
                .field("app", &step.app)
                .field("action", &step.action)
                .emit();
                Task::none()
            }
        }
    }

    /// Open a browser navigation/history action whose outcome is settled by a
    /// later engine event. The pre-state is captured now; the pending guard is
    /// closed by `settle_browser_action_trace` when canonical history lands.
    pub(crate) fn begin_browser_action_trace(
        &mut self,
        action: &'static str,
        source: &'static str,
        requested_index: Option<usize>,
        requested_url: Option<String>,
    ) -> Option<crate::platform::trace::FlowId> {
        // A new navigation/history intent supersedes any in-flight jump.
        self.pending_history_travel = None;
        if !crate::platform::trace::actions_enabled() {
            return None;
        }
        if let Some(old) = self.pending_browser_trace.take() {
            old.action
                .abandon("superseded")
                .post(trace_browser_state(&self.browser.panel))
                .emit();
        }
        let replaying = crate::platform::trace::replay::replaying();
        let source = if replaying { "replay" } else { source };
        let source_flow = if replaying {
            self.replay.as_ref().map(|plan| plan.flow())
        } else {
            None
        };
        let current = self.browser.panel.session.nav_current();
        let mut builder =
            crate::platform::trace::action(crate::platform::trace::Lane::Browser, action)
                .app("browser")
                .source(source)
                .field("replay", replaying)
                .field("source_flow", source_flow)
                .field("requested_index", requested_index)
                .field("requested_url", requested_url.as_deref())
                .pre(trace_browser_state(&self.browser.panel))
                .repro(serde_json::json!({
                    "app": "browser",
                    "action": action.strip_prefix("browser.").unwrap_or(action),
                    "params": {
                        "index": requested_index,
                        "url": requested_url.as_deref(),
                    },
                }));
        if let Some(current) = current {
            builder = builder.require("ui.nav.current", current);
        }
        let guard = builder.begin();
        let flow = guard.flow();
        let kind = if action.starts_with("browser.history.") {
            BrowserTraceKind::History
        } else {
            BrowserTraceKind::Navigate
        };
        self.pending_browser_trace = Some(crate::app::browser::PendingBrowserTrace {
            action: guard.detach(),
            kind,
            requested_index,
            requested_url,
            generation: None,
        });
        Some(flow)
    }

    /// Start a selector jump toward an absolute session index. The engine
    /// resolves the index to a DevTools entry id and calls
    /// `Page.navigateToHistoryEntry`, which bypasses Chromium's Back/Forward
    /// skippable-entry filter and keeps the forward tail.
    pub(crate) fn start_history_travel(
        &mut self,
        action: &'static str,
        source: &'static str,
        target_index: usize,
        target_url: Option<String>,
    ) {
        let Some(start_index) = self.browser.panel.session.nav_current() else {
            self.trace_browser_noop(action, source, "history_missing");
            return;
        };
        let start_url = self.browser.panel.session.url().to_string();
        self.begin_browser_action_trace(action, source, Some(target_index), target_url.clone());
        let tab = self.browser.panel.active_tab;
        self.pending_history_travel = Some(crate::app::browser::PendingHistoryTravel {
            tab,
            target_index: Some(target_index),
            target_url,
            start_index: Some(start_index),
            start_url,
            started: Instant::now(),
        });
        self.send_history_index(tab, target_index);
    }

    /// A single-step action is settled once both the canonical index and the
    /// live URL reflect the landing. CEF can report one before the other.
    pub(super) fn single_step_landed(
        &self,
        current: Option<usize>,
        live_url: &str,
        start_index: Option<usize>,
        start_url: &str,
    ) -> bool {
        let Some(current) = current else {
            return false;
        };
        if Some(current) == start_index {
            return false;
        }
        if live_url != start_url {
            return true;
        }
        self.browser
            .panel
            .last_engine_history
            .as_ref()
            .and_then(|history| history.entries.get(current))
            .is_some_and(|entry| entry.url == live_url)
    }

    /// L1/R1: one CEF traversal step, no index target. Chromium may skip
    /// history-manipulation entries, so the landing index is whatever CEF
    /// reports; chasing `current ± 1` would oscillate.
    pub(crate) fn start_history_step(
        &mut self,
        action: &'static str,
        source: &'static str,
        back: bool,
    ) {
        let Some(start_index) = self.browser.panel.session.nav_current() else {
            self.trace_browser_noop(action, source, "history_missing");
            return;
        };
        let start_url = self.browser.panel.session.url().to_string();
        let flow = self.begin_browser_action_trace(action, source, None, None);
        let tab = self.browser.panel.active_tab;
        self.pending_history_travel = Some(crate::app::browser::PendingHistoryTravel {
            tab,
            target_index: None,
            target_url: None,
            start_index: Some(start_index),
            start_url,
            started: Instant::now(),
        });
        self.send_history_command(flow, tab, back);
    }

    /// Advance an in-flight history action after a canonical snapshot.
    pub(crate) fn advance_history_travel(&mut self, tab: crate::browser::engine::TabId) {
        let Some((pending_tab, target_index, target_url, start_index, start_url)) =
            self.pending_history_travel.as_ref().map(|pending| {
                (
                    pending.tab,
                    pending.target_index,
                    pending.target_url.clone(),
                    pending.start_index,
                    pending.start_url.clone(),
                )
            })
        else {
            return;
        };
        if pending_tab != tab {
            return;
        }
        let current = self.browser.panel.session.nav_current();
        let live_url = self.browser.panel.session.url();

        let Some(target_index) = target_index else {
            // Single CEF step: settle on any real movement, not a target.
            if self.single_step_landed(current, live_url, start_index, &start_url) {
                self.pending_history_travel = None;
                self.settle_browser_action_trace("settled");
            }
            return;
        };

        if current == Some(target_index) {
            // The snapshot can move the index before OnAddressChange updates
            // the live URL. Wait for the matching URL so the trace does not
            // settle on the previous page.
            let expected = target_url.or_else(|| {
                self.browser
                    .panel
                    .last_engine_history
                    .as_ref()
                    .and_then(|history| history.entries.get(target_index))
                    .map(|entry| entry.url.clone())
            });
            if let Some(expected) = expected
                && live_url != expected
            {
                return;
            }
            self.pending_history_travel = None;
            self.settle_browser_action_trace("settled");
            return;
        }

        // An exact index jump either lands on the target or leaves the index
        // alone. A different landing means the session stack changed while
        // the CDP request was in flight (the resolved entry id no longer maps
        // to the picked row); load the requested URL explicitly rather than
        // chasing a stale index.
        if current != start_index {
            let fallback = target_url;
            self.pending_history_travel = None;
            self.settle_browser_action_trace("index_mismatch");
            if let Some(url) = fallback {
                self.history_url_fallback(url, "index_mismatch");
            }
        }
    }

    /// Close a history action when the address change confirms it.
    pub(crate) fn settle_history_travel_on_url(&mut self, tab: crate::browser::engine::TabId) {
        let Some((pending_tab, target_index, target_url, start_index, start_url)) =
            self.pending_history_travel.as_ref().map(|pending| {
                (
                    pending.tab,
                    pending.target_index,
                    pending.target_url.clone(),
                    pending.start_index,
                    pending.start_url.clone(),
                )
            })
        else {
            return;
        };
        if pending_tab != tab {
            return;
        }
        let current = self.browser.panel.session.nav_current();
        let live_url = self.browser.panel.session.url();
        if target_index.is_none() {
            if self.single_step_landed(current, live_url, start_index, &start_url) {
                self.pending_history_travel = None;
                self.settle_browser_action_trace("settled");
            }
            return;
        }
        if current != target_index {
            return;
        }
        if let Some(expected) = target_url
            && live_url != expected
        {
            return;
        }
        self.pending_history_travel = None;
        self.settle_browser_action_trace("settled");
    }

    /// Redirected history entries can land on a URL different from the
    /// recorded entry; load completion is the final authority once the index
    /// already matches.
    pub(crate) fn settle_history_travel_on_load(&mut self, tab: crate::browser::engine::TabId) {
        let Some((pending_tab, target_index, start_index, start_url)) =
            self.pending_history_travel.as_ref().map(|pending| {
                (
                    pending.tab,
                    pending.target_index,
                    pending.start_index,
                    pending.start_url.clone(),
                )
            })
        else {
            return;
        };
        if pending_tab != tab {
            return;
        }
        let current = self.browser.panel.session.nav_current();
        let matched = match target_index {
            Some(target) => current == Some(target),
            None => self.single_step_landed(
                current,
                self.browser.panel.session.url(),
                start_index,
                &start_url,
            ),
        };
        if matched {
            self.pending_history_travel = None;
            self.settle_browser_action_trace("settled");
        }
    }

    /// Send the exact index jump. The next canonical snapshot settles it.
    pub(super) fn send_history_index(
        &mut self,
        tab: crate::browser::engine::TabId,
        target_index: usize,
    ) {
        let flow = self
            .pending_browser_trace
            .as_ref()
            .map(|pending| pending.action.flow());
        if let Some(flow) = flow {
            crate::platform::trace::event(crate::platform::trace::Lane::Engine, "command")
                .flow(flow)
                .field("command", "GoToHistoryIndex")
                .field("tab", tab.0)
                .field("index", target_index)
                .emit();
        }
        self.send_engine_traced(
            flow,
            EngineCommand::GoToHistoryIndex {
                tab,
                index: target_index,
            },
        );
    }

    /// Settle a selector jump whose DevTools round trip failed and load the
    /// requested URL as the last resort (a new history entry; forward tail
    /// lost, but the user's pick is honoured).
    pub(crate) fn on_history_jump_failed(
        &mut self,
        tab: crate::browser::engine::TabId,
        index: usize,
        reason: String,
    ) {
        let Some(pending) = self.pending_history_travel.as_ref() else {
            return;
        };
        if pending.tab != tab || pending.target_index != Some(index) {
            return;
        }
        let target_url = pending.target_url.clone();
        self.pending_history_travel = None;
        self.settle_browser_action_trace("jump_failed");
        if let Some(url) = target_url {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Browser,
                "history.fallback",
            )
            .field("url", &url)
            .field("reason", "jump_failed")
            .field("engine_reason", reason)
            .emit();
            let _ = self.navigate_browser_to(url);
        }
    }

    /// Bound a history action that never reports a landing or an error.
    pub(crate) fn check_history_travel_timeout(&mut self) {
        let expired = self
            .pending_history_travel
            .as_ref()
            .is_some_and(|pending| pending.started.elapsed() >= HISTORY_TRAVEL_TIMEOUT);
        if !expired {
            return;
        }
        let fallback = self
            .pending_history_travel
            .as_ref()
            .and_then(|pending| pending.target_url.clone());
        self.pending_history_travel = None;
        self.settle_browser_action_trace("timeout");
        if let Some(url) = fallback {
            self.history_url_fallback(url, "timeout");
        }
    }

    pub(super) fn history_url_fallback(&mut self, url: String, reason: &'static str) {
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "history.fallback")
            .field("url", &url)
            .field("reason", reason)
            .emit();
        let _ = self.navigate_browser_to(url);
    }

    pub(super) fn send_history_command(
        &mut self,
        flow: Option<crate::platform::trace::FlowId>,
        tab: crate::browser::engine::TabId,
        back: bool,
    ) {
        if let Some(flow) = flow {
            crate::platform::trace::event(crate::platform::trace::Lane::Engine, "command")
                .flow(flow)
                .field("command", if back { "GoBack" } else { "GoForward" })
                .field("tab", tab.0)
                .field("steps", 1)
                .emit();
        }
        self.send_engine_traced(
            flow,
            if back {
                EngineCommand::GoBack { tab }
            } else {
                EngineCommand::GoForward { tab }
            },
        );
    }

    /// Cancel a multi-step jump. The trace is closed as abandoned so the
    /// timeline never shows a step that was not performed.
    pub(crate) fn cancel_history_travel(&mut self, outcome: &'static str) {
        if self.pending_history_travel.take().is_none() {
            return;
        }
        if let Some(pending) = self.pending_browser_trace.take()
            && pending.kind == BrowserTraceKind::History
        {
            pending
                .action
                .abandon(outcome)
                .post(trace_browser_state(&self.browser.panel))
                .emit();
        }
    }

    /// Send an engine command, preserving the trace flow when present.
    pub(crate) fn send_engine_traced(
        &self,
        flow: Option<crate::platform::trace::FlowId>,
        command: crate::browser::engine::EngineCommand,
    ) {
        let Some(engine) = &self.browser.engine else {
            return;
        };
        if let Some(flow) = flow {
            engine.send_traced(flow, command);
        } else {
            engine.send(command);
        }
    }

    /// Record a browser action that ended before reaching the engine.
    pub(crate) fn trace_browser_noop(
        &mut self,
        action: &'static str,
        source: &'static str,
        reason: &'static str,
    ) {
        if !crate::platform::trace::actions_enabled() {
            return;
        }
        crate::platform::trace::action(crate::platform::trace::Lane::Browser, action)
            .app("browser")
            .source(source)
            .pre(trace_browser_state(&self.browser.panel))
            .begin()
            .finish("noop")
            .field("reason", reason)
            .post(trace_browser_state(&self.browser.panel))
            .emit();
    }

    /// Close the pending browser action with the settled UI/engine state.
    pub(crate) fn settle_browser_action_trace(&mut self, outcome: &'static str) {
        let Some(pending) = self.pending_browser_trace.take() else {
            return;
        };
        let session = &self.browser.panel.session;
        let actual_index = session.nav_current();
        let actual_url = session.url().to_string();
        let index_ok = pending
            .requested_index
            .is_none_or(|want| actual_index == Some(want));
        let url_ok = pending
            .requested_url
            .as_deref()
            .is_none_or(|want| actual_url == want);
        let engine_agree = self
            .browser
            .panel
            .last_engine_history
            .as_ref()
            .is_some_and(|history| {
                Some(history.current) == actual_index
                    && history
                        .entries
                        .get(history.current)
                        .map(|entry| entry.url.as_str())
                        == Some(actual_url.as_str())
            });
        let matched_by =
            if pending.requested_index.is_some() && pending.requested_index == actual_index {
                "index"
            } else if pending.requested_url.as_deref() == Some(actual_url.as_str()) {
                "url"
            } else {
                "none"
            };
        pending
            .action
            .settle(outcome)
            .post(trace_browser_state(&self.browser.panel))
            .field("actual_index", actual_index)
            .field("actual_url", &actual_url)
            .check("requested_index", index_ok)
            .check("requested_url", url_ok)
            .check("ui_engine_agree", engine_agree)
            .resolution(serde_json::json!({
                "requested_index": pending.requested_index,
                "actual_index": actual_index,
                "requested_url": pending.requested_url,
                "actual_url": actual_url,
                "matched_by": matched_by,
            }))
            .emit();
    }
}
