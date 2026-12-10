//! Browser app behavior and Browser-owned `impl App` methods.
//!
//! Owns the Browser window, panel/engine state, tab/session lifecycle, navigation,
//! input routing, and engine event handling. Engine-facing tab operations and
//! Browser navigation/event dispatch live here (moved from `launcher.rs`).
//! See `notes/agent/browser.md` for the engine/cursor contract.

use crate::browser::engine::EngineHandle;
use crate::domain::osk::OskDelivery;
use crate::domain::pad::{NavAction, NavStepper, PadAction, PadButton, PadButtonAction, PadId};
#[cfg(debug_assertions)]
use crate::platform::app_log;
use crate::ui::browser::BrowserPanel;
use iced::Task;
use std::path::PathBuf;
use std::time::Instant;

/// Result of a background local install/update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineInstallOutcome {
    Installed(PathBuf),
    /// The user asked to cancel; staging was cleaned and the previous state
    /// is restored.
    Cancelled,
    Failed(String),
}

/// Install/runtime state for the optional CEF engine package.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
// UI-only builds construct only `Missing`; the install states are exercised
// with `cef-engine` enabled.
#[allow(dead_code)]
pub enum EngineStatus {
    /// No valid runtime found. Home Browser tile offers install.
    #[default]
    Missing,
    /// Runtime directory verified and the worker is live.
    Ready(PathBuf),
    /// An install/download is in flight.
    Installing,
    /// A local uninstall is in flight.
    Uninstalling,
    /// The last install attempt failed; message is user-facing.
    Failed(String),
}

impl EngineStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// Browser v0 hosted-action adapter.
///
/// The OS owns binding validation and dispatch; Browser owns spec building,
/// enabled-state, and action execution.
pub(crate) struct BrowserHostedActions;

impl BrowserHostedActions {
    pub(crate) fn spec_for_panel(
        panel: &crate::ui::browser::BrowserPanel,
    ) -> crate::hosted::AppSpec {
        crate::hosted::AppSpec {
            contract: crate::hosted::CONTRACT_VERSION,
            manifest: crate::hosted::Manifest {
                id: crate::hosted::AppId::new("browser"),
                name: "Browser".to_string(),
                icon: None,
                version: crate::platform::app_meta::PKG_VERSION.to_string(),
                capabilities: crate::hosted::Capabilities {
                    native_surface: true,
                    semantic_actions: true,
                    text_session: true,
                },
            },
            surface: crate::hosted::SurfaceSpec {
                id: "page".to_string(),
                kind: crate::hosted::SurfaceKind::Native,
                label: "Page".to_string(),
            },
            actions: vec![
                crate::hosted::ActionSpec {
                    id: "back".to_string(),
                    label: "Back".to_string(),
                    enabled: panel.can_go_back(),
                },
                crate::hosted::ActionSpec {
                    id: "forward".to_string(),
                    label: "Forward".to_string(),
                    enabled: panel.can_go_forward(),
                },
                crate::hosted::ActionSpec {
                    id: "reload".to_string(),
                    label: "Reload".to_string(),
                    enabled: !panel.session.url().is_empty(),
                },
            ],
            text_session: if panel.text_session_active {
                crate::hosted::TextSessionState::Active
            } else {
                crate::hosted::TextSessionState::Inactive
            },
            lifecycle: crate::hosted::LifecycleSpec { os_owned: true },
        }
    }
}

impl crate::app::actions::HostedApp for BrowserHostedActions {
    fn app_id(&self) -> &'static str {
        "browser"
    }

    fn bindings(&self) -> &'static [crate::app::actions::ActionBinding] {
        const BINDINGS: [crate::app::actions::ActionBinding; 3] = [
            crate::app::actions::ActionBinding {
                button: crate::domain::pad::PadButton::L1,
                action: "back",
            },
            crate::app::actions::ActionBinding {
                button: crate::domain::pad::PadButton::R1,
                action: "forward",
            },
            crate::app::actions::ActionBinding {
                button: crate::domain::pad::PadButton::Options,
                action: "reload",
            },
        ];
        &BINDINGS
    }

    fn spec(&self, app: &super::App) -> crate::hosted::AppSpec {
        Self::spec_for_panel(&app.browser.panel)
    }

    fn invoke(&self, app: &mut super::App, action: &str) -> iced::Task<super::Message> {
        match action {
            "back" => app.on_browser_go_back(),
            "forward" => app.on_browser_go_forward(),
            "reload" => app.on_browser_reload(),
            _ => iced::Task::none(),
        }
    }
}

/// Spoken form of a URL host for STT hotwords: uppercase registrable host
/// with dots expanded (`https://www.google.com/search?q=x` → `GOOGLE DOT
/// COM`). Only http(s) hosts qualify; anything else yields no hotword.
pub(crate) fn spoken_host_hotword(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    if rest.starts_with('[') {
        return None; // IPv6 literal: not worth biasing.
    }
    let mut host = rest.split(['/', '?', '#']).next()?;
    host = host.split('@').next_back().unwrap_or(host);
    host = host.split(':').next().unwrap_or(host);
    host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    Some(
        host.to_uppercase()
            .split('.')
            .collect::<Vec<_>>()
            .join(" DOT "),
    )
}

/// Hotword phrases from session history, newest first, deduped. Feeds the
/// sherpa contextual-biasing path so dictating a visited site resolves to
/// the visited host instead of a similar-sounding common phrase.
pub(crate) fn history_hotwords(
    entries: &[crate::browser::HistoryEntry],
    limit: usize,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let Some(hotword) = spoken_host_hotword(&entry.url) else {
            continue;
        };
        if !seen.insert(hotword.clone()) {
            continue;
        }
        out.push(hotword);
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Data-input text session for Browser page content.
pub(crate) struct BrowserPageDataInputSession;

impl crate::app::data_input::DataInputSession for BrowserPageDataInputSession {
    fn label(&self) -> &'static str {
        crate::ui::data_input::LABEL_BROWSER_PAGE
    }

    fn insert_text(&mut self, app: &mut super::App, text: &str) -> iced::Task<super::Message> {
        if text.chars().nth(1).is_some() {
            app.browser_text_insert_bulk(text);
        } else {
            app.browser_text_insert(text);
        }
        iced::Task::none()
    }

    fn backspace(&mut self, app: &mut super::App) -> iced::Task<super::Message> {
        app.browser_text_backspace();
        iced::Task::none()
    }

    fn enter(&mut self, app: &mut super::App) -> iced::Task<super::Message> {
        app.browser_text_enter();
        iced::Task::none()
    }

    /// Browser page input stays live (immediate): keys apply straight to CEF.
    fn delivery(&self) -> OskDelivery {
        OskDelivery::Immediate
    }
}

