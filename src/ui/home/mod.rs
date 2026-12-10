//! PS overlay Home: the topmost app switcher. Its window always covers the
//! monitor and dims the whole screen behind a centered card; the toast is
//! composited above that scrim.
//!
//! Home is the auto-open target; Launcher and Browser are normal-level apps
//! underneath and mutually exclusive. It is modal for pad input while open:
//! the underlying app keeps its last frame but receives no nav.
//!
//! Tiles are stable identities, never row indices. Icon-first tiles carry
//! a large glyph plus a title (no subtitles); the Browser tile stays visible
//! when its engine is missing and Triangle opens its actions/Info popup.

use crate::app::installs::{DOWNLOAD_LIMIT_OPTIONS_KBPS, download_limit_label};
use crate::controller::dualsense::lightbar;
use crate::controller::model::Serial;
use crate::domain::navigation::{
    ActionOutcome, MoveOutcome, NavAxis, NavDir, NavDispatcher, NavList, NavSurface,
};
use crate::domain::osk::{OSK_DELIVERY_MODES, OskDelivery};
use crate::persist::prefs::{AUTO_OPEN_MODES, HomeAutoOpen};
use crate::ui::face::{
    FaceButton, RingStyle, action_cluster_spaced, face_glyph, hint_text_capsule, hold_hint,
    plain_hint,
};
use crate::ui::popup::ControllerRow;
use crate::ui::svg_icon;
use crate::ui::text_fit;
use crate::ui::theme;
use iced::widget::text::Wrapping;
use iced::widget::{
    column, container, keyed_column, mouse_area, progress_bar, row, scrollable, space, stack, svg,
    text, toggler,
};
use iced::{
    Alignment, Background, Border, Color, Element, Fill, Length, Padding, Shadow, Theme, Vector,
};
use std::time::Instant;

/// Nominal Home card width/height. The card is centered in the full-monitor
/// window; `HOME_HEIGHT` is only the pre-open stage default.
pub const HOME_WIDTH: f32 = 500.0;
pub const HOME_HEIGHT: f32 = 280.0;

/// Main Home section inset (the card itself has no padding).
const SECTION_PAD_X: f32 = 12.0;
/// Vertical row inset, kept equal for header/apps/action hints so the
/// separators read as the same gap throughout the card.
const ROW_PAD_Y: f32 = 4.0;
const TILE_H: f32 = 88.0;
const TILE_GAP: f32 = 6.0;
const ICON: f32 = 42.0;
const TILE_TITLE: f32 = 14.0;

/// Restored Launcher-style controllers dock (top-right, vertical). Collapsed shows the
/// battery-ring column; Select/Share (Create) expands it in place.
const DOCK_RING_INSET: f32 = 6.0;
const DOCK_RING_MIN: f32 = 52.0;
const DOCK_RING_MAX: f32 = 68.0;
const DOCK_PEEK_W: f32 = DOCK_RING_MAX + DOCK_RING_INSET * 2.0;
const DOCK_MAX_W: f32 = 560.0;
const DOCK_ROW_H: f32 = 80.0;
const DOCK_ROW_GAP: f32 = 8.0;
const DOCK_HINT_COL_W: f32 = 210.0;
const DOCK_ANIM_MS: u64 = 220;
const DOCK_TOP: f32 = 10.0;
const DOCK_RIGHT: f32 = 16.0;
/// Home shell panel entrance/exit. Movement is gated by reduced motion;
/// opacity always animates.
pub const PANEL_MS: u64 = 280;
const PANEL_HIDDEN_SCALE: f32 = 0.96;
const PANEL_HIDDEN_Y: f32 = 28.0;

/// Resolved visual state for the centered Home card and top-right controllers
/// dock during the window shell's entrance/exit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelVisual {
    pub alpha: f32,
    pub scale: f32,
    pub offset_y: f32,
}

impl PanelVisual {
    pub const fn full() -> Self {
        Self {
            alpha: 1.0,
            scale: 1.0,
            offset_y: 0.0,
        }
    }

    pub const fn hidden() -> Self {
        Self {
            alpha: 0.0,
            scale: PANEL_HIDDEN_SCALE,
            offset_y: PANEL_HIDDEN_Y,
        }
    }
}

/// One sampled frame of Home shell: panel paint plus the full-screen scrim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShellFrame {
    pub panel: PanelVisual,
    pub backdrop_alpha: f32,
}

impl ShellFrame {
    pub const fn full() -> Self {
        Self {
            panel: PanelVisual::full(),
            backdrop_alpha: theme::BACKDROP_ALPHA,
        }
    }

    pub const fn hidden() -> Self {
        Self {
            panel: PanelVisual::hidden(),
            backdrop_alpha: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellDir {
    Enter,
    Exit,
}

/// Wall-clock driver for Home window's entrance/exit. Exit captures the
/// current frame so closing mid-entrance never pops to full first.
#[derive(Debug, Clone, Copy)]
pub struct ShellAnim {
    pub dir: ShellDir,
    started: Instant,
    from: ShellFrame,
}

impl ShellAnim {
    pub fn enter(now: Instant) -> Self {
        Self {
            dir: ShellDir::Enter,
            started: now,
            from: ShellFrame::hidden(),
        }
    }

    pub fn exit(now: Instant, from: ShellFrame) -> Self {
        Self {
            dir: ShellDir::Exit,
            started: now,
            from,
        }
    }

    pub fn started(&self) -> Instant {
        self.started
    }

    pub fn frame(&self, now: Instant, reduced: bool) -> ShellFrame {
        #[cfg(debug_assertions)]
        if let Some(frame) = forced_shell_frame(reduced) {
            return frame;
        }
        let elapsed = now.saturating_duration_since(self.started);
        match self.dir {
            ShellDir::Enter => {
                use crate::ui::motion::{ease_out_cubic, progress_linear};
                let t = progress_linear(elapsed.as_millis() as u64, PANEL_MS);
                let e = ease_out_cubic(t);
                let panel = lerp_panel(ShellFrame::hidden().panel, PanelVisual::full(), e);
                ShellFrame {
                    panel: gate_movement(panel, reduced),
                    backdrop_alpha: crate::ui::motion::shell_backdrop_alpha(
                        self.started,
                        now,
                        theme::BACKDROP_ALPHA,
                    ),
                }
            }
            ShellDir::Exit => {
                use crate::ui::motion::{ease_in_out_cubic, progress_linear};
                let t = progress_linear(elapsed.as_millis() as u64, PANEL_MS);
                let e = ease_in_out_cubic(t);
                ShellFrame {
                    panel: gate_movement(
                        lerp_panel(self.from.panel, PanelVisual::hidden(), e),
                        reduced,
                    ),
                    backdrop_alpha: self.from.backdrop_alpha * (1.0 - e),
                }
            }
        }
    }

    pub fn done(&self, now: Instant) -> bool {
        #[cfg(debug_assertions)]
        if forced_shell_progress().is_some() {
            return true;
        }
        let elapsed = now.saturating_duration_since(self.started);
        match self.dir {
            ShellDir::Enter => {
                elapsed
                    >= crate::ui::motion::SHELL_BACKDROP_DELAY
                        + crate::ui::motion::SHELL_BACKDROP_FADE
            }
            ShellDir::Exit => elapsed.as_millis() as u64 >= PANEL_MS,
        }
    }
}

/// Debug-only: `SDSC_DEBUG_SHELL_PROGRESS=0..1` freezes the shell screen at
/// that entrance pose for deterministic transition screenshots. `done` reports
/// true so the frame clock can settle; the frozen frame still resolves after
/// the anim clears (`resolve_shell_frame`).
#[cfg(debug_assertions)]
pub fn forced_shell_frame(reduced: bool) -> Option<ShellFrame> {
    forced_shell_progress().map(|t| ShellFrame {
        panel: gate_movement(
            lerp_panel(ShellFrame::hidden().panel, PanelVisual::full(), t),
            reduced,
        ),
        backdrop_alpha: theme::BACKDROP_ALPHA * t,
    })
}

#[cfg(debug_assertions)]
fn forced_shell_progress() -> Option<f32> {
    use std::sync::LazyLock;
    static FORCED: LazyLock<Option<f32>> = LazyLock::new(|| {
        std::env::var("SDSC_DEBUG_SHELL_PROGRESS")
            .ok()
            .and_then(|value| value.trim().parse::<f32>().ok())
            .map(|value| value.clamp(0.0, 1.0))
    });
    *FORCED
}

fn lerp_panel(from: PanelVisual, to: PanelVisual, t: f32) -> PanelVisual {
    PanelVisual {
        alpha: from.alpha + (to.alpha - from.alpha) * t,
        scale: from.scale + (to.scale - from.scale) * t,
        offset_y: from.offset_y + (to.offset_y - from.offset_y) * t,
    }
}

fn gate_movement(panel: PanelVisual, reduced: bool) -> PanelVisual {
    PanelVisual {
        alpha: panel.alpha,
        scale: crate::ui::motion::movement_scale(panel.scale, reduced),
        offset_y: crate::ui::motion::movement_offset(panel.offset_y, reduced),
    }
}

/// Stable tile identity. The order in [`TILES`] is the render/selection
/// order; message handlers match on identity, never on an index captured in
/// the UI (the catalog may grow/reorder later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeTile {
    Launcher,
    Browser,
    Keyboard,
    Dictation,
}

/// Visible tiles, left to right.
pub const TILES: [HomeTile; 4] = [
    HomeTile::Launcher,
    HomeTile::Browser,
    HomeTile::Keyboard,
    HomeTile::Dictation,
];

/// Which row owns the pad highlight on the main Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HomeFocus {
    #[default]
    Apps,
    Controllers,
}

/// What Home asks the shell to do. Pure data; the App owns windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeMessage {
    /// Move within the focused row.
    MoveX(i32),
    /// Switch focus between the apps and controllers rows.
    MoveY(i32),
    /// Toggle the top-right controllers dock (Select/Share).
    ToggleControllers,
    /// Toggle Connected / All in the controllers dock footer (Square).
    ToggleShowAll,
    /// Open/close Home shell settings screen (Options).
    SettingsToggle,
    /// Triangle hold completed on the focused Bluetooth pad.
    PowerOff,
    /// Open the per-app action menu (Triangle on a focused app tile).
    AppsMenuOpen(usize),
    AppsMenuMove(i32),
    AppsMenuConfirm,
    AppsMenuClose,
    Confirm,
    Close,
    /// Click outside the active card: same as PS (dismiss to desktop).
    Backdrop,
}

impl HomeMessage {
    /// Stable semantic action name for the trace timeline.
    pub fn trace_label(self) -> &'static str {
        match self {
            Self::MoveX(_) => "home.move_x",
            Self::MoveY(_) => "home.move_y",
            Self::ToggleControllers => "home.controllers.toggle",
            Self::ToggleShowAll => "home.controllers.show_all",
            Self::SettingsToggle => "home.settings.toggle",
            Self::PowerOff => "home.power_off",
            Self::AppsMenuOpen(_) => "home.menu.open",
            Self::AppsMenuMove(_) => "home.menu.move",
            Self::AppsMenuConfirm => "home.menu.confirm",
            Self::AppsMenuClose => "home.menu.close",
            Self::Confirm => "home.confirm",
            Self::Close => "home.close",
            Self::Backdrop => "home.backdrop",
        }
    }
}

/// One managed app entry. Launcher is built-in and has no install/update
/// state, so it deliberately does not appear here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedApp {
    Browser,
    Dictation,
}

pub const APPS: [ManagedApp; 2] = [ManagedApp::Browser, ManagedApp::Dictation];

impl ManagedApp {
    pub fn title(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Dictation => "Dictation",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Browser => svg_icon::GLOBE_SVG,
            Self::Dictation => svg_icon::MIC_SVG,
        }
    }
}

/// Which speech payload an in-flight install targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechInstallKind {
    Runtime,
    Model,
}

/// Install/uninstall phases shown by Home. Mirrors the installer's
/// progress events without coupling `ui` to the CEF-only module (UI-only
/// builds compile this).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnginePhase {
    #[default]
    Preparing,
    Downloading,
    Verifying,
    Installing,
    Finishing,
    Uninstalling,
    Cancelling,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EngineProgress {
    pub phase: EnginePhase,
    pub fraction: Option<f32>,
    /// Bytes completed / total for byte-moving phases.
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    /// Live throughput while a byte-moving phase is active.
    pub rate_bps: Option<f64>,
}

impl EngineProgress {
    pub fn label(&self) -> &'static str {
        match self.phase {
            EnginePhase::Preparing => "Preparing",
            EnginePhase::Downloading => "Downloading",
            EnginePhase::Verifying => "Verifying",
            EnginePhase::Installing => "Installing",
            EnginePhase::Finishing => "Finishing",
            EnginePhase::Uninstalling => "Uninstalling",
            EnginePhase::Cancelling => "Cancelling",
        }
    }

    pub fn bar_value(&self) -> f32 {
        if matches!(self.phase, EnginePhase::Finishing | EnginePhase::Cancelling) {
            1.0
        } else {
            self.fraction.unwrap_or(0.0).clamp(0.0, 1.0)
        }
    }

    /// `82 MB / 196 MB` for byte-moving phases, hidden when the feed did not
    /// advertise a total size.
    pub fn size_label(&self) -> Option<String> {
        let total = self.bytes_total.filter(|total| *total > 0)?;
        let done = self.bytes_done.min(total);
        Some(format!("{} / {}", format_size(done), format_size(total)))
    }

    /// Whole-number throughput label (`8 MB/s`). Hidden when no bytes have
    /// moved yet or the phase does not move bytes.
    pub fn rate_label(&self) -> Option<String> {
        const KB: f64 = 1024.0;
        const MB: f64 = 1024.0 * KB;
        let rate = self.rate_bps.filter(|rate| *rate >= KB)?;
        if rate >= MB {
            Some(format!("{:.0} MB/s", rate / MB))
        } else {
            Some(format!("{:.0} KB/s", rate / KB))
        }
    }
}

/// A row in the per-app action popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    Install,
    Update,
    Cancel,
    Uninstall,
    Info,
}

impl AppAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Cancel => "Cancel",
            Self::Uninstall => "Uninstall",
            Self::Info => "Info",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Install | Self::Update => svg_icon::DOWNLOAD_SVG,
            Self::Cancel => svg_icon::CLOSE_SVG,
            Self::Uninstall => svg_icon::TRASH_SVG,
            Self::Info => svg_icon::INFO_SVG,
        }
    }
}

/// Rows in Home shell settings screen. The download cap is Home policy for
/// every standalone install, not a Browser-specific option. Auto open is Home
/// policy too, so it lives here rather than in the Launcher drawer. Speech
/// dictation installs from the Dictation tile's app menu, not from settings.
/// Text input owns the universal OSK default; per-app R3 choices are managed
/// (cleared) here and shown as a count.
pub const SETTINGS_ROWS: [&str; 8] = [
    "Auto open",
    "UI sounds",
    "Volume",
    "Controller haptics",
    "Strength",
    "Download speed",
    "Text input",
    "Input overrides",
];

/// Settings row indices used by the view and the App's apply path.
pub const SETTINGS_AUTO_OPEN: usize = 0;
pub const SETTINGS_SOUNDS: usize = 1;
pub const SETTINGS_VOLUME: usize = 2;
pub const SETTINGS_HAPTICS: usize = 3;
pub const SETTINGS_STRENGTH: usize = 4;
pub const SETTINGS_DOWNLOAD: usize = 5;
pub const SETTINGS_TEXT_INPUT: usize = 6;
pub const SETTINGS_INPUT_OVERRIDES: usize = 7;

/// A committed dropdown choice. Kept pure so the App owns applying prefs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeSettingChoice {
    AutoOpen(HomeAutoOpen),
    DownloadLimit(u32),
    InputDelivery(OskDelivery),
}

/// Active Identify ring flash for one controller card.
#[derive(Debug, Clone)]
struct IdentifyFlash {
    serial: Serial,
    started: Instant,
}

/// Peek ↔ expanded controllers dock tween (old Launcher dock: 220ms ease-out).
#[derive(Debug, Clone, Copy)]
struct DockAnim {
    from: f32,
    to: f32,
    started: Instant,
}

