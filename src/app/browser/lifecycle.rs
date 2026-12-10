//! Browser window lifecycle and shell-surface transitions.
//!
//! Browser-owned `impl App` methods. Split from `browser/mod.rs` for
//! maintainability; behavior and signatures are unchanged.

use crate::app::{App, Message};
use iced::Task;
use std::time::Instant;

impl App {
    /// Show the standalone Browser window (idempotent). Restores the persisted
    /// saved page on a fresh session, else resumes the cached page.
    pub(crate) fn open_browser_window(&mut self) -> Task<Message> {
        self.clear_ps_resume();
        if self.browser_visible
            && let Some(id) = self.shell_window
        {
            return crate::ui::layout::focus_window(id);
        }
        if self.browser.engine.is_none() {
            crate::controller::hid::diag::diag_info(
                "ui-diag: browser open skipped (engine not installed)",
            );
            return Task::none();
        }
        // The outgoing screen keeps the native cursor hidden across the swap.
        self.shell_opening = true;
        self.reset_shell_cursor_clock();
        let cover =
            crate::ui::layout::primary_monitor_cover().unwrap_or(crate::ui::layout::MonitorCover {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            });
        self.browser_monitor_cover = Some(cover);
        // The cover drives the first layout until a resize event arrives.
        self.browser_window_size = None;
        self.browser.panel.l1_held = false;
        self.browser.panel.r1_held = false;
        self.browser.panel.triangle_held = false;
        self.sync_browser_viewport();
        // Center before the first frame, not after the window has painted the
        // previous open's cursor position.
        self.browser.panel.cursor.reset_for_page();
        let start_in_grid = std::mem::take(&mut self.browser.start_in_grid);
        let was_open = self.browser.panel.session.is_open();
        self.consume_ps_release();
        crate::controller::hid::diag::diag_info("ui-diag: browser window open");
        let activation = self.activate_shell_mode(crate::app::shell::ShellScreen::Browser, cover);
        let session = if was_open {
            // Reopen after close: cached page, suspended engine.
            self.browser.panel.session.open_surface();
            self.resume_browser_engine();
            activation
        } else {
            // Fresh surface: restore the saved page or open the default page.
            activation.chain(self.open_browser_session())
        };
        if start_in_grid {
            let prepare = self.prepare_browser_grid_on_open();
            return session.chain(prepare);
        }
        session
    }

    /// Home tile opens the Browser directly on its tabs view. The page is
    /// still live behind it; selecting a card runs the normal FLIP into page
    /// mode.
    pub(super) fn prepare_browser_grid_on_open(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        let panel = &mut self.browser.panel;
        panel.cancel_url_edit();
        panel.grid.mode = crate::ui::browser::grid::GridMode::Grid;
        panel.grid.anim = None;
        panel.grid.bookmark_scroll_x = 0.0;
        panel.refresh_grid_visual();
        self.browser.grid_nav.prepare_on_open(true);
        self.browser.pending_grid_move = None;
        self.browser.dpad_stepper.reset();
        let active = self.browser.panel.active_tab;
        let offset = self.reveal_grid_focus(GridFocus::Tab(active));
        self.browser.grid_scroll_pending = Some(offset);
        self.pending_grid_scroll_later()
    }

    /// The strip scrollable only exists after the first frame; apply the
    /// pending offset on the next tick instead of dropping the operation.
    pub(super) fn pending_grid_scroll_later(&self) -> Task<Message> {
        if self.browser.grid_scroll_pending.is_none() {
            return Task::none();
        }
        Task::perform(
            crate::app::delay(std::time::Duration::from_millis(16)),
            |_| Message::Browser(crate::ui::browser::BrowserMessage::GridLayoutFrame),
        )
    }

    /// Apply the strip offset saved when the grid opened, now that the
    /// scrollable is in the widget tree.
    pub(super) fn apply_pending_grid_scroll(&mut self) -> Task<Message> {
        let Some(offset) = self.browser.grid_scroll_pending.take() else {
            return Task::none();
        };
        self.browser.panel.grid.tab_scroll_x = offset;
        iced::widget::operation::scroll_to(
            crate::ui::browser::grid::tabs_scroll_id(),
            iced::widget::operation::AbsoluteOffset {
                x: Some(offset),
                y: None,
            },
        )
    }