/// Data-input text session for the Browser URL well.
pub(crate) struct BrowserUrlDataInputSession {
    hotwords: Vec<String>,
}

impl BrowserUrlDataInputSession {
    pub(crate) fn with_history(session: &crate::browser::BrowserSession) -> Self {
        Self {
            hotwords: history_hotwords(session.nav_entries(), 20),
        }
    }
}

impl crate::app::data_input::DataInputSession for BrowserUrlDataInputSession {
    fn label(&self) -> &'static str {
        crate::ui::data_input::LABEL_BROWSER_URL
    }

    fn context(&self) -> crate::app::data_input::DataInputContext {
        crate::app::data_input::DataInputContext {
            kind: crate::app::data_input::DataInputKind::Url,
            hotwords: self.hotwords.clone(),
        }
    }

    fn insert_text(&mut self, app: &mut super::App, text: &str) -> iced::Task<super::Message> {
        let caret = app.data_input.state.keyboard.caret;
        app.browser.panel.url_edit_insert(text, caret);
        app.invalidate_browser_window()
    }

    fn backspace(&mut self, app: &mut super::App) -> iced::Task<super::Message> {
        let caret = app.data_input.state.keyboard.caret;
        app.browser.panel.url_edit_backspace(caret);
        app.invalidate_browser_window()
    }

    fn enter(&mut self, app: &mut super::App) -> iced::Task<super::Message> {
        app.commit_browser_url_edit()
    }

    /// The URL well stays live (immediate): edits apply to the draft well.
    fn delivery(&self) -> OskDelivery {
        OskDelivery::Immediate
    }

    fn on_close(&mut self, app: &mut super::App, reason: &str) -> iced::Task<super::Message> {
        if !matches!(reason, "keyboard" | "ime") {
            app.browser.panel.cancel_url_edit();
        }
        app.invalidate_browser_window()
    }

    fn keyboard_close_reason(&self, app: &super::App, escape: bool) -> &'static str {
        if escape && app.browser.panel.url_editing {
            "url_cancel"
        } else {
            "keyboard"
        }
    }
}

/// EWMA sample used to render a stable live throughput while bytes move.
#[cfg(feature = "cef-engine")]
#[derive(Debug, Clone, Copy)]
pub struct EngineRateSample {
    pub at: Instant,
    pub bytes: u64,
    pub ewma_bps: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserTraceKind {
    History,
    Navigate,
}

/// In-flight browser navigation/history action whose real outcome is the
/// settled engine state, not the command send.
pub(crate) struct PendingBrowserTrace {
    pub action: crate::platform::trace::PendingAction,
    pub kind: BrowserTraceKind,
    pub requested_index: Option<usize>,
    pub requested_url: Option<String>,
    /// Load generation for `Navigate`; history traversals have none.
    pub generation: Option<u64>,
}

/// A history action that needs CEF's canonical snapshots to settle.
///
/// `target_index = None` is the L1/R1 contract: one CEF traversal step, accept
/// wherever Chromium lands. A selector pick uses `target_index = Some(..)`
/// and jumps directly to that index through the DevTools protocol, so
/// Chromium's skippable-entry filter cannot skip past it.
pub(crate) struct PendingHistoryTravel {
    pub tab: crate::browser::engine::TabId,
    pub target_index: Option<usize>,
    pub target_url: Option<String>,
    pub start_index: Option<usize>,
    pub start_url: String,
    pub started: Instant,
}

/// Event-driven replay settle gate.
///
/// A step starts its successor when the step's own signals are observed:
/// engine load/history settled, a window redraw landed, and screenshot
/// captures completed. The timeout is only a liveness backstop, never the
/// normal path.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReplayWait {
    /// Timeout generation (stale timeout messages are ignored).
    pub id: u64,
    /// Wait for `pending_browser_trace` / `pending_history_travel` to clear
    /// and the active page activity to return to Idle.
    pub needs_engine: bool,
    /// Wait for one window `RedrawRequested` after the step.
    pub needs_redraw: bool,
    /// Wait for one screenshot capture to be handled.
    pub needs_capture: bool,
    /// Browser-open gate (first step only).
    pub needs_browser_ready: bool,
    /// Wait for a nonempty focusable set for the current document
    /// (cursor.dock).
    pub needs_focusables: bool,
    /// Wait for a focusable tree newer than this generation. A cursor nudge
    /// culls the next tree around the landing point; the following
    /// directional step must read that tree, not the pre-jump one.
    pub focusables_after: Option<u64>,
    /// Wait for a new CEF paint generation after a navigation.
    pub needs_frame: bool,
    pub frame_mark: u64,
    /// Wait for the latest CEF paint to belong to the current document URL.
    pub needs_current_frame: bool,
    /// Wait for a page title-change event (selection/scroll reports).
    pub needs_title: bool,
    pub title_mark: u64,
    /// Wait for the system data-input window to exist.
    pub needs_data_input_ready: bool,
    /// Wait for an in-flight D-pad nudge to land.
    pub needs_cursor_idle: bool,
    /// Wait for a browser grid FLIP transition to settle.
    pub needs_grid_idle: bool,
    /// Wait for a shell mode switch / PS hide-or-resume to settle.
    pub needs_shell_idle: bool,
    pub redraw_seen: bool,
    /// Capture count at wait creation; ready once the pending count drops.
    pub captures_to_finish: u32,
    /// Short debounce for steps that may start a navigation. A load start
    /// arrives as `ActivityChanged`; this keeps a click/Enter from racing it.
    pub engine_grace_until: Option<Instant>,
    /// Earliest time the gate may close. `wait` steps take an optional
    /// `duration_ms` floor so a QA harness can mutate the world (bump a
    /// loopback feed) mid-plan with deterministic ordering.
    pub not_before: Option<Instant>,
}

