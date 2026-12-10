//! Browser session, navigation, frame/engine events, and capture.
//!
//! Browser-owned `impl App` methods. Split from `browser/mod.rs` for
//! maintainability; behavior and signatures are unchanged.

use super::*;
use crate::app::{App, Message};
use crate::browser::cursor::JumpDir;
use crate::browser::engine::{EngineCommand, EngineEvent};
use crate::domain::navigation::{ActionOutcome, NavCue};
use crate::domain::pad::{NavAction, PadId};
use crate::ui::launcher::input as launcher_input;
use iced::Task;
use iced::widget::operation;
#[cfg(debug_assertions)]
use std::time::Duration;
use std::time::Instant;

impl App {
    /// Browser toggle: foreground the browser app through the multi-app
    /// manager and open the surface; toggling again suspends (close cancels
    /// in-flight work but keeps the cached page for an instant resume).
    /// Match the browser surface and engine viewport to the current 16:9
    /// card layout. No-op when the computed page size is unchanged.
    pub(crate) fn sync_browser_viewport(&mut self) {
        let (sw, sh) = self
            .browser_window_size
            .or_else(|| self.browser_monitor_cover.map(|c| (c.width, c.height)))
            .unwrap_or((1920.0, 1080.0));
        let (page_w, page_h) = crate::ui::browser::view::fullscreen_layout(sw, sh);
        if !self.browser.panel.set_viewport(page_w, page_h) {
            return;
        }
        if let Some(engine) = &self.browser.engine {
            crate::controller::hid::diag::diag_info(format!(
                "ui-diag: browser viewport {page_w:.0}x{page_h:.0}"
            ));
            engine.send(EngineCommand::Resize {
                width: page_w.round().max(1.0) as u32,
                height: page_h.round().max(1.0) as u32,
            });
        }
    }

    pub(crate) fn open_browser_session(&mut self) -> Task<Message> {
        self.note_launcher_activity();
        // Screen commits own their one cue (Home tile / PS session path);
        // the session setup itself stays silent so Home -> Browser cannot
        // double-sound.
        let _ = self.home_apps.open(crate::app::home::AppId::Browser);
        self.browser.panel.session.open_surface();
        // The card's 16:9 page area drives the engine viewport; sync before
        // the first frame so the cursor space and image are the same size.
        self.sync_browser_viewport();
        // Tabs are not persisted across restarts; open the default page on a
        // fresh surface, resume the cached page otherwise.
        if self.browser.panel.session.url().is_empty()
            || self.browser.panel.session.url() == crate::browser::BLANK_PAGE_URL
        {
            let task = self.on_browser_go_default_silent();
            self.resume_browser_engine();
            crate::controller::hid::diag::diag_info("ui-diag: browser session open (default page)");
            return task;
        }
        self.resume_browser_engine();
        crate::controller::hid::diag::diag_info("ui-diag: browser session open");
        Task::none()
    }

    /// Browser default page. Hardcoded until the settings screen lands, then a
    /// pref; navigation is via page links/search plus back/forward/reload.
    pub(crate) fn on_browser_go_default(&mut self) -> Task<Message> {
        self.navigate_browser_to_with_cue(
            crate::browser::default_url(),
            Some(crate::domain::navigation::NavCue::Nav),
        )
    }

    /// Default-page reset for the final-tab close: the caller owns the one
    /// `Nav` cue, so the navigation itself must stay silent.
    pub(super) fn on_browser_go_default_silent(&mut self) -> Task<Message> {
        self.navigate_browser_to_with_cue(crate::browser::default_url(), None)
    }

    /// Active tab id for engine commands. The backend gates input to the
    /// active tab; navigation/history apply per tab.
    pub(crate) fn browser_tab(&self) -> crate::browser::engine::TabId {
        self.browser.panel.active_tab
    }

    /// Switch the live tab. Dormant stored tabs create their engine view on
    /// first activation; loaded tabs just foreground their existing view.
    /// Activate a tab selected from the tabs view. The grid close already
    /// played the navigation cue at the start of the FLIP, so this must stay
    /// silent (otherwise one selection emits two sounds/haptics).
    pub(crate) fn activate_browser_tab(
        &mut self,
        id: crate::browser::engine::TabId,
    ) -> Task<Message> {
        if id == self.browser.panel.active_tab {
            return Task::none();
        }
        let loaded = self.browser.panel.tab_loaded(id);
        let title = self
            .browser
            .panel
            .tab_page(id)
            .and_then(|page| page.session.title().map(str::to_string));
        if !self.browser.panel.activate_tab(id) {
            return Task::none();
        }
        let url = self.browser.panel.session.url().to_string();
        self.browser.panel.session.open_surface();
        let mut generation = None;
        if !loaded {
            let generation_value = self.browser.panel.session.begin_load(url.clone());
            if let Some(title) = title {
                self.browser.panel.session.note_title(Some(title));
            }
            generation = Some(generation_value);
            if self.browser.engine.is_none() {
                self.browser
                    .panel
                    .session
                    .apply_failed(generation_value, "Browser engine not installed".to_string());
            }
        }
        if let Some(engine) = &self.browser.engine {
            if let Some(generation) = generation {
                let frame = std::sync::Arc::clone(self.browser.panel.session.frame_slot());
                engine.send(EngineCommand::OpenTab {
                    tab: id,
                    url,
                    generation,
                    frame,
                });
                if let Some(tab) = self.browser.panel.tab_mut(id) {
                    tab.engine_attached = true;
                }
            }
            engine.send(EngineCommand::SetActiveTab { tab: id });
        }
        self.note_launcher_activity();
        self.resume_browser_engine();
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.tab.switch")
            .field("tab", id.0)
            .field("loaded", loaded)
            .emit();
        self.invalidate_browser_window()
    }