    /// True while the Browser card is animating out.
    pub(crate) fn browser_closing(&self) -> bool {
        self.browser_shell_anim
            .is_some_and(|anim| anim.dir == crate::ui::home::ShellDir::Exit)
    }

    /// Close the Browser screen. The shared shell window stays alive: a swap
    /// switches mode after the card fades; PS dismiss hides the warm window.
    pub(crate) fn close_browser_window(&mut self) -> Task<Message> {
        if self.browser_closing() {
            return Task::none();
        }
        if self.browser_window.is_none() {
            return Task::none();
        }
        self.browser_visible = false;
        // Hiding the warm shell restores the pointer during the exit fade.
        let last_shell = !self.home_visible && !self.launcher_visible && !self.shell_opening;
        if self.shell_cursor_hidden && last_shell {
            self.set_shell_cursor_hidden(false);
        }
        self.browser_monitor_cover = None;
        self.browser_window_size = None;
        self.reset_shell_cursor_clock();
        let now = Instant::now();
        // A Home/Browser/Launcher hand-off keeps the one shared dim up; only
        // a hide-to-desktop dismiss fades it out. That prevents the backdrop
        // from hiding and re-showing between screens.
        if crate::app::shell::close_keeps_shell_backdrop(
            self.shell_opening,
            self.pending_shell_mode,
        ) {
            self.shell_backdrop.raise(now);
        } else {
            self.begin_shell_backdrop_exit(now);
        }
        let close_data_input = self.close_data_input("browser_close");
        let Some(id) = self.shell_window else {
            self.browser_shell_anim = None;
            return close_data_input;
        };
        let reduced =
            crate::ui::motion::reduced_motion_effective(self.session.prefs.reduced_motion);
        let from = self
            .browser_shell_anim
            .map(|anim| anim.frame(now, reduced))
            .unwrap_or_else(crate::ui::home::ShellFrame::full);
        self.browser_shell_anim = Some(crate::ui::home::ShellAnim::exit(now, from));
        close_data_input.chain(crate::ui::layout::invalidate_window(id))
    }

    /// Second Browser close phase: the card finished fading. Switch to the
    /// screen that was waiting, or hide the warm shell for the desktop.
    pub(crate) fn finish_browser_window_close(&mut self) -> Task<Message> {
        self.browser_shell_anim = None;
        self.browser_window = None;
        crate::controller::hid::diag::diag_info("ui-diag: browser window close");
        let surface = self.close_browser_surface();
        if self.ps_resume_pending {
            self.pending_shell_mode = None;
            return surface.chain(self.hide_shell_window());
        }
        if let Some(mode) = self.take_pending_shell_mode() {
            return surface.chain(self.switch_shell_mode(mode));
        }
        if self.home_visible || self.launcher_visible {
            return surface;
        }
        surface.chain(self.hide_shell_window())
    }

    pub(crate) fn on_browser_window_sized(&mut self, size: iced::Size) -> Task<Message> {
        let size = (size.width.max(1.0), size.height.max(1.0));
        // The Browser window is a borderless fullscreen window sized to the
        // monitor cover. iced configures the surface once at its pre-fullscreen
        // default (observed 1440x789) before the final resize; adopting that
        // would briefly shrink the card, engine viewport, and cursor space.
        // The cover is the intended size, so ignore any other size.
        if let Some(cover) = self.browser_monitor_cover
            && ((size.0 - cover.width).abs() > 1.0 || (size.1 - cover.height).abs() > 1.0)
        {
            return Task::none();
        }
        if self.browser_window_size == Some(size) {
            return Task::none();
        }
        self.browser_window_size = Some(size);
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: browser window size {:.0}x{:.0}",
            size.0, size.1
        ));
        self.sync_browser_viewport();
        Task::none()
    }
}
