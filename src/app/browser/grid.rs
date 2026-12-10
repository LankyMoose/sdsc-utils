//! Browser grid, tabs, bookmarks, URL/header interactions.
//!
//! Browser-owned `impl App` methods. Split from `browser/mod.rs` for
//! maintainability; behavior and signatures are unchanged.

use super::*;
use crate::app::{App, Message};
use crate::browser::engine::EngineCommand;
use crate::domain::navigation::{ActionOutcome, NavCue};
use iced::Task;
use std::time::Instant;

impl App {
    pub(crate) fn toggle_browser_grid(&mut self) -> Task<Message> {
        if self.browser.panel.grid.animating() {
            return Task::none();
        }
        if self.browser.panel.grid.is_grid() {
            self.close_browser_grid(None)
        } else {
            self.open_browser_grid()
        }
    }

    /// Ask the engine for conventional `/favicon.ico` icons for bookmarks that
    /// have not been cached this session. The worker dedupes per origin; tab
    /// pages use their normal `on_favicon_urlchange` path.
    pub(super) fn prefetch_bookmark_favicons(&self) {
        let Some(engine) = &self.browser.engine else {
            return;
        };
        for bookmark in &self.browser.panel.bookmarks {
            if self.browser.panel.favicon_for(&bookmark.url).is_some() {
                continue;
            }
            engine.send(EngineCommand::PrefetchFavicon {
                url: bookmark.url.clone(),
            });
        }
    }