pub struct BrowserAppState {
    /// Tabs, chrome targets, cursor, bookmarks, and per-tab page state.
    pub panel: BrowserPanel,
    /// CEF OSR worker. `None` in UI-only builds or when CEF is missing.
    pub engine: Option<EngineHandle>,
    /// Process-static capability: true when an engine worker is live. Drives
    /// the page placeholder copy and Home tile install state.
    pub engine_available: bool,
    /// Runtime/install status for the optional engine package.
    pub engine_status: EngineStatus,
    /// Guards live install progress against stragglers after completion.
    #[cfg(feature = "cef-engine")]
    pub engine_install_generation: u64,
    /// Cancel flag for the live install/update worker.
    #[cfg(feature = "cef-engine")]
    pub engine_install_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// State to restore when an install/update is cancelled.
    #[cfg(feature = "cef-engine")]
    pub engine_install_previous: Option<EngineStatus>,
    /// Latest fetched DLC manifest (feed metadata).
    #[cfg(feature = "cef-engine")]
    pub engine_manifest: Option<crate::browser::engine_install::EngineManifest>,
    /// Guards late manifest responses.
    #[cfg(feature = "cef-engine")]
    pub engine_manifest_generation: u64,
    /// Throughput sample for the in-tile MB/s readout.
    #[cfg(feature = "cef-engine")]
    pub engine_rate: Option<EngineRateSample>,
    /// Guards the background directory-size walk for Info.
    pub engine_info_generation: u64,
    /// Resolver selected a package-owned runtime (real MSIX or mock).
    pub engine_managed: bool,
    /// An update is on disk but the running CEF is still the old version.
    #[cfg(feature = "cef-engine")]
    pub engine_restart_required: bool,
    /// Engine-mode D-pad cursor jumps run on this standalone stepper (fed a
    /// stickless `dpad_only` mask): the Launcher bank stays parked in engine
    /// mode so stick moves never double-fire into both cursor and nav.
    pub dpad_stepper: NavStepper,
    /// Browser-window pad dispatcher: face/bumper edges + reader nav. The
    /// engine cursor uses `dpad_stepper` and raw stick samples instead.
    pub nav: crate::domain::navigation::NavDispatcher,
    /// Tabs-view navigation dispatcher: per-pad bank + outcome policy behind
    /// one surface entry point.
    pub grid_nav: crate::domain::navigation::NavDispatcher,
    /// Frame pull + release grace for held tabs-view sticks.
    pub grid_nav_clock: GridNavClock,
    /// Home tile open should land on the tabs view, not the current page.
    pub start_in_grid: bool,
    /// Direction pressed during the tabs-view entrance FLIP; applied once the
    /// grid is armed so the first navigation is not swallowed.
    pub pending_grid_move: Option<(crate::browser::cursor::JumpDir, PadId)>,
    /// Initial strip offset to apply on the first post-open frame (the
    /// scrollable does not exist until the grid view is mounted).
    pub grid_scroll_pending: Option<f32>,
}

impl BrowserAppState {
    /// Fresh browser state with a known page viewport. Live construction must
    /// provide the real viewport; never use a guessed default.
    pub fn new(view_w: f32, view_h: f32) -> Self {
        Self {
            panel: BrowserPanel::new(view_w, view_h),
            engine: None,
            engine_available: false,
            engine_status: EngineStatus::default(),
            #[cfg(feature = "cef-engine")]
            engine_install_generation: 0,
            #[cfg(feature = "cef-engine")]
            engine_install_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(feature = "cef-engine")]
            engine_install_previous: None,
            #[cfg(feature = "cef-engine")]
            engine_manifest: None,
            #[cfg(feature = "cef-engine")]
            engine_manifest_generation: 0,
            #[cfg(feature = "cef-engine")]
            engine_rate: None,
            engine_info_generation: 0,
            engine_managed: false,
            #[cfg(feature = "cef-engine")]
            engine_restart_required: false,
            dpad_stepper: NavStepper::default(),
            nav: crate::domain::navigation::NavDispatcher::new(),
            grid_nav: crate::domain::navigation::NavDispatcher::new(),
            grid_nav_clock: GridNavClock::default(),
            start_in_grid: false,
            pending_grid_move: None,
            grid_scroll_pending: None,
        }
    }
}

#[cfg(test)]
impl Default for BrowserAppState {
    fn default() -> Self {
        Self::new(
            crate::browser::cursor::DEFAULT_VIEWPORT_W,
            crate::browser::cursor::DEFAULT_VIEWPORT_H,
        )
    }
}

use super::Message;

/// Snapshot freshness for the tabs-view pull clock. A stale worker counts as
/// neutral so a dropped pad cannot steer focus or scroll.
const GRID_NAV_MAX_AGE: std::time::Duration = std::time::Duration::from_millis(200);

/// Frame-demand clock for held tabs-view sticks.
///
/// A held stick keeps the grid ticker running; after release it keeps pulling
/// neutral frames through the shared `NavDispatcher` neutral grace so the next press
/// starts as `First` instead of inheriting the old repeat schedule.
#[derive(Debug, Default)]
pub(crate) struct GridNavClock {
    active: bool,
    neutral_since: Option<Instant>,
}

impl GridNavClock {
    /// Returns whether the grid ticker should keep presenting frames.
    pub(crate) fn demand(&mut self, active: bool, now: Instant) -> bool {
        if active {
            self.active = true;
            self.neutral_since = None;
            return true;
        }
        if !self.active {
            return false;
        }
        let since = *self.neutral_since.get_or_insert(now);
        if now.saturating_duration_since(since) < crate::domain::pad::NavProfile::MENU.neutral_grace
        {
            true
        } else {
            self.active = false;
            self.neutral_since = None;
            false
        }
    }

    pub(crate) fn reset(&mut self) {
        self.active = false;
        self.neutral_since = None;
    }
}

/// Adapter that exposes the tabs-view focus graph to the shared dispatcher.
/// Focus/row mutations happen here; the app applies scroll and cue afterwards.
pub(crate) struct BrowserGridSurface<'a> {
    grid: &'a mut crate::ui::browser::grid::GridState,
    visual: &'a [crate::browser::engine::TabId],
    strip: &'a [crate::browser::engine::TabId],
    bookmarks: usize,
}