/// Home render/input state. Selection is an index into [`TILES`]; activation
/// resolves it through [`State::selected_tile`].
#[derive(Debug)]
pub struct State {
    selected: usize,
    /// Which surface owns the pad input: the apps row, or the expanded
    /// top-right controllers dock.
    pub focus: HomeFocus,
    /// Whether the Launcher tile is enabled in prefs. Disabled tiles still show
    /// (stable layout) but Confirm is a no-op.
    pub launcher_enabled: bool,
    /// Engine worker live. Drives the Browser tile state.
    pub engine_ready: bool,
    /// D-pad/stick repeat for Home movement.
    nav: NavDispatcher,
    /// Current face holds for hint rings and the SELECT/START capsules.
    pub cross_held: bool,
    pub square_held: bool,
    pub triangle_held: bool,
    pub options_held: bool,
    pub create_held: bool,
    /// Triangle hold tracker (power off on the focused Bluetooth controller).
    triangle_hold: crate::domain::pad::HoldTracker,
    pub triangle_progress: f32,
    /// Armed-color chase for a completed hold hint (accent → ink over 100ms).
    pub triangle_armed_t: f32,
    hint_anim_at: Option<Instant>,
    /// Connected/remembered controller rows for the top-right dock.
    pub controllers: Vec<ControllerRow>,
    /// Controller row under the focus ring.
    pub controller_focus: usize,
    /// Per-row selection wash 0..=1 (animated, never a one-frame swap).
    controller_anim: Vec<f32>,
    controller_anim_at: Option<Instant>,
    /// Peek ↔ expanded dock width/row tween.
    dock_anim: Option<DockAnim>,
    /// Effective reduced-motion gate (prefs vs OS). Dock movement snaps;
    /// opacity (row wash, shell fade) keeps animating.
    pub reduced_motion: bool,
    /// Controller serial currently being powered off (feature report sent).
    pub powering_off: Option<Serial>,
    /// Ring flash started with the last successful Identify.
    identify_flash: Option<IdentifyFlash>,
    /// Per-app action popup: app index + focused action.
    pub apps_menu: Option<usize>,
    pub apps_menu_focus: usize,
    /// Info popup: app index.
    pub apps_info: Option<usize>,
    /// Pad-driven offset into the Info changelog, clamped to its end.
    info_scroll_y: f32,
    /// Engine install/download/update in flight.
    pub installing: bool,
    /// Cancellation requested; progress stays frozen until the worker exits.
    pub cancelling: bool,
    /// Engine uninstall in flight.
    pub uninstalling: bool,
    /// Live phase/fraction for the in-tile progress.
    pub progress: EngineProgress,
    /// Bouncing fraction for the indeterminate uninstall bar.
    pub progress_anim: f32,
    pub progress_anim_dir: f32,
    /// Last install/uninstall failure (user-facing).
    pub install_error: Option<String>,
    /// Info: installed engine version, latest feed version, changelog, size.
    pub engine_version: Option<String>,
    pub engine_latest_version: Option<String>,
    pub engine_changelog: Option<String>,
    pub engine_size: Option<u64>,
    pub engine_pending_size: u64,
    pub engine_update_ready: bool,
    pub engine_managed: bool,
    /// An update is on disk but the old CEF remains loaded until restart.
    pub engine_restart_required: bool,
    pub speech_runtime_ready: bool,
    pub speech_model_ready: bool,
    pub speech_installing: Option<SpeechInstallKind>,
    pub speech_install_progress: EngineProgress,
    pub speech_install_error: Option<String>,
    pub speech_model_consent_armed: bool,
    /// A two-step (runtime, then model) install is running as one action.
    pub speech_full_install: bool,
    /// The running two-step flow is an update (both steps reinstall even
    /// though the stack reads ready).
    pub speech_update_install: bool,
    /// A fetched manifest is newer than the installed stack: the Dictation
    /// tile offers Update. Per-step flags drive the Info step rows.
    pub speech_update_ready: bool,
    pub speech_runtime_stale: bool,
    pub speech_model_stale: bool,
    /// Display metadata for the Info popup (best-effort; empty when the
    /// manifests do not resolve).
    pub speech_runtime_version: Option<String>,
    pub speech_runtime_size: u64,
    pub speech_model_label: Option<String>,
    pub speech_model_size: u64,
    /// Home shell settings screen.
    pub settings_open: bool,
    pub settings_focus: usize,
    /// Expanded selector dropdown: (row, highlighted option index).
    /// `None` = closed; only Auto open / Download speed are selectors.
    pub settings_menu: Option<(usize, usize)>,
    pub home_auto_open: HomeAutoOpen,
    pub sound_enabled: bool,
    pub sound_volume: u8,
    pub haptics_enabled: bool,
    pub haptics_strength: u8,
    pub download_limit_kbps: u32,
    /// Universal OSK default delivery (Buffered type-then-commit, Immediate
    /// live keystrokes). Set from prefs; the in-card R3 toggle persists
    /// per-app overrides instead of touching this.
    pub osk_default: OskDelivery,
    /// Count of per-app OSK delivery overrides (R3 choices). The overrides
    /// row shows this and offers a clear-all confirm.
    pub osk_override_count: usize,
    /// Include remembered-disconnected controllers in the strip.
    pub show_all_controllers: bool,
    /// False in packaged builds: the Store owns engine downloads/updates, so
    /// the local download cap has no effect and its row is hidden.
    pub download_cap_available: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            selected: 0,
            focus: HomeFocus::Apps,
            launcher_enabled: true,
            engine_ready: false,
            nav: NavDispatcher::new(),
            cross_held: false,
            square_held: false,
            triangle_held: false,
            options_held: false,
            create_held: false,
            triangle_hold: crate::domain::pad::HoldTracker::default(),
            triangle_progress: 0.0,
            triangle_armed_t: 0.0,
            hint_anim_at: None,
            controllers: Vec::new(),
            controller_focus: 0,
            controller_anim: Vec::new(),
            controller_anim_at: None,
            dock_anim: None,
            reduced_motion: false,
            powering_off: None,
            identify_flash: None,
            apps_menu: None,
            apps_menu_focus: 0,
            apps_info: None,
            info_scroll_y: 0.0,
            installing: false,
            cancelling: false,
            uninstalling: false,
            progress: EngineProgress::default(),
            progress_anim: 0.0,
            progress_anim_dir: 1.0,
            install_error: None,
            engine_version: None,
            engine_latest_version: None,
            engine_changelog: None,
            engine_size: None,
            engine_pending_size: 0,
            engine_update_ready: false,
            engine_managed: false,
            engine_restart_required: false,
            speech_runtime_ready: false,
            speech_model_ready: false,
            speech_installing: None,
            speech_install_progress: EngineProgress::default(),
            speech_install_error: None,
            speech_model_consent_armed: false,
            speech_full_install: false,
            speech_update_install: false,
            speech_update_ready: false,
            speech_runtime_stale: false,
            speech_model_stale: false,
            speech_runtime_version: None,
            speech_runtime_size: 0,
            speech_model_label: None,
            speech_model_size: 0,
            settings_open: false,
            settings_focus: 0,
            settings_menu: None,
            home_auto_open: HomeAutoOpen::Any,
            sound_enabled: true,
            sound_volume: 60,
            haptics_enabled: true,
            haptics_strength: 60,
            download_limit_kbps: 0,
            osk_default: OskDelivery::Buffered,
            osk_override_count: 0,
            show_all_controllers: false,
            download_cap_available: true,
        }
    }
}

fn nav_dir(delta: i32, axis: NavAxis) -> NavDir {
    match (axis, delta.signum()) {
        (NavAxis::Horizontal, -1) => NavDir::Left,
        (NavAxis::Horizontal, _) => NavDir::Right,
        (NavAxis::Vertical, -1) => NavDir::Up,
        (NavAxis::Vertical, _) => NavDir::Down,
    }
}

/// Focus adapter for a Home list. The dispatcher calls `try_move`; the list
/// writes the clamped focus back to the owning field.
struct HomeListSurface<'a> {
    list: NavList,
    focus: &'a mut usize,
}

impl NavSurface for HomeListSurface<'_> {
    fn try_move(&mut self, dir: NavDir) -> MoveOutcome {
        let outcome = self.list.try_move(dir);
        *self.focus = self.list.focus;
        outcome
    }

    fn try_action(&mut self, _action: crate::domain::pad::NavAction) -> ActionOutcome {
        ActionOutcome::Rejected
    }
}

/// Shared clamp-only list step for Home. The dispatcher is the policy entry
/// point; `focus` is written back only through `NavList`, so the boundary
/// policy and the cue outcome cannot diverge.
fn dispatch_list(
    nav: &mut NavDispatcher,
    focus: &mut usize,
    len: usize,
    axis: NavAxis,
    delta: i32,
) -> MoveOutcome {
    if delta == 0 {
        return MoveOutcome::Rejected;
    }
    let mut surface = HomeListSurface {
        list: NavList::new(len, axis).with_focus(*focus),
        focus,
    };
    nav.dispatch_move(&mut surface, nav_dir(delta, axis).to_action())
}

impl State {
    pub fn selected(&self) -> usize {
        self.selected.min(TILES.len() - 1)
    }

    pub fn selected_tile(&self) -> HomeTile {
        TILES[self.selected()]
    }

    /// Move the app highlight. Clamps at the row edges; an edge rejection is
    /// silent and carries no cue.
    pub fn move_selection(&mut self, delta: i32) -> MoveOutcome {
        dispatch_list(
            &mut self.nav,
            &mut self.selected,
            TILES.len(),
            NavAxis::Horizontal,
            delta,
        )
    }

    /// Move within the focused row. The apps row is horizontal and the
    /// controllers dock is vertical; an axis only drives its own row.
    pub fn move_x(&mut self, delta: i32) -> MoveOutcome {
        match self.focus {
            HomeFocus::Apps => self.move_selection(delta),
            HomeFocus::Controllers => MoveOutcome::Rejected,
        }
    }

    pub fn move_y(&mut self, delta: i32) -> MoveOutcome {
        match self.focus {
            HomeFocus::Apps => MoveOutcome::Rejected,
            HomeFocus::Controllers => self.move_controller_selection(delta),
        }
    }

    fn move_controller_selection(&mut self, delta: i32) -> MoveOutcome {
        let outcome = dispatch_list(
            &mut self.nav,
            &mut self.controller_focus,
            self.controllers.len(),
            NavAxis::Vertical,
            delta,
        );
        if outcome.moved() {
            self.reset_triangle_hold();
        }
        outcome
    }

    /// True while the top-right controllers dock owns input.
    pub fn dock_expanded(&self) -> bool {
        self.focus == HomeFocus::Controllers
    }

    /// Dock visibility: stays on screen while Home Settings is open (it is
    /// display-only there), hidden only while an Info/action modal owns the
    /// screen.
    pub fn dock_visible(&self) -> bool {
        !self.controllers.is_empty() && self.apps_info.is_none() && self.apps_menu.is_none()
    }

    /// Select/Share toggles the dock: collapsed ring column ↔ expanded list.
    /// Returns true when the target changed.
    pub fn toggle_dock(&mut self, now: Instant) -> bool {
        if self.controllers.is_empty() {
            return false;
        }
        self.request_dock(!self.dock_expanded(), now)
    }

    /// Collapse the controllers dock without closing Home.
    pub fn collapse_dock(&mut self, now: Instant) -> bool {
        if !self.dock_expanded() {
            return false;
        }
        self.request_dock(false, now)
    }

    /// Request the controllers dock open/closed. Old Launcher behavior: 220ms
    /// ease-out travel; the selection wash keeps its own chase.
    pub fn request_dock(&mut self, expanded: bool, now: Instant) -> bool {
        let target = if expanded { 1.0 } else { 0.0 };
        if self
            .dock_anim
            .as_ref()
            .is_some_and(|anim| (anim.to - target).abs() < 0.01)
        {
            return false;
        }
        let already = self.dock_expanded() == expanded
            && self.dock_anim.is_none()
            && (self.dock_progress(now) - target).abs() < 0.01;
        if already {
            return false;
        }
        let from = self.dock_progress(now);
        self.focus = if expanded {
            HomeFocus::Controllers
        } else {
            HomeFocus::Apps
        };
        self.reset_triangle_hold();
        if self.reduced_motion || (from - target).abs() < 0.01 {
            self.dock_anim = None;
        } else {
            self.dock_anim = Some(DockAnim {
                from,
                to: target,
                started: now,
            });
        }
        true
    }

    /// 0 = peek ring column, 1 = expanded vertical list.
    pub fn dock_progress(&self, now: Instant) -> f32 {
        if let Some(anim) = self.dock_anim {
            let t = (now.saturating_duration_since(anim.started).as_secs_f32()
                / (DOCK_ANIM_MS.max(1) as f32 / 1000.0))
                .clamp(0.0, 1.0);
            let e = crate::ui::motion::ease_out_cubic(t);
            return anim.from + (anim.to - anim.from) * e;
        }
        if self.dock_expanded() { 1.0 } else { 0.0 }
    }

    pub fn select(&mut self, index: usize, now: Instant) {
        if index < TILES.len() {
            self.selected = index;
            self.request_dock(false, now);
        }
    }

    pub fn select_controller(&mut self, index: usize, now: Instant) {
        if index < self.controllers.len() {
            self.controller_focus = index;
            self.request_dock(true, now);
            self.focus = HomeFocus::Controllers;
            self.reset_triangle_hold();
        }
    }

    /// Focused controller card (clamped).
    pub fn controller_selected(&self) -> Option<&ControllerRow> {
        if self.controllers.is_empty() {
            return None;
        }
        self.controllers
            .get(self.controller_focus.min(self.controllers.len() - 1))
    }

    /// Selection wash amount for one controller row (0 = unselected, 1 = full).
    pub fn controller_focus_t(&self, index: usize) -> f32 {
        self.controller_anim
            .get(index)
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }

    /// Whether the dock travel or row selection chase needs UI ticks.
    pub fn controller_anim_needs_frames(&self) -> bool {
        if self.dock_anim.is_some() {
            return true;
        }
        let selected = self
            .controller_focus
            .min(self.controllers.len().saturating_sub(1));
        self.controller_anim.iter().enumerate().any(|(i, t)| {
            let target = if self.focus == HomeFocus::Controllers && i == selected {
                1.0
            } else {
                0.0
            };
            (t - target).abs() > 0.002
        })
    }

    /// Advance dock travel and the selected-row wash (~220/280ms).
    pub fn tick_controller_anim(&mut self, now: Instant) {
        if let Some(anim) = self.dock_anim
            && now.saturating_duration_since(anim.started).as_millis() as u64 >= DOCK_ANIM_MS
        {
            self.dock_anim = None;
        }
        let dt = self
            .controller_anim_at
            .map(|at| now.saturating_duration_since(at).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.05);
        self.controller_anim_at = Some(now);
        if dt <= 0.0 {
            return;
        }
        let selected = self
            .controller_focus
            .min(self.controllers.len().saturating_sub(1));
        let anim_secs = crate::ui::motion::BASE_MS as f32 / 1000.0;
        for (i, t) in self.controller_anim.iter_mut().enumerate() {
            let target = if self.focus == HomeFocus::Controllers && i == selected {
                1.0
            } else {
                0.0
            };
            approach_anim_to(t, target, dt, anim_secs);
        }
    }

    /// Install/refresh the controller strip rows. Keeps focus valid and clears
    /// a power-off marker once the pad has left the list.
    pub fn set_controllers(&mut self, controllers: Vec<ControllerRow>) {
        // Preserve the selected serial and in-flight wash across the per-tick
        // session resync (rows may connect/disconnect between frames).
        let selected = self
            .controllers
            .get(
                self.controller_focus
                    .min(self.controllers.len().saturating_sub(1)),
            )
            .map(|row| row.serial.clone());
        let old_rows = std::mem::take(&mut self.controllers);
        let old_anim = std::mem::take(&mut self.controller_anim);
        self.controller_anim = controllers
            .iter()
            .map(|row| {
                old_rows
                    .iter()
                    .position(|old| old.serial == row.serial)
                    .and_then(|i| old_anim.get(i).copied())
                    .unwrap_or(0.0)
            })
            .collect();
        self.controllers = controllers;
        if let Some(serial) = selected
            && let Some(index) = self.controllers.iter().position(|row| row.serial == serial)
        {
            self.controller_focus = index;
        }
        if self.controllers.is_empty() {
            self.controller_focus = 0;
            self.focus = HomeFocus::Apps;
            self.controller_anim_at = None;
            self.dock_anim = None;
        } else if self.controller_focus >= self.controllers.len() {
            self.controller_focus = self.controllers.len() - 1;
        }
        if self
            .powering_off
            .as_ref()
            .is_some_and(|s| !self.controllers.iter().any(|row| row.serial == *s))
        {
            self.powering_off = None;
        }
    }

    fn reset_triangle_hold(&mut self) {
        self.triangle_hold.reset();
        self.triangle_progress = 0.0;
        self.triangle_armed_t = 0.0;
        self.hint_anim_at = None;
    }

    /// Start the UI ring flash that mirrors the lightbar Identify pattern.
    pub fn begin_identify_flash(&mut self, serial: &Serial) {
        self.identify_flash = Some(IdentifyFlash {
            serial: serial.clone(),
            started: Instant::now(),
        });
    }

    /// True while a ring Identify flash still has frames to draw.
    pub fn identify_flash_active(&self) -> bool {
        self.identify_flash.as_ref().is_some_and(|flash| {
            lightbar::identify_flash_is_white(flash.started, Instant::now()).is_some()
        })
    }

    /// Drop finished flash state; call from the frame subscription.
    pub fn tick_identify_flash(&mut self) {
        let finished = self.identify_flash.as_ref().is_some_and(|flash| {
            lightbar::identify_flash_is_white(flash.started, Instant::now()).is_none()
        });
        if finished {
            self.identify_flash = None;
        }
    }

    fn ring_flash_white(&self, serial: &Serial) -> bool {
        self.identify_flash.as_ref().is_some_and(|flash| {
            flash.serial == *serial
                && lightbar::identify_flash_is_white(flash.started, Instant::now()) == Some(true)
        })
    }