    /// Open a new foreground tab (grid plus card, popup, future bookmark
    /// action). The new page loads from birth through `OpenTab`.
    pub(crate) fn open_browser_tab(&mut self, url: Option<String>) -> Task<Message> {
        if self.browser.panel.tabs.len() >= crate::browser::tabs::MAX_SAVED_TABS {
            crate::controller::hid::diag::diag_info("ui-diag: browser tab cap reached");
            return Task::none();
        }
        let url = url.unwrap_or_else(crate::browser::default_url);
        let url = crate::browser::nav::resolve_navigate_target(&url);
        if url.is_empty() {
            return Task::none();
        }
        let (id, generation) = self.browser.panel.create_tab(url.clone());
        self.browser.panel.sync_grid_visual();
        if let Some(engine) = &self.browser.engine {
            let frame = std::sync::Arc::clone(self.browser.panel.session.frame_slot());
            engine.send(EngineCommand::OpenTab {
                tab: id,
                url,
                generation,
                frame,
            });
            if let Some(tab) = self.browser.panel.tab_mut(id) {
                tab.engine_attached = true;
            }
            engine.send(EngineCommand::SetActiveTab { tab: id });
        } else {
            self.browser
                .panel
                .session
                .apply_failed(generation, "Browser engine not installed".to_string());
        }
        self.note_launcher_activity();
        self.apply_nav_cue(NavCue::Action);
        self.resume_browser_engine();
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.tab.open")
            .field("tab", id.0)
            .field("tabs", self.browser.panel.tabs.len())
            .emit();
        self.invalidate_browser_window()
    }