impl crate::domain::navigation::NavSurface for BrowserGridSurface<'_> {
    fn try_move(
        &mut self,
        dir: crate::domain::navigation::NavDir,
    ) -> crate::domain::navigation::MoveOutcome {
        use crate::browser::cursor::JumpDir;
        let jump = match dir {
            crate::domain::navigation::NavDir::Left => JumpDir::Left,
            crate::domain::navigation::NavDir::Right => JumpDir::Right,
            crate::domain::navigation::NavDir::Up => JumpDir::Up,
            crate::domain::navigation::NavDir::Down => JumpDir::Down,
        };
        let focus_move = crate::ui::browser::grid::move_focus(
            jump,
            self.grid.focus,
            self.grid.row_focus,
            self.visual,
            self.strip,
            self.bookmarks,
        );
        if focus_move.moved() {
            self.grid.focus = focus_move.focus;
            if let Some(row_focus) = focus_move.row_focus {
                self.grid.row_focus = row_focus;
            }
        }
        focus_move.outcome
    }

    fn try_action(
        &mut self,
        _action: crate::domain::pad::NavAction,
    ) -> crate::domain::navigation::ActionOutcome {
        crate::domain::navigation::ActionOutcome::Rejected
    }
}

/// Silent result of closing the tabs view. The transition and its cue are
/// separate: the caller emits the one cue when a close actually started.
pub(crate) enum GridCloseOutcome {
    Started(Task<Message>),
    Rejected,
}

/// Map source-side tap actions to the Browser's semantic nav actions.
/// Tap only: no hold actions, no history selector, no hints/status.
pub(crate) fn browser_tap_action(actions: &[PadAction]) -> Option<(PadId, NavAction)> {
    actions.iter().find_map(|action| {
        let nav = match (action.button, action.action) {
            (PadButton::Cross, PadButtonAction::Tap) => NavAction::Confirm,
            (PadButton::Circle, PadButtonAction::Tap) => NavAction::Cancel,
            (PadButton::Square, PadButtonAction::Tap) => NavAction::CycleSort,
            (PadButton::Triangle, PadButtonAction::Tap) => NavAction::Triangle,
            // Share/Create is unbound; tabs open from Home, not the page.
            // L1/R1/Options semantic actions are resolved by the OS binding
            // table, not this generic nav map.
            (PadButton::L3, PadButtonAction::Tap) => NavAction::ToggleMagnetism,
            _ => return None,
        };
        Some((action.pad.clone(), nav))
    })
}

/// Shape per-pad readings for tabs-view focus: use the left stick only and
/// run it through the shared MENU deadzone so a light touch cannot move the
/// grid. The right stick stays available for bookmark scrolling.
pub(crate) fn grid_nav_readings(
    readings: &[crate::ui::launcher::input::NavReading],
) -> Vec<crate::ui::launcher::input::NavReading> {
    use crate::domain::pad::NavProfile;
    readings
        .iter()
        .map(|reading| {
            let mut reading = reading.clone();
            let (x, y) =
                NavProfile::MENU.shape_stick(reading.sample.lstick_x, reading.sample.lstick_y);
            reading.sample.stick_x = x;
            reading.sample.stick_y = y;
            reading
        })
        .collect()
}

/// Dominant direction in a pad snapshot, shaped by the same MENU profile as
/// tabs focus. Used to buffer an input that arrives while the entrance FLIP is
/// still running.
pub(crate) fn grid_direction(
    readings: &[crate::ui::launcher::input::NavReading],
) -> Option<(crate::browser::cursor::JumpDir, PadId)> {
    use crate::browser::cursor::JumpDir;
    let shaped = grid_nav_readings(readings);
    for reading in &shaped {
        if crate::domain::pad::sample_nav_resting(&reading.sample) {
            continue;
        }
        let s = &reading.sample;
        let x = if s.dpad_left {
            -1.0
        } else if s.dpad_right {
            1.0
        } else {
            s.stick_x
        };
        let y = if s.dpad_up {
            -1.0
        } else if s.dpad_down {
            1.0
        } else {
            s.stick_y
        };
        if x == 0.0 && y == 0.0 {
            continue;
        }
        let dir = if x.abs() > y.abs() {
            if x < 0.0 {
                JumpDir::Left
            } else {
                JumpDir::Right
            }
        } else if y < 0.0 {
            JumpDir::Up
        } else {
            JumpDir::Down
        };
        return Some((dir, reading.id.clone()));
    }
    None
}

/// Whether a held stick should keep the tabs view pulling frames. Left stick
/// must pass the shared MENU deadzone; right stick is already soft-scroll
/// shaped upstream, so any nonzero deflection scrolls. D-pad only stays on the
/// edge stream, so it never starts this clock.
pub(crate) fn grid_stick_active(readings: &[crate::ui::launcher::input::NavReading]) -> bool {
    use crate::domain::pad::NavProfile;
    readings.iter().any(|reading| {
        let (x, y) = NavProfile::MENU.shape_stick(reading.sample.lstick_x, reading.sample.lstick_y);
        x != 0.0 || y != 0.0 || reading.sample.rstick_x != 0.0 || reading.sample.rstick_y != 0.0
    })
}

/// One tabs-view nav bank advance from an absolute snapshot. Time owns the
/// repeat schedule; no edge sequence is consulted, so a steady held stick
/// keeps firing First then Repeat at the shared 280/90 cadence.
pub(crate) fn grid_nav_move(
    dispatcher: &mut crate::domain::navigation::NavDispatcher,
    readings: &[crate::ui::launcher::input::NavReading],
    now: Instant,
) -> Option<(crate::browser::cursor::JumpDir, PadId)> {
    use crate::browser::cursor::JumpDir;
    let grid_readings = grid_nav_readings(readings);
    let tick = dispatcher.tick(&grid_readings, now, true, true);
    let jump = match tick.action {
        Some(NavAction::Up) => Some(JumpDir::Up),
        Some(NavAction::Down) => Some(JumpDir::Down),
        Some(NavAction::Left) => Some(JumpDir::Left),
        Some(NavAction::Right) => Some(JumpDir::Right),
        _ => None,
    };
    match (jump, tick.action_pad) {
        (Some(jump), Some(pad)) => Some((jump, pad)),
        _ => None,
    }
}