    pub fn tile_enabled(&self, tile: HomeTile) -> bool {
        match tile {
            HomeTile::Launcher => self.launcher_enabled,
            HomeTile::Browser => true,
            HomeTile::Keyboard | HomeTile::Dictation => true,
        }
    }

    /// Reset edge latches and movement repeat when Home is opened, so a
    /// held button from the opening gesture cannot fire immediately.
    pub fn on_open(&mut self, launcher_enabled: bool, engine_ready: bool) {
        self.launcher_enabled = launcher_enabled;
        self.engine_ready = engine_ready;
        self.nav = NavDispatcher::new();
        self.nav.prepare_on_open(true);
        self.cross_held = false;
        self.square_held = false;
        self.triangle_held = false;
        self.options_held = false;
        self.create_held = false;
        self.focus = HomeFocus::Apps;
        self.controller_focus = 0;
        self.controller_anim.clear();
        self.controller_anim_at = None;
        self.dock_anim = None;
        self.powering_off = None;
        self.identify_flash = None;
        self.reset_triangle_hold();
        self.apps_menu = None;
        self.apps_info = None;
        self.info_scroll_y = 0.0;
        self.settings_open = false;
        self.settings_focus = 0;
        self.settings_menu = None;
        self.install_error = None;
    }

    /// Seed nav arming when the shell hands Home pad ownership. Rest is a
    /// snapshot state; a pad held at the swap stays unarmed until it rests.
    pub fn arm_nav_resting(&mut self, readings: &[crate::domain::pad::NavReading]) {
        self.nav.arm_resting(readings);
    }

    /// PS resume: keep selection, focus, and open settings, but re-arm input
    /// and refresh the installed/app state Home reads live.
    pub fn rearm_on_open(&mut self, launcher_enabled: bool, engine_ready: bool) {
        self.launcher_enabled = launcher_enabled;
        self.engine_ready = engine_ready;
        self.nav = NavDispatcher::new();
        self.nav.prepare_on_open(true);
        self.cross_held = false;
        self.square_held = false;
        self.triangle_held = false;
        self.options_held = false;
        self.create_held = false;
        self.powering_off = None;
        self.identify_flash = None;
        self.reset_triangle_hold();
        self.install_error = None;
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.settings_focus = 0;
        self.settings_menu = None;
        self.apps_menu = None;
        self.apps_info = None;
        self.info_scroll_y = 0.0;
        self.install_error = None;
        self.speech_model_consent_armed = false;
        // Settings owns the screen; a Triangle hold started on the dock must
        // not complete behind it.
        self.reset_triangle_hold();
    }

    pub fn close_settings(&mut self) {
        self.settings_open = false;
        self.settings_focus = 0;
        self.settings_menu = None;
        self.speech_model_consent_armed = false;
    }

    /// Dynamic visibility: sliders disappear with their master toggle; the
    /// download cap is absent in Store-managed builds.
    pub fn settings_visible(&self, row: usize) -> bool {
        match row {
            SETTINGS_VOLUME => self.sound_enabled,
            SETTINGS_STRENGTH => self.haptics_enabled,
            SETTINGS_DOWNLOAD => self.download_cap_available,
            SETTINGS_AUTO_OPEN
            | SETTINGS_SOUNDS
            | SETTINGS_HAPTICS
            | SETTINGS_TEXT_INPUT
            | SETTINGS_INPUT_OVERRIDES => true,
            _ => false,
        }
    }

    pub fn settings_is_selector(row: usize) -> bool {
        matches!(
            row,
            SETTINGS_AUTO_OPEN | SETTINGS_DOWNLOAD | SETTINGS_TEXT_INPUT
        )
    }

    pub fn clamp_settings_focus(&mut self) {
        if self
            .settings_menu
            .is_some_and(|(row, _)| !self.settings_visible(row) || !Self::settings_is_selector(row))
        {
            self.settings_menu = None;
        }
        if self.settings_focus >= SETTINGS_ROWS.len() || !self.settings_visible(self.settings_focus)
        {
            self.settings_focus = (0..SETTINGS_ROWS.len())
                .find(|row| self.settings_visible(*row))
                .unwrap_or(0);
        }
    }

    /// Move the settings focus over visible rows. Returns the move outcome;
    /// only a real move carries a cue.
    pub fn settings_move(&mut self, delta: i32) -> MoveOutcome {
        if delta == 0 {
            return MoveOutcome::Rejected;
        }
        let rows: Vec<usize> = (0..SETTINGS_ROWS.len())
            .filter(|row| self.settings_visible(*row))
            .collect();
        if rows.is_empty() {
            return MoveOutcome::Rejected;
        }
        let mut position = rows
            .iter()
            .position(|row| *row == self.settings_focus)
            .unwrap_or(0);
        let outcome = dispatch_list(
            &mut self.nav,
            &mut position,
            rows.len(),
            NavAxis::Vertical,
            delta,
        );
        if outcome.moved() {
            self.settings_focus = rows[position];
        }
        outcome
    }

    pub fn settings_value(&self, row: usize) -> String {
        match row {
            SETTINGS_AUTO_OPEN => self.home_auto_open.label().to_string(),
            SETTINGS_SOUNDS => (if self.sound_enabled { "On" } else { "Off" }).to_string(),
            SETTINGS_VOLUME => format!("{}%", self.sound_volume),
            SETTINGS_HAPTICS => (if self.haptics_enabled { "On" } else { "Off" }).to_string(),
            SETTINGS_STRENGTH => format!("{}%", self.haptics_strength),
            SETTINGS_DOWNLOAD => download_limit_label(self.download_limit_kbps),
            SETTINGS_TEXT_INPUT => self.osk_default.label().to_string(),
            SETTINGS_INPUT_OVERRIDES => {
                if self.osk_override_count == 0 {
                    "None".to_string()
                } else {
                    format!(
                        "{} app{}",
                        self.osk_override_count,
                        if self.osk_override_count == 1 {
                            ""
                        } else {
                            "s"
                        }
                    )
                }
            }
            _ => String::new(),
        }
    }

    /// Dictation readiness: both install steps (engine runtime + speech
    /// model) are on disk.
    pub fn speech_ready(&self) -> bool {
        self.speech_runtime_ready && self.speech_model_ready
    }

    pub fn sync_speech_status(&mut self) {
        let data = crate::persist::paths::data_dir();
        let runtimes = crate::speech::sherpa_paths::runtimes_dir(&data);
        let models = crate::speech::sherpa_paths::models_dir(&data);
        self.speech_runtime_ready = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_runtime_file(&data),
            &runtimes,
        )
        .is_some_and(|d| crate::speech::sherpa_paths::validate_runtime_dir(&d));
        self.speech_model_ready = crate::speech::sherpa_paths::read_pointer(
            &data,
            &crate::speech::sherpa_paths::current_model_file(&data),
            &models,
        )
        .and_then(|d| crate::speech::sherpa_paths::find_model_files(&d))
        .is_some();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_settings(
        &mut self,
        sounds: bool,
        sound_volume: u8,
        haptics: bool,
        haptics_strength: u8,
        download_limit_kbps: u32,
        home_auto_open: HomeAutoOpen,
        osk_default: OskDelivery,
        osk_override_count: usize,
    ) {
        self.sound_enabled = sounds;
        self.sound_volume = sound_volume;
        self.haptics_enabled = haptics;
        self.haptics_strength = haptics_strength;
        self.download_limit_kbps = crate::app::installs::clamp_download_limit(download_limit_kbps);
        self.home_auto_open = home_auto_open;
        self.osk_default = osk_default;
        self.osk_override_count = osk_override_count;
    }

    pub fn settings_menu_open(&self) -> bool {
        self.settings_menu.is_some()
    }

    pub fn settings_menu_highlight(&self) -> Option<usize> {
        self.settings_menu.map(|(_, highlight)| highlight)
    }

    pub fn open_settings_menu(&mut self, row: usize) -> bool {
        if !self.settings_visible(row) || !Self::settings_is_selector(row) {
            return false;
        }
        self.settings_menu = Some((row, self.settings_initial_highlight(row)));
        true
    }

    pub fn close_settings_menu(&mut self) {
        self.settings_menu = None;
    }

    /// Move the expanded dropdown highlight. Clamps at the ends; an edge
    /// rejection is silent.
    pub fn settings_menu_move(&mut self, delta: i32) -> MoveOutcome {
        if delta == 0 {
            return MoveOutcome::Rejected;
        }
        let Some((row, highlight)) = self.settings_menu else {
            return MoveOutcome::Rejected;
        };
        let count = Self::settings_option_count(row);
        let mut focus = highlight;
        let outcome = dispatch_list(&mut self.nav, &mut focus, count, NavAxis::Vertical, delta);
        if outcome.moved() {
            self.settings_menu = Some((row, focus));
        }
        outcome
    }

    pub fn settings_option_count(row: usize) -> usize {
        match row {
            SETTINGS_AUTO_OPEN => AUTO_OPEN_MODES.len(),
            SETTINGS_DOWNLOAD => DOWNLOAD_LIMIT_OPTIONS_KBPS.len(),
            SETTINGS_TEXT_INPUT => OSK_DELIVERY_MODES.len(),
            _ => 0,
        }
    }

    pub fn settings_option_label(&self, row: usize, index: usize) -> String {
        match row {
            SETTINGS_AUTO_OPEN => AUTO_OPEN_MODES
                .get(index)
                .map(|mode| mode.label().to_string())
                .unwrap_or_default(),
            SETTINGS_DOWNLOAD => DOWNLOAD_LIMIT_OPTIONS_KBPS
                .get(index)
                .map(|kbps| download_limit_label(*kbps))
                .unwrap_or_default(),
            SETTINGS_TEXT_INPUT => OSK_DELIVERY_MODES
                .get(index)
                .map(|mode| mode.label().to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    pub fn settings_option_selected(&self, row: usize, index: usize) -> bool {
        match row {
            SETTINGS_AUTO_OPEN => AUTO_OPEN_MODES
                .get(index)
                .is_some_and(|mode| *mode == self.home_auto_open),
            SETTINGS_DOWNLOAD => DOWNLOAD_LIMIT_OPTIONS_KBPS
                .get(index)
                .is_some_and(|kbps| *kbps == self.download_limit_kbps),
            SETTINGS_TEXT_INPUT => OSK_DELIVERY_MODES
                .get(index)
                .is_some_and(|mode| *mode == self.osk_default),
            _ => false,
        }
    }

    fn settings_initial_highlight(&self, row: usize) -> usize {
        match row {
            SETTINGS_AUTO_OPEN => AUTO_OPEN_MODES
                .iter()
                .position(|mode| *mode == self.home_auto_open)
                .unwrap_or(0),
            SETTINGS_DOWNLOAD => DOWNLOAD_LIMIT_OPTIONS_KBPS
                .iter()
                .position(|kbps| *kbps == self.download_limit_kbps)
                .unwrap_or(0),
            SETTINGS_TEXT_INPUT => OSK_DELIVERY_MODES
                .iter()
                .position(|mode| *mode == self.osk_default)
                .unwrap_or(0),
            _ => 0,
        }
    }

    pub fn settings_menu_choice(&self) -> Option<HomeSettingChoice> {
        let (row, highlight) = self.settings_menu?;
        match row {
            SETTINGS_AUTO_OPEN => AUTO_OPEN_MODES
                .get(highlight)
                .copied()
                .map(HomeSettingChoice::AutoOpen),
            SETTINGS_DOWNLOAD => DOWNLOAD_LIMIT_OPTIONS_KBPS
                .get(highlight)
                .copied()
                .map(HomeSettingChoice::DownloadLimit),
            SETTINGS_TEXT_INPUT => OSK_DELIVERY_MODES
                .get(highlight)
                .copied()
                .map(HomeSettingChoice::InputDelivery),
            _ => None,
        }
    }

    pub fn open_apps_menu(&mut self, index: usize) {
        if index >= APPS.len() {
            return;
        }
        self.apps_menu = Some(index);
        self.apps_menu_focus = 0;
        self.apps_info = None;
        self.info_scroll_y = 0.0;
    }

    pub fn close_apps_menu(&mut self) {
        self.apps_menu = None;
    }

    pub fn app_actions(&self, index: usize) -> Vec<AppAction> {
        match APPS.get(index).copied() {
            Some(ManagedApp::Browser) => {
                if self.installing {
                    if self.cancelling {
                        vec![AppAction::Info]
                    } else {
                        vec![AppAction::Cancel, AppAction::Info]
                    }
                } else if self.uninstalling || self.engine_managed {
                    vec![AppAction::Info]
                } else if self.engine_ready {
                    if self.engine_update_ready {
                        vec![AppAction::Update, AppAction::Uninstall, AppAction::Info]
                    } else {
                        vec![AppAction::Uninstall, AppAction::Info]
                    }
                } else {
                    vec![AppAction::Install, AppAction::Info]
                }
            }
            Some(ManagedApp::Dictation) => {
                // Two install steps (engine runtime, then speech model) run
                // as one Install action. A fetched manifest newer than the
                // installed stack offers Update, mirroring the engine feed.
                if self.speech_installing.is_some() {
                    if self.speech_install_progress.phase == EnginePhase::Cancelling {
                        vec![AppAction::Info]
                    } else {
                        vec![AppAction::Cancel, AppAction::Info]
                    }
                } else if self.speech_ready() {
                    if self.speech_update_ready {
                        vec![AppAction::Update, AppAction::Uninstall, AppAction::Info]
                    } else {
                        vec![AppAction::Uninstall, AppAction::Info]
                    }
                } else {
                    vec![AppAction::Install, AppAction::Info]
                }
            }
            None => Vec::new(),
        }
    }

    pub fn apps_menu_actions(&self) -> Vec<AppAction> {
        self.apps_menu
            .map(|i| self.app_actions(i))
            .unwrap_or_default()
    }

    pub fn apps_menu_action(&self) -> Option<AppAction> {
        self.apps_menu_actions().get(self.apps_menu_focus).copied()
    }

    /// Move the focused app action. Clamps at the ends; empty menus and edge
    /// rejection stay silent. Both axes drive this vertical menu (the app's
    /// MoveX/MoveY routes share it), so the caller supplies the axis.
    pub fn apps_menu_move(&mut self, delta: i32, axis: NavAxis) -> MoveOutcome {
        let len = self.apps_menu_actions().len();
        dispatch_list(&mut self.nav, &mut self.apps_menu_focus, len, axis, delta)
    }

    /// Estimated pixel height of the Info changelog wrapped into the fixed
    /// 170px scroll well at caption size. Close enough to the real line count
    /// that pad scrolling stops at the content end instead of cueing into a
    /// void.
    fn info_scroll_max(&self) -> f32 {
        const VIEW_HEIGHT: f32 = 170.0;
        const LINE_HEIGHT: f32 = 14.0;
        const LINE_CHARS: f32 = 66.0;
        let Some(text) = self.engine_changelog.as_deref() else {
            return 0.0;
        };
        let lines: usize = text
            .lines()
            .map(|line| {
                let chars = line.chars().count() as f32;
                (chars / LINE_CHARS).ceil().max(1.0) as usize
            })
            .sum();
        (lines as f32 * LINE_HEIGHT - VIEW_HEIGHT).max(0.0)
    }

    /// Step the Info changelog by `delta` pixels. Returns the new absolute
    /// offset only when it actually moved; a missing/empty changelog and both
    /// ends stay silent.
    pub fn scroll_info(&mut self, delta: f32) -> Option<f32> {
        if self.apps_info.is_none() || delta == 0.0 {
            return None;
        }
        let max = self.info_scroll_max();
        let next = (self.info_scroll_y + delta).clamp(0.0, max);
        if (next - self.info_scroll_y).abs() < 0.5 {
            self.info_scroll_y = next;
            return None;
        }
        self.info_scroll_y = next;
        Some(next)
    }

    pub fn show_app_info(&mut self, index: usize) {
        if index >= APPS.len() {
            return;
        }
        self.apps_info = Some(index);
        self.info_scroll_y = 0.0;
        self.apps_menu = None;
    }

    pub fn close_app_info(&mut self) {
        self.apps_info = None;
        self.info_scroll_y = 0.0;
    }

    /// Pop the info view one level back to its action menu (Circle/Esc),
    /// restoring focus to the Info action that opened it. Returns false
    /// when no info view owns the screen. `open_apps_menu` clears the info
    /// state and resets focus; the Info position varies per install state,
    /// so re-resolve it.
    pub fn back_from_info(&mut self) -> bool {
        let Some(index) = self.apps_info else {
            return false;
        };
        self.open_apps_menu(index);
        if let Some(info_at) = self
            .app_actions(index)
            .iter()
            .position(|action| matches!(action, AppAction::Info))
        {
            self.apps_menu_focus = info_at;
        }
        true
    }

    pub fn app_dimmed(&self, app: ManagedApp) -> bool {
        match app {
            ManagedApp::Browser => !self.engine_ready,
            ManagedApp::Dictation => !self.speech_ready(),
        }
    }

    pub fn app_status(&self, app: ManagedApp) -> String {
        match app {
            ManagedApp::Browser if self.installing || self.uninstalling => {
                self.progress.label().to_string()
            }
            ManagedApp::Browser if self.engine_managed => "Managed by Store".to_string(),
            ManagedApp::Browser if self.engine_restart_required => "Restart to finish".to_string(),
            ManagedApp::Browser if self.engine_update_ready => "Update ready".to_string(),
            ManagedApp::Browser if self.engine_ready => "Installed".to_string(),
            ManagedApp::Browser => "Not installed".to_string(),
            ManagedApp::Dictation if self.speech_installing.is_some() => {
                self.speech_install_progress.label().to_string()
            }
            ManagedApp::Dictation if self.speech_update_ready => "Update ready".to_string(),
            ManagedApp::Dictation if self.speech_ready() => "Installed".to_string(),
            ManagedApp::Dictation => "Not installed".to_string(),
        }
    }

    pub fn busy(&self) -> bool {
        self.installing || self.uninstalling
    }

    pub fn set_installing(&mut self, installing: bool) {
        self.installing = installing;
        if installing {
            self.cancelling = false;
            self.uninstalling = false;
            self.progress = EngineProgress::default();
            self.install_error = None;
        }
    }

    pub fn set_cancelling(&mut self) {
        if !self.installing {
            return;
        }
        self.cancelling = true;
        self.progress = EngineProgress {
            phase: EnginePhase::Cancelling,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        };
    }

    pub fn set_install_progress(&mut self, progress: EngineProgress) {
        if self.cancelling {
            return;
        }
        self.installing = true;
        self.uninstalling = false;
        self.progress = progress;
        self.install_error = None;
    }

    pub fn install_done(&mut self, ready: bool, error: Option<String>) {
        self.installing = false;
        self.cancelling = false;
        self.uninstalling = false;
        self.progress = EngineProgress::default();
        self.engine_ready = ready;
        self.install_error = error;
    }

    pub fn install_cancelled(&mut self, ready: bool) {
        self.installing = false;
        self.cancelling = false;
        self.uninstalling = false;
        self.progress = EngineProgress::default();
        self.engine_ready = ready;
        self.install_error = None;
    }

    pub fn set_uninstalling(&mut self) {
        self.installing = false;
        self.cancelling = false;
        self.uninstalling = true;
        self.progress = EngineProgress {
            phase: EnginePhase::Uninstalling,
            fraction: None,
            bytes_done: 0,
            bytes_total: None,
            rate_bps: None,
        };
        self.progress_anim = 0.0;
        self.progress_anim_dir = 1.0;
        self.install_error = None;
    }

    pub fn uninstall_done(&mut self, error: Option<String>) {
        self.installing = false;
        self.cancelling = false;
        self.uninstalling = false;
        self.progress = EngineProgress::default();
        self.engine_ready = false;
        self.install_error = error;
    }

    pub fn advance_progress_anim(&mut self) {
        self.progress_anim += 0.05 * self.progress_anim_dir;
        if self.progress_anim >= 1.0 {
            self.progress_anim = 1.0;
            self.progress_anim_dir = -1.0;
        } else if self.progress_anim <= 0.0 {
            self.progress_anim = 0.0;
            self.progress_anim_dir = 1.0;
        }
    }

    pub fn progress_bar_value(&self) -> f32 {
        if self.uninstalling {
            self.progress_anim
        } else {
            self.progress.bar_value()
        }
    }

    /// Dispatch one action through the same per-pad policy layer used by list
    /// moves. Surfaces decide acceptance; the app applies the returned cue.
    pub fn dispatch_action<S: NavSurface>(
        &mut self,
        surface: &mut S,
        action: crate::domain::pad::NavAction,
    ) -> ActionOutcome {
        self.nav.dispatch_action(surface, action)
    }

    /// Feed one pad frame. Taps arrive as source-side actions (`tap`); this
    /// only handles nav repeat, held visuals, and the Triangle power-off hold.
    pub fn pad_tick(
        &mut self,
        reading: &crate::domain::pad::NavReading,
        now: Instant,
        tap: Option<HomeMessage>,
    ) -> Option<HomeMessage> {
        use crate::domain::pad::NavAction;
        let sample = &reading.sample;
        let mut message = None;
        self.cross_held = sample.cross;
        self.square_held = sample.square;
        self.triangle_held = sample.triangle;
        self.options_held = sample.options;
        self.create_held = sample.create;
        let nav = self
            .nav
            .tick(std::slice::from_ref(reading), now, true, true)
            .action;
        if let Some(action) = nav {
            message = match action {
                NavAction::Left => Some(HomeMessage::MoveX(-1)),
                NavAction::Right => Some(HomeMessage::MoveX(1)),
                NavAction::Up => Some(HomeMessage::MoveY(-1)),
                NavAction::Down => Some(HomeMessage::MoveY(1)),
                _ => None,
            };
        }
        // Triangle hold powers off the focused Bluetooth pad; vertical
        // movement or a foreign press cancels it (same discipline as the
        // Launcher dock row). Horizontal input is inert in the vertical dock,
        // so it must not cancel the hold either.
        let can_power = !self.settings_open
            && self.apps_info.is_none()
            && self.apps_menu.is_none()
            && self.focus == HomeFocus::Controllers
            && self.controller_selected().is_some_and(|row| {
                row.bluetooth_action().is_some() && self.powering_off.as_ref() != Some(&row.serial)
            });
        let foreign =
            sample.cross || sample.circle || sample.square || sample.options || sample.create;
        let nav_cancels_hold = nav.is_some_and(|action| {
            !(matches!(action, NavAction::Left | NavAction::Right)
                && self.focus == HomeFocus::Controllers)
        });
        if self.triangle_hold.is_active() && (nav_cancels_hold || foreign) {
            self.reset_triangle_hold();
        }
        let (progress, completed) = self.triangle_hold.update(sample.triangle && can_power, now);
        self.triangle_progress = progress;
        let dt = self
            .hint_anim_at
            .map(|at| now.saturating_duration_since(at).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.05);
        self.hint_anim_at = Some(now);
        approach_hint_anim(&mut self.triangle_armed_t, progress >= 1.0, dt);
        if completed && can_power {
            message = Some(HomeMessage::PowerOff);
        }

        tap.or(message)
    }

    /// True while the Triangle power hold is charging or its release decay /
    /// armed chase still needs frames. Gates the Home hold clock.
    pub fn hold_animating(&self, now: Instant) -> bool {
        self.triangle_hold.is_animating(now) || self.triangle_armed_t > 0.001
    }

    /// Pull the hold pose from wall time. Called by the Home frame clock while
    /// no pad edges are arriving, so release decay no longer freezes at the
    /// end of the 140ms neutral tail.
    pub fn advance_hold(&mut self, now: Instant) {
        let progress = self.triangle_hold.progress_at(now);
        self.triangle_progress = progress;
        let dt = self
            .hint_anim_at
            .map(|at| now.saturating_duration_since(at).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.05);
        self.hint_anim_at = Some(now);
        approach_hint_anim(&mut self.triangle_armed_t, progress >= 1.0, dt);
    }
}

/// Render Home shell. The window root is transparent; the centered card
/// and top-right controllers dock are the only painted surfaces above the
/// full-screen scrim. `spectrum` colors the controller battery rings.
pub fn view<'a>(
    state: &'a State,
    spectrum: &'a crate::domain::color::BatterySpectrum,
    stage_w: f32,
    stage_h: f32,
    backdrop_alpha: f32,
    panel: PanelVisual,
    now: Instant,
) -> Element<'a, HomeMessage> {
    let fade = panel.alpha.clamp(0.0, 1.0);
    // Controller-first: the only mouse binding is a backdrop click, which
    // mirrors PS (dismiss the shell). Card layers are shielded so only clicks
    // outside the active panel reach this backdrop.
    let mut layers: Vec<Element<'a, HomeMessage>> = vec![
        mouse_area(
            container(space())
                .width(Fill)
                .height(Fill)
                .style(theme::scrim(backdrop_alpha)),
        )
        .on_press(HomeMessage::Backdrop)
        .interaction(iced::mouse::Interaction::Pointer)
        .into(),
    ];