    /// Close one tab. The final tab is reset to the default page rather than
    /// leaving the Browser with no live surface. Silent: the caller owns the
    /// single cue for the outcome it receives.
    pub(crate) fn close_browser_tab(
        &mut self,
        id: crate::browser::engine::TabId,
    ) -> crate::ui::browser::state::TabCloseOutcome {
        use crate::ui::browser::state::TabCloseOutcome;
        let outcome = self.browser.panel.tab_close_outcome(id);
        match outcome {
            TabCloseOutcome::Rejected => {}
            TabCloseOutcome::ResetDefault => {
                // Last tab: keep the card and reset it to the default page.
                // Stay in the tabs view; the user opens the card when they
                // want the page. (Zero tabs is not allowed.) The reset
                // navigation is silent; the close caller emits the Nav cue.
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.tab.close",
                )
                .field("tab", id.0)
                .field("next", "last_tab_default")
                .emit();
                let _ = self.on_browser_go_default_silent();
            }
            TabCloseOutcome::Closed { next } if next != self.browser.panel.active_tab => {
                let panel = &mut self.browser.panel;
                let loaded = panel.tab_loaded(next);
                let title = panel
                    .tab_page(next)
                    .and_then(|page| page.session.title().map(str::to_string));
                // Activating selects the tab record; removing then drops only
                // the closed id (page state never swaps between tabs).
                panel.activate_tab(next);
                panel.remove_tab(id);
                let url = panel.session.url().to_string();
                panel.session.open_surface();
                let mut generation = None;
                if !loaded {
                    let generation_value = panel.session.begin_load(url.clone());
                    if let Some(title) = title {
                        panel.session.note_title(Some(title));
                    }
                    generation = Some(generation_value);
                }
                if let Some(engine) = &self.browser.engine {
                    engine.send(EngineCommand::CloseTab { tab: id });
                    if let Some(generation) = generation {
                        let frame = std::sync::Arc::clone(panel.session.frame_slot());
                        engine.send(EngineCommand::OpenTab {
                            tab: next,
                            url,
                            generation,
                            frame,
                        });
                        if let Some(tab) = panel.tab_mut(next) {
                            tab.engine_attached = true;
                        }
                    }
                    engine.send(EngineCommand::SetActiveTab { tab: next });
                } else if let Some(generation) = generation {
                    panel
                        .session
                        .apply_failed(generation, "Browser engine not installed".to_string());
                }
                self.note_launcher_activity();
                self.resume_browser_engine();
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.tab.close",
                )
                .field("tab", id.0)
                .field("next", next.0)
                .emit();
                let _ = self.invalidate_browser_window();
            }
            TabCloseOutcome::Closed { .. } => {
                let panel = &mut self.browser.panel;
                panel.remove_tab(id);
                if let Some(engine) = &self.browser.engine {
                    engine.send(EngineCommand::CloseTab { tab: id });
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.tab.close",
                )
                .field("tab", id.0)
                .emit();
                let _ = self.invalidate_browser_window();
            }
        }
        outcome
    }

    /// Re-sync the pad cursor as the engine mouse for the live tab (after
    /// resume, tab switch, or popup adopt — hover state went stale).
    pub(crate) fn sync_live_mouse(&mut self) {
        let tab = self.browser.panel.active_tab;
        // Clamp out of the header zone: the engine's viewport starts at
        // y=0 and has no use for negative points.
        let cursor = self.browser.panel.cursor.snapshot();
        let (qx, qy) = (cursor.x as i32, cursor.y.max(0.0) as i32);
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: sync_live_mouse tab={} pos=({:.1},{:.1}) q=({},{}) page_mouse_active={} attached={:?}",
            tab.0,
            cursor.x,
            cursor.y,
            qx,
            qy,
            self.browser.panel.page_mouse_active,
            cursor.attached,
        ));
        self.browser.panel.cursor.mark_mouse_sent((qx, qy));
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::MouseMove {
                tab,
                x: qx as f32,
                y: qy as f32,
                modifiers: keyboard_types::Modifiers::empty(),
            });
        }
    }

    /// Resume a suspended engine under an open browser surface. Close
    /// suspends but keeps the cached page, so reopening Launcher (or the
    /// surface) resumes where it left off: un-suspend, re-show, and re-sync
    /// the mouse, since hover state went stale while suspended. No-op
    /// unless the surface is open.
    pub(crate) fn resume_browser_engine(&mut self) {
        if !self.browser.panel.session.is_open() {
            return;
        }
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::Resume);
            engine.send(EngineCommand::SetVisible { visible: true });
        }
        // Re-sync the mouse after suspension: hover state is stale.
        self.sync_live_mouse();
        self.sync_browser_theme();
    }

    pub(crate) fn close_browser_surface(&mut self) -> Task<Message> {
        self.cancel_history_travel("surface_closed");
        self.settle_browser_grid_for_close();
        let _ = self.home_apps.close(crate::app::home::AppId::Browser);
        self.browser.panel.close_surface();
        // A held D-pad must not jump the cursor of the next opened page.
        self.browser.dpad_stepper.reset();
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::SetVisible { visible: false });
            engine.send(EngineCommand::Suspend);
        }
        crate::controller::hid::diag::diag_info("ui-diag: browser session close (suspend)");
        Task::none()
    }

    /// Send a load to the CEF worker (frames arrive via
    /// [`Message::BrowserEngine`]). Generation-guarded so a suspend/close
    /// before completion is ignored.
    /// Push the OS light/dark mode to the engine (`prefers-color-scheme`).
    /// No-op without an engine or when the OS gives no answer.
    pub(crate) fn sync_browser_theme(&mut self) {
        let Some(engine) = &self.browser.engine else {
            return;
        };
        if let Some(dark) = crate::platform::appearance::system_dark_mode() {
            engine.send(EngineCommand::SetDarkMode { dark });
        }
    }

    pub(crate) fn navigate_browser_to(&mut self, url: String) -> Task<Message> {
        self.navigate_browser_to_with_cue(url, Some(crate::domain::navigation::NavCue::Nav))
    }

    pub(super) fn navigate_browser_to_with_cue(
        &mut self,
        url: String,
        cue: Option<crate::domain::navigation::NavCue>,
    ) -> Task<Message> {
        self.cancel_history_travel("navigate");
        let current = self.browser.panel.session.url().to_string();
        let raw = if url.trim().is_empty() { current } else { url };
        let url = crate::browser::nav::resolve_navigate_target(&raw);
        if url.is_empty() {
            self.trace_browser_noop("browser.navigate", "ui", "empty_url");
            return Task::none();
        }
        let source = if crate::platform::trace::replay::replaying() {
            "replay"
        } else {
            "ui"
        };
        let flow = if self.browser.engine.is_some() {
            self.begin_browser_action_trace("browser.navigate", source, None, Some(url.clone()))
        } else {
            None
        };
        self.browser.panel.scroll_y = 0.0;
        self.browser.panel.text_session_active = false;
        // Fresh page: cursor back to center; focusables arrive with the
        // accessibility tree. Recenter the existing cursor so the live
        // viewport bounds (not the 800x600 defaults) survive navigation.
        self.browser.panel.cursor.reset_for_page();
        self.browser.panel.focusables.clear();
        self.browser.panel.focusables_url = None;
        let generation = self.browser.panel.session.begin_load(url.clone());
        if let Some(pending) = self.pending_browser_trace.as_mut() {
            pending.generation = Some(generation);
        }
        self.note_launcher_activity();
        if let Some(cue) = cue {
            self.apply_nav_cue(cue);
        }
        if self.browser.engine.is_none() {
            // The engine is mandatory; Home tile handles the missing-engine
            // install flow before a window ever opens.
            self.browser
                .panel
                .session
                .apply_failed(generation, "Browser engine not installed".to_string());
            crate::platform::trace::action(
                crate::platform::trace::Lane::Browser,
                "browser.navigate",
            )
            .app("browser")
            .source("ui")
            .field("url", &url)
            .pre(crate::app::browser::trace_browser_state(
                &self.browser.panel,
            ))
            .begin()
            .finish("failed")
            .field("reason", "engine_unavailable")
            .post(crate::app::browser::trace_browser_state(
                &self.browser.panel,
            ))
            .emit();
            return Task::none();
        }
        let tab = self.browser_tab();
        if let Some(flow) = flow {
            crate::platform::trace::event(crate::platform::trace::Lane::Engine, "command")
                .flow(flow)
                .field("command", "Navigate")
                .field("tab", tab.0)
                .field("generation", generation)
                .field("url", &url)
                .emit();
        }
        self.send_engine_traced(
            flow,
            EngineCommand::Navigate {
                tab,
                url,
                generation,
            },
        );
        self.sync_browser_theme();
        Task::none()
    }

    pub(crate) fn on_browser_go_back(&mut self) -> Task<Message> {
        if self.browser.engine.is_none() {
            self.trace_browser_noop("browser.history.back", "pad", "engine_unavailable");
            return Task::none();
        }
        if self.browser.panel.session.nav_current().is_none() {
            self.trace_browser_noop("browser.history.back", "pad", "no_stack");
            return Task::none();
        }
        if !self.browser.panel.can_go_back() {
            self.trace_browser_noop("browser.history.back", "pad", "no_back_entry");
            return Task::none();
        }
        self.start_history_step("browser.history.back", "pad", true);
        Task::none()
    }

    pub(crate) fn on_browser_go_forward(&mut self) -> Task<Message> {
        if self.browser.engine.is_none() {
            self.trace_browser_noop("browser.history.forward", "pad", "engine_unavailable");
            return Task::none();
        }
        if self.browser.panel.session.nav_current().is_none() {
            self.trace_browser_noop("browser.history.forward", "pad", "no_stack");
            return Task::none();
        }
        if !self.browser.panel.can_go_forward() {
            self.trace_browser_noop("browser.history.forward", "pad", "no_forward_entry");
            return Task::none();
        }
        self.start_history_step("browser.history.forward", "pad", false);
        Task::none()
    }

    /// Dormant DevTools history jump: traverse to an absolute session index.
    /// History travel jumps directly through CEF's DevTools protocol
    /// (`Page.navigateToHistoryEntry`), so skippable entries cannot be skipped
    /// and the forward tail survives. No v0 UI invokes this; the backend stays
    /// exact for the future redesign.
    pub(crate) fn on_browser_history_pick(&mut self, index: usize) -> Task<Message> {
        let prepared = {
            let session = &self.browser.panel.session;
            match (session.nav_current(), session.nav_entry(index)) {
                (Some(current), Some(entry)) => Some((current, entry.url.clone())),
                _ => None,
            }
        };
        let Some((current, url)) = prepared else {
            self.trace_browser_noop("browser.history.pick", "action", "missing_entry");
            return Task::none();
        };
        if self.browser.engine.is_none() {
            self.trace_browser_noop("browser.history.pick", "action", "engine_unavailable");
            // Reader fallback has no session-history traversal; keep the
            // plain fetch path (forward tail may prune there).
            return self.navigate_browser_to(url);
        }
        if index == current {
            let pre = crate::app::browser::trace_browser_state(&self.browser.panel);
            crate::platform::trace::action(
                crate::platform::trace::Lane::Browser,
                "browser.history.pick",
            )
            .app("browser")
            .source("action")
            .field("requested_index", index)
            .field("requested_url", url.as_str())
            .pre(pre)
            .begin()
            .finish("noop")
            .field("reason", "already_current")
            .post(crate::app::browser::trace_browser_state(
                &self.browser.panel,
            ))
            .check("already_current", true)
            .emit();
            return Task::none();
        }
        self.note_launcher_activity();
        self.apply_nav_cue(NavCue::Nav);
        self.start_history_travel("browser.history.pick", "action", index, Some(url));
        Task::none()
    }

    /// Dock the cursor onto a page-focused element (autofocus attribute, JS
    /// `.focus()`). Returns true when docked. Requires the magnet on, the
    /// stick at rest (an active steer means the user is driving and wins
    /// over the page), no mid-flight jump, and a live target — page intent
    /// never yanks a driven cursor.
    pub(crate) fn try_dock_focused(&mut self, id: u64) -> bool {
        let panel = &mut self.browser.panel;
        let snapshot = panel.cursor.snapshot();
        if !snapshot.magnet || snapshot.fly_to.is_some() {
            return false;
        }
        let stick = panel.cursor.last_stick();
        if stick.0.hypot(stick.1) != 0.0 {
            return false;
        }
        let Some(item) = panel.focusables.iter().find(|o| o.id == id).cloned() else {
            return false;
        };
        let mut cursor = panel.cursor.lock();
        cursor.cursor.attached = Some(id);
        cursor.cursor.dock_blend = 1.0;
        cursor.cursor.vx = 0.0;
        cursor.cursor.vy = 0.0;
        cursor.cursor.break_armed = false;
        cursor.cursor.docked_for = 0.0;
        if cursor.cursor.no_dock == Some(id) {
            cursor.cursor.no_dock = None;
        }
        let view_w = cursor.cursor.view_w;
        let view_h = cursor.cursor.view_h;
        cursor.cursor.x = (item.x + item.w / 2.0).clamp(0.0, view_w);
        cursor.cursor.y = (item.y + item.h / 2.0).clamp(0.0, view_h);
        let (cx, cy) = (cursor.cursor.x, cursor.cursor.y);
        cursor.cursor.last_dock = Some((item.x, item.y, item.w, item.h));
        drop(cursor);
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: browser autofocus dock {id} pos=({cx:.1},{cy:.1}) rect=({:.1},{:.1},{:.1},{:.1})",
            item.x, item.y, item.w, item.h
        ));
        true
    }

    /// Semantic reload action (Options default).
    pub(crate) fn on_browser_reload(&mut self) -> Task<Message> {
        if self.browser.engine.is_none() || self.browser.panel.session.url().is_empty() {
            return self.on_browser_go_default();
        }
        let url = self.browser.panel.session.url().to_string();
        let source = if crate::platform::trace::replay::replaying() {
            "replay"
        } else {
            "action"
        };
        let flow =
            self.begin_browser_action_trace("browser.reload", source, None, Some(url.clone()));
        let generation = self.browser.panel.session.begin_reload();
        if let Some(pending) = self.pending_browser_trace.as_mut() {
            pending.generation = Some(generation);
        }
        self.note_launcher_activity();
        self.apply_action_outcome(ActionOutcome::Accepted {
            cue: NavCue::Action,
        });
        let tab = self.browser_tab();
        if let Some(flow) = flow {
            crate::platform::trace::event(crate::platform::trace::Lane::Engine, "command")
                .flow(flow)
                .field("command", "Reload")
                .field("tab", tab.0)
                .field("generation", generation)
                .emit();
        }
        self.send_engine_traced(
            flow,
            EngineCommand::Reload {
                tab,
                generation,
                ignore_cache: false,
            },
        );
        Task::none()
    }

    /// D-pad cursor jumps for engine mode. The banked nav stepper stays
    /// parked there (stick moves must never double-fire into both cursor
    /// and nav), which would otherwise starve the `jump_cursor` arms of
    /// `tick.action`. Runs a dedicated stepper on a stickless mask instead:
    /// press jumps at once, holds repeat, D-pad release resets at once.
    /// Returns the jump (if any); the caller applies it alongside whatever
    /// `tick.action` carried (face buttons are orthogonal).
    pub(crate) fn poll_browser_dpad_jump(
        &mut self,
        readings: &[launcher_input::NavReading],
        now: Instant,
    ) -> Option<(JumpDir, PadId)> {
        let reading = launcher_input::preferred_reading(readings)?;
        let masked = launcher_input::dpad_only(&reading.sample);
        // No D-pad held: feed neutral so a release resets repeat gating at
        // once (D-pad contacts never flicker — same discipline as the bank).
        let action = self.browser.dpad_stepper.update(&masked, now, true, true);
        let jump = match action {
            Some(NavAction::Up) => JumpDir::Up,
            Some(NavAction::Down) => JumpDir::Down,
            Some(NavAction::Left) => JumpDir::Left,
            Some(NavAction::Right) => JumpDir::Right,
            _ => return None,
        };
        Some((jump, reading.id.clone()))
    }

    /// Click at the cursor: attached element center, else the free point.
    /// Links use trusted CEF mouse input (with a delayed JS fallback), so
    /// Chromium keeps user activation and does not mark the navigation as
    /// skippable. Buttons use trusted input unless the Diagnostics JS-click
    /// toggle is on.
    pub(crate) fn click_browser_cursor(&mut self) -> Task<Message> {
        let (x, y, target, trusted, text_field) = {
            let panel = &self.browser.panel;
            let cursor = panel.cursor.snapshot();
            let targets = &panel.focusables;
            let (x, y) = cursor.click_point(targets);
            // Links use trusted CEF mouse input so Chromium keeps user
            // activation and does not mark the resulting history entry
            // skippable. The backend falls back to the JS element click if
            // no navigation starts in time. Buttons keep the existing
            // Diagnostics JS-click A/B toggle.
            let mut target = None;
            let mut trusted = false;
            let mut text_field = false;
            if let Some(id) = cursor.attached
                && let Some(item) = panel.focusables.iter().find(|o| o.id == id)
            {
                match item.kind {
                    crate::browser::cursor::FocusKind::Link => {
                        target = Some(id);
                        trusted = true;
                    }
                    crate::browser::cursor::FocusKind::Button if panel.js_click => {
                        target = Some(id);
                    }
                    crate::browser::cursor::FocusKind::Field => {
                        text_field = true;
                    }
                    _ => {}
                }
            }
            (x, y, target, trusted, text_field)
        };
        self.browser.panel.last_click = Some(((x, y), Instant::now()));
        let trace =
            crate::platform::trace::action(crate::platform::trace::Lane::Browser, "browser.click")
                .app("browser")
                .source("pad")
                .field("x", x)
                .field("y", y)
                .field("target", target)
                .field(
                    "method",
                    if trusted {
                        "trusted"
                    } else if target.is_some() {
                        "js"
                    } else {
                        "mouse"
                    },
                )
                .field("trusted", trusted)
                .pre(crate::app::browser::trace_browser_state(
                    &self.browser.panel,
                ))
                .begin();
        if let Some(engine) = &self.browser.engine {
            engine.send(EngineCommand::ClickAt {
                tab: self.browser_tab(),
                x,
                y,
                target,
                trusted,
            });
        }
        trace
            .finish("sent")
            .post(crate::app::browser::trace_browser_state(
                &self.browser.panel,
            ))
            .emit();
        if text_field {
            // Cross on a page text field is the only data-input opener. The click
            // above focuses the field; the system keyboard now owns the pad.
            return self.request_data_input(
                Box::new(crate::app::browser::BrowserPageDataInputSession),
                None,
            );
        }
        Task::none()
    }

    /// R3 issue flag: user reports "clicked and nothing happened". Dumps one
    /// correlatable bundle (cursor, dock, nearest targets, last click age,
    /// scroll, url, wells) and forces a debug shot, so the backend pull log
    /// around this timestamp tells the rest of the story.
    pub(crate) fn flag_browser_issue(&mut self, now: Instant) -> Task<Message> {
        let targets = self.browser.panel.focusables.clone();
        let panel = &mut self.browser.panel;
        let cursor = panel.cursor.snapshot();
        let (cx, cy) = (cursor.x, cursor.y);
        let dock = cursor.attached;
        let dock_rect = cursor.attached_rect(&targets);
        let would_click = cursor.click_point(&targets);
        let last_click_ago = panel
            .last_click
            .map(|(_, t)| now.saturating_duration_since(t).as_millis());
        let last_click_at = panel.last_click.map(|(p, _)| p);
        // Nearest 16 targets by center distance: the actionable context.
        // Kind included: distinguishes Button/Link/Field/Other at a glance.
        // Keep this wider than the visible cluster: an off-screen/row-spanning
        // container just past the 8th slot can be the directional-keep culprit.
        let mut ranked: Vec<(
            u64,
            crate::browser::cursor::FocusKind,
            f32,
            f32,
            f32,
            f32,
            f32,
        )> = panel
            .focusables
            .iter()
            .map(|o| {
                let d = ((o.x + o.w / 2.0) - cx).abs() + ((o.y + o.h / 2.0) - cy).abs();
                (o.id, o.kind, o.x, o.y, o.w, o.h, d)
            })
            .collect();
        ranked.sort_by(|a, b| a.6.partial_cmp(&b.6).unwrap_or(std::cmp::Ordering::Equal));
        ranked.truncate(16);
        crate::platform::app_log::warn(format!(
            "ISSUE-FLAG cursor=({cx:.0},{cy:.0}) dock={dock:?} dock_rect={dock_rect:?} would_click=({:.0},{:.0}) last_click_at={last_click_at:?} last_click_ago_ms={last_click_ago:?} scroll={:?} wells={} url={} near={ranked:?}",
            would_click.0,
            would_click.1,
            panel.scroll_offset,
            panel.focusables.len(),
            panel.session.url(),
        ));
        #[cfg(debug_assertions)]
        {
            if let Some(engine) = &self.browser.engine {
                engine.send(EngineCommand::ProbeEventLoop {
                    tab: self.browser_tab(),
                });
            }
            self.shoot_browser_window(true)
        }
        #[cfg(not(debug_assertions))]
        {
            Task::none()
        }
    }

    /// One-shot replay capture: no debug-auto cadence, exactly one shot per
    /// requested step so QA flows can map screenshots to actions.
    #[cfg(debug_assertions)]
    pub(crate) fn capture_browser_window(&mut self) -> Task<Message> {
        let Some(win) = self.browser_window else {
            return Task::none();
        };
        // A replay screenshot must not capture the previous document's paint
        // when navigation has already updated the URL/title. Retry briefly
        // until the frame slot carries the current URL; the event-driven
        // replay gate keeps the step open until the shot is saved.
        if self.replay.is_some() && self.replay_capture_retries < 20 {
            let current = self.browser.panel.session.url();
            if self.browser.panel.session.frame_slot().url().as_deref() != Some(current) {
                self.replay_capture_retries += 1;
                return Task::perform(crate::app::delay(Duration::from_millis(50)), |()| {
                    Message::Browser(crate::ui::browser::BrowserMessage::Capture)
                });
            }
        }
        self.replay_capture_retries = 0;
        iced::window::screenshot(win)
            .map(crate::ui::browser::BrowserMessage::Shot)
            .map(Message::Browser)
    }

    /// Debug-only window shot: every 5s while the browser overlay is on (or
    /// immediately on a fresh dock), plus forced on R3 issue flags.
    /// `force` bypasses the cadence gate. Encode + write happen on a
    /// throwaway thread so the UI never hitches on disk I/O.
    #[cfg(debug_assertions)]
    pub(crate) fn shoot_browser_window(&mut self, force: bool) -> Task<Message> {
        if !self.debug_browser {
            return Task::none();
        }
        let now = Instant::now();
        let panel = &mut self.browser.panel;
        let cursor = panel.cursor.snapshot();
        // A fresh dock shoots once it settles (~300ms for the morph to
        // complete); the 5s cadence covers everything else.
        let dock_change = panel.cursor.dock_change_at();
        let settled_dock = cursor.attached.is_some()
            && dock_change.is_some_and(|t| {
                now.saturating_duration_since(t) >= Duration::from_millis(300)
                    && panel.last_shot.is_none_or(|s| s < t)
            });
        if !force
            && !settled_dock
            && panel
                .last_shot
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(5))
        {
            return Task::none();
        }
        panel.last_shot = Some(now);
        let Some(win) = self.browser_window else {
            return Task::none();
        };
        iced::window::screenshot(win)
            .map(crate::ui::browser::BrowserMessage::Shot)
            .map(Message::Browser)
    }

    /// Debug-only: persist a captured window shot with the live cursor /
    /// dock / target state for post-hoc outline placement analysis.
    #[cfg(debug_assertions)]
    pub(crate) fn save_browser_shot(&mut self, shot: iced::window::Screenshot) -> Task<Message> {
        let panel = &self.browser.panel;
        let targets = &panel.focusables;
        let cursor_state = panel.cursor.snapshot();
        let cursor = (cursor_state.x, cursor_state.y);
        let magnet = cursor_state.magnet;
        let dock = cursor_state.attached;
        let blend = cursor_state.dock_blend;
        let rect = cursor_state
            .attached_rect(targets)
            .map(|(x, y, w, h)| format!("({x:.0},{y:.0}) {w:.0}x{h:.0}"))
            .unwrap_or_else(|| "-".to_string());
        let wells = panel.focusables.len();
        let scroll = panel.scroll_offset;
        let frame_gen = panel.session.frame_slot().generation();
        let (w, h) = (shot.size.width, shot.size.height);
        let scale = shot.scale_factor;
        let rgba = shot.rgba.to_vec();
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        Task::perform(
            crate::app::spawn_blocking(move || {
                let dir = crate::persist::paths::data_dir().join("shots");
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    app_log::warn(format!("shot skipped: cannot create {dir:?}: {err}"));
                    return;
                }
                let path = dir.join(format!("shot-{ms}.png"));
                match image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8) {
                    Ok(()) => app_log::info(format!(
                        "shot saved path={} size={w}x{h} scale={scale} frame_gen={frame_gen} cursor=({:.0},{:.0}) magnet={magnet} dock={dock:?} blend={blend:.2} rect={rect} wells={wells} scroll=({:.0},{:.0})",
                        path.display(),
                        cursor.0,
                        cursor.1,
                        scroll.0,
                        scroll.1,
                    )),
                    Err(err) => {
                        app_log::warn(format!("shot failed path={}: {err}", path.display()))
                    }
                }
            }),
            |_| Message::ReplayCaptureDone,
        )
    }

    /// Worker-owned frame slot handoff for a tab the UI already knows
    /// (the boot tab, delivered on the first visible tick).
    pub(crate) fn on_frame_slot(
        &mut self,
        tab: crate::browser::engine::TabId,
        slot: std::sync::Arc<crate::browser::frame_slot::FrameSlot>,
    ) -> Task<Message> {
        let panel = &mut self.browser.panel;
        if let Some(tab) = panel.tab_mut(tab) {
            tab.page.session.set_frame_slot(slot);
        }
        Task::none()
    }

    /// Pad/keyboard body scroll. Engine mode scrolls Chromium at the cursor
    /// point (the cursor surface handles analog scroll); this path covers
    /// explicit D-pad/keys.
    pub(crate) fn scroll_browser(&mut self, delta: f32) -> Task<Message> {
        if self.browser.panel.session.has_frame() {
            if let Some(engine) = &self.browser.engine {
                let cursor = self.browser.panel.cursor.snapshot();
                let (cx, cy) = (cursor.x, cursor.y);
                engine.send(EngineCommand::ScrollBy {
                    tab: self.browser_tab(),
                    dx: 0.0,
                    dy: delta,
                    x: cx,
                    y: cy,
                });
            }
            return Task::none();
        }
        let y = self.browser.panel.scroll_by(delta);
        operation::scroll_to(
            crate::ui::browser::view::browser_scroll_id(),
            operation::AbsoluteOffset {
                x: None,
                y: Some(y),
            },
        )
    }

    /// Engine worker event. Deliberately no activity stamp: frames flow
    /// continuously while visible and must not defeat idle-dim.
    ///
    /// Background-tab events route to the stored page; foreground events feed
    /// the live page. The tabs grid reads both through `grid_tabs`.
    pub(crate) fn on_engine_event(&mut self, event: EngineEvent) -> Task<Message> {
        match event {
            EngineEvent::FrameSlot { tab, slot } => return self.on_frame_slot(tab, slot),
            EngineEvent::TabOpened { .. } | EngineEvent::TabClosed { .. } => {
                return Task::none();
            }
            EngineEvent::PopupRequested { url, .. } => {
                // Popups are denied entirely: no new tab, no navigation.
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.popup_denied",
                )
                .field("url", &url)
                .emit();
                return Task::none();
            }
            EngineEvent::FaviconChanged {
                tab: _,
                url,
                width,
                height,
                rgba,
            } => {
                // Favicons are per-site, not per-tab: cache even background
                // tab events so the grid shows their icons immediately.
                if width > 0 && height > 0 && rgba.len() == width as usize * height as usize * 4 {
                    let handle = iced::widget::image::Handle::from_rgba(width, height, rgba);
                    self.browser.panel.cache_favicon(&url, handle);
                }
                crate::platform::app_log::info(format!(
                    "browser-dom: favicon {} {width}x{height}",
                    crate::browser::bookmarks::origin_key(&url)
                ));
                return Task::none();
            }
            EngineEvent::NavigationBlocked {
                tab,
                source,
                target,
                reason,
                can_continue,
                token,
            } => {
                let active = tab == self.browser.panel.active_tab;
                self.browser.panel.note_navigation_blocked(
                    tab,
                    crate::ui::browser::state::BlockedNavigation {
                        source,
                        target,
                        reason,
                        can_continue,
                        token,
                        stay_focused: true,
                        remember: false,
                    },
                );
                if active && can_continue {
                    return self.invalidate_browser_window();
                }
                return Task::none();
            }
            _ => {}
        }
        let tab = event.tab().expect("tab-carrying event checked above");
        let is_active = tab == self.browser.panel.active_tab;
        match event {
            EngineEvent::FrameSlot { .. }
            | EngineEvent::TabOpened { .. }
            | EngineEvent::TabClosed { .. }
            | EngineEvent::PopupRequested { .. }
            | EngineEvent::FaviconChanged { .. }
            | EngineEvent::NavigationBlocked { .. } => {}
            EngineEvent::Frame(frame) => {
                if !is_active || !self.browser.panel.session.is_open() {
                    return Task::none();
                }
                #[cfg(debug_assertions)]
                let shot = self.shoot_browser_window(false);
                // Move the RGBA buffer into the slot; the stable-texture
                // primitive uploads unseen generations into one texture.
                let url = self.browser.panel.session.url().to_string();
                self.browser
                    .panel
                    .session
                    .write_frame(frame.width, frame.height, frame.rgba, &url);
                #[cfg(debug_assertions)]
                return shot;
            }
            EngineEvent::FrameReady {
                tab: _,
                generation: _,
            } => {
                if !is_active
                    || !frame_ready_should_wake(
                        self.browser.panel.active_tab,
                        tab,
                        self.browser.panel.session.is_open(),
                    )
                {
                    return Task::none();
                }
                // Lightweight wake only: the shader uploads the slot's newer
                // generation on this redraw; no pixels crossed the channel.
                return self.invalidate_browser_window();
            }
            EngineEvent::CursorChanged { cursor, .. } => {
                if is_active {
                    self.browser.panel.page_cursor = cursor;
                }
            }
            EngineEvent::HistoryJumpFailed { tab, index, reason } => {
                if is_active {
                    self.on_history_jump_failed(tab, index, reason);
                }
            }
            EngineEvent::TitleChanged { tab, title } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.title_generation = stored.page.title_generation.wrapping_add(1);
                    stored.page.session.note_title(title.clone());
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.title_changed",
                )
                .field("tab", tab.0)
                .field("title", title.as_deref().unwrap_or(""))
                .emit();
            }
            EngineEvent::UrlChanged { tab, url } => {
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Browser,
                    "browser.url_changed",
                )
                .field("tab", tab.0)
                .field("url", url.as_str())
                .emit();
                let trace_prev = is_active.then(|| {
                    let flow = self
                        .pending_browser_trace
                        .as_ref()
                        .map(|pending| pending.action.flow());
                    let previous = crate::platform::trace::current_flow();
                    if let Some(flow) = flow {
                        crate::platform::trace::set_current_flow(Some(flow));
                    }
                    previous
                });
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.session.note_url(url);
                }
                if let Some(previous) = trace_prev {
                    crate::platform::trace::set_current_flow(previous);
                }
                if is_active {
                    self.settle_history_travel_on_url(tab);
                }
            }
            EngineEvent::A11yTree { tab: _, url, items } => {
                let mut active_pending_focus = None;
                let mut active_fly = false;
                let attached_before = if is_active {
                    Some(self.browser.panel.cursor.snapshot().attached)
                } else {
                    None
                };
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.focusables = items;
                    stored.page.focusables_url = Some(url);
                    stored.page.focusables_generation =
                        stored.page.focusables_generation.wrapping_add(1);
                    let targets = stored.page.focusables.clone();
                    stored.page.cursor.retarget(&targets);
                    if is_active {
                        active_pending_focus = stored.page.pending_focus.take();
                        active_fly = stored.page.cursor.snapshot().fly_to.is_some();
                    }
                }
                if is_active {
                    let snap_after = self.browser.panel.cursor.snapshot();
                    let attached_after = snap_after.attached;
                    if attached_before != Some(attached_after) {
                        let rect_after = attached_after.and_then(|id| {
                            self.browser
                                .panel
                                .focusables
                                .iter()
                                .find(|o| o.id == id)
                                .map(|o| (o.x, o.y, o.w, o.h))
                        });
                        crate::controller::hid::diag::diag_info(format!(
                            "ui-diag: browser a11y retarget attached={attached_before:?}->{attached_after:?} pos=({:.1},{:.1}) rect={rect_after:?}",
                            snap_after.x, snap_after.y
                        ));
                    }
                    if let Some(id) = active_pending_focus.filter(|_| !active_fly) {
                        if !self.try_dock_focused(id) {
                            crate::controller::hid::diag::diag_info(format!(
                                "ui-diag: browser focus dropped {id}"
                            ));
                        }
                    } else if let Some(id) = active_pending_focus {
                        // Mid-flight: put it back for the next tree.
                        if let Some(stored) = self.browser.panel.tab_mut(tab) {
                            stored.page.pending_focus = Some(id);
                        }
                    }
                }
            }
            EngineEvent::A11yUnchanged { tab } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.focusables_generation =
                        stored.page.focusables_generation.wrapping_add(1);
                }
            }
            EngineEvent::ScrollOffset { tab, x, y } => {
                let active_tab = self.browser.panel.active_tab.0;
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    let before = stored.page.scroll_offset;
                    if before != (x, y) {
                        crate::controller::hid::diag::diag_info(format!(
                            "ui-diag: scroll tab{} ({:.0},{:.0}) -> ({:.0},{:.0}) active={}",
                            tab.0, before.0, before.1, x, y, active_tab
                        ));
                    }
                    stored.page.scroll_offset = (x, y);
                }
            }
            EngineEvent::ScrollExtent { extent, .. } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.page_extent = extent;
                }
            }
            EngineEvent::ActivityChanged { phase, .. } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.activity = phase;
                }
            }
            EngineEvent::HistoryCapability {
                tab: _,
                can_back,
                can_forward,
            } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.last_engine_can = Some((can_back, can_forward));
                }
            }
            EngineEvent::HistoryChanged {
                tab,
                entries,
                current,
            } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.last_engine_history =
                        Some(crate::ui::browser::state::EngineHistorySnapshot {
                            current,
                            entries: entries.clone(),
                        });
                    stored.page.session.apply_engine_history(&entries, current);
                }
                if is_active {
                    self.advance_history_travel(tab);
                }
            }
            EngineEvent::FocusChanged { tab: _, id } => {
                if is_active {
                    // Magnet off means never dock — drop any parked target too.
                    let snap = self.browser.panel.cursor.snapshot();
                    crate::controller::hid::diag::diag_info(format!(
                        "ui-diag: browser focus event id={id} attached={:?} pos=({:.1},{:.1}) magnet={} fly={}",
                        snap.attached,
                        snap.x,
                        snap.y,
                        snap.magnet,
                        snap.fly_to.is_some()
                    ));
                    if !snap.magnet {
                        self.browser.panel.pending_focus = None;
                    } else if !self.try_dock_focused(id) {
                        // Not live / mid-flight / stick busy: park for the next
                        // tree (one shot). Logged: a park with no later dock is
                        // the missed-autofocus signature.
                        crate::controller::hid::diag::diag_info(format!(
                            "ui-diag: browser focus parked {id}"
                        ));
                        self.browser.panel.pending_focus = Some(id);
                    } else {
                        self.browser.panel.pending_focus = None;
                    }
                } else if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    // Docked when foregrounded (if still live then).
                    stored.page.pending_focus = Some(id);
                }
            }
            EngineEvent::EditableFocusChanged { tab: _, editable } => {
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    stored.page.text_session_active = editable;
                }
                if is_active && !editable {
                    // The page text session ended: close the system keyboard. A
                    // focus/autofocus event never opens it (Cross is the only
                    // opener). Universal (direct-preset) sessions have no page
                    // host — a background page losing focus must not dismiss
                    // them.
                    if self.data_input.state.open
                        && self.data_input.state.entry_preset.is_none()
                        && !self.browser.panel.url_editing
                        && !self.launcher_modal_owns_text_input()
                    {
                        return self.close_data_input("page_blur");
                    }
                    return Task::none();
                }
            }
            EngineEvent::LoadFinished {
                tab,
                generation,
                result,
            } => {
                let mut loaded = false;
                if let Some(stored) = self.browser.panel.tab_mut(tab) {
                    loaded = match result {
                        Ok(()) => stored.page.session.mark_loaded(generation),
                        Err(err) => stored.page.session.apply_failed(generation, err),
                    };
                }
                if is_active {
                    if loaded {
                        self.settle_history_travel_on_load(tab);
                    }
                    let settle = self.pending_browser_trace.as_ref().is_some_and(|pending| {
                        pending.kind == crate::app::browser::BrowserTraceKind::Navigate
                            && pending.generation == Some(generation)
                    });
                    if settle {
                        self.settle_browser_action_trace("load_finished");
                    }
                }
            }
        }
        Task::none()
    }
}