/// Horizontal right-stick scroll delta for one frame, or `None` inside the
/// scroll deadzone. Pure so the pull tick and edge path share one threshold.
pub(crate) fn grid_scroll_dx(reading: &crate::ui::launcher::input::NavReading) -> Option<f32> {
    if reading.sample.rstick_x.abs() <= 0.2 {
        None
    } else {
        Some(reading.sample.rstick_x * 42.0)
    }
}

const REPLAY_BROWSER_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);
/// Liveness backstop for an event-driven replay settle. The next step normally
/// starts as soon as its engine/redraw/capture signal arrives; this only
/// prevents a missing event from hanging the flow.
const REPLAY_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);
/// Short engine debounce for input that may start a navigation (Enter, click,
/// Cross). The load-start event normally arrives within a frame; this closes
/// the dispatch-to-load race without turning into a per-step delay.
const REPLAY_NAV_GRACE: std::time::Duration = std::time::Duration::from_millis(120);
/// Final settle before `replay.done`: lets the last queued CEF input land and
/// the page title/URL flush without closing the window underneath it.
const REPLAY_FINAL_GRACE: std::time::Duration = std::time::Duration::from_millis(150);
/// Browser-open settle: the boot/default page navigation can start right after
/// the window appears. Give it one debounce window before the first replay
/// step so a restored Google load cannot supersede the replay navigate.
const REPLAY_BROWSER_GRACE: std::time::Duration = std::time::Duration::from_millis(250);
/// A selector jump that neither lands nor reports a DevTools error settles as
/// a timeout so the action cannot hang the trace or the selector state.
const HISTORY_TRAVEL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Double/triple-click window and movement tolerance for page selection.
const MULTI_CLICK_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);
const MULTI_CLICK_SLOP: f32 = 4.0;

/// Advance the double/triple-click chain. Returns the count for this press and
/// the stamp to store for the next one.
pub(crate) fn next_click_count(
    last: Option<(Instant, f32, f32, u8)>,
    now: Instant,
    x: f32,
    y: f32,
) -> (u8, Option<(Instant, f32, f32, u8)>) {
    let count = match last {
        Some((at, last_x, last_y, count))
            if now.saturating_duration_since(at) <= MULTI_CLICK_WINDOW
                && (x - last_x).abs() <= MULTI_CLICK_SLOP
                && (y - last_y).abs() <= MULTI_CLICK_SLOP =>
        {
            count.saturating_add(1).min(3)
        }
        _ => 1,
    };
    (count, Some((now, x, y, count)))
}

mod grid;
mod input;
mod install;
mod lifecycle;
mod replay;
mod runtime;

#[cfg(feature = "cef-engine")]
pub(crate) fn home_install_progress(
    progress: crate::dlc::InstallProgress,
) -> crate::ui::home::EngineProgress {
    use crate::dlc::InstallProgress as Engine;
    use crate::ui::home::{EnginePhase, EngineProgress};
    match progress {
        Engine::Starting => EngineProgress {
            phase: EnginePhase::Preparing,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        },
        Engine::Downloading { received, total } => EngineProgress {
            phase: EnginePhase::Downloading,
            fraction: total
                .filter(|total| *total > 0)
                .map(|total| received as f32 / total as f32),
            bytes_done: received,
            bytes_total: total,
            rate_bps: None,
        },
        Engine::Verifying { done, total } => EngineProgress {
            phase: EnginePhase::Verifying,
            fraction: (total > 0).then(|| done as f32 / total as f32),
            bytes_done: done,
            bytes_total: Some(total),
            rate_bps: None,
        },
        Engine::Extracting { done, total } => EngineProgress {
            phase: EnginePhase::Installing,
            fraction: (total > 0).then(|| done as f32 / total as f32),
            bytes_done: done,
            bytes_total: Some(total),
            rate_bps: None,
        },
        Engine::Finishing => EngineProgress {
            phase: EnginePhase::Finishing,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        },
    }
}

/// Replay key modifiers from a JSON array (`["ctrl","shift"]`). The keys are
/// only constructible by the debug replay driver.
#[cfg(debug_assertions)]
pub(crate) fn replay_modifiers(value: Option<&serde_json::Value>) -> iced::keyboard::Modifiers {
    use iced::keyboard::Modifiers;
    let mut modifiers = Modifiers::empty();
    let Some(items) = value.and_then(serde_json::Value::as_array) else {
        return modifiers;
    };
    for item in items {
        match item.as_str() {
            Some("ctrl" | "control") => modifiers |= Modifiers::CTRL,
            Some("shift") => modifiers |= Modifiers::SHIFT,
            Some("alt") => modifiers |= Modifiers::ALT,
            Some("meta" | "logo" | "super") => modifiers |= Modifiers::LOGO,
            _ => {}
        }
    }
    modifiers
}

/// Replay page-local point (`{"x":..,"y":..}`).
#[cfg(debug_assertions)]
pub(crate) fn replay_point(params: &serde_json::Value) -> Option<(f32, f32)> {
    let x = params.get("x")?.as_f64()? as f32;
    let y = params.get("y")?.as_f64()? as f32;
    Some((x, y))
}