    let card: Element<'a, HomeMessage> = if state.settings_open {
        settings_view(state, stage_w, fade)
    } else {
        let card_w = home_card_width(stage_w);
        let inner_w = (card_w - 2.0 * SECTION_PAD_X).max(1.0);
        let mut content = column![
            container(home_header(inner_w, fade))
                .padding([ROW_PAD_Y, SECTION_PAD_X])
                .width(Length::Fixed(card_w)),
            section_separator(card_w, fade),
            container(apps_row(state, inner_w, fade))
                .padding([ROW_PAD_Y, SECTION_PAD_X])
                .width(Length::Fixed(card_w)),
        ]
        .spacing(0);
        if let Some(error) = &state.install_error {
            content = content.push(
                container(
                    text(error.as_str())
                        .size(theme::type_scale::CAPTION)
                        .color(theme::scale_alpha(theme::WARNING, fade))
                        .width(Fill)
                        .wrapping(Wrapping::Word),
                )
                .padding([4.0, SECTION_PAD_X + 4.0])
                .width(Length::Fixed(card_w)),
            );
        }
        content = content.push(section_separator(card_w, fade)).push(
            container(action_hints_row(state, inner_w, fade))
                .padding([ROW_PAD_Y, SECTION_PAD_X])
                .width(Length::Fixed(card_w)),
        );
        container(content)
            .padding(0)
            .width(Length::Fixed(card_w))
            .style(move |theme| card_style(fade, theme))
            .into()
    };

    let modal_open = state.apps_info.is_some() || state.apps_menu.is_some();
    // While a modal card owns the screen, leave Home card unshielded so a
    // click anywhere outside the modal falls through to the backdrop (same
    // as PS).
    let card: Element<'a, HomeMessage> = if modal_open {
        card
    } else {
        crate::ui::mouse_shield::mouse_shield(card)
    };
    let card =
        crate::ui::scale::Scale::new(card, panel.scale).offset(Vector::new(0.0, panel.offset_y));
    layers.push(
        container(card)
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill)
            .into(),
    );

    if state.dock_visible() {
        layers.push(controllers_dock_layer(
            state, spectrum, stage_w, stage_h, now, fade,
        ));
    }
    if let Some(index) = state.apps_info {
        layers.push(app_info(state, index, fade));
    }
    if let Some(index) = state.apps_menu {
        layers.push(apps_menu(state, index, fade));
    }

    stack(layers).width(Fill).height(Fill).into()
}

/// Home card width for a monitor stage. The card itself is the outer surface;
/// only very narrow stages inset it.
pub fn home_card_width(stage_w: f32) -> f32 {
    (stage_w - 32.0).clamp(340.0, HOME_WIDTH)
}

fn section_separator<'a>(width: f32, fade: f32) -> Element<'a, HomeMessage> {
    container(space())
        .width(Length::Fixed(width))
        .height(Length::Fixed(1.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(theme::scale_alpha(
                theme::alpha(theme::INK, 0.06),
                fade,
            ))),
            ..container::Style::default()
        })
        .into()
}

/// Branding-only header row (Options moved to the action-hint row).
fn home_header<'a>(width: f32, fade: f32) -> Element<'a, HomeMessage> {
    let brand = row![
        faded_svg(svg_icon::DUALSENSE_SVG, 24.0, theme::ACCENT, fade),
        text("SDSC Utils")
            .size(15.0)
            .font(iced::Font {
                weight: iced::font::Weight::Semibold,
                ..iced::Font::default()
            })
            .color(theme::scale_alpha(theme::INK, fade)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    container(brand)
        .width(Length::Fixed(width))
        .align_x(Alignment::Start)
        .into()
}

/// Launcher / Browser tiles.
fn apps_row<'a>(state: &State, inner_w: f32, fade: f32) -> Element<'a, HomeMessage> {
    let gaps = (TILES.len().saturating_sub(1)) as f32 * TILE_GAP;
    let tile_w = ((inner_w - gaps) / TILES.len() as f32).max(80.0);
    let mut tiles = row![].spacing(TILE_GAP).align_y(Alignment::Center);
    for (index, tile) in TILES.into_iter().enumerate() {
        tiles = tiles.push(tile_button(state, tile, index, tile_w, fade));
    }
    tiles.width(Length::Fixed(inner_w)).into()
}

/// Third row: Select/Share controllers + Options settings. Display-only hints;
/// the pad owns the actions.
fn action_hints_row<'a>(state: &State, inner_w: f32, fade: f32) -> Element<'a, HomeMessage> {
    let controllers = container(capsule_hint(
        "SELECT",
        "Controllers",
        state.create_held,
        fade,
    ))
    .padding([2, 4]);
    let settings =
        container(capsule_hint("START", "Settings", state.options_held, fade)).padding([2, 4]);
    row![controllers, space().width(Fill), settings]
        .width(Length::Fixed(inner_w))
        .align_y(Alignment::Center)
        .into()
}

fn faded_svg<'a>(
    icon: &'static str,
    size: f32,
    color: Color,
    fade: f32,
) -> Element<'a, HomeMessage> {
    // iced's SVG colour filter rewrites RGB only; alpha must be applied as
    // draw opacity so icons fade with the rest of Home shell.
    svg(svg::Handle::from_memory(icon.as_bytes()))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .opacity(fade.clamp(0.0, 1.0))
        .style(move |_theme, _status| svg::Style { color: Some(color) })
        .into()
}

fn capsule_hint(
    capsule: &'static str,
    label: &'static str,
    pressed: bool,
    fade: f32,
) -> Element<'static, HomeMessage> {
    let capsule = text(capsule)
        .size(12.0)
        .font(iced::Font::MONOSPACE)
        .color(theme::scale_alpha(theme::ACCENT, fade));
    let glyph = hint_text_capsule(capsule, 10.0, 1.0, pressed, 0.0, true, fade);
    row![
        glyph,
        text(label)
            .size(14.0)
            .color(theme::scale_alpha(theme::MUTED, fade))
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// Top-right dock layer: anchored at the monitor's top-right, above the scrim.
fn controllers_dock_layer<'a>(
    state: &'a State,
    spectrum: &'a crate::domain::color::BatterySpectrum,
    _stage_w: f32,
    stage_h: f32,
    now: Instant,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let dock = crate::ui::mouse_shield::mouse_shield(controllers_dock(
        state, spectrum, stage_h, now, fade,
    ));
    row![
        space().width(Fill),
        column![dock, space().height(Fill)]
            .height(Fill)
            .padding(Padding {
                top: DOCK_TOP,
                right: DOCK_RIGHT,
                bottom: 0.0,
                left: 0.0,
            }),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

/// Restored Launcher dock: collapsed peek ring column → expanded vertical rows.
fn controllers_dock<'a>(
    state: &'a State,
    spectrum: &'a crate::domain::color::BatterySpectrum,
    _stage_h: f32,
    now: Instant,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let t = state.dock_progress(now).clamp(0.0, 1.0);
    let ring = DOCK_RING_MIN + (DOCK_RING_MAX - DOCK_RING_MIN) * t;
    let row_h = ring + (DOCK_ROW_H - ring) * t;
    let visible_w = DOCK_PEEK_W + (DOCK_MAX_W - DOCK_PEEK_W) * t;
    let pad = (DOCK_PEEK_W - DOCK_RING_MIN) * 0.5;
    let pad_x = pad * t;
    let row_gap = pad + (DOCK_ROW_GAP - pad) * t;
    let peek_radius = DOCK_PEEK_W * 0.5;
    let expanded_island = pad + theme::radius::MD;
    let island_radius = peek_radius + (expanded_island - peek_radius) * t;
    let row_radius = (island_radius - pad).max(0.0);

    let list: Element<'a, HomeMessage> =
        keyed_column(state.controllers.iter().enumerate().map(|(i, row)| {
            (
                dock_row_key(row.serial.as_ref()),
                dock_controller_row(state, spectrum, row, i, ring, row_h, row_radius, fade, t),
            )
        }))
        .spacing(row_gap)
        .width(Length::Fixed(DOCK_MAX_W))
        .into();

    // Old Launcher footer: Square cycles Connected / All.
    let reveal_t = ((t - 0.2) / 0.8).clamp(0.0, 1.0);
    let footer: Element<'a, HomeMessage> = if reveal_t > 0.001 {
        let bar = container(dock_filter(state, fade))
            .height(Length::Fixed(32.0))
            .align_y(Alignment::Center);
        crate::ui::reveal::height_reveal(bar, 32.0, 32.0 * reveal_t)
            .width(Fill)
            .into()
    } else {
        space()
            .width(Length::Fixed(0.0))
            .height(Length::Fixed(0.0))
            .into()
    };

    let full = container(
        column![list, footer]
            .spacing(if reveal_t > 0.001 { 8.0 } else { 0.0 })
            .width(Length::Fixed(DOCK_MAX_W)),
    )
    .padding(Padding {
        top: pad,
        right: 0.0,
        bottom: pad,
        left: 0.0,
    })
    .width(Length::Fixed(DOCK_MAX_W));

    let revealed =
        crate::ui::reveal::width_reveal(full, DOCK_MAX_W, visible_w).height(Length::Shrink);
    container(revealed)
        .padding(Padding {
            top: 0.0,
            right: pad_x,
            bottom: 0.0,
            left: pad_x,
        })
        .style(move |_theme| container::Style {
            background: Some(Background::Color(theme::scale_alpha(
                theme::GLASS_FILL,
                fade,
            ))),
            text_color: Some(theme::scale_alpha(theme::INK, fade)),
            border: Border {
                color: theme::scale_alpha(theme::GLASS_HAIRLINE, fade),
                width: 1.0,
                radius: island_radius.into(),
            },
            ..container::Style::default()
        })
        .clip(true)
        .into()
}

