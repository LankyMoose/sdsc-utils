//! Browser pad, pointer, keyboard/IME, text injection, and URL edit input.
//!
//! Browser-owned `impl App` methods. Split from `browser/mod.rs` for
//! maintainability; behavior and signatures are unchanged.

use super::*;
use crate::app::{App, Message};
use crate::browser::engine::EngineCommand;
use crate::domain::navigation::{ActionOutcome, NavCue};
use crate::domain::pad::{NavAction, PadAction, PadButton, PadButtonAction};
use iced::Task;
use std::time::Instant;

impl App {
    /// Browser-window message router. Phase 2 is moving the reducer here; the
    /// methods still live beside the Launcher reducer until the move completes.
    pub(crate) fn on_browser_message(
        &mut self,
        message: crate::ui::browser::BrowserMessage,
    ) -> Task<Message> {
        use crate::ui::browser::BrowserMessage;
        match message {
            BrowserMessage::Back => self.on_browser_go_back(),
            BrowserMessage::Forward => self.on_browser_go_forward(),
            BrowserMessage::Reload => self.on_browser_reload(),
            BrowserMessage::PagePointerMoved { x, y } => self.on_browser_page_pointer_moved(x, y),
            BrowserMessage::PagePress => self.on_browser_page_press(),
            BrowserMessage::PageRelease => self.on_browser_page_release(),
            BrowserMessage::PagePointerLeft => self.on_browser_page_pointer_left(),
            BrowserMessage::PageWheel { dx, dy } => self.on_browser_page_wheel(dx, dy),
            BrowserMessage::Scrolled(y) => {
                self.browser.panel.note_scrolled(y);
                Task::none()
            }
            BrowserMessage::ToggleGrid => self.toggle_browser_grid(),
            BrowserMessage::NavStay => self.choose_browser_nav_block(true),
            BrowserMessage::NavContinue => self.choose_browser_nav_block(false),
            BrowserMessage::NavRemember => self.toggle_browser_nav_block_remember(),
            BrowserMessage::NavCapture => Task::none(),
            BrowserMessage::Backdrop => self.screen_toggle("backdrop"),
            BrowserMessage::GridActivate(id) => self.browser_grid_select(id),
            BrowserMessage::GridOpenPlus => self.browser_grid_open_plus(),
            BrowserMessage::GridCloseTab(id) => self.browser_grid_close_tab(id),
            BrowserMessage::GridToggleBookmark(id) => self.browser_grid_toggle_bookmark(id),
            BrowserMessage::GridOpenBookmark(index) => self.browser_grid_open_bookmark(index),
            BrowserMessage::GridAnimDone(generation) => {
                self.finish_browser_grid_transition(generation)
            }
            BrowserMessage::GridLayoutFrame => self
                .apply_pending_grid_scroll()
                .chain(self.invalidate_browser_window()),
            BrowserMessage::GridTick => self.browser_grid_tick(),
            BrowserMessage::TabsScrolled(x) => {
                self.browser.panel.grid.tab_scroll_x = x.max(0.0);
                Task::none()
            }
            BrowserMessage::BookmarksScrolled(x) => {
                self.browser.panel.grid.bookmark_scroll_x = x.max(0.0);
                Task::none()
            }
            #[cfg(debug_assertions)]
            BrowserMessage::Shot(shot) => self.save_browser_shot(shot),
            #[cfg(debug_assertions)]
            BrowserMessage::Capture => self.capture_browser_window(),
        }
    }

    /// Stay/Continue card input: Left/Right focus, Cross confirms, Triangle
    /// toggles Remember, Circle is Stay. Page input stays inert while shown.
    pub(super) fn on_browser_nav_block_pad(
        &mut self,
        readings: &[crate::ui::launcher::input::NavReading],
        tap_actions: &[PadAction],
    ) -> Task<Message> {
        use crate::domain::pad::{NavAction, NavPhase};
        let now = Instant::now();
        let mut stay = None;
        for reading in readings {
            if let Some(step) = self
                .browser
                .dpad_stepper
                .step(&reading.sample, now, true, false)
                && step.phase == NavPhase::First
            {
                match step.direction {
                    NavAction::Left => stay = Some(true),
                    NavAction::Right => stay = Some(false),
                    _ => {}
                }
            }
        }
        if let Some(stay) = stay
            && let Some(block) = &mut self.browser.panel.nav_block
        {
            block.stay_focused = stay;
            return self.invalidate_browser_window();
        }
        let tapped = |button| {
            tap_actions
                .iter()
                .any(|action| action.button == button && action.action == PadButtonAction::Tap)
        };
        if tapped(PadButton::Triangle) {
            return self.toggle_browser_nav_block_remember();
        }
        if tapped(PadButton::Cross) {
            let stay = self
                .browser
                .panel
                .nav_block
                .as_ref()
                .is_none_or(|block| block.stay_focused);
            return self.choose_browser_nav_block(stay);
        }
        if tapped(PadButton::Circle) {
            return self.choose_browser_nav_block(true);
        }
        Task::none()
    }