/// Bounded browser state for action traces. Includes the UI stack, the last
/// raw engine history, CEF's back/forward flags, and the selector list so a
/// picked index can always be resolved back to an actual URL/title.
pub(crate) fn trace_browser_state(
    panel: &crate::ui::browser::state::BrowserPanel,
) -> serde_json::Value {
    use serde_json::json;

    fn row(index: usize, entry: &crate::browser::HistoryEntry) -> serde_json::Value {
        json!({
            "index": index,
            "url": &entry.url,
            "title": &entry.title,
        })
    }

    fn nav_window(
        entries: &[crate::browser::HistoryEntry],
        current: Option<usize>,
    ) -> serde_json::Value {
        let center = current.unwrap_or(0).min(entries.len().saturating_sub(1));
        let start = center.saturating_sub(8);
        let end = (center + 9).min(entries.len());
        let rows: Vec<serde_json::Value> = entries[start..end]
            .iter()
            .enumerate()
            .map(|(offset, entry)| row(start + offset, entry))
            .collect();
        json!({
            "current": current,
            "len": entries.len(),
            "from": start,
            "entries": rows,
        })
    }

    let page = panel.active_page();
    let session = &page.session;
    let engine_history = page.last_engine_history.as_ref().map(|history| {
        let center = history.current.min(history.entries.len().saturating_sub(1));
        let start = center.saturating_sub(8);
        let end = (center + 9).min(history.entries.len());
        let rows: Vec<serde_json::Value> = history.entries[start..end]
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                json!({
                    "index": start + offset,
                    "url": &entry.url,
                    "original_url": &entry.original_url,
                    "title": &entry.title,
                })
            })
            .collect();
        json!({
            "current": history.current,
            "len": history.entries.len(),
            "from": start,
            "entries": rows,
        })
    });

    json!({
        "ui": {
            "tab": panel.active_tab.0,
            "tabs": panel.tabs.len(),
            "url": session.url(),
            "title": session.title(),
            "loading": session.loading(),
            "generation": session.generation(),
            "url_editing": panel.url_editing,
            "url_draft_len": panel.url_draft.chars().count(),
            "grid_mode": format!("{:?}", panel.grid.mode),
            "grid_focus": format!("{:?}", panel.grid.focus),
            "grid_cards": panel.grid.visual.len(),
            "bookmarks": panel.bookmarks.len(),
            "nav": nav_window(session.nav_entries(), session.nav_current()),
        },
        "engine": {
            "history": engine_history,
            "can_back": page.last_engine_can.map(|(back, _)| back),
            "can_forward": page.last_engine_can.map(|(_, forward)| forward),
        },
    })
}