/// Old Launcher dock footer: Square cycles Connected / All with the active value
/// in ink and the inactive value dimmed.
fn dock_filter<'a>(state: &State, fade: f32) -> Element<'a, HomeMessage> {
    let glyph = face_glyph(
        FaceButton::Square,
        if state.square_held {
            RingStyle::Pressed
        } else {
            RingStyle::Idle
        },
        0.0,
        true,
        fade,
    );
    let label = |value: &'static str, active: bool| {
        text(value).size(14.0).color(theme::scale_alpha(
            if active {
                theme::INK
            } else {
                theme::alpha(theme::MUTED, 0.55)
            },
            fade,
        ))
    };
    row![
        glyph,
        label("Connected", !state.show_all_controllers),
        text("·")
            .size(14.0)
            .color(theme::scale_alpha(theme::alpha(theme::MUTED, 0.45), fade)),
        label("All", state.show_all_controllers),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn dock_row_key(serial: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    serial.hash(&mut hasher);
    hasher.finish()
}

#[allow(clippy::too_many_arguments)]
fn dock_controller_row<'a>(
    state: &'a State,
    spectrum: &'a crate::domain::color::BatterySpectrum,
    row: &'a ControllerRow,
    index: usize,
    ring_size: f32,
    row_h: f32,
    row_radius: f32,
    fade: f32,
    dock_t: f32,
) -> Element<'a, HomeMessage> {
    let powering_off = row.connected && state.powering_off.as_ref() == Some(&row.serial);
    let live = row.connected && !powering_off;
    let ring_color = if state.ring_flash_white(&row.serial) {
        theme::from_rgb(lightbar::IDENTIFY_FLASH)
    } else if live {
        theme::from_rgb(spectrum.color_at_percent(row.percent))
    } else {
        theme::DIM
    };
    let eta_t = ((dock_t - 0.2) / 0.8).clamp(0.0, 1.0);
    let ring = crate::ui::percent_ring::percent_ring(
        row.percent,
        ring_color,
        ring_size,
        row.eta.clone(),
        eta_t,
        if live { fade } else { 0.6 * fade },
    );
    let ring_cell = container(ring)
        .width(Length::Fixed(DOCK_PEEK_W))
        .height(Length::Fixed(row_h))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    let title_color = if live { theme::INK } else { theme::MUTED };
    let meta_color = if powering_off {
        theme::MUTED
    } else if row.low {
        theme::WARNING
    } else {
        theme::MUTED
    };
    let meta: Option<&str> = if powering_off {
        Some("Powering off")
    } else if !row.connected || row.state == "discharging" {
        // The dimmed row/battery ring already says this; link icons are enough.
        None
    } else {
        Some(row.state.as_str())
    };
    let selected = index
        == state
            .controller_focus
            .min(state.controllers.len().saturating_sub(1))
        && state.dock_expanded();

    let hints: Element<'a, HomeMessage> = if selected && !powering_off {
        let mut actions = Vec::new();
        if row.show_identify() {
            let mut hint = plain_hint(FaceButton::Cross, "Identify", state.cross_held);
            hint.alpha = fade;
            actions.push(hint);
        }
        if let Some(action) = row.bluetooth_action() {
            let mut hint = hold_hint(
                FaceButton::Triangle,
                action.label(),
                state.triangle_progress,
                state.triangle_armed_t,
                state.triangle_held,
            );
            hint.alpha = fade;
            actions.push(hint);
        }
        container(action_cluster_spaced::<HomeMessage>(&actions, 10.0, true))
            .width(Length::Fixed(DOCK_HINT_COL_W))
            .height(Length::Fixed(row_h))
            .center_y(Fill)
            .align_x(Alignment::End)
            .clip(true)
            .into()
    } else {
        space()
            .width(Length::Fixed(DOCK_HINT_COL_W))
            .height(Length::Fixed(row_h))
            .into()
    };

    let titles_w = (DOCK_MAX_W - DOCK_PEEK_W - DOCK_HINT_COL_W - 8.0).max(80.0);
    let meta_active = theme::scale_alpha(if live { theme::INK } else { theme::MUTED }, fade);
    let icon_count = if row.connected {
        usize::from(row.links.has_usb()) + usize::from(row.links.has_bluetooth())
    } else {
        0
    };
    let icon_w = if icon_count == 0 {
        0.0
    } else {
        icon_count as f32 * 12.0 + (icon_count as f32 - 1.0) * 4.0 + 5.0
    };
    let state_w = (titles_w - icon_w).max(40.0);
    let has_icons = row.connected && icon_count > 0;
    let mut meta_row = row![].spacing(5).align_y(Alignment::Center);
    if has_icons {
        meta_row = meta_row.push(crate::ui::link_icons::link_icons(
            row.links,
            12.0,
            meta_active,
        ));
    }
    if let Some(label) = meta {
        meta_row = meta_row.push(
            text(text_fit::ellipsize_to_width(label, 13.0, state_w))
                .size(13.0)
                .color(theme::scale_alpha(meta_color, fade)),
        );
    }
    let name = text(text_fit::ellipsize_to_width(
        row.display_name(),
        18.0,
        titles_w,
    ))
    .size(18.0)
    .color(theme::scale_alpha(title_color, fade))
    .font(iced::Font {
        weight: if selected {
            iced::font::Weight::Bold
        } else {
            iced::font::Weight::Normal
        },
        ..iced::Font::default()
    });
    let mut titles_col = column![name].spacing(3).width(Fill);
    if has_icons || meta.is_some() {
        titles_col = titles_col.push(meta_row);
    }
    let titles = container(titles_col)
        .width(Fill)
        .height(Length::Fixed(row_h))
        .center_y(Fill);

    let details = container(
        row![titles, hints]
            .spacing(8)
            .width(Fill)
            .height(Length::Fixed(row_h))
            .align_y(Alignment::Center),
    )
    .width(Fill)
    .height(Length::Fixed(row_h))
    .padding(Padding {
        top: 0.0,
        right: 16.0,
        bottom: 0.0,
        left: 4.0,
    })
    .clip(true);

    let body = row![ring_cell, details]
        .width(Length::Fixed(DOCK_MAX_W))
        .height(Length::Fixed(row_h))
        .align_y(Alignment::Center);

    let selection_t = state.controller_focus_t(index);
    container(body)
        .width(Length::Fixed(DOCK_MAX_W))
        .height(Length::Fixed(row_h))
        .clip(true)
        .style(move |theme| dock_row_style(selected, selection_t, row_radius, fade, theme))
        .into()
}

/// Move a 0..=1 animation value toward its target at a fixed duration.
fn approach_anim_to(current: &mut f32, target: f32, dt: f32, duration_secs: f32) {
    let target = target.clamp(0.0, 1.0);
    let step = dt / duration_secs.max(f32::EPSILON);
    if *current < target {
        *current = (*current + step).min(target);
    } else if *current > target {
        *current = (*current - step).max(target);
    }
}

/// ~100ms accent → ink chase mirroring the Launcher's armed hold-hint animation.
fn approach_hint_anim(current: &mut f32, target: bool, dt: f32) {
    const HINT_ANIM_SECS: f32 = crate::ui::motion::FAST_MS as f32 / 1000.0;
    approach_anim_to(current, if target { 1.0 } else { 0.0 }, dt, HINT_ANIM_SECS);
}

/// Controller dock row: transparent at rest, selection wash crossfades with
/// `selection_t`; there is no hover state (mouse is ignored).
fn dock_row_style(
    selected: bool,
    selection_t: f32,
    radius: f32,
    fade: f32,
    _theme: &Theme,
) -> container::Style {
    let wash = selected.then(|| {
        theme::scale_alpha(
            theme::alpha(theme::INK, 0.05 * selection_t.clamp(0.0, 1.0)),
            fade,
        )
    });
    container::Style {
        background: wash.map(Background::Color),
        text_color: Some(theme::scale_alpha(theme::INK, fade)),
        border: Border {
            radius: radius.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Stable id for the pad-scrollable changelog in Info.
pub fn info_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("home-info-changelog")
}

const SETTINGS_CARD_PAD: f32 = 16.0;
const SETTINGS_ITEM_GAP: f32 = 6.0;

/// One stacked settings entry. Dropdown panels are NOT layout items: they
/// float over the card so opening one never moves a row or grows the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsLayoutItem {
    Section(&'static str),
    Gap,
    Row(usize),
}

fn settings_layout(state: &State) -> Vec<SettingsLayoutItem> {
    let mut items = Vec::new();
    for i in 0..SETTINGS_ROWS.len() {
        if !state.settings_visible(i) {
            continue;
        }
        match i {
            SETTINGS_AUTO_OPEN => items.push(SettingsLayoutItem::Section("Home")),
            SETTINGS_SOUNDS => items.push(SettingsLayoutItem::Section("Feedback")),
            SETTINGS_TEXT_INPUT => items.push(SettingsLayoutItem::Section("Text input")),
            SETTINGS_DOWNLOAD => {
                items.push(SettingsLayoutItem::Gap);
                items.push(SettingsLayoutItem::Section("App installs"));
            }
            _ => {}
        }
        items.push(SettingsLayoutItem::Row(i));
    }
    items
}

/// Estimated heights for overlay geometry (iced text uses a 1.25 line box).
fn settings_item_h(item: SettingsLayoutItem) -> f32 {
    match item {
        SettingsLayoutItem::Section(_) => 15.0 * 1.25 + 6.0 + 1.0,
        SettingsLayoutItem::Gap => 16.0,
        SettingsLayoutItem::Row(row) => settings_row_h(row),
    }
}

fn settings_row_h(row: usize) -> f32 {
    match row {
        SETTINGS_AUTO_OPEN => 40.0,
        SETTINGS_SOUNDS | SETTINGS_HAPTICS => 42.0,
        SETTINGS_VOLUME | SETTINGS_STRENGTH => 57.5,
        SETTINGS_DOWNLOAD | SETTINGS_TEXT_INPUT => 59.5,
        _ => 42.0,
    }
}

fn settings_menu_option_h() -> f32 {
    16.0 + 14.0 * 1.25
}

fn settings_menu_panel_h(options: usize) -> f32 {
    if options == 0 {
        return 0.0;
    }
    let count = options as f32;
    12.0 + count * settings_menu_option_h() + (count - 1.0) * 4.0
}

/// Outer-card rects `(top, height)` for every row, plus the card height.
fn settings_row_geometry(state: &State) -> ([Option<(f32, f32)>; SETTINGS_ROWS.len()], f32) {
    let mut tops = [None; SETTINGS_ROWS.len()];
    let mut y = SETTINGS_CARD_PAD;
    for (index, item) in settings_layout(state).iter().enumerate() {
        if index > 0 {
            y += SETTINGS_ITEM_GAP;
        }
        let height = settings_item_h(*item);
        if let SettingsLayoutItem::Row(row) = item {
            tops[*row] = Some((y, height));
        }
        y += height;
    }
    (tops, y + SETTINGS_CARD_PAD)
}

/// Float the dropdown below its row, flipping above near the card bottom.
fn settings_menu_overlay_y(state: &State, row: usize, card_h: f32) -> f32 {
    let (tops, _) = settings_row_geometry(state);
    let Some((top, height)) = tops.get(row).copied().flatten() else {
        return SETTINGS_CARD_PAD;
    };
    let panel_h = settings_menu_panel_h(State::settings_option_count(row));
    let max_bottom = (card_h - SETTINGS_CARD_PAD).max(SETTINGS_CARD_PAD + panel_h);
    let below = top + height;
    let fits_below = below + panel_h <= max_bottom;
    let fits_above = top - panel_h >= SETTINGS_CARD_PAD;
    let y = if fits_below || !fits_above {
        below
    } else {
        top - panel_h
    };
    y.clamp(
        SETTINGS_CARD_PAD,
        (max_bottom - panel_h).max(SETTINGS_CARD_PAD),
    )
}

fn settings_view<'a>(state: &'a State, stage_w: f32, fade: f32) -> Element<'a, HomeMessage> {
    let card_w = (stage_w - 32.0).clamp(340.0, HOME_WIDTH);
    let mut rows = column![].spacing(SETTINGS_ITEM_GAP).width(Fill);
    for item in settings_layout(state) {
        let element: Element<'a, HomeMessage> = match item {
            SettingsLayoutItem::Section(title) => settings_section(title, fade),
            SettingsLayoutItem::Gap => space().height(Length::Fixed(16.0)).into(),
            SettingsLayoutItem::Row(i) => {
                let focused = i == state.settings_focus;
                match i {
                    SETTINGS_AUTO_OPEN => settings_selector_row(
                        SETTINGS_ROWS[i],
                        None,
                        &state.settings_value(i),
                        focused,
                        fade,
                    ),
                    SETTINGS_SOUNDS => {
                        settings_toggle_row("UI sounds", None, state.sound_enabled, focused, fade)
                    }
                    SETTINGS_VOLUME => settings_slider_row(
                        &format!("Volume {}%", state.sound_volume),
                        None,
                        state.sound_volume,
                        focused,
                        fade,
                    ),
                    SETTINGS_HAPTICS => settings_toggle_row(
                        "Controller haptics",
                        None,
                        state.haptics_enabled,
                        focused,
                        fade,
                    ),
                    SETTINGS_STRENGTH => settings_slider_row(
                        &format!("Strength {}%", state.haptics_strength),
                        None,
                        state.haptics_strength,
                        focused,
                        fade,
                    ),
                    SETTINGS_DOWNLOAD => settings_selector_row(
                        SETTINGS_ROWS[i],
                        Some("Applies to apps installed outside the Store".to_string()),
                        &state.settings_value(i),
                        focused,
                        fade,
                    ),
                    SETTINGS_TEXT_INPUT => settings_selector_row(
                        SETTINGS_ROWS[i],
                        Some("System keyboard delivery; R3 flips per game".to_string()),
                        &state.settings_value(i),
                        focused,
                        fade,
                    ),
                    SETTINGS_INPUT_OVERRIDES => settings_selector_row(
                        SETTINGS_ROWS[i],
                        Some("Confirm clears every per-game choice".to_string()),
                        &state.settings_value(i),
                        focused,
                        fade,
                    ),
                    _ => continue,
                }
            }
        };
        rows = rows.push(element);
    }
    let card = container(rows)
        .padding(SETTINGS_CARD_PAD)
        .width(Length::Fixed(card_w))
        .style(move |theme| card_style(fade, theme));
    let Some((open_row, _)) = state.settings_menu else {
        return card.into();
    };
    if !state.settings_visible(open_row) {
        return card.into();
    }
    let (_, card_h) = settings_row_geometry(state);
    let overlay_y = settings_menu_overlay_y(state, open_row, card_h);
    let overlay = container(
        column![
            space().height(Length::Fixed(overlay_y)),
            settings_menu_panel(state, open_row, fade),
        ]
        .width(Fill),
    )
    .padding([0.0, SETTINGS_CARD_PAD])
    .width(Length::Fixed(card_w));
    stack![card, overlay].width(Length::Fixed(card_w)).into()
}

/// Expanded dropdown panel for a selector row: same ✓/○ option language as
/// the Launcher settings drawer, rendered beneath its row.
fn settings_menu_panel<'a>(state: &State, row: usize, fade: f32) -> Element<'a, HomeMessage> {
    let highlight = state.settings_menu_highlight().unwrap_or(0);
    let mut options = column![].spacing(4).width(Fill);
    for i in 0..State::settings_option_count(row) {
        options = options.push(settings_option_row(
            &state.settings_option_label(row, i),
            state.settings_option_selected(row, i),
            i == highlight,
            fade,
        ));
    }
    container(options)
        .padding(6)
        .width(Fill)
        .style(theme::menu_panel)
        .into()
}

fn settings_option_row<'a>(
    label: &str,
    selected: bool,
    highlighted: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let (mark, mark_color) = if selected {
        ("✓", theme::ACCENT)
    } else {
        ("○", theme::alpha(theme::MUTED, 0.55))
    };
    container(
        row![
            text(mark)
                .size(14.0)
                .color(theme::scale_alpha(mark_color, fade))
                .width(Length::Fixed(20.0)),
            text(label.to_string())
                .size(14.0)
                .color(theme::scale_alpha(theme::INK, fade))
                .width(Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding(8)
    .width(Fill)
    .style(settings_focus_style(highlighted, fade))
    .into()
}

fn settings_section<'a>(label: &'static str, fade: f32) -> Element<'a, HomeMessage> {
    column![
        text(label)
            .size(15.0)
            .font(iced::Font {
                weight: iced::font::Weight::Semibold,
                ..iced::Font::default()
            })
            .color(theme::scale_alpha(theme::DIM, fade)),
        container(space().height(Length::Fixed(1.0)))
            .width(Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(theme::scale_alpha(theme::LINE, fade))),
                ..container::Style::default()
            }),
    ]
    .spacing(6)
    .width(Fill)
    .into()
}