    pub(crate) fn open_browser_grid(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::{GridFocus, GridMode};
        if self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        let snap = self.browser.panel.cursor.snapshot();
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: grid.open.begin tab={} pos=({:.1},{:.1}) page_mouse_active={} attached={:?}",
            self.browser.panel.active_tab.0,
            snap.x,
            snap.y,
            self.browser.panel.page_mouse_active,
            snap.attached,
        ));
        let close_data_input = if self.data_input.state.open {
            self.close_data_input("tabs")
        } else {
            Task::none()
        };
        self.browser.panel.cancel_url_edit();
        self.prefetch_bookmark_favicons();
        self.browser.panel.refresh_grid_visual();
        // A stick already held when the grid opens must start the pull clock
        // now; steady analog edges are filtered while the deflection holds.
        let held = self.input_hub.latest_reading(GRID_NAV_MAX_AGE);
        let stick_active = held
            .as_ref()
            .is_some_and(|reading| grid_stick_active(std::slice::from_ref(reading)));
        self.browser.grid_nav_clock.reset();
        let demand = self
            .browser
            .grid_nav_clock
            .demand(stick_active, Instant::now());
        self.browser.panel.grid.nav_ticking = demand;
        let tabs_count = self.browser.panel.grid.visual.len();
        let active = self.browser.panel.active_tab;
        let offset = self.reveal_grid_focus(GridFocus::Tab(active));
        let reduced =
            crate::ui::motion::reduced_motion_effective(self.session.prefs.reduced_motion);
        if reduced {
            let panel = &mut self.browser.panel;
            panel.grid.mode = GridMode::Grid;
            panel.grid.anim = None;
            panel.grid.bookmark_scroll_x = 0.0;
            self.browser.dpad_stepper.reset();
            self.browser.grid_nav.prepare_on_open(true);
            self.browser.pending_grid_move = None;
            self.browser.grid_scroll_pending = Some(offset);
            self.note_launcher_activity();
            self.apply_nav_cue(NavCue::Action);
            crate::platform::trace::event(
                crate::platform::trace::Lane::Browser,
                "browser.grid.open",
            )
            .field("tabs", tabs_count)
            .field("reduced_motion", true)
            .emit();
            return close_data_input
                .chain(self.invalidate_browser_window())
                .chain(self.pending_grid_scroll_later())
                .chain(self.apply_pending_grid_scroll());
        }
        #[cfg(debug_assertions)]
        crate::ui::browser::grid::reset_grid_anim_frames();
        let panel = &mut self.browser.panel;
        let generation = panel.grid.next_generation();
        panel.grid.mode = GridMode::Entering;
        panel.grid.bookmark_scroll_x = 0.0;
        self.browser.pending_grid_move = None;
        self.browser.grid_scroll_pending = Some(offset);
        panel.grid.anim = Some(crate::ui::browser::grid::GridAnim {
            generation,
            started: Instant::now(),
            tab: active,
            entering: true,
            card: GridFocus::Tab(active),
        });
        self.browser.dpad_stepper.reset();
        self.browser.grid_nav.prepare_on_open(false);
        self.note_launcher_activity();
        self.apply_nav_cue(NavCue::Action);
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.grid.open")
            .field("tabs", tabs_count)
            .emit();
        let done = Task::perform(
            crate::app::delay(std::time::Duration::from_millis(
                crate::ui::browser::grid::GRID_ANIM_MS,
            )),
            move |_| Message::Browser(crate::ui::browser::BrowserMessage::GridAnimDone(generation)),
        );
        close_data_input
            .chain(self.invalidate_browser_window())
            .chain(self.pending_grid_scroll_later())
            .chain(done)
    }

    pub(crate) fn close_browser_grid(
        &mut self,
        select: Option<crate::browser::engine::TabId>,
    ) -> Task<Message> {
        match self.close_browser_grid_with(select, None) {
            GridCloseOutcome::Started(task) => {
                self.apply_nav_cue(NavCue::Nav);
                task
            }
            GridCloseOutcome::Rejected => Task::none(),
        }
    }

    /// Close the tabs view. Silent: the caller owns the cue. Callers whose
    /// initiating action already cued (tab open/bookmark open) use the task
    /// without emitting another.
    pub(crate) fn close_browser_grid_with(
        &mut self,
        select: Option<crate::browser::engine::TabId>,
        source: Option<crate::ui::browser::grid::GridFocus>,
    ) -> GridCloseOutcome {
        use crate::ui::browser::grid::{GridFocus, GridMode};

        if self.browser.panel.grid.animating() || !self.browser.panel.grid.is_grid() {
            return GridCloseOutcome::Rejected;
        }
        let select = select.filter(|id| self.browser.panel.tab_page(*id).is_some());
        let reduced =
            crate::ui::motion::reduced_motion_effective(self.session.prefs.reduced_motion);
        if reduced {
            let pending;
            {
                let panel = &mut self.browser.panel;
                panel.grid.mode = GridMode::Page;
                panel.grid.anim = None;
                panel.grid.nav_ticking = false;
                pending = select.filter(|id| *id != panel.active_tab);
            }
            self.browser.grid_nav_clock.reset();
            crate::platform::trace::event(
                crate::platform::trace::Lane::Browser,
                "browser.grid.close",
            )
            .field("select", select.is_some())
            .field("reduced_motion", true)
            .emit();
            if let Some(id) = pending {
                if !self.browser.panel.page_mouse_active {
                    self.browser.panel.suppress_page_pointer_takeover = true;
                }
                return GridCloseOutcome::Started(self.activate_browser_tab(id));
            }
            let snap = self.browser.panel.cursor.snapshot();
            crate::controller::hid::diag::diag_info(format!(
                "ui-diag: grid.close.reduced.same_tab tab={} pos=({:.1},{:.1}) page_mouse_active={} attached={:?}",
                self.browser.panel.active_tab.0,
                snap.x,
                snap.y,
                self.browser.panel.page_mouse_active,
                snap.attached,
            ));
            if !self.browser.panel.page_mouse_active {
                self.browser.panel.suppress_page_pointer_takeover = true;
            }
            self.sync_live_mouse();
            return GridCloseOutcome::Started(self.invalidate_browser_window());
        }
        let tab = select.unwrap_or(self.browser.panel.active_tab);
        let source_focus = source
            .or_else(|| select.map(GridFocus::Tab))
            .unwrap_or(GridFocus::Tab(tab));
        // Start the FLIP from a visible card even when the debug action
        // selected an off-screen index.
        let offset = self.reveal_grid_focus(source_focus);
        let selected = select.filter(|id| *id != self.browser.panel.active_tab);
        // Activate the selected tab as the leaving FLIP starts, not when it
        // lands: the header curtain is already sliding in during the FLIP and
        // must show the selected tab's URL immediately.
        let activation = match selected {
            Some(id) => self.activate_browser_tab(id),
            None => Task::none(),
        };
        let panel = &mut self.browser.panel;
        #[cfg(debug_assertions)]
        crate::ui::browser::grid::reset_grid_anim_frames();
        let generation = panel.grid.next_generation();
        panel.grid.mode = GridMode::Leaving;
        self.browser.grid_scroll_pending = Some(offset);
        panel.grid.anim = Some(crate::ui::browser::grid::GridAnim {
            generation,
            started: Instant::now(),
            tab,
            entering: false,
            card: source_focus,
        });
        crate::platform::trace::event(crate::platform::trace::Lane::Browser, "browser.grid.close")
            .field("tab", tab.0)
            .field("select", select.is_some())
            .emit();
        let done = Task::perform(
            crate::app::delay(std::time::Duration::from_millis(
                crate::ui::browser::grid::GRID_ANIM_MS,
            )),
            move |_| Message::Browser(crate::ui::browser::BrowserMessage::GridAnimDone(generation)),
        );
        GridCloseOutcome::Started(
            activation
                .chain(self.invalidate_browser_window())
                .chain(self.pending_grid_scroll_later())
                .chain(done),
        )
    }

    pub(crate) fn finish_browser_grid_transition(&mut self, generation: u64) -> Task<Message> {
        use crate::ui::browser::grid::GridMode;

        if self.browser.panel.grid.anim_generation != generation {
            return Task::none();
        }
        let mode = self.browser.panel.grid.mode;
        #[cfg(debug_assertions)]
        let anim = self.browser.panel.grid.anim;
        self.browser.panel.grid.anim = None;
        #[cfg(debug_assertions)]
        if let Some(anim) = anim {
            let (frames, max_gap_ms) = crate::ui::browser::grid::take_grid_anim_frames();
            crate::controller::hid::diag::diag_info(format!(
                "ui-diag: tabs anim frames={frames} elapsed_ms={} max_gap_ms={max_gap_ms} dir={mode:?}",
                anim.started.elapsed().as_millis()
            ));
        }
        match mode {
            GridMode::Entering => {
                self.browser.panel.grid.mode = GridMode::Grid;
                self.browser.panel.sync_grid_visual();
                // Arm immediately: the grid is visible now, and waiting for a
                // neutral sample swallowed the first D-pad/stick move.
                self.browser.grid_nav.prepare_on_open(true);
                crate::controller::hid::diag::diag_info("ui-diag: browser grid entered");
                let scroll = self.apply_pending_grid_scroll();
                if let Some((dir, pad)) = self.browser.pending_grid_move.take() {
                    // Prime the bank with the still-held sample so the first
                    // pull tick doesn't replay this buffered move as a second
                    // First. A released stick falls back to the buffered move.
                    let primed =
                        self.input_hub
                            .latest_reading(GRID_NAV_MAX_AGE)
                            .and_then(|reading| {
                                grid_nav_move(
                                    &mut self.browser.grid_nav,
                                    &[reading],
                                    Instant::now(),
                                )
                            });
                    let (dir, pad) = primed.unwrap_or((dir, pad));
                    self.set_haptic_pad_from_id(Some(&pad));
                    let (outcome, move_task) = self.browser_grid_move_focus(dir);
                    self.apply_move_outcome(outcome);
                    self.haptic_pad_serial = None;
                    return scroll.chain(move_task);
                }
                scroll.chain(self.invalidate_browser_window())
            }
            GridMode::Leaving => {
                self.browser.panel.grid.mode = GridMode::Page;
                self.browser.panel.grid.nav_ticking = false;
                self.browser.grid_nav_clock.reset();
                self.browser.dpad_stepper.reset();
                self.browser.grid_nav.reset();
                self.browser.pending_grid_move = None;
                self.browser.grid_scroll_pending = None;
                let snap = self.browser.panel.cursor.snapshot();
                crate::controller::hid::diag::diag_info(format!(
                    "ui-diag: grid.leave.finish tab={} pos=({:.1},{:.1}) page_mouse_active={} attached={:?}",
                    self.browser.panel.active_tab.0,
                    snap.x,
                    snap.y,
                    self.browser.panel.page_mouse_active,
                    snap.attached,
                ));
                if !self.browser.panel.page_mouse_active {
                    self.browser.panel.suppress_page_pointer_takeover = true;
                }
                self.sync_live_mouse();
                self.invalidate_browser_window()
            }
            _ => Task::none(),
        }
    }

    /// Settle a transition when the Browser surface is closing: keep the grid
    /// if it was opening/open, return to the page if it was leaving.
    pub(crate) fn settle_browser_grid_for_close(&mut self) {
        let panel = &mut self.browser.panel;
        panel.grid.anim = None;
        panel.grid.nav_ticking = false;
        self.browser.grid_nav_clock.reset();
        self.browser.dpad_stepper.reset();
        self.browser.grid_nav.reset();
        self.browser.pending_grid_move = None;
        self.browser.grid_scroll_pending = None;
        match panel.grid.mode {
            crate::ui::browser::grid::GridMode::Entering => {
                panel.grid.mode = crate::ui::browser::grid::GridMode::Grid;
            }
            crate::ui::browser::grid::GridMode::Leaving => {
                panel.grid.mode = crate::ui::browser::grid::GridMode::Page;
            }
            _ => {}
        }
    }

    pub(crate) fn browser_grid_select(
        &mut self,
        id: crate::browser::engine::TabId,
    ) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        if self.browser.panel.grid.animating() || !self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        if self.browser.panel.tab_page(id).is_none() {
            return Task::none();
        }
        self.browser.panel.grid.focus = GridFocus::Tab(id);
        match self.close_browser_grid_with(Some(id), Some(GridFocus::Tab(id))) {
            GridCloseOutcome::Started(task) => {
                self.apply_nav_cue(NavCue::Action);
                task
            }
            GridCloseOutcome::Rejected => Task::none(),
        }
    }

    pub(crate) fn browser_grid_open_plus(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        if self.browser.panel.grid.animating() || !self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        if self.browser.panel.tabs.len() >= crate::browser::tabs::MAX_SAVED_TABS {
            return Task::none();
        }
        let open = self.open_browser_tab(None);
        let id = self.browser.panel.active_tab;
        // `open_browser_tab` already plays the tab-open cue.
        let close = match self.close_browser_grid_with(Some(id), Some(GridFocus::Plus)) {
            GridCloseOutcome::Started(task) => task,
            GridCloseOutcome::Rejected => Task::none(),
        };
        open.chain(close)
    }

    /// The one cue a tab close owns. `ResetDefault` navigates silently, so
    /// this is the only cue the final-tab path emits.
    pub(crate) fn close_tab_cue(
        outcome: crate::ui::browser::state::TabCloseOutcome,
    ) -> Option<crate::domain::navigation::NavCue> {
        use crate::domain::navigation::NavCue;
        use crate::ui::browser::state::TabCloseOutcome;
        match outcome {
            TabCloseOutcome::Closed { .. } => Some(NavCue::Action),
            TabCloseOutcome::ResetDefault => Some(NavCue::Nav),
            TabCloseOutcome::Rejected => None,
        }
    }

    pub(crate) fn browser_grid_close_tab(
        &mut self,
        id: crate::browser::engine::TabId,
    ) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        if self.browser.panel.grid.animating() || !self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        if self.browser.panel.tab_page(id).is_none() {
            return Task::none();
        }
        let focus = self.browser.panel.grid.focus;
        let next_focus =
            crate::ui::browser::grid::focus_after_close(&self.browser.panel.grid.visual, focus, id);
        // The close is silent; the outcome owns the single cue. Measure the
        // cue delta so replay QA can prove a close cannot double-sound.
        #[cfg(debug_assertions)]
        let cues_before = Self::ui_cue_count();
        let outcome = self.close_browser_tab(id);
        if let Some(cue) = Self::close_tab_cue(outcome) {
            self.apply_nav_cue(cue);
        }
        #[cfg(debug_assertions)]
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: browser tab close cues={}",
            Self::ui_cue_count().saturating_sub(cues_before)
        ));
        let panel = &mut self.browser.panel;
        panel.sync_grid_visual();
        panel.grid.focus = next_focus;
        if !matches!(next_focus, GridFocus::Bookmark(_)) {
            panel.grid.row_focus = next_focus;
        }
        let scroll = match next_focus {
            GridFocus::Bookmark(_) => Task::none(),
            _ => self.scroll_grid_focus_into_view(),
        };
        scroll.chain(self.invalidate_browser_window())
    }

    /// Persist the focused tabs-view card as the active tab when the screen
    /// closes (Circle -> Home). Selecting a card is a grid focus change until
    /// the user enters it; leaving must keep that choice.
    pub(crate) fn persist_grid_selection(&mut self) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        if !self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        let focus = self.browser.panel.grid.focus;
        match focus {
            GridFocus::Tab(id) => self.activate_browser_tab(id),
            _ => Task::none(),
        }
    }

    /// Stage size the Browser card is laid out in. The cover is set before the
    /// first frame; the size event only confirms it.
    pub(super) fn browser_stage(&self) -> (f32, f32) {
        self.browser_window_size
            .or_else(|| {
                self.browser_monitor_cover
                    .map(|cover| (cover.width, cover.height))
            })
            .unwrap_or((1920.0, 1080.0))
    }

    pub(super) fn browser_tabs_geometry(&self) -> crate::ui::browser::grid::TabsCardGeometry {
        let (stage_w, stage_h) = self.browser_stage();
        crate::ui::browser::grid::tabs_card_geometry(stage_w, stage_h)
    }

    pub(super) fn browser_grid_focus_count(&self) -> usize {
        self.browser.panel.grid.visual.len() + 1
    }

    /// Reveal `focus` in the horizontal strip and return the new offset.
    pub(super) fn reveal_grid_focus(&mut self, focus: crate::ui::browser::grid::GridFocus) -> f32 {
        use crate::ui::browser::grid::GridFocus;
        let geometry = self.browser_tabs_geometry();
        let slot = match focus {
            GridFocus::Plus | GridFocus::Bookmark(_) => 0,
            GridFocus::Tab(id) => self
                .browser
                .panel
                .grid
                .visual
                .iter()
                .position(|tab| *tab == id)
                .map(|index| index + 1)
                .unwrap_or(0),
        };
        let offset = crate::ui::browser::grid::reveal_offset(
            &geometry.layout,
            slot,
            self.browser_grid_focus_count(),
            self.browser.panel.grid.tab_scroll_x,
        );
        self.browser.panel.grid.tab_scroll_x = offset;
        offset
    }

    /// Keep the focused tab card inside the horizontal strip viewport.
    pub(super) fn scroll_grid_focus_into_view(&mut self) -> Task<Message> {
        let focus = self.browser.panel.grid.focus;
        let offset = self.reveal_grid_focus(focus);
        iced::widget::operation::scroll_to(
            crate::ui::browser::grid::tabs_scroll_id(),
            iced::widget::operation::AbsoluteOffset {
                x: Some(offset),
                y: None,
            },
        )
    }

    pub(crate) fn browser_grid_toggle_bookmark(
        &mut self,
        id: crate::browser::engine::TabId,
    ) -> Task<Message> {
        let Some(page) = self.browser.panel.tab_page(id) else {
            return Task::none();
        };
        let url = page.session.url().to_string();
        if url.is_empty() || url == crate::browser::BLANK_PAGE_URL {
            return Task::none();
        }
        let title = page
            .session
            .title()
            .map(str::to_string)
            .unwrap_or_else(|| crate::ui::browser::display_url(&url));
        let bookmarked = self.browser.panel.toggle_bookmark(&url, &title);
        self.apply_action_outcome(ActionOutcome::Accepted {
            cue: NavCue::Action,
        });
        crate::platform::trace::event(
            crate::platform::trace::Lane::Browser,
            "browser.bookmark.toggle",
        )
        .field("tab", id.0)
        .field("bookmarked", bookmarked)
        .emit();
        self.invalidate_browser_window()
    }

    pub(crate) fn browser_grid_open_bookmark(&mut self, index: usize) -> Task<Message> {
        use crate::ui::browser::grid::GridFocus;
        if self.browser.panel.grid.animating() || !self.browser.panel.grid.is_grid() {
            return Task::none();
        }
        let Some(bookmark) = self.browser.panel.bookmarks.get(index).cloned() else {
            return Task::none();
        };
        if self.browser.panel.tabs.len() >= crate::browser::tabs::MAX_SAVED_TABS {
            return Task::none();
        }
        // Bookmarks open in a new tab (active); the page expands from that
        // tab's card, which close_browser_grid_with scrolls into view.
        let open = self.open_browser_tab(Some(bookmark.url));
        let id = self.browser.panel.active_tab;
        // `open_browser_tab` already cues; the close FLIP stays silent.
        let close = match self.close_browser_grid_with(Some(id), Some(GridFocus::Tab(id))) {
            GridCloseOutcome::Started(task) => task,
            GridCloseOutcome::Rejected => Task::none(),
        };
        open.chain(close)
    }

    pub(crate) fn browser_grid_move_focus(
        &mut self,
        dir: crate::browser::cursor::JumpDir,
    ) -> (crate::domain::navigation::MoveOutcome, Task<Message>) {
        use crate::ui::browser::grid::{self, GridFocus};

        if !self.browser.panel.grid.is_grid() || self.browser.panel.grid.animating() {
            return (
                crate::domain::navigation::MoveOutcome::Rejected,
                Task::none(),
            );
        }
        let visual = self.browser.panel.grid.visual.clone();
        let tabs = {
            let panel = &self.browser.panel;
            grid::grid_tabs(panel, &visual)
        };
        let strip: Vec<crate::browser::engine::TabId> = tabs.iter().map(|tab| tab.id).collect();
        let bookmarks = self.browser.panel.bookmarks.len();
        let action = match dir {
            crate::browser::cursor::JumpDir::Left => crate::domain::pad::NavAction::Left,
            crate::browser::cursor::JumpDir::Right => crate::domain::pad::NavAction::Right,
            crate::browser::cursor::JumpDir::Up => crate::domain::pad::NavAction::Up,
            crate::browser::cursor::JumpDir::Down => crate::domain::pad::NavAction::Down,
        };
        let mut surface = BrowserGridSurface {
            grid: &mut self.browser.panel.grid,
            visual: &visual,
            strip: &strip,
            bookmarks,
        };
        let outcome = self.browser.grid_nav.dispatch_move(&mut surface, action);
        if !outcome.moved() {
            return (outcome, Task::none());
        }
        let focus = self.browser.panel.grid.focus;
        // Callers own the one cue and emit it only for `Moved`
        // (`apply_move_outcome`); rejected edges stay silent.
        let scroll = match focus {
            GridFocus::Bookmark(index) => self.grid_scroll_to_bookmark(index),
            _ => self.scroll_grid_focus_into_view(),
        };
        (outcome, scroll.chain(self.invalidate_browser_window()))
    }

    pub(super) fn grid_scroll_to_bookmark(&mut self, index: usize) -> Task<Message> {
        let view_w = self.browser_tabs_geometry().layout.bookmarks.width;
        let x = crate::ui::browser::grid::bookmark_x(index);
        let max =
            (crate::ui::browser::grid::bookmark_content_width(self.browser.panel.bookmarks.len())
                - view_w)
                .max(0.0);
        let current = self.browser.panel.grid.bookmark_scroll_x.clamp(0.0, max);
        let scroll = if x < current {
            x
        } else if x + crate::ui::browser::grid::BOOKMARK_CARD_W > current + view_w {
            x + crate::ui::browser::grid::BOOKMARK_CARD_W - view_w
        } else {
            current
        }
        .clamp(0.0, max);
        self.browser.panel.grid.bookmark_scroll_x = scroll;
        iced::widget::operation::scroll_to(
            crate::ui::browser::grid::bookmark_scroll_id(),
            iced::widget::operation::AbsoluteOffset {
                x: Some(scroll),
                y: None,
            },
        )
    }

    /// One pull-model tabs-view tick while a stick is held. The latest HID
    /// snapshot drives both the focus bank (First/Repeat on wall clock) and
    /// the right-stick scroll; PadInput edges never infer repeats.
    pub(crate) fn browser_grid_tick(&mut self) -> Task<Message> {
        if !self.browser.panel.grid.is_grid() || self.browser.panel.grid.animating() {
            return Task::none();
        }
        let now = Instant::now();
        let latest = self.input_hub.latest_reading(GRID_NAV_MAX_AGE);
        let active = latest
            .as_ref()
            .is_some_and(|reading| grid_stick_active(std::slice::from_ref(reading)));
        self.sync_grid_nav_demand(active);
        let readings = latest.as_slice();
        let previous_haptic = self.haptic_pad_serial.take();
        let mut task = Task::none();
        // Always advance the bank, including the release frame that turns the
        // ticker off, so its neutral grace resets repeat gating.
        if let Some((jump, pad)) = grid_nav_move(&mut self.browser.grid_nav, readings, now) {
            self.set_haptic_pad_from_id(Some(&pad));
            let (outcome, move_task) = self.browser_grid_move_focus(jump);
            self.apply_move_outcome(outcome);
            task = task.chain(move_task);
        }
        task = task.chain(self.browser_grid_scroll_from_pad(readings));
        self.haptic_pad_serial = previous_haptic;
        task
    }

    pub(crate) fn browser_grid_scroll_from_pad(
        &mut self,
        readings: &[crate::ui::launcher::input::NavReading],
    ) -> Task<Message> {
        if !self.browser.panel.grid.is_grid() || self.browser.panel.grid.animating() {
            return Task::none();
        }
        let Some(reading) = crate::domain::pad::preferred_reading(readings) else {
            return Task::none();
        };
        let Some(dx) = grid_scroll_dx(reading) else {
            return Task::none();
        };
        let target = match self.browser.panel.grid.focus {
            crate::ui::browser::grid::GridFocus::Bookmark(_) => {
                crate::ui::browser::grid::bookmark_scroll_id()
            }
            _ => crate::ui::browser::grid::tabs_scroll_id(),
        };
        iced::widget::operation::scroll_by(
            target,
            iced::widget::operation::AbsoluteOffset { x: dx, y: 0.0 },
        )
    }
}