/// A CEF paint wakes the standalone Browser only for the active tab while the
/// page surface is open. Background tabs and a closed surface stay silent.
pub(crate) fn frame_ready_should_wake(
    active_tab: crate::browser::engine::TabId,
    event_tab: crate::browser::engine::TabId,
    session_open: bool,
) -> bool {
    session_open && event_tab == active_tab
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::pad::PadButtonAction;

    fn tap(button: PadButton) -> PadAction {
        PadAction {
            pad: PadId("hid:a".into()),
            button,
            action: PadButtonAction::Tap,
        }
    }

    fn hold(button: PadButton) -> PadAction {
        PadAction {
            pad: PadId("hid:a".into()),
            button,
            action: PadButtonAction::Hold,
        }
    }

    #[test]
    fn grid_nav_uses_left_stick_with_menu_deadzone() {
        use crate::domain::pad::{PadSample, hid_nav_reading};
        let light = hid_nav_reading(
            "hid:a",
            PadSample {
                lstick_x: 0.5,
                ..PadSample::default()
            },
        );
        let shaped = grid_nav_readings(&[light]);
        assert_eq!(
            shaped[0].sample.stick_x, 0.0,
            "a light left-stick touch must not move the tabs view"
        );

        let firm = hid_nav_reading(
            "hid:a",
            PadSample {
                lstick_x: 0.95,
                ..PadSample::default()
            },
        );
        let shaped = grid_nav_readings(&[firm]);
        assert!(
            shaped[0].sample.stick_x >= 0.9,
            "a full left-stick deflection must pass the menu deadzone"
        );

        let right_only = hid_nav_reading(
            "hid:a",
            PadSample {
                rstick_x: 1.0,
                dpad_left: true,
                ..PadSample::default()
            },
        );
        let shaped = grid_nav_readings(&[right_only]);
        assert_eq!(
            shaped[0].sample.stick_x, 0.0,
            "the right stick scrolls bookmarks, never card focus"
        );
        assert!(shaped[0].sample.dpad_left, "D-pad still drives focus");
    }

    #[test]
    fn held_stick_first_and_repeat_come_from_snapshot_ticks() {
        use crate::browser::cursor::JumpDir;
        use crate::domain::pad::{PadSample, hid_nav_reading};
        let firm = hid_nav_reading(
            "hid:a",
            PadSample {
                lstick_x: 0.95,
                ..PadSample::default()
            },
        );
        let mut bank = crate::domain::navigation::NavDispatcher::new();
        bank.prepare_on_open(true);
        let t0 = Instant::now();
        assert_eq!(
            grid_nav_move(&mut bank, std::slice::from_ref(&firm), t0).map(|(dir, _)| dir),
            Some(JumpDir::Right),
            "the first presented frame moves once"
        );
        assert_eq!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&firm),
                t0 + std::time::Duration::from_millis(100)
            ),
            None,
            "inside the initial delay a held stick repeats nothing"
        );
        assert_eq!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&firm),
                t0 + std::time::Duration::from_millis(280)
            )
            .map(|(dir, _)| dir),
            Some(JumpDir::Right),
            "the held stick repeats at 280ms"
        );
        assert_eq!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&firm),
                t0 + std::time::Duration::from_millis(370)
            )
            .map(|(dir, _)| dir),
            Some(JumpDir::Right),
            "then every 90ms"
        );
    }

    #[test]
    fn released_stick_stops_after_the_neutral_grace() {
        use crate::domain::pad::{PadSample, hid_nav_reading};
        let firm = hid_nav_reading(
            "hid:a",
            PadSample {
                lstick_x: 0.95,
                ..PadSample::default()
            },
        );
        let neutral = hid_nav_reading("hid:a", PadSample::default());
        let t0 = Instant::now();
        let mut clock = GridNavClock::default();
        let mut bank = crate::domain::navigation::NavDispatcher::new();
        bank.prepare_on_open(true);
        assert!(clock.demand(true, t0));
        assert!(grid_nav_move(&mut bank, std::slice::from_ref(&firm), t0).is_some());
        let mut at = t0;
        while clock.demand(false, at) {
            assert_eq!(
                grid_nav_move(&mut bank, std::slice::from_ref(&neutral), at),
                None,
                "a neutral snapshot never moves focus"
            );
            at += std::time::Duration::from_millis(16);
        }
        // The app still ticks the release frame that turns the clock off.
        assert_eq!(
            grid_nav_move(&mut bank, std::slice::from_ref(&neutral), at),
            None
        );
        assert!(!clock.demand(false, at + std::time::Duration::from_millis(16)));
        assert!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&firm),
                at + std::time::Duration::from_millis(16)
            )
            .is_some(),
            "a fresh press after release starts with First again"
        );
    }

    #[test]
    fn held_right_stick_scrolls_without_new_edges() {
        use crate::domain::pad::{PadSample, hid_nav_reading};
        let right = hid_nav_reading(
            "hid:a",
            PadSample {
                rstick_x: 0.8,
                ..PadSample::default()
            },
        );
        let neutral = hid_nav_reading("hid:a", PadSample::default());
        let dx = grid_scroll_dx(&right).expect("a deflected right stick scrolls");
        assert!(dx > 0.0);
        for _ in 0..4 {
            assert_eq!(
                grid_scroll_dx(&right),
                Some(dx),
                "the same held snapshot scrolls on every tick"
            );
        }
        assert_eq!(grid_scroll_dx(&neutral), None);
        assert!(grid_stick_active(std::slice::from_ref(&right)));
        assert!(!grid_stick_active(std::slice::from_ref(&neutral)));
    }

    #[test]
    fn dpad_stays_on_the_edge_stream() {
        use crate::browser::cursor::JumpDir;
        use crate::domain::pad::{PadSample, hid_nav_reading};
        let dpad = hid_nav_reading(
            "hid:a",
            PadSample {
                dpad_right: true,
                ..PadSample::default()
            },
        );
        assert!(
            !grid_stick_active(std::slice::from_ref(&dpad)),
            "D-pad must not start the pull ticker"
        );
        let mut bank = crate::domain::navigation::NavDispatcher::new();
        bank.prepare_on_open(true);
        let t0 = Instant::now();
        assert_eq!(
            grid_nav_move(&mut bank, std::slice::from_ref(&dpad), t0).map(|(dir, _)| dir),
            Some(JumpDir::Right)
        );
        assert_eq!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&dpad),
                t0 + std::time::Duration::from_millis(279)
            ),
            None
        );
        assert_eq!(
            grid_nav_move(
                &mut bank,
                std::slice::from_ref(&dpad),
                t0 + std::time::Duration::from_millis(280)
            )
            .map(|(dir, _)| dir),
            Some(JumpDir::Right),
            "D-pad keeps the shared 280ms repeat"
        );
    }

    #[test]
    fn rejected_grid_moves_do_not_cue() {
        use crate::app::App;
        use crate::domain::navigation::{MoveOutcome, NavCue};
        use crate::platform::ui_sound::UiSoundKind;
        assert_eq!(MoveOutcome::Rejected.cue(), None);
        assert_eq!(
            MoveOutcome::Moved { cue: NavCue::Nav }.cue(),
            Some(NavCue::Nav)
        );
        assert_eq!(App::nav_cue_kind(NavCue::Nav), UiSoundKind::Nav);
        assert_eq!(App::nav_cue_kind(NavCue::Action), UiSoundKind::Action);
    }

    #[test]
    fn trace_state_exposes_nav_entries() {
        let mut panel = crate::ui::browser::state::BrowserPanel::default();
        panel.session.open_surface();
        panel.session.begin_load("https://b.test/".to_string());
        panel.session.apply_engine_history(
            &[
                crate::browser::engine::EngineHistoryEntry {
                    url: "https://a.test/".to_string(),
                    display_url: "https://a.test/".to_string(),
                    original_url: "https://a.test/".to_string(),
                    title: Some("A".to_string()),
                    has_post_data: false,
                },
                crate::browser::engine::EngineHistoryEntry {
                    url: "https://b.test/".to_string(),
                    display_url: "https://b.test/".to_string(),
                    original_url: "https://b.test/".to_string(),
                    title: Some("B".to_string()),
                    has_post_data: false,
                },
            ],
            1,
        );
        let state = trace_browser_state(&panel);
        assert_eq!(state["ui"]["nav"]["current"], 1);
        assert_eq!(state["ui"]["nav"]["entries"][0]["url"], "https://a.test/");
        assert!(state["ui"].get("selector").is_none());
        assert_eq!(state["ui"]["url_editing"], false);
        assert_eq!(state["ui"]["url_draft_len"], 0);

        panel.start_url_edit();
        panel.url_edit_insert("https://c.test/", usize::MAX);
        let state = trace_browser_state(&panel);
        assert_eq!(state["ui"]["url_editing"], true);
        assert_eq!(state["ui"]["url_draft_len"], "https://c.test/".len());
    }

    #[test]
    fn browser_taps_map_to_generic_nav_actions() {
        for (button, expected) in [
            (PadButton::Cross, NavAction::Confirm),
            (PadButton::Circle, NavAction::Cancel),
            (PadButton::Triangle, NavAction::Triangle),
            (PadButton::L3, NavAction::ToggleMagnetism),
        ] {
            assert_eq!(
                browser_tap_action(&[tap(button)]).map(|(_, action)| action),
                Some(expected)
            );
        }
        // Semantic bindings (L1/R1/Options) are resolved by the OS action
        // table, not this generic map. Share/Create is deliberately unbound.
        for button in [
            PadButton::L1,
            PadButton::R1,
            PadButton::Options,
            PadButton::Create,
        ] {
            assert!(browser_tap_action(&[tap(button)]).is_none());
        }
        // Tap only: holds never invoke actions.
        assert!(browser_tap_action(&[hold(PadButton::L1)]).is_none());
        assert!(browser_tap_action(&[hold(PadButton::R1)]).is_none());
        assert!(browser_tap_action(&[tap(PadButton::R3)]).is_none());
        assert!(browser_tap_action(&[hold(PadButton::Cross)]).is_none());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn replay_input_helpers_parse_points_and_modifiers() {
        assert_eq!(
            replay_point(&serde_json::json!({"x": 12.5, "y": 40})),
            Some((12.5, 40.0))
        );
        assert_eq!(replay_point(&serde_json::json!({"x": 1})), None);
        let modifiers = replay_modifiers(Some(&serde_json::json!(["ctrl", "shift", "bogus"])));
        assert!(modifiers.control());
        assert!(modifiers.shift());
        assert!(!modifiers.alt());
    }

    #[test]
    fn click_chain_counts_double_triple_and_resets() {
        let now = Instant::now();
        let (first, stamp) = next_click_count(None, now, 10.0, 20.0);
        assert_eq!(first, 1);
        let (second, stamp) = next_click_count(
            stamp,
            now + std::time::Duration::from_millis(100),
            11.0,
            20.0,
        );
        assert_eq!(second, 2);
        let (third, stamp) = next_click_count(
            stamp,
            now + std::time::Duration::from_millis(200),
            10.0,
            20.0,
        );
        assert_eq!(third, 3);
        let (capped, _) = next_click_count(
            stamp,
            now + std::time::Duration::from_millis(300),
            10.0,
            20.0,
        );
        assert_eq!(capped, 3);
        let (moved, _) = next_click_count(
            Some((now, 10.0, 20.0, 1)),
            now + std::time::Duration::from_millis(100),
            20.0,
            20.0,
        );
        assert_eq!(moved, 1);
        let (late, _) = next_click_count(
            Some((now, 10.0, 20.0, 1)),
            now + std::time::Duration::from_millis(600),
            10.0,
            20.0,
        );
        assert_eq!(late, 1);
    }

    /// NAV-1 close matrix: every close path owns exactly one cue.
    #[test]
    fn tab_close_matrix_emits_exactly_one_cue() {
        use crate::app::App;
        use crate::browser::engine::TabId;

        fn cues(panel: &BrowserPanel, id: TabId) -> Vec<crate::domain::navigation::NavCue> {
            App::close_tab_cue(panel.tab_close_outcome(id))
                .into_iter()
                .collect()
        }

        // Final remaining tab: the reset navigation is silent, the close owns
        // the single Nav cue.
        let panel = BrowserPanel::default();
        assert_eq!(
            cues(&panel, TabId::BOOT),
            vec![crate::domain::navigation::NavCue::Nav]
        );

        // Active non-final and background closes: one Action each.
        let mut panel = BrowserPanel::default();
        let (active, _) = panel.create_tab("https://b.test/".to_string());
        assert_eq!(
            cues(&panel, active),
            vec![crate::domain::navigation::NavCue::Action],
            "closing the active non-final tab"
        );
        assert_eq!(
            cues(&panel, TabId::BOOT),
            vec![crate::domain::navigation::NavCue::Action],
            "closing a background tab"
        );

        // Unknown tab: rejected, silent.
        assert_eq!(
            cues(&panel, TabId(999)),
            Vec::<crate::domain::navigation::NavCue>::new()
        );
    }

    #[test]
    fn browser_hosted_bindings_resolve_through_generic_seam() {
        let handler = BrowserHostedActions;
        let resolve = |button| {
            crate::app::actions::resolve_tap(&handler, &[tap(button)]).map(|inv| inv.action)
        };
        assert_eq!(resolve(PadButton::L1), Some("back".to_string()));
        assert_eq!(resolve(PadButton::R1), Some("forward".to_string()));
        assert_eq!(resolve(PadButton::Options), Some("reload".to_string()));
        assert_eq!(resolve(PadButton::Cross), None);
        assert_eq!(resolve(PadButton::Square), None);
    }

    #[test]
    fn browser_hosted_spec_reports_enabled_state() {
        let mut panel = BrowserPanel::default();
        panel
            .session
            .begin_load("https://example.test/".to_string());
        let spec = BrowserHostedActions::spec_for_panel(&panel);
        assert_eq!(spec.manifest.id.as_str(), "browser");
        assert!(!spec.action_enabled("back"));
        assert!(!spec.action_enabled("forward"));
        assert!(spec.action_enabled("reload"));

        panel.text_session_active = true;
        panel.last_engine_can = Some((true, false));
        let spec = BrowserHostedActions::spec_for_panel(&panel);
        assert!(spec.action_enabled("back"));
        assert!(!spec.action_enabled("forward"));
        assert_eq!(spec.text_session, crate::hosted::TextSessionState::Active);
    }

    #[test]
    fn spoken_host_hotword_shapes_urls() {
        assert_eq!(
            spoken_host_hotword("https://www.google.com/search?q=x"),
            Some("GOOGLE DOT COM".to_string())
        );
        assert_eq!(
            spoken_host_hotword("http://maps.google.co.uk/dir"),
            Some("MAPS DOT GOOGLE DOT CO DOT UK".to_string())
        );
        // Ports, userinfo, and paths are stripped.
        assert_eq!(
            spoken_host_hotword("https://user@store.example.com:8443/a?b#c"),
            Some("STORE DOT EXAMPLE DOT COM".to_string())
        );
        // Non-web schemes, bare hosts, and IP literals get no hotword.
        assert_eq!(spoken_host_hotword("steam://rungameid/1"), None);
        assert_eq!(spoken_host_hotword("about:blank"), None);
        assert_eq!(spoken_host_hotword("https://localhost/"), None);
        assert_eq!(spoken_host_hotword("https://[::1]/"), None);
        assert_eq!(spoken_host_hotword("not a url"), None);
    }

    #[test]
    fn history_hotwords_dedupe_newest_first() {
        use crate::browser::HistoryEntry;
        let entries = vec![
            HistoryEntry {
                url: "https://a.example.com/1".to_string(),
                title: None,
            },
            HistoryEntry {
                url: "https://b.example.com/2".to_string(),
                title: None,
            },
            // Duplicate host keeps the newest position.
            HistoryEntry {
                url: "https://a.example.com/3".to_string(),
                title: None,
            },
            HistoryEntry {
                url: "steam://rungameid/1".to_string(),
                title: None,
            },
        ];
        assert_eq!(
            history_hotwords(&entries, 10),
            vec![
                "A DOT EXAMPLE DOT COM".to_string(),
                "B DOT EXAMPLE DOT COM".to_string()
            ]
        );
        assert_eq!(
            history_hotwords(&entries, 1),
            vec!["A DOT EXAMPLE DOT COM".to_string()]
        );
    }

    #[test]
    fn url_session_carries_history_context() {
        use crate::browser::HistoryEntry;
        let entries = vec![HistoryEntry {
            url: "https://a.example.com/".to_string(),
            title: None,
        }];
        // HistoryEntry round-trips through the session constructor path.
        let session = BrowserUrlDataInputSession {
            hotwords: history_hotwords(&entries, 20),
        };
        let context = crate::app::data_input::DataInputSession::context(&session);
        assert_eq!(context.kind, crate::app::data_input::DataInputKind::Url);
        assert_eq!(context.hotwords, vec!["A DOT EXAMPLE DOT COM".to_string()]);
    }
}