fn settings_focus_style(focused: bool, fade: f32) -> impl Fn(&Theme) -> container::Style + 'static {
    move |_theme| {
        if focused {
            container::Style {
                background: Some(Background::Color(theme::scale_alpha(
                    theme::alpha(theme::ACCENT, 0.12),
                    fade,
                ))),
                border: Border {
                    color: theme::scale_alpha(theme::alpha(theme::ACCENT, 0.55), fade),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            }
        } else {
            container::Style::default()
        }
    }
}

fn settings_row_labels<'a>(
    label: impl Into<String>,
    helper: Option<String>,
    size: f32,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let mut col = column![
        text(label.into())
            .size(size)
            .color(theme::scale_alpha(theme::INK, fade))
    ]
    .spacing(2)
    .width(Fill);
    if let Some(helper) = helper {
        col = col.push(
            text(helper)
                .size(14.0)
                .color(theme::scale_alpha(theme::DIM, fade))
                .wrapping(Wrapping::Word),
        );
    }
    col.into()
}

fn settings_toggle<'a>(on: bool, fade: f32) -> Element<'a, HomeMessage> {
    toggler(on)
        .size(22.0)
        .style(move |_theme, _status| {
            let (track, knob) = if on {
                (theme::ACCENT, theme::INK)
            } else {
                (theme::alpha(theme::INK, 0.14), theme::MUTED)
            };
            iced::widget::toggler::Style {
                background: Background::Color(theme::scale_alpha(track, fade)),
                background_border_width: 0.0,
                background_border_color: Color::TRANSPARENT,
                foreground: Background::Color(theme::scale_alpha(knob, fade)),
                foreground_border_width: 0.0,
                foreground_border_color: Color::TRANSPARENT,
                text_color: Some(theme::scale_alpha(theme::INK, fade)),
                border_radius: None,
                padding_ratio: 0.1,
            }
        })
        .into()
}

fn settings_slider<'a>(percent: u8, fade: f32) -> Element<'a, HomeMessage> {
    let percent = percent.min(100);
    let p = u16::from(percent);
    let track = progress_bar(0.0..=1.0, f32::from(percent) / 100.0)
        .girth(4.0)
        .style(move |_theme| progress_bar::Style {
            background: Background::Color(theme::scale_alpha(theme::alpha(theme::INK, 0.14), fade)),
            bar: Background::Color(theme::scale_alpha(theme::ACCENT, fade)),
            border: Border {
                radius: theme::radius::PILL.into(),
                ..Border::default()
            },
        });
    let knob = container(space())
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(theme::scale_alpha(theme::INK, fade))),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });
    stack![
        container(track)
            .width(Fill)
            .height(Length::Fixed(16.0))
            .align_y(Alignment::Center),
        row![
            space().width(Length::FillPortion(p)),
            knob,
            space().width(Length::FillPortion(100u16.saturating_sub(p))),
        ]
        .width(Fill)
        .height(Length::Fixed(16.0))
        .align_y(Alignment::Center),
    ]
    .width(Fill)
    .height(Length::Fixed(16.0))
    .into()
}

fn settings_toggle_row<'a>(
    label: &'static str,
    helper: Option<String>,
    on: bool,
    focused: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    container(
        row![
            settings_row_labels(label, helper, 16.0, fade),
            settings_toggle(on, fade),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding(10)
    .width(Fill)
    .style(settings_focus_style(focused, fade))
    .into()
}

fn settings_slider_row<'a>(
    label: &str,
    helper: Option<String>,
    percent: u8,
    focused: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let mut content = column![
        text(label.to_string())
            .size(14.0)
            .color(theme::scale_alpha(theme::MUTED, fade)),
        settings_slider(percent, fade),
    ]
    .spacing(4)
    .width(Fill);
    if let Some(helper) = helper {
        content = content.push(
            text(helper)
                .size(14.0)
                .color(theme::scale_alpha(theme::DIM, fade))
                .wrapping(Wrapping::Word),
        );
    }
    container(content)
        .padding(10)
        .width(Fill)
        .style(settings_focus_style(focused, fade))
        .into()
}

fn settings_selector_row<'a>(
    label: &'static str,
    helper: Option<String>,
    value: &str,
    focused: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    container(
        row![
            settings_row_labels(label, helper, 16.0, fade),
            text(value.to_string())
                .size(14.0)
                .color(theme::scale_alpha(theme::INK, fade)),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding(10)
    .width(Fill)
    .style(settings_focus_style(focused, fade))
    .into()
}

fn progress_style(fade: f32, _theme: &Theme) -> progress_bar::Style {
    progress_bar::Style {
        background: Background::Color(theme::scale_alpha(theme::alpha(theme::INK, 0.10), fade)),
        bar: Background::Color(theme::scale_alpha(theme::ACCENT, fade)),
        border: Border {
            radius: theme::radius::PILL.into(),
            ..Border::default()
        },
    }
}

/// Busy tile body: icon, title, one-word phase, and a bar inside the card.
#[allow(clippy::too_many_arguments)]
fn progress_tile_body<'a>(
    state: &State,
    icon: &'static str,
    title: &'static str,
    width: f32,
    icon_size: f32,
    title_size: f32,
    focused: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let ink = if state.engine_ready {
        theme::INK
    } else {
        theme::DIM
    };
    let font = if focused {
        iced::Font {
            weight: iced::font::Weight::Semibold,
            ..iced::Font::default()
        }
    } else {
        iced::Font::default()
    };
    let mut phase = row![
        text(state.progress.label())
            .size(theme::type_scale::CAPTION)
            .color(theme::scale_alpha(theme::MUTED, fade)),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if let Some(rate) = state.progress.rate_label() {
        phase = phase.push(
            text(rate)
                .size(theme::type_scale::CAPTION)
                .color(theme::scale_alpha(theme::DIM, fade)),
        );
    }
    let mut body = column![
        faded_svg(icon, icon_size, ink, fade),
        text(text_fit::ellipsize_to_width(
            title,
            title_size,
            width - 12.0
        ))
        .size(title_size)
        .font(font)
        .color(theme::scale_alpha(ink, fade)),
        phase,
    ];
    if let Some(size) = state.progress.size_label() {
        body = body.push(
            text(size)
                .size(theme::type_scale::CAPTION)
                .color(theme::scale_alpha(theme::MUTED, fade)),
        );
    }
    body.push(
        progress_bar(0.0..=1.0, state.progress_bar_value())
            .length(Length::Fixed((width - 40.0).max(80.0)))
            .girth(3.0)
            .style(move |theme| progress_style(fade, theme)),
    )
    .spacing(2)
    .align_x(Alignment::Center)
    .into()
}

/// In-tile progress for the two-step Dictation install. Mirrors
/// `progress_tile_body` against the speech progress feed, including which
/// step is running.
#[allow(clippy::too_many_arguments)]
fn speech_progress_tile_body<'a>(
    state: &State,
    icon: &'static str,
    title: &'static str,
    width: f32,
    icon_size: f32,
    title_size: f32,
    focused: bool,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let ink = if state.speech_ready() {
        theme::INK
    } else {
        theme::DIM
    };
    let font = if focused {
        iced::Font {
            weight: iced::font::Weight::Semibold,
            ..iced::Font::default()
        }
    } else {
        iced::Font::default()
    };
    let progress = &state.speech_install_progress;
    let mut phase = row![
        text(format!(
            "{} · {}",
            speech_step_label(state.speech_installing),
            progress.label()
        ))
        .size(theme::type_scale::CAPTION)
        .color(theme::scale_alpha(theme::MUTED, fade)),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    if let Some(rate) = progress.rate_label() {
        phase = phase.push(
            text(rate)
                .size(theme::type_scale::CAPTION)
                .color(theme::scale_alpha(theme::DIM, fade)),
        );
    }
    let mut body = column![
        faded_svg(icon, icon_size, ink, fade),
        text(text_fit::ellipsize_to_width(
            title,
            title_size,
            width - 12.0
        ))
        .size(title_size)
        .font(font)
        .color(theme::scale_alpha(ink, fade)),
        phase,
    ];
    if let Some(size) = progress.size_label() {
        body = body.push(
            text(size)
                .size(theme::type_scale::CAPTION)
                .color(theme::scale_alpha(theme::MUTED, fade)),
        );
    }
    body.push(
        progress_bar(0.0..=1.0, progress.bar_value())
            .length(Length::Fixed((width - 40.0).max(80.0)))
            .girth(3.0)
            .style(move |theme| progress_style(fade, theme)),
    )
    .spacing(2)
    .align_x(Alignment::Center)
    .into()
}

/// Short step label for the live Dictation install ("Step 1/2 · runtime").
fn speech_step_label(installing: Option<SpeechInstallKind>) -> &'static str {
    match installing {
        Some(SpeechInstallKind::Runtime) => "Step 1/2 runtime",
        Some(SpeechInstallKind::Model) => "Step 2/2 model",
        None => "Dictation",
    }
}

/// Status line for one Dictation install step: live phase while it runs,
/// Installed when ready, consent/error text when the last attempt needs
/// attention, else Not installed.
fn dictation_step_status(
    state: &State,
    kind: SpeechInstallKind,
    ready: bool,
    muted: Color,
    warning: Color,
    dimc: Color,
) -> (String, Color) {
    if state.speech_installing == Some(kind) {
        return (state.speech_install_progress.label().to_string(), warning);
    }
    if ready {
        return ("Installed".to_string(), muted);
    }
    if state.speech_installing.is_none()
        && let Some(err) = state
            .speech_install_error
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    {
        if state.speech_model_consent_armed {
            return ("Confirm download to install".to_string(), warning);
        }
        return (err.to_string(), warning);
    }
    ("Not installed".to_string(), dimc)
}

/// Tile-level dim: Launcher follows its toggle; Browser and Dictation dim
/// while their DLC is not installed (same uninstalled treatment for both);
/// Keyboard is always available.
fn tile_dimmed(state: &State, tile: HomeTile) -> bool {
    match tile {
        HomeTile::Launcher => !state.launcher_enabled,
        HomeTile::Browser => !state.engine_ready,
        HomeTile::Keyboard => false,
        HomeTile::Dictation => !state.speech_ready(),
    }
}

fn tile_button<'a>(
    state: &State,
    tile: HomeTile,
    index: usize,
    width: f32,
    fade: f32,
) -> Element<'a, HomeMessage> {
    let selected = state.focus == HomeFocus::Apps && state.selected() == index;
    let interactive = state.tile_enabled(tile);
    let dim = tile_dimmed(state, tile);
    let (icon, title) = tile_copy(tile);
    let ink = if dim { theme::DIM } else { theme::INK };
    let title_font = if selected {
        iced::Font {
            weight: iced::font::Weight::Semibold,
            ..iced::Font::default()
        }
    } else {
        iced::Font::default()
    };
    let normal: Element<'a, HomeMessage> = column![
        faded_svg(icon, ICON, ink, fade),
        text(text_fit::ellipsize_to_width(
            title,
            TILE_TITLE,
            width - 16.0
        ))
        .size(TILE_TITLE)
        .font(title_font)
        .color(theme::scale_alpha(ink, fade)),
    ]
    .spacing(4)
    .align_x(Alignment::Center)
    .into();
    let content = if matches!(tile, HomeTile::Browser) && state.busy() {
        progress_tile_body(state, icon, title, width, 22.0, TILE_TITLE, selected, fade)
    } else if matches!(tile, HomeTile::Dictation) && state.speech_installing.is_some() {
        speech_progress_tile_body(state, icon, title, width, 22.0, TILE_TITLE, selected, fade)
    } else if matches!(tile, HomeTile::Browser) && !state.engine_ready
        || matches!(tile, HomeTile::Dictation) && !state.speech_ready()
    {
        // Uninstalled DLC badge, shared by both managed tiles.
        stack![
            normal,
            container(faded_svg(
                svg_icon::DOWNLOAD_SVG,
                14.0,
                theme::WARNING,
                fade,
            ))
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::Start),
        ]
        .into()
    } else if matches!(tile, HomeTile::Browser) && state.engine_restart_required {
        stack![
            normal,
            container(
                text("Restart")
                    .size(theme::type_scale::CAPTION)
                    .color(theme::scale_alpha(theme::WARNING, fade)),
            )
            .width(Fill)
            .height(Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End),
        ]
        .into()
    } else {
        normal
    };
    container(content)
        .width(Length::Fixed(width))
        .height(Length::Fixed(TILE_H))
        .padding(4)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |theme| tile_style(selected, interactive, dim, fade, theme))
        .into()
}