    pub(super) fn toggle_browser_nav_block_remember(&mut self) -> Task<Message> {
        if let Some(block) = &mut self.browser.panel.nav_block {
            block.remember = !block.remember;
            return self.invalidate_browser_window();
        }
        Task::none()
    }

    /// Resolve the active card. Trace the explicit choice, persist an optional
    /// remembered decision, and only then clear the card.
    pub(super) fn choose_browser_nav_block(&mut self, stay: bool) -> Task<Message> {
        let Some(block) = self.browser.panel.nav_block.take() else {
            return Task::none();
        };
        let remember = block.remember;
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.nav.choice")
            .field("tab", self.browser.panel.active_tab.0)
            .field("choice", if stay { "stay" } else { "continue" })
            .field("remember", remember)
            .field("destination", &block.target)
            .emit();
        if let Some(engine) = &self.browser.engine {
            if stay {
                if remember {
                    engine.send(EngineCommand::RememberBlockedNavigation { url: block.target });
                }
            } else if let Some(token) = block.token {
                engine.send(EngineCommand::AllowBlockedNavigation {
                    tab: self.browser.panel.active_tab,
                    url: block.target,
                    token,
                    remember,
                });
            }
        }
        self.invalidate_browser_window()
    }

    pub(super) fn on_browser_page_pointer_moved(&mut self, x: f32, y: f32) -> Task<Message> {
        if self.browser.panel.nav_block.is_some() {
            return Task::none();
        }
        if self.browser.panel.url_editing {
            return self.cancel_browser_url_edit();
        }
        if !crate::platform::debug_quiet::input_dropped() {
            self.inject_browser_move(x, y);
        }
        Task::none()
    }

    pub(super) fn on_browser_page_press(&mut self) -> Task<Message> {
        if self.browser.panel.nav_block.is_some() {
            return Task::none();
        }
        if self.browser.panel.url_editing {
            return self.cancel_browser_url_edit();
        }
        if crate::platform::debug_quiet::input_dropped() {
            return Task::none();
        }
        self.browser.panel.suppress_page_pointer_takeover = false;
        let (x, y) = self.browser.panel.page_mouse;
        self.inject_browser_press(x, y, "mouse");
        Task::none()
    }

    pub(super) fn on_browser_page_release(&mut self) -> Task<Message> {
        if self.browser.panel.nav_block.is_some() {
            return Task::none();
        }
        if crate::platform::debug_quiet::input_dropped() {
            return Task::none();
        }
        self.browser.panel.suppress_page_pointer_takeover = false;
        let (x, y) = self.browser.panel.page_mouse;
        self.inject_browser_release(x, y, "mouse");
        Task::none()
    }