fn apps_menu<'a>(state: &State, index: usize, fade: f32) -> Element<'a, HomeMessage> {
    let app = APPS[index];
    let mut rows = column![].spacing(4);
    for (i, action) in state.app_actions(index).into_iter().enumerate() {
        let focused = i == state.apps_menu_focus;
        rows = rows.push(
            container(
                row![
                    faded_svg(action.icon(), 18.0, theme::INK, fade),
                    text(action.label())
                        .size(14.0)
                        .color(theme::scale_alpha(theme::INK, fade)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Fill)
            .padding([8, 10])
            .style(move |theme| menu_row_style(focused, fade, theme)),
        );
    }
    let card = container(
        column![
            row![
                faded_svg(app.icon(), 22.0, theme::INK, fade),
                text(app.title())
                    .size(16.0)
                    .color(theme::scale_alpha(theme::INK, fade)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            space().height(6),
            rows,
        ]
        .spacing(0),
    )
    .padding(10)
    .width(Length::Fixed(230.0))
    .style(move |theme| card_style(fade, theme));
    let card = crate::ui::mouse_shield::mouse_shield(card);
    container(card)
        .width(Fill)
        .height(Fill)
        .center_x(Fill)
        .center_y(Fill)
        .into()
}

fn app_info<'a>(state: &'a State, index: usize, fade: f32) -> Element<'a, HomeMessage> {
    let app = APPS[index];
    let dim = state.app_dimmed(app);
    let ink = if dim { theme::DIM } else { theme::INK };
    let ink = theme::scale_alpha(ink, fade);
    let muted = theme::scale_alpha(theme::MUTED, fade);
    let dimc = theme::scale_alpha(theme::DIM, fade);
    let warning = theme::scale_alpha(theme::WARNING, fade);
    let mut details = column![].spacing(6);

    if app == ManagedApp::Browser
        && let Some(version) = &state.engine_version
    {
        details = details.push(
            text(format!("Browser engine {version}"))
                .size(theme::type_scale::CAPTION)
                .color(muted),
        );
    }
    if app == ManagedApp::Browser && state.installing {
        let mut live = state.progress.label().to_string();
        if let Some(size) = state.progress.size_label() {
            live.push_str(" · ");
            live.push_str(&size);
        }
        if let Some(rate) = state.progress.rate_label() {
            live.push_str(" · ");
            live.push_str(&rate);
        }
        details = details.push(text(live).size(theme::type_scale::CAPTION).color(warning));
    }
    if app == ManagedApp::Dictation && state.speech_installing.is_some() {
        let progress = &state.speech_install_progress;
        let mut live = format!(
            "{} · {}",
            speech_step_label(state.speech_installing),
            progress.label()
        );
        if let Some(size) = progress.size_label() {
            live.push_str(" · ");
            live.push_str(&size);
        }
        if let Some(rate) = progress.rate_label() {
            live.push_str(" · ");
            live.push_str(&rate);
        }
        details = details.push(text(live).size(theme::type_scale::CAPTION).color(warning));
    }
    if app == ManagedApp::Browser && state.engine_managed {
        details = details.push(
            text("Managed by the Microsoft Store")
                .size(theme::type_scale::CAPTION)
                .color(muted),
        );
    }

    if app == ManagedApp::Browser
        && state.engine_update_ready
        && let Some(latest) = &state.engine_latest_version
    {
        details = details.push(
            text(format!("Update available: {latest}"))
                .size(theme::type_scale::CAPTION)
                .color(warning),
        );
    } else if app == ManagedApp::Browser
        && state.engine_version.is_none()
        && let Some(latest) = &state.engine_latest_version
    {
        details = details.push(
            text(format!("Latest: {latest}"))
                .size(theme::type_scale::CAPTION)
                .color(muted),
        );
    }

    if app == ManagedApp::Browser
        && let Some(size) = state.engine_size.filter(|size| *size > 0)
    {
        details = details.push(
            text(format!("Size on disk: {}", format_size(size)))
                .size(theme::type_scale::CAPTION)
                .color(muted),
        );
    }
    if app == ManagedApp::Browser && state.engine_pending_size > 0 {
        details = details.push(
            text(format!(
                "Pending cleanup: {}",
                format_size(state.engine_pending_size)
            ))
            .size(theme::type_scale::CAPTION)
            .color(dimc),
        );
    }
    if app == ManagedApp::Browser && state.engine_restart_required {
        details = details.push(
            text("Restart SDSC Utils to finish the update.")
                .size(theme::type_scale::CAPTION)
                .color(warning),
        );
    }
    if app == ManagedApp::Browser
        && let Some(error) = &state.install_error
    {
        details = details.push(
            text(error.as_str())
                .size(theme::type_scale::CAPTION)
                .color(warning)
                .width(Fill)
                .wrapping(Wrapping::Word),
        );
    }

    if app == ManagedApp::Dictation {
        let (runtime_status, runtime_color) = dictation_step_status(
            state,
            SpeechInstallKind::Runtime,
            state.speech_runtime_ready,
            muted,
            warning,
            dimc,
        );
        let (runtime_status, runtime_color) =
            if state.speech_runtime_stale && state.speech_installing.is_none() {
                ("Update ready".to_string(), warning)
            } else {
                (runtime_status, runtime_color)
            };
        let runtime_version = state
            .speech_runtime_version
            .as_deref()
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        let runtime_size = if state.speech_runtime_size > 0 {
            format!(" · {}", format_size(state.speech_runtime_size))
        } else {
            String::new()
        };
        details = details.push(
            text(format!(
                "1 · Engine runtime{runtime_version}{runtime_size} — {runtime_status}"
            ))
            .size(theme::type_scale::CAPTION)
            .color(runtime_color),
        );
        let (model_status, model_color) = dictation_step_status(
            state,
            SpeechInstallKind::Model,
            state.speech_model_ready,
            muted,
            warning,
            dimc,
        );
        let (model_status, model_color) =
            if state.speech_model_stale && state.speech_installing.is_none() {
                ("Update ready".to_string(), warning)
            } else {
                (model_status, model_color)
            };
        let model_label = state
            .speech_model_label
            .clone()
            .unwrap_or_else(|| "Speech model".to_string());
        let model_size = if state.speech_model_size > 0 {
            format!(" ({})", format_size(state.speech_model_size))
        } else {
            String::new()
        };
        details = details.push(
            text(format!("2 · {model_label}{model_size} — {model_status}"))
                .size(theme::type_scale::CAPTION)
                .color(model_color),
        );
        if let Some(error) = &state.speech_install_error {
            details = details.push(
                text(error.as_str())
                    .size(theme::type_scale::CAPTION)
                    .color(warning)
                    .width(Fill)
                    .wrapping(Wrapping::Word),
            );
        }
        details = details.push(
            text("Runs fully on-device (sherpa) — nothing leaves the machine.")
                .size(theme::type_scale::CAPTION)
                .color(muted),
        );
    }

    if app == ManagedApp::Browser
        && let Some(changelog) = state
            .engine_changelog
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    {
        details = details
            .push(space().height(6))
            .push(
                text("What's new")
                    .size(theme::type_scale::META)
                    .color(theme::scale_alpha(theme::INK, fade)),
            )
            .push(
                scrollable(
                    text(changelog)
                        .size(theme::type_scale::CAPTION)
                        .color(muted)
                        .width(Fill)
                        .wrapping(Wrapping::Word),
                )
                .id(info_scroll_id())
                .height(Length::Fixed(170.0))
                .style(theme::scrollbar),
            );
    }

    let card = container(
        column![
            row![
                faded_svg(app.icon(), 44.0, ink, fade),
                column![
                    text(app.title())
                        .size(theme::type_scale::HEADING)
                        .color(theme::scale_alpha(theme::INK, fade)),
                    text(state.app_status(app))
                        .size(theme::type_scale::META)
                        .color(muted),
                ]
                .spacing(2),
                space().width(Fill),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
            space().height(10),
            details,
        ]
        .spacing(0),
    )
    .padding(16)
    .width(Length::Fixed(420.0))
    .style(move |theme| card_style(fade, theme));
    let card = crate::ui::mouse_shield::mouse_shield(card);
    container(card)
        .width(Fill)
        .height(Fill)
        .center_x(Fill)
        .center_y(Fill)
        .into()
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * KB;
    const GB: f64 = 1024.0 * MB;
    let bytes = bytes as f64;
    if bytes >= GB {
        format!("{:.1} GB", bytes / GB)
    } else if bytes >= MB {
        format!("{:.0} MB", bytes / MB)
    } else {
        format!("{:.0} KB", bytes / KB)
    }
}

fn tile_copy(tile: HomeTile) -> (&'static str, &'static str) {
    match tile {
        HomeTile::Launcher => (svg_icon::GAME_SVG, "Launcher"),
        HomeTile::Browser => (svg_icon::GLOBE_SVG, "Browser"),
        HomeTile::Keyboard => (svg_icon::KEYBOARD_SVG, "Keyboard"),
        HomeTile::Dictation => (svg_icon::MIC_SVG, "Dictation"),
    }
}

fn menu_row_style(focused: bool, fade: f32, _theme: &Theme) -> container::Style {
    let fill = if focused {
        theme::alpha(theme::INK, 0.12)
    } else {
        theme::alpha(theme::INK, 0.02)
    };
    container::Style {
        background: Some(Background::Color(theme::scale_alpha(fill, fade))),
        text_color: Some(theme::scale_alpha(theme::INK, fade)),
        border: Border {
            color: if focused {
                theme::scale_alpha(theme::alpha(theme::INK, 0.28), fade)
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            radius: theme::radius::MD.into(),
        },
        ..container::Style::default()
    }
}

fn tile_style(
    selected: bool,
    interactive: bool,
    dim: bool,
    fade: f32,
    _theme: &Theme,
) -> container::Style {
    let (fill, border) = if !interactive {
        (
            theme::alpha(theme::INK, 0.02),
            theme::alpha(theme::LINE, 0.4),
        )
    } else if selected {
        (
            theme::alpha(theme::INK, 0.10),
            theme::alpha(theme::INK, 0.34),
        )
    } else if dim {
        (
            theme::alpha(theme::INK, 0.02),
            theme::alpha(theme::LINE, 0.35),
        )
    } else {
        (theme::alpha(theme::INK, 0.04), theme::GLASS_HAIRLINE)
    };
    container::Style {
        background: Some(Background::Color(theme::scale_alpha(fill, fade))),
        border: Border {
            color: theme::scale_alpha(border, fade),
            width: 1.0,
            radius: theme::radius::LG.into(),
        },
        shadow: if selected {
            Shadow {
                color: theme::scale_alpha(theme::alpha(theme::INK, 0.10), fade),
                offset: Vector::new(0.0, 0.0),
                blur_radius: 18.0,
            }
        } else {
            Shadow::default()
        },
        ..container::Style::default()
    }
}

fn card_style(fade: f32, _theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(theme::scale_alpha(
            theme::SHELL_PANEL,
            fade,
        ))),
        text_color: Some(theme::scale_alpha(theme::INK, fade)),
        border: Border {
            color: theme::scale_alpha(theme::GLASS_HAIRLINE, fade),
            width: 1.0,
            radius: theme::radius::XL.into(),
        },
        shadow: Shadow {
            color: theme::scale_alpha(Color::BLACK, fade),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_card_uses_opaque_shell_fill() {
        let style = card_style(1.0, &iced::Theme::Dark);
        let Some(Background::Color(color)) = style.background else {
            panic!("Home card must have a fill");
        };
        assert_eq!(color, theme::SHELL_PANEL);
        assert_eq!(color.a, 1.0, "Home panel must be opaque");
    }

    #[test]
    fn card_width_hits_nominal_on_wide_stages() {
        assert_eq!(home_card_width(1920.0), HOME_WIDTH);
        assert_eq!(home_card_width(400.0), 368.0);
    }

    #[test]
    fn selection_clamps_at_edges() {
        let mut state = State::default();
        assert_eq!(state.selected_tile(), HomeTile::Launcher);
        // Left at the first tile is rejected, not wrapped.
        assert!(!state.move_x(-1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Launcher);
        assert!(state.move_x(1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Browser);
        assert!(state.move_x(1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Keyboard);
        assert!(state.move_x(1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Dictation);
        // Right at the last tile is rejected, not wrapped.
        assert!(!state.move_x(1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Dictation);
        assert!(state.move_x(-1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Keyboard);
        assert!(state.move_x(-1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Browser);
        assert!(state.move_x(-1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Launcher);
        // The apps row is horizontal: vertical input is inert.
        assert!(!state.move_y(1).moved());
        assert_eq!(state.selected_tile(), HomeTile::Launcher);
    }

    #[test]
    fn select_ignores_out_of_range() {
        let mut state = State::default();
        let now = Instant::now();
        state.select(1, now);
        assert_eq!(state.selected_tile(), HomeTile::Browser);
        state.select(99, now);
        assert_eq!(state.selected_tile(), HomeTile::Browser);
    }

    #[test]
    fn rearm_keeps_resumed_home_state() {
        let mut state = State::default();
        state.select(1, Instant::now());
        state.settings_open = true;
        state.settings_focus = SETTINGS_VOLUME;
        state.cross_held = true;
        state.rearm_on_open(true, true);
        assert_eq!(state.selected_tile(), HomeTile::Browser);
        assert!(state.settings_open);
        assert_eq!(state.settings_focus, SETTINGS_VOLUME);
        assert!(!state.cross_held);
    }

    #[test]
    fn create_toggles_dock_and_moves_selection() {
        use crate::controller::model::{
            Capabilities, ControllerKind, ControllerStatus, Links, PowerState, Serial,
        };
        let row = ControllerRow::connected(
            &ControllerStatus {
                index: 1,
                kind: ControllerKind::DualSense,
                serial: Serial::from("abc"),
                product: "DualSense".into(),
                links: Links::BLUETOOTH,
                percent: 80,
                state: PowerState::Discharging,
                capabilities: Capabilities::FULL,
            },
            false,
            true,
            None,
            20,
            None,
        );
        let mut state = State::default();
        state.set_controllers(vec![row.clone(), {
            let mut second = row.clone();
            second.serial = Serial::from("def");
            second
        }]);
        let now = Instant::now();
        assert_eq!(state.focus, HomeFocus::Apps);
        assert!(state.toggle_dock(now));
        assert_eq!(state.focus, HomeFocus::Controllers);
        // The dock is vertical: horizontal input must not move it.
        assert!(!state.move_x(1).moved());
        assert_eq!(
            state.controller_selected().map(|r| r.serial.as_ref()),
            Some("abc")
        );
        assert!(state.move_y(1).moved());
        assert_eq!(
            state.controller_selected().map(|r| r.serial.as_ref()),
            Some("def")
        );
        // The dock clamps at the last row instead of wrapping to the first.
        assert!(!state.move_y(1).moved());
        assert_eq!(
            state.controller_selected().map(|r| r.serial.as_ref()),
            Some("def")
        );
        assert!(state.move_y(-1).moved());
        assert_eq!(
            state.controller_selected().map(|r| r.serial.as_ref()),
            Some("abc")
        );
        assert!(!state.move_y(-1).moved());
        assert!(state.collapse_dock(now));
        assert_eq!(state.focus, HomeFocus::Apps);
    }

    #[test]
    fn empty_dock_cannot_expand() {
        let mut state = State::default();
        assert!(!state.toggle_dock(Instant::now()));
        assert_eq!(state.focus, HomeFocus::Apps);
    }

    #[test]
    fn disabled_start_tile_cannot_be_activated() {
        let mut state = State::default();
        state.on_open(false, true);
        assert!(!state.tile_enabled(HomeTile::Launcher));
        assert!(state.tile_enabled(HomeTile::Browser));
        assert!(state.tile_enabled(HomeTile::Keyboard));
        assert!(state.tile_enabled(HomeTile::Dictation));
    }

    #[test]
    fn info_back_step_returns_to_its_action_menu() {
        let mut state = State::default();
        assert!(!state.back_from_info());
        // Uninstalled Browser: menu is [Install, Info]; focus the Info row,
        // open it, then step back onto Info — not Install.
        state.open_apps_menu(0);
        state.apps_menu_focus = 1;
        state.show_app_info(0);
        assert_eq!(state.apps_info, Some(0));
        assert!(state.back_from_info());
        assert_eq!(state.apps_menu, Some(0));
        assert_eq!(state.apps_info, None);
        assert_eq!(state.apps_menu_focus, 1);
        assert_eq!(state.apps_menu_action(), Some(AppAction::Info));
        // Installed Browser: menu is [Uninstall, Info]; same restore.
        state.engine_ready = true;
        state.show_app_info(0);
        assert!(state.back_from_info());
        assert_eq!(state.apps_menu_focus, 1);
        assert_eq!(state.apps_menu_action(), Some(AppAction::Info));
        assert!(!state.back_from_info());
    }

    #[test]
    fn uninstalled_tiles_dim_like_browser() {
        // Browser and Dictation share the uninstalled treatment: dimmed tile
        // + download badge + Install-first menu. Keyboard is always live.
        let mut state = State {
            engine_ready: false,
            ..State::default()
        };
        assert!(tile_dimmed(&state, HomeTile::Browser));
        assert!(tile_dimmed(&state, HomeTile::Dictation));
        assert!(!tile_dimmed(&state, HomeTile::Keyboard));
        state.engine_ready = true;
        state.speech_runtime_ready = true;
        state.speech_model_ready = true;
        assert!(!tile_dimmed(&state, HomeTile::Browser));
        assert!(!tile_dimmed(&state, HomeTile::Dictation));
        assert!(!tile_dimmed(&state, HomeTile::Keyboard));
        // Half-installed speech still reads as uninstalled.
        state.speech_model_ready = false;
        assert!(tile_dimmed(&state, HomeTile::Dictation));
    }

    #[test]
    fn uninstalled_app_offers_install_and_dims() {
        let mut state = State {
            engine_ready: false,
            ..State::default()
        };
        assert_eq!(
            state.app_actions(0),
            vec![AppAction::Install, AppAction::Info]
        );
        assert!(state.app_dimmed(ManagedApp::Browser));
        state.engine_ready = true;
        assert_eq!(
            state.app_actions(0),
            vec![AppAction::Uninstall, AppAction::Info]
        );
        assert!(!state.app_dimmed(ManagedApp::Browser));
    }

    #[test]
    fn install_and_uninstall_progress_is_visible_in_status() {
        let mut state = State::default();
        state.set_installing(true);
        assert_eq!(state.app_status(ManagedApp::Browser), "Preparing");
        state.set_install_progress(EngineProgress {
            phase: EnginePhase::Downloading,
            fraction: Some(0.42),
            bytes_done: 82 * 1024 * 1024,
            bytes_total: Some(196 * 1024 * 1024),
            rate_bps: Some(8.2 * 1024.0 * 1024.0),
        });
        assert_eq!(state.app_status(ManagedApp::Browser), "Downloading");
        assert_eq!(state.progress.label(), "Downloading");
        assert_eq!(
            state.progress.size_label().as_deref(),
            Some("82 MB / 196 MB")
        );
        state.install_done(true, None);
        assert!(!state.installing);
        assert_eq!(state.app_status(ManagedApp::Browser), "Installed");
        state.set_uninstalling();
        assert_eq!(state.app_status(ManagedApp::Browser), "Uninstalling");
        assert!(state.busy());
        state.advance_progress_anim();
        assert!(state.progress_bar_value() > 0.0);
        state.uninstall_done(None);
        assert_eq!(state.app_status(ManagedApp::Browser), "Not installed");
        assert!(!state.busy());
    }

    #[test]
    fn dictation_manager_installs_in_two_steps() {
        let mut state = State::default();
        // Nothing installed: dimmed, Install first.
        assert!(state.app_dimmed(ManagedApp::Dictation));
        assert_eq!(state.app_status(ManagedApp::Dictation), "Not installed");
        assert_eq!(
            state.app_actions(1),
            vec![AppAction::Install, AppAction::Info]
        );
        // Runtime step running: Cancel offered, step shown in status.
        state.speech_installing = Some(SpeechInstallKind::Runtime);
        assert_eq!(
            state.app_actions(1),
            vec![AppAction::Cancel, AppAction::Info]
        );
        assert_eq!(state.app_status(ManagedApp::Dictation), "Preparing");
        // Runtime done, model step running.
        state.speech_installing = Some(SpeechInstallKind::Model);
        state.speech_runtime_ready = true;
        assert!(state.app_dimmed(ManagedApp::Dictation));
        // Cancelling hides Cancel.
        state.speech_install_progress.phase = EnginePhase::Cancelling;
        assert_eq!(state.app_actions(1), vec![AppAction::Info]);
        state.speech_install_progress = EngineProgress::default();
        // Both steps done: installed, Uninstall offered.
        state.speech_installing = None;
        state.speech_model_ready = true;
        assert!(state.speech_ready());
        assert!(!state.app_dimmed(ManagedApp::Dictation));
        assert_eq!(state.app_status(ManagedApp::Dictation), "Installed");
        assert_eq!(
            state.app_actions(1),
            vec![AppAction::Uninstall, AppAction::Info]
        );
        // A newer fetched manifest offers Update instead.
        state.speech_runtime_stale = true;
        state.speech_update_ready = true;
        assert_eq!(state.app_status(ManagedApp::Dictation), "Update ready");
        assert_eq!(
            state.app_actions(1),
            vec![AppAction::Update, AppAction::Uninstall, AppAction::Info]
        );
        // An in-flight update still offers Cancel, like a fresh install.
        state.speech_installing = Some(SpeechInstallKind::Runtime);
        assert_eq!(
            state.app_actions(1),
            vec![AppAction::Cancel, AppAction::Info]
        );
    }

    #[test]
    fn update_ready_offers_update_and_managed_hides_uninstall() {
        let mut state = State {
            engine_ready: true,
            engine_version: Some("1.0.0".to_string()),
            engine_latest_version: Some("1.0.1".to_string()),
            engine_update_ready: true,
            ..State::default()
        };
        assert_eq!(
            state.app_actions(0),
            vec![AppAction::Update, AppAction::Uninstall, AppAction::Info]
        );
        assert_eq!(state.app_status(ManagedApp::Browser), "Update ready");
        state.engine_managed = true;
        assert_eq!(state.app_actions(0), vec![AppAction::Info]);
        assert_eq!(state.app_status(ManagedApp::Browser), "Managed by Store");
    }

    #[test]
    fn cancel_is_offered_only_while_installing() {
        let mut state = State::default();
        state.set_installing(true);
        assert_eq!(
            state.app_actions(0),
            vec![AppAction::Cancel, AppAction::Info]
        );
        state.set_cancelling();
        assert_eq!(state.app_status(ManagedApp::Browser), "Cancelling");
        assert_eq!(state.app_actions(0), vec![AppAction::Info]);
        state.install_cancelled(false);
        assert!(!state.busy());
        assert_eq!(state.app_status(ManagedApp::Browser), "Not installed");
    }

    #[test]
    fn settings_rows_move_and_report_values() {
        let mut state = State::default();
        state.set_settings(
            true,
            70,
            false,
            40,
            5 * 1024,
            HomeAutoOpen::Bluetooth,
            OskDelivery::Buffered,
            3,
        );
        assert_eq!(state.settings_value(SETTINGS_TEXT_INPUT), "Buffered");
        assert_eq!(state.settings_value(SETTINGS_INPUT_OVERRIDES), "3 apps");
        state.set_settings(
            true,
            70,
            false,
            40,
            5 * 1024,
            HomeAutoOpen::Bluetooth,
            OskDelivery::Immediate,
            0,
        );
        assert_eq!(state.settings_value(SETTINGS_TEXT_INPUT), "Immediate");
        assert_eq!(state.settings_value(SETTINGS_INPUT_OVERRIDES), "None");
        assert_eq!(
            state.settings_value(SETTINGS_AUTO_OPEN),
            "When a Bluetooth controller connects"
        );
        assert_eq!(state.settings_value(SETTINGS_SOUNDS), "On");
        assert_eq!(state.settings_value(SETTINGS_VOLUME), "70%");
        assert_eq!(state.settings_value(SETTINGS_HAPTICS), "Off");
        assert_eq!(state.settings_value(SETTINGS_STRENGTH), "40%");
        assert_eq!(state.settings_value(SETTINGS_DOWNLOAD), "5 MB/s");
        assert!(state.settings_move(1).moved());
        assert_eq!(state.settings_focus, SETTINGS_SOUNDS);
        assert!(state.settings_move(-1).moved());
        assert_eq!(state.settings_focus, SETTINGS_AUTO_OPEN);
        // Top row: up is rejected, not wrapped to the bottom.
        assert!(!state.settings_move(-1).moved());
        assert_eq!(state.settings_focus, SETTINGS_AUTO_OPEN);
    }

    #[test]
    fn sliders_hide_with_their_master_toggle() {
        let mut state = State::default();
        assert!(state.settings_visible(SETTINGS_VOLUME));
        assert!(state.settings_visible(SETTINGS_STRENGTH));
        state.sound_enabled = false;
        state.haptics_enabled = false;
        assert!(!state.settings_visible(SETTINGS_VOLUME));
        assert!(!state.settings_visible(SETTINGS_STRENGTH));
        assert!(state.settings_visible(SETTINGS_AUTO_OPEN));
        assert!(state.settings_visible(SETTINGS_SOUNDS));
        assert!(state.settings_visible(SETTINGS_HAPTICS));
    }

    #[test]
    fn download_cap_row_is_hidden_for_packaged_builds() {
        let mut state = State {
            download_cap_available: false,
            ..State::default()
        };
        assert!(!state.settings_visible(SETTINGS_DOWNLOAD));
        assert!(state.settings_visible(SETTINGS_STRENGTH));
        state.settings_focus = SETTINGS_STRENGTH;
        // Download cap is hidden but Text input follows it (Dictation
        // installs from its tile menu, not from settings): land there.
        assert!(state.settings_move(1).moved());
        assert_eq!(state.settings_focus, SETTINGS_TEXT_INPUT);
    }

    #[test]
    fn settings_dropdowns_track_options_and_commit_choices() {
        let mut state = State::default();
        state.set_settings(
            true,
            70,
            true,
            40,
            2 * 1024,
            HomeAutoOpen::Bluetooth,
            OskDelivery::Buffered,
            0,
        );
        assert_eq!(State::settings_option_count(SETTINGS_AUTO_OPEN), 3);
        assert_eq!(State::settings_option_count(SETTINGS_DOWNLOAD), 4);

        assert!(state.open_settings_menu(SETTINGS_AUTO_OPEN));
        assert_eq!(state.settings_menu_highlight(), Some(1));
        assert!(state.settings_menu_move(1).moved());
        assert_eq!(state.settings_menu_highlight(), Some(2));
        assert_eq!(
            state.settings_menu_choice(),
            Some(HomeSettingChoice::AutoOpen(HomeAutoOpen::Any))
        );
        // Last option: down is rejected, not wrapped to the first.
        assert!(!state.settings_menu_move(1).moved());
        assert_eq!(state.settings_menu_highlight(), Some(2));
        state.close_settings_menu();
        assert!(!state.settings_menu_open());

        assert!(state.open_settings_menu(SETTINGS_DOWNLOAD));
        assert_eq!(state.settings_menu_highlight(), Some(1));
        assert!(state.settings_menu_move(-1).moved());
        assert_eq!(state.settings_menu_highlight(), Some(0));
        assert_eq!(
            state.settings_menu_choice(),
            Some(HomeSettingChoice::DownloadLimit(0))
        );
        state.close_settings_menu();

        assert_eq!(State::settings_option_count(SETTINGS_TEXT_INPUT), 2);
        assert!(state.open_settings_menu(SETTINGS_TEXT_INPUT));
        assert_eq!(state.settings_menu_highlight(), Some(0));
        assert!(state.settings_menu_move(1).moved());
        assert_eq!(
            state.settings_menu_choice(),
            Some(HomeSettingChoice::InputDelivery(OskDelivery::Immediate))
        );
    }

    #[test]
    fn settings_dropdown_overlay_never_reflows_rows() {
        let mut state = State::default();
        state.set_settings(
            true,
            70,
            true,
            40,
            2 * 1024,
            HomeAutoOpen::Bluetooth,
            OskDelivery::Buffered,
            0,
        );
        let (closed, card_h) = settings_row_geometry(&state);
        assert!(state.open_settings_menu(SETTINGS_AUTO_OPEN));
        let (open, open_card_h) = settings_row_geometry(&state);
        assert_eq!(closed, open, "opening a menu must not move any row");
        assert_eq!(card_h, open_card_h, "opening a menu must not grow the card");
    }

    #[test]
    fn settings_dropdown_flips_above_at_the_card_bottom() {
        let mut state = State::default();
        state.set_settings(
            true,
            70,
            true,
            40,
            2 * 1024,
            HomeAutoOpen::Bluetooth,
            OskDelivery::Buffered,
            0,
        );
        let (tops, card_h) = settings_row_geometry(&state);

        state.settings_menu = Some((SETTINGS_AUTO_OPEN, 0));
        let auto_y = settings_menu_overlay_y(&state, SETTINGS_AUTO_OPEN, card_h);
        let auto = tops[SETTINGS_AUTO_OPEN].unwrap();
        assert!(
            auto_y >= auto.0 + auto.1,
            "top selector hangs below its row"
        );

        state.settings_menu = Some((SETTINGS_DOWNLOAD, 0));
        let download_y = settings_menu_overlay_y(&state, SETTINGS_DOWNLOAD, card_h);
        let download = tops[SETTINGS_DOWNLOAD].unwrap();
        assert!(
            download_y + settings_menu_panel_h(4) <= download.0,
            "bottom selector flips above its row"
        );

        for (row, count) in [
            (SETTINGS_AUTO_OPEN, 3),
            (SETTINGS_DOWNLOAD, 4),
            (SETTINGS_TEXT_INPUT, 2),
        ] {
            let y = settings_menu_overlay_y(&state, row, card_h);
            assert!(y >= SETTINGS_CARD_PAD);
            assert!(y + settings_menu_panel_h(count) <= card_h - SETTINGS_CARD_PAD + 0.01);
        }
    }

    #[test]
    fn info_size_uses_whole_megabytes() {
        assert_eq!(format_size(196 * 1024 * 1024), "196 MB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(format_size(512 * 1024), "512 KB");
    }

    #[test]
    fn throughput_label_switches_units() {
        let mut progress = EngineProgress {
            phase: EnginePhase::Downloading,
            fraction: Some(0.5),
            bytes_done: 0,
            bytes_total: None,
            rate_bps: Some(512.0 * 1024.0),
        };
        assert_eq!(progress.rate_label().as_deref(), Some("512 KB/s"));
        progress.rate_bps = Some(8.2 * 1024.0 * 1024.0);
        assert_eq!(progress.rate_label().as_deref(), Some("8 MB/s"));
        progress.rate_bps = Some(0.0);
        assert_eq!(progress.rate_label(), None);
    }

    #[test]
    fn apps_menu_focus_clamps_over_actions() {
        let mut state = State {
            engine_ready: false,
            ..State::default()
        };
        state.open_apps_menu(0);
        assert_eq!(state.apps_menu_action(), Some(AppAction::Install));
        // Top action: up is rejected, not wrapped.
        assert!(!state.apps_menu_move(-1, NavAxis::Vertical).moved());
        assert_eq!(state.apps_menu_action(), Some(AppAction::Install));
        assert!(state.apps_menu_move(1, NavAxis::Vertical).moved());
        assert_eq!(state.apps_menu_action(), Some(AppAction::Info));
        // Bottom action: down is rejected, not wrapped.
        assert!(!state.apps_menu_move(1, NavAxis::Vertical).moved());
        assert_eq!(state.apps_menu_action(), Some(AppAction::Info));
        assert!(state.apps_menu_move(-1, NavAxis::Vertical).moved());
        assert_eq!(state.apps_menu_action(), Some(AppAction::Install));
        // A closed/empty menu reports no movement.
        state.close_apps_menu();
        assert!(!state.apps_menu_move(1, NavAxis::Vertical).moved());
    }

    #[test]
    fn info_scroll_clamps_at_the_content_ends() {
        let mut state = State::default();
        state.open_apps_menu(0);
        state.show_app_info(0);
        state.engine_changelog = None;
        assert_eq!(state.scroll_info(56.0), None);
        assert_eq!(state.scroll_info(-56.0), None);
        state.engine_changelog = Some("one short line".into());
        assert_eq!(state.scroll_info(56.0), None);
        state.engine_changelog = Some("changelog line\n".repeat(80));
        assert_eq!(state.scroll_info(56.0), Some(56.0));
        assert_eq!(state.scroll_info(-56.0), Some(0.0));
        // Top of the changelog: up is silent.
        assert_eq!(state.scroll_info(-56.0), None);
        let mut steps = 0;
        while state.scroll_info(56.0).is_some() {
            steps += 1;
            assert!(steps < 100, "info scroll never reaches the end");
        }
        let bottom = state.info_scroll_y;
        assert!(bottom > 0.0);
        // Bottom of the changelog: down is silent.
        assert_eq!(state.scroll_info(56.0), None);
        assert_eq!(state.info_scroll_y, bottom);
        state.close_app_info();
        assert_eq!(state.info_scroll_y, 0.0);
    }

    #[test]
    fn controller_dock_expands_then_collapses() {
        use crate::controller::model::{
            Capabilities, ControllerKind, ControllerStatus, Links, PowerState,
        };
        let row = ControllerRow::connected(
            &ControllerStatus {
                index: 1,
                kind: ControllerKind::DualSense,
                serial: Serial::from("abc"),
                product: "DualSense".into(),
                links: Links::BLUETOOTH,
                percent: 80,
                state: PowerState::Discharging,
                capabilities: Capabilities::FULL,
            },
            false,
            true,
            None,
            20,
            None,
        );
        let mut state = State::default();
        state.set_controllers(vec![row]);
        let start = Instant::now();
        assert!(state.toggle_dock(start));
        for i in 1..=8 {
            state.tick_controller_anim(start + std::time::Duration::from_millis(50 * i));
        }
        assert!(
            (state.dock_progress(start + std::time::Duration::from_millis(400)) - 1.0).abs() < 1e-4
        );
        assert!((state.controller_focus_t(0) - 1.0).abs() < 1e-4);
        assert!(!state.controller_anim_needs_frames());
        assert!(state.collapse_dock(start + std::time::Duration::from_millis(400)));
        for i in 1..=8 {
            state.tick_controller_anim(start + std::time::Duration::from_millis(500 + 50 * i));
        }
        assert!(
            state
                .dock_progress(start + std::time::Duration::from_millis(1000))
                .abs()
                < 1e-4
        );
        assert!(state.controller_focus_t(0).abs() < 1e-4);
    }

    #[test]
    fn shell_panel_enters_from_below_and_fades_out() {
        let start = Instant::now();
        let enter = ShellAnim::enter(start);
        let hidden = enter.frame(start, false);
        assert_eq!(hidden.panel.alpha, 0.0);
        assert!(hidden.panel.scale < 1.0);
        assert!(hidden.panel.offset_y > 0.0);
        let full = enter.frame(start + std::time::Duration::from_millis(400), false);
        assert_eq!(full.panel, PanelVisual::full());
        assert!(enter.done(start + std::time::Duration::from_millis(400)));
        let exit = ShellAnim::exit(start + std::time::Duration::from_millis(400), full);
        let out = exit.frame(start + std::time::Duration::from_millis(700), false);
        assert_eq!(out.panel.alpha, 0.0);
        assert!(out.panel.offset_y > 0.0);
        assert!(exit.done(start + std::time::Duration::from_millis(700)));
    }

    #[test]
    fn shell_panel_reduced_motion_snaps_movement() {
        let start = Instant::now();
        let enter = ShellAnim::enter(start);
        let hidden = enter.frame(start, true);
        assert_eq!(hidden.panel.alpha, 0.0);
        assert_eq!(hidden.panel.scale, 1.0);
        assert_eq!(hidden.panel.offset_y, 0.0);
    }

    #[test]
    fn hold_hint_armed_chase_hits_full_and_returns() {
        let mut armed = 0.0;
        for _ in 0..10 {
            approach_hint_anim(&mut armed, true, 0.01);
        }
        assert!((armed - 1.0).abs() < 1e-4);
        for _ in 0..10 {
            approach_hint_anim(&mut armed, false, 0.01);
        }
        assert!(armed.abs() < 1e-4);
    }

    #[test]
    fn controller_cards_track_face_holds() {
        use crate::domain::pad::{NavReading, PadId, PadSample};
        let mut state = State::default();
        state.nav.prepare_on_open(true);
        let now = Instant::now();
        let reading = |sample| NavReading {
            id: PadId("hid:test".into()),
            source: "test",
            sample,
        };
        let sample = PadSample {
            cross: true,
            triangle: true,
            ..PadSample::default()
        };
        state.pad_tick(&reading(sample), now, None);
        assert!(state.cross_held);
        assert!(state.triangle_held);
        state.pad_tick(
            &reading(PadSample::default()),
            now + std::time::Duration::from_millis(16),
            None,
        );
        assert!(!state.cross_held);
        assert!(!state.triangle_held);
    }

    #[test]
    fn dock_stays_visible_under_settings_but_not_modals() {
        use crate::controller::model::{
            Capabilities, ControllerKind, ControllerStatus, Links, PowerState,
        };
        let row = ControllerRow::connected(
            &ControllerStatus {
                index: 1,
                kind: ControllerKind::DualSense,
                serial: Serial::from("abc"),
                product: "DualSense".into(),
                links: Links::BLUETOOTH,
                percent: 80,
                state: PowerState::Discharging,
                capabilities: Capabilities::FULL,
            },
            false,
            true,
            None,
            20,
            None,
        );
        let mut state = State::default();
        assert!(!state.dock_visible());
        state.set_controllers(vec![row]);
        assert!(state.dock_visible());
        state.settings_open = true;
        assert!(state.dock_visible(), "settings leaves the dock on screen");
        state.apps_menu = Some(0);
        assert!(!state.dock_visible(), "action modal hides the dock");
        state.apps_menu = None;
        state.apps_info = Some(0);
        assert!(!state.dock_visible(), "info modal hides the dock");
    }

    #[test]
    fn dpad_vertical_emits_move_y_for_the_dock() {
        use crate::domain::pad::{NavReading, PadId, PadSample};
        fn reading(sample: PadSample) -> NavReading {
            NavReading {
                id: PadId("hid:test".into()),
                source: "test",
                sample,
            }
        }
        let mut state = State::default();
        state.nav.prepare_on_open(true);
        let now = Instant::now();
        let down = reading(PadSample {
            dpad_down: true,
            ..PadSample::default()
        });
        assert_eq!(
            state.pad_tick(&down, now, None),
            Some(HomeMessage::MoveY(1))
        );
        state.pad_tick(
            &reading(PadSample::default()),
            now + std::time::Duration::from_millis(16),
            None,
        );
        let up = reading(PadSample {
            dpad_up: true,
            ..PadSample::default()
        });
        assert_eq!(
            state.pad_tick(&up, now + std::time::Duration::from_millis(32), None),
            Some(HomeMessage::MoveY(-1))
        );
    }
}