    pub(super) fn on_browser_page_pointer_left(&mut self) -> Task<Message> {
        if self.browser.panel.nav_block.is_some() {
            return Task::none();
        }
        if crate::platform::debug_quiet::input_dropped() {
            return Task::none();
        }
        // The page mouse_area unmounts while the tabs grid covers it; clearing
        // CEF hover there would lose :hover state that should persist across
        // the round-trip (gamepad cursor is still the authoritative source).
        if self.browser.panel.grid.is_grid() || self.browser.panel.grid.animating() {
            crate::controller::hid::diag::diag_info(
                "ui-diag: browser page pointer left ignored (grid covering page)",
            );
            return Task::none();
        }
        let (x, y) = self.browser.panel.page_mouse;
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: browser page pointer left -> MouseLeave at ({x:.1},{y:.1}) page_mouse_active={} grid={}",
            self.browser.panel.page_mouse_active,
            self.browser.panel.grid.is_grid(),
        ));
        self.inject_browser_pointer_left(x, y, "mouse");
        Task::none()
    }

    pub(super) fn on_browser_page_wheel(&mut self, dx: i32, dy: i32) -> Task<Message> {
        if self.browser.panel.nav_block.is_some() {
            return Task::none();
        }
        if self.browser.panel.url_editing {
            return self.cancel_browser_url_edit();
        }
        if crate::platform::debug_quiet::input_dropped() {
            return Task::none();
        }
        self.browser.panel.suppress_page_pointer_takeover = false;
        let (x, y) = self.browser.panel.page_mouse;
        self.inject_browser_wheel(x, y, dx, dy, "mouse");
        Task::none()
    }

    /// Browser text-session client: insert committed text into the focused
    /// page field through CEF's key path.
    pub(crate) fn browser_text_insert(&mut self, text: &str) {
        let events = crate::browser::keys::synthetic_text(text, iced::keyboard::Modifiers::empty());
        for raw in events {
            let _ = self.on_browser_key(raw);
        }
    }

    /// Browser text-session client: insert committed text as one bulk IME
    /// commit. Used for dictation/final STT text to avoid per-character key
    /// floods through the page. Uses the stable CEF composition+finish path.
    pub(crate) fn browser_text_insert_bulk(&mut self, text: &str) {
        if text.is_empty() || !self.browser_visible || self.browser.panel.url_editing {
            return;
        }
        let tab = self.browser_tab();
        let Some(engine) = &self.browser.engine else {
            return;
        };
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.ime")
            .field("kind", "stt_commit")
            .field("len", text.chars().count())
            .emit();
        engine.send(EngineCommand::ImeSetComposition {
            tab,
            text: text.to_string(),
        });
        engine.send(EngineCommand::ImeFinishComposition { tab });
    }

    /// Browser text-session client: backspace in the focused page field.
    pub(crate) fn browser_text_backspace(&mut self) {
        if let Some(events) =
            crate::browser::keys::synthetic_named("Backspace", iced::keyboard::Modifiers::empty())
        {
            for raw in events {
                let _ = self.on_browser_key(raw);
            }
        }
    }

    /// Browser text-session client: Enter in the focused page field.
    pub(crate) fn browser_text_enter(&mut self) {
        if let Some(events) =
            crate::browser::keys::synthetic_named("Enter", iced::keyboard::Modifiers::empty())
        {
            for raw in events {
                let _ = self.on_browser_key(raw);
            }
        }
    }

    /// Browser text-session client: move the page-field caret without
    /// changing text (mirrors the overlay `<` `>` keys).
    pub(crate) fn browser_text_caret(&mut self, name: &str) {
        if let Some(events) =
            crate::browser::keys::synthetic_named(name, iced::keyboard::Modifiers::empty())
        {
            for raw in events {
                let _ = self.on_browser_key(raw);
            }
        }
    }

    /// Shared page-pointer move path for hardware and replay injection.
    pub(super) fn inject_browser_move(&mut self, x: f32, y: f32) {
        let (x, y) = self.clamp_page_mouse(x, y);
        // Grid close remounts the page mouse_area; iced replays on_move for the
        // OS pointer. Consume that one spurious event so it doesn't steal the
        // restored gamepad cursor hover.
        if self.browser.panel.suppress_page_pointer_takeover
            && !self.browser.panel.page_mouse_active
        {
            self.browser.panel.page_mouse = (x, y);
            self.browser.panel.suppress_page_pointer_takeover = false;
            crate::controller::hid::diag::diag_info(format!(
                "ui-diag: browser remount pointer move suppressed at ({x:.1},{y:.1})"
            ));
            return;
        }
        self.browser.panel.page_mouse_active = true;
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::MouseMove {
                tab: self.browser_tab(),
                x,
                y,
                modifiers: self.browser.panel.page_mouse_modifiers,
            });
        }
    }

    /// Shared page-button-down path for hardware and replay injection.
    pub(crate) fn inject_browser_press(&mut self, x: f32, y: f32, source: &'static str) {
        let (x, y) = self.clamp_page_mouse(x, y);
        self.browser.panel.page_mouse_active = true;
        let count = self.next_page_click_count(x, y);
        self.browser.panel.page_click_count = count;
        self.browser.panel.page_mouse_down = true;
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.page_press")
            .field("x", x)
            .field("y", y)
            .field("count", count)
            .field("source", source)
            .emit();
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::MouseButton {
                tab: self.browser_tab(),
                x,
                y,
                button: crate::browser::engine::BrowserMouseButton::Left,
                pressed: true,
                click_count: count,
                modifiers: self.browser.panel.page_mouse_modifiers,
            });
        }
    }

    /// Shared page-button-up path. Uses the count from the matching press so
    /// Chromium sees the same click count on down and up.
    pub(crate) fn inject_browser_release(&mut self, x: f32, y: f32, source: &'static str) {
        let (x, y) = self.clamp_page_mouse(x, y);
        self.browser.panel.page_mouse_active = true;
        if !self.browser.panel.page_mouse_down {
            return;
        }
        self.browser.panel.page_mouse_down = false;
        let count = self.browser.panel.page_click_count.max(1);
        crate::platform::trace::event(
            crate::platform::trace::Lane::Browser,
            "browser.page_release",
        )
        .field("x", x)
        .field("y", y)
        .field("count", count)
        .field("source", source)
        .emit();
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::MouseButton {
                tab: self.browser_tab(),
                x,
                y,
                button: crate::browser::engine::BrowserMouseButton::Left,
                pressed: false,
                click_count: count,
                modifiers: self.browser.panel.page_mouse_modifiers,
            });
        }
    }

    /// One full trusted left click at an explicit page point.
    #[cfg(debug_assertions)]
    pub(crate) fn inject_browser_click(&mut self, x: f32, y: f32, source: &'static str) {
        self.inject_browser_press(x, y, source);
        self.inject_browser_release(x, y, source);
    }

    /// Synthetic drag: down at the start, interpolated moves with the button
    /// flag, then up at the end. Exercises text selection without OS input.
    #[cfg(debug_assertions)]
    pub(crate) fn inject_browser_drag(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        source: &'static str,
    ) {
        self.inject_browser_press(x1, y1, source);
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            self.inject_browser_move(x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
        }
        self.inject_browser_release(x2, y2, source);
    }

    /// Pointer left the page: finish any drag and clear CEF hover.
    pub(super) fn inject_browser_pointer_left(&mut self, x: f32, y: f32, source: &'static str) {
        if self.browser.panel.page_mouse_down {
            self.inject_browser_release(x, y, source);
        }
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::MouseLeave {
                tab: self.browser_tab(),
            });
        }
    }

    /// Shared page-wheel path for hardware and replay injection.
    pub(crate) fn inject_browser_wheel(
        &mut self,
        x: f32,
        y: f32,
        dx: i32,
        dy: i32,
        source: &'static str,
    ) {
        let (x, y) = self.clamp_page_mouse(x, y);
        self.browser.panel.page_mouse_active = true;
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.page_wheel")
            .field("x", x)
            .field("y", y)
            .field("dx", dx)
            .field("dy", dy)
            .field("source", source)
            .emit();
        let Some(engine) = &self.browser.engine else {
            // Reader fallback has no CEF wheel path; invert to iced's
            // scroll-down-positive convention.
            let _ = self.scroll_browser(-(dy as f32));
            return;
        };
        engine.send(EngineCommand::MouseWheel {
            tab: self.browser_tab(),
            x,
            y,
            dx,
            dy,
        });
    }

    /// Double/triple-click count for a press at `(x, y)`. Chromium treats the
    /// second and third presses as word/paragraph selection.
    pub(super) fn next_page_click_count(&mut self, x: f32, y: f32) -> u8 {
        let (next, stamp) =
            next_click_count(self.browser.panel.page_last_click, Instant::now(), x, y);
        self.browser.panel.page_last_click = stamp;
        next
    }

    pub(super) fn clamp_page_mouse(&mut self, x: f32, y: f32) -> (f32, f32) {
        let (w, h) = self.browser.panel.viewport;
        let x = x.clamp(0.0, (w - 1.0).max(0.0));
        let y = y.clamp(0.0, (h - 1.0).max(0.0));
        self.browser.panel.page_mouse = (x, y);
        (x, y)
    }

    /// Window focus loss: finish a drag and drop keyboard modifiers so a
    /// later page move cannot inherit a stale Shift/Ctrl state.
    pub(crate) fn browser_pointer_focus_lost(&mut self) {
        let snap = self.browser.panel.cursor.snapshot();
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: browser_pointer_focus_lost pos=({:.1},{:.1}) page_mouse=({:.1},{:.1}) page_mouse_active={} attached={:?}",
            snap.x,
            snap.y,
            self.browser.panel.page_mouse.0,
            self.browser.panel.page_mouse.1,
            self.browser.panel.page_mouse_active,
            snap.attached,
        ));
        self.browser.panel.page_mouse_modifiers = keyboard_types::Modifiers::empty();
        let (x, y) = self.browser.panel.page_mouse;
        self.inject_browser_pointer_left(x, y, "unfocus");
    }

    /// Replay text injection: press+release each character through the real
    /// browser key handler. Never touches the OS keyboard. Tasks are chained so
    /// header/data-input invalidations and commits land before the next replay step.
    #[cfg(debug_assertions)]
    pub(crate) fn replay_type_text(&mut self, text: &str) -> Task<Message> {
        let events = crate::browser::keys::synthetic_text(text, iced::keyboard::Modifiers::empty());
        let task = self.replay_raw_keys(events, "text");
        crate::platform::trace::event(
            crate::platform::trace::Lane::Browser,
            "browser.synthetic_text",
        )
        .field("len", text.chars().count())
        .emit();
        task
    }

    /// Replay named-key tap through the real browser key handler. `None` means
    /// the name is not a known named key (the caller may treat it as text).
    #[cfg(debug_assertions)]
    pub(crate) fn replay_press_key(
        &mut self,
        name: &str,
        modifiers: iced::keyboard::Modifiers,
    ) -> Option<Task<Message>> {
        let events = crate::browser::keys::synthetic_named(name, modifiers)?;
        Some(self.replay_raw_keys(events.to_vec(), name))
    }

    #[cfg(debug_assertions)]
    pub(super) fn replay_raw_keys(
        &mut self,
        events: Vec<crate::browser::keys::RawKey>,
        label: &str,
    ) -> Task<Message> {
        let mut task = Task::none();
        for raw in events {
            task = task.chain(self.on_browser_key(raw));
        }
        crate::platform::trace::event(
            crate::platform::trace::Lane::Browser,
            "browser.synthetic_key",
        )
        .field("key", label)
        .emit();
        task
    }

    /// Pad tick while the standalone Browser window is the owner. Home is
    /// routed before this, so the browser never sees Home presses.
    pub(crate) fn on_browser_pad(
        &mut self,
        readings: &[crate::ui::launcher::input::NavReading],
        tap_actions: &[PadAction],
    ) -> Task<Message> {
        use crate::browser::cursor::JumpDir;
        self.browser.panel.l1_held = readings.iter().any(|reading| reading.sample.l1);
        self.browser.panel.r1_held = readings.iter().any(|reading| reading.sample.r1);
        self.browser.panel.triangle_held = readings.iter().any(|reading| reading.sample.triangle);
        if readings.is_empty() {
            return Task::none();
        }
        if readings
            .iter()
            .any(|reading| !crate::domain::pad::sample_nav_resting(&reading.sample))
        {
            // Real pad input takes pointer ownership back from the mouse.
            if self.browser.panel.page_mouse_active {
                crate::controller::hid::diag::diag_info(
                    "ui-diag: browser pad input -> page_mouse_active=false",
                );
            }
            self.browser.panel.page_mouse_active = false;
        }
        // PS is global: while Browser owns the pad it dismisses the screen
        // (the next PS restores this same Browser).
        if self.ps_released(readings) {
            crate::controller::hid::diag::diag_info("ui-diag: PS dismisses Browser");
            return self.ps_screen_toggle();
        }
        if self.browser.panel.nav_block.is_some() {
            return self.on_browser_nav_block_pad(readings, tap_actions);
        }
        if self.browser.panel.grid.is_grid() {
            return self.on_browser_grid_pad(readings, tap_actions);
        }
        // Share/Create is intentionally unbound: it must not open the tabs
        // view from the page.
        let now = std::time::Instant::now();
        let engine_mode = self.browser.panel.session.has_frame();
        // Reader fallback uses the D-pad nav bank; engine mode parks it
        // (cursor jumps run on the dedicated stepper).
        let allow_nav = !engine_mode;
        let mut tick = self.browser.nav.tick_full(
            readings, now, allow_nav, true, false, false, false, false, false,
        );
        // Source-side taps replace the old per-surface face-edge reconstruction.
        if let Some((pad, action)) = browser_tap_action(tap_actions) {
            tick.action = Some(action);
            tick.action_pad = Some(pad);
        }
        let hosted_actions = BrowserHostedActions;
        let semantic = crate::app::actions::resolve_tap(&hosted_actions, tap_actions);
        self.set_haptic_pad_from_id(
            tick.action_pad
                .as_ref()
                .or(tick.cross_completed_pad.as_ref())
                .or(tick.triangle_completed_pad.as_ref()),
        );
        if engine_mode {
            if let Some((jump, pad)) = self.poll_browser_dpad_jump(readings, now) {
                self.set_haptic_pad_from_id(Some(&pad));
                self.apply_nav_cue(NavCue::Nav);
                self.browser.panel.jump_cursor(jump);
            }
            // R3 issue flag (R3 carries no NavAction).
            let r3_down = readings.iter().any(|r| {
                r.sample
                    .held
                    .contains(&crate::ui::launcher::gesture::GestureControl::R3)
            });
            let latched = std::mem::replace(&mut self.browser.panel.r3_latched, r3_down);
            let flag = if r3_down && !latched {
                self.flag_browser_issue(now)
            } else {
                Task::none()
            };
            let action = if let Some(invoked) = semantic {
                crate::app::actions::invoke(&hosted_actions, self, invoked)
            } else {
                match tick.action {
                    Some(NavAction::Up) => {
                        self.apply_nav_cue(NavCue::Nav);
                        self.browser.panel.jump_cursor(JumpDir::Up);
                        self.invalidate_browser_window()
                    }
                    Some(NavAction::Down) => {
                        self.apply_nav_cue(NavCue::Nav);
                        self.browser.panel.jump_cursor(JumpDir::Down);
                        self.invalidate_browser_window()
                    }
                    Some(NavAction::Left) => {
                        self.apply_nav_cue(NavCue::Nav);
                        self.browser.panel.jump_cursor(JumpDir::Left);
                        self.invalidate_browser_window()
                    }
                    Some(NavAction::Right) => {
                        self.apply_nav_cue(NavCue::Nav);
                        self.browser.panel.jump_cursor(JumpDir::Right);
                        self.invalidate_browser_window()
                    }
                    Some(NavAction::Confirm) => self.click_browser_cursor(),
                    // Triangle is the URL editor; page navigation itself
                    // never uses it.
                    Some(NavAction::Triangle) => self.on_browser_url_edit(),
                    // Circle closes the Browser unless the URL well owns the
                    // pad; in that case it cancels the edit first.
                    Some(NavAction::Cancel) => self.on_browser_circle(),
                    Some(NavAction::ToggleMagnetism) => {
                        self.apply_action_outcome(ActionOutcome::Accepted {
                            cue: NavCue::Action,
                        });
                        let magnet = !self.browser.panel.cursor.snapshot().magnet;
                        self.browser.panel.cursor.set_magnet(magnet);
                        crate::platform::app_log::info(format!(
                            "ui-diag: browser magnet {}",
                            if magnet { "on" } else { "off" }
                        ));
                        self.invalidate_browser_window()
                    }
                    _ => Task::none(),
                }
            };
            Task::batch(vec![flag, action])
        } else {
            // Reader fallback: D-pad scrolls text, Cross restores the page.
            if let Some(invoked) = semantic {
                return crate::app::actions::invoke(&hosted_actions, self, invoked);
            }
            match tick.action {
                Some(NavAction::Up) | Some(NavAction::Left) => {
                    self.apply_nav_cue(NavCue::Nav);
                    self.scroll_browser(-crate::ui::browser::view::BROWSER_SCROLL_STEP)
                }
                Some(NavAction::Down) | Some(NavAction::Right) => {
                    self.apply_nav_cue(NavCue::Nav);
                    self.scroll_browser(crate::ui::browser::view::BROWSER_SCROLL_STEP)
                }
                Some(NavAction::Confirm) => self.on_browser_go_default(),
                Some(NavAction::Triangle) => self.on_browser_url_edit(),
                Some(NavAction::Cancel) => self.on_browser_circle(),
                _ => Task::none(),
            }
        }
    }

    /// Update the tabs-view frame pull for the current stick state. Returns
    /// true when the pull just started, so the caller can kick one redraw
    /// before the ticker owns the loop.
    pub(super) fn sync_grid_nav_demand(&mut self, active: bool) -> bool {
        let now = Instant::now();
        let was = self.browser.panel.grid.nav_ticking;
        let keep = self.browser.grid_nav_clock.demand(active, now);
        self.browser.panel.grid.nav_ticking = keep;
        keep && !was
    }

    /// Grid-mode pad routing. D-pad edges move card focus; face taps map to
    /// card actions. Held sticks are pulled by `browser_grid_tick`, not
    /// inferred from these edges. Page input is fully parked while the grid
    /// owns the surface.
    pub(crate) fn on_browser_grid_pad(
        &mut self,
        readings: &[crate::ui::launcher::input::NavReading],
        tap_actions: &[PadAction],
    ) -> Task<Message> {
        let pull_started = self.sync_grid_nav_demand(grid_stick_active(readings));
        if self.browser.panel.grid.animating() {
            if self.browser.panel.grid.mode == crate::ui::browser::grid::GridMode::Entering
                && let Some(mv) = grid_direction(readings)
            {
                self.browser.pending_grid_move = Some(mv);
            }
            return Task::none();
        }
        let previous_haptic = self.haptic_pad_serial.take();
        let mut task = Task::none();
        if !readings.is_empty() {
            // Run the shared per-pad bank, not a bare stepper: it supplies the
            // MENU arming/neutral grace and per-pad repeat. Digital D-pad
            // frames stay on this edge path; held sticks also continue here
            // until the pull tick takes over.
            if let Some((jump, pad)) =
                grid_nav_move(&mut self.browser.grid_nav, readings, Instant::now())
            {
                self.set_haptic_pad_from_id(Some(&pad));
                let (outcome, move_task) = self.browser_grid_move_focus(jump);
                self.apply_move_outcome(outcome);
                task = task.chain(move_task);
            }
        }
        let button = tap_actions
            .iter()
            .find(|action| action.action == PadButtonAction::Tap);
        if let Some(action) = button {
            self.set_haptic_pad_from_id(Some(&action.pad));
            let action = match action.button {
                // Share/Create is unbound on the page and in the tabs view.
                PadButton::Create => Task::none(),
                PadButton::Circle => self.return_to_home_screen(),
                PadButton::Cross => self.browser_grid_activate_focus(),
                PadButton::Square => self.browser_grid_close_focused_tab(),
                PadButton::Triangle => self.browser_grid_toggle_focused_bookmark(),
                _ => Task::none(),
            };
            task = task.chain(action);
        }
        if pull_started {
            // The first held-stick edge only flips the pull flag; present once
            // so the ticker can publish its first `GridTick`.
            task = task.chain(self.invalidate_browser_window());
        }
        self.haptic_pad_serial = previous_haptic;
        task
    }

    pub(super) fn browser_grid_activate_focus(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        match self.browser.panel.grid.focus {
            GridFocus::Tab(id) => self.browser_grid_select(id),
            GridFocus::Plus => self.browser_grid_open_plus(),
            GridFocus::Bookmark(index) => self.browser_grid_open_bookmark(index),
        }
    }

    pub(super) fn browser_grid_close_focused_tab(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        match self.browser.panel.grid.focus {
            GridFocus::Tab(id) => self.browser_grid_close_tab(id),
            _ => Task::none(),
        }
    }

    pub(super) fn browser_grid_toggle_focused_bookmark(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        match self.browser.panel.grid.focus {
            GridFocus::Tab(id) => self.browser_grid_toggle_bookmark(id),
            GridFocus::Bookmark(index) => {
                if self.browser.panel.remove_bookmark(index) {
                    self.apply_action_outcome(ActionOutcome::Accepted {
                        cue: NavCue::Action,
                    });
                    let len = self.browser.panel.bookmarks.len();
                    self.browser.panel.grid.focus = if len == 0 {
                        GridFocus::Tab(self.browser.panel.active_tab)
                    } else {
                        GridFocus::Bookmark(index.min(len - 1))
                    };
                    return self.invalidate_browser_window();
                }
                Task::none()
            }
            GridFocus::Plus => Task::none(),
        }
    }

    /// Escape cancels URL editing but never closes the Browser.
    pub(crate) fn browser_cancel(&mut self) -> Task<Message> {
        if self.browser.panel.url_editing {
            return self.cancel_browser_url_edit();
        }
        Task::none()
    }

    /// Circle: cancel URL editing when it owns the pad, else suspend the
    /// Browser and return to the Home screen.
    pub(crate) fn on_browser_circle(&mut self) -> Task<Message> {
        if self.browser.panel.url_editing {
            return self.cancel_browser_url_edit();
        }
        // Page -> tabs. Tabs -> Home is handled by the grid pad path.
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.grid.open")
            .field("source", "circle")
            .emit();
        self.open_browser_grid()
    }

    /// Open the URL editor (Triangle). If already editing, commit instead.
    pub(crate) fn on_browser_url_edit(&mut self) -> Task<Message> {
        if self.browser.panel.url_editing {
            return self.commit_browser_url_edit();
        }
        self.browser.panel.start_url_edit();
        let session = BrowserUrlDataInputSession::with_history(&self.browser.panel.session);
        self.request_data_input(Box::new(session), None)
    }

    /// Commit the URL draft through the same navigate funnel as page links.
    pub(crate) fn commit_browser_url_edit(&mut self) -> Task<Message> {
        if !self.browser.panel.url_editing {
            return Task::none();
        }
        let draft = self.browser.panel.url_draft.trim().to_string();
        let input_for_url = self.data_input.state.open && self.browser.panel.url_editing;
        self.browser.panel.cancel_url_edit();
        let close = if input_for_url {
            self.close_data_input("url_commit")
        } else {
            Task::none()
        };
        let redraw = self.invalidate_browser_window();
        if draft.is_empty() {
            return close.chain(redraw);
        }
        let navigate = self.navigate_browser_to(draft);
        // Closing the URL keyboard can leave CEF's OSR paint paused; reassert
        // engine visibility and OS focus so the committed page presents.
        self.resume_browser_engine();
        let focus = self
            .browser_window
            .map(crate::ui::layout::focus_window)
            .unwrap_or_else(Task::none);
        close.chain(navigate).chain(focus).chain(redraw)
    }

    /// Cancel URL editing and dismiss data input when it belongs to the URL well.
    pub(crate) fn cancel_browser_url_edit(&mut self) -> Task<Message> {
        if self.data_input.state.open && self.browser.panel.url_editing {
            return self.close_data_input("url_cancel");
        }
        self.browser.panel.cancel_url_edit();
        self.invalidate_browser_window()
    }

    /// Force the Browser window to redraw after header-only state changes.
    /// The debug replay `text` path drops returned tasks, but the
    /// data-input/hardware editing paths chain this so the URL draft is
    /// visible as it grows.
    pub(crate) fn invalidate_browser_window(&self) -> Task<Message> {
        self.browser_window
            .map(crate::ui::layout::invalidate_window)
            .unwrap_or_else(Task::none)
    }

    /// Hardware-keyboard editing of the URL draft. The system keyboard feeds
    /// the same state through `apply_data_input_*`; neither path reaches CEF
    /// while the URL well owns text.
    pub(super) fn on_browser_url_key(
        &mut self,
        raw: crate::browser::keys::RawKey,
    ) -> Task<Message> {
        use iced::keyboard::Key;
        use iced::keyboard::key::Named;
        if !raw.pressed || raw.modifiers.control() || raw.modifiers.alt() {
            return Task::none();
        }
        match &raw.key {
            Key::Character(value) => {
                self.browser.panel.url_edit_insert(value, usize::MAX);
                self.invalidate_browser_window()
            }
            Key::Named(Named::Backspace) => {
                self.browser.panel.url_edit_backspace(usize::MAX);
                self.invalidate_browser_window()
            }
            Key::Named(Named::Enter) => self.commit_browser_url_edit(),
            Key::Named(Named::Escape) => self.cancel_browser_url_edit(),
            _ => Task::none(),
        }
    }

    /// Platform IME events for the page. These become CEF
    /// composition/commit calls.
    pub(crate) fn on_browser_ime(
        &mut self,
        id: iced::window::Id,
        event: iced::advanced::input_method::Event,
    ) -> Task<Message> {
        use iced::advanced::input_method::Event;
        if Some(id) != self.browser_window || !self.browser_visible {
            return Task::none();
        }
        if self.browser.panel.url_editing {
            return Task::none();
        }
        let tab = self.browser_tab();
        let Some(engine) = &self.browser.engine else {
            return Task::none();
        };
        match event {
            Event::Opened => {}
            Event::Closed => {
                engine.send(EngineCommand::ImeCancelComposition { tab });
            }
            Event::Preedit(text, _) => {
                crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.ime")
                    .field("kind", "preedit")
                    .field("len", text.chars().count())
                    .emit();
                if text.is_empty() {
                    engine.send(EngineCommand::ImeCancelComposition { tab });
                } else {
                    engine.send(EngineCommand::ImeSetComposition { tab, text });
                }
            }
            Event::Commit(text) => {
                crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.ime")
                    .field("kind", "commit")
                    .field("len", text.chars().count())
                    .emit();
                if text.is_empty() {
                    engine.send(EngineCommand::ImeFinishComposition { tab });
                } else {
                    // CEF's windowless commit path is unreliable on Windows;
                    // stage the committed text as a composition and finish it,
                    // which inserts the same text through the stable path.
                    engine.send(EngineCommand::ImeSetComposition {
                        tab,
                        text: text.clone(),
                    });
                    engine.send(EngineCommand::ImeFinishComposition { tab });
                }
            }
        }
        Task::none()
    }

    /// Keyboard while the standalone Browser window has focus.
    pub(crate) fn on_browser_key(&mut self, raw: crate::browser::keys::RawKey) -> Task<Message> {
        use crate::ui::browser::BrowserMessage;
        use iced::keyboard::Key;
        use iced::keyboard::key::Named;
        self.browser.panel.page_mouse_modifiers =
            crate::browser::keys::engine_modifiers(&raw.modifiers);
        if self.browser.panel.url_editing {
            return self.on_browser_url_key(raw);
        }
        if self.browser.panel.grid.is_grid() {
            if raw.pressed && matches!(raw.key, Key::Named(Named::Escape)) {
                return self.close_browser_grid(None);
            }
            return Task::none();
        }
        if matches!(raw.key, Key::Named(Named::Escape)) {
            if !raw.pressed {
                return Task::none();
            }
            return self.browser_cancel();
        }
        if raw.pressed {
            if raw.modifiers.control()
                && let Key::Character(text) = &raw.key
                && text.to_lowercase().as_str() == "r"
            {
                return self.on_browser_message(BrowserMessage::Reload);
            }
            if raw.modifiers.alt() {
                match &raw.key {
                    Key::Named(Named::ArrowLeft) => {
                        return self.on_browser_message(BrowserMessage::Back);
                    }
                    Key::Named(Named::ArrowRight) => {
                        return self.on_browser_message(BrowserMessage::Forward);
                    }
                    _ => {}
                }
            }
        }
        if self.browser.engine.is_some() {
            if let Some(engine) = &self.browser.engine {
                let tab = self.browser_tab();
                engine.send(crate::browser::engine::EngineCommand::Key(
                    crate::browser::engine::TabKey {
                        tab,
                        event: crate::browser::keys::map_event(&raw),
                    },
                ));
            }
            return Task::none();
        }
        // Reader fallback keyboard.
        if !raw.pressed {
            return Task::none();
        }
        match raw.key {
            Key::Named(Named::ArrowUp) => {
                self.scroll_browser(-crate::ui::browser::view::BROWSER_SCROLL_STEP)
            }
            Key::Named(Named::ArrowDown) => {
                self.scroll_browser(crate::ui::browser::view::BROWSER_SCROLL_STEP)
            }
            Key::Named(Named::Enter) => self.on_browser_go_default(),
            _ => Task::none(),
        }
    }
}
