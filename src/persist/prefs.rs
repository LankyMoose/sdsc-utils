//! Persisted notification preferences.

use crate::controller::dualsense::battery::LOW_BATTERY_PERCENT;
use crate::domain::color::BatterySpectrum;
use crate::domain::gesture::{GestureControl, default_gesture};
use crate::domain::osk::OskDelivery;
use crate::platform::app_log;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

/// Inclusive bounds for the low-battery threshold slider (DualSense mid-points).
pub const LOW_BATTERY_PERCENT_MIN: u8 = 5;
pub const LOW_BATTERY_PERCENT_MAX: u8 = 35;

/// DualSense-observable mid-points within the low-battery threshold range.
const LOW_BATTERY_OBSERVABLE: [u8; 4] = [5, 15, 25, 35];

/// Inclusive bounds for the toast card opacity slider (whole card, percent).
pub const TOAST_OPACITY_MIN: u8 = 20;
pub const TOAST_OPACITY_MAX: u8 = 100;
/// Default slider value: reproduces the shipped glass look (fill ≈ 0.6,
/// content fully opaque); 100 is a fully opaque card.
pub const TOAST_OPACITY_DEFAULT: u8 = 60;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastPosition {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    #[default]
    BottomCenter,
    BottomRight,
}

/// Browse-mode ordering for the launcher games list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamesSortMode {
    #[default]
    LastPlayed,
    Alphabetical,
}

impl GamesSortMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::LastPlayed => Self::Alphabetical,
            Self::Alphabetical => Self::LastPlayed,
        }
    }
}

/// When a controller connect auto-opens the PS Home.
/// Single control subsuming the former auto-open bool + USB-scope bool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeAutoOpen {
    /// Never auto-open (manual / gesture open only).
    Never,
    /// Only Bluetooth connects open Home; USB-only pads are ignored for open.
    /// Close waits until every pad is gone (a BT→USB switch keeps Home up).
    Bluetooth,
    /// Any controller connect opens Home (default).
    #[default]
    Any,
}

impl HomeAutoOpen {
    /// Whether connects can auto-open at all.
    pub fn auto_opens(self) -> bool {
        !matches!(self, Self::Never)
    }

    /// Whether USB pads count toward open/close presence.
    pub fn includes_usb(self) -> bool {
        matches!(self, Self::Any)
    }

    /// Next option, wrapping around (Cross cycles infinitely).
    pub fn next(self) -> Self {
        match self {
            Self::Never => Self::Bluetooth,
            Self::Bluetooth => Self::Any,
            Self::Any => Self::Never,
        }
    }

    /// Previous option, wrapping around.
    pub fn prev(self) -> Self {
        match self {
            Self::Never => Self::Any,
            Self::Bluetooth => Self::Never,
            Self::Any => Self::Bluetooth,
        }
    }

    /// Short display label for the single-option viewport.
    pub fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Bluetooth => "When a Bluetooth controller connects",
            Self::Any => "When any controller connects",
        }
    }
}

impl std::fmt::Display for HomeAutoOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// All modes in cycle/menu order.
pub const AUTO_OPEN_MODES: [HomeAutoOpen; 3] = [
    HomeAutoOpen::Never,
    HomeAutoOpen::Bluetooth,
    HomeAutoOpen::Any,
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImmersiveLayout {
    #[default]
    Vertical,
    Horizontal,
}

impl ImmersiveLayout {
    pub fn cycle(self) -> Self {
        match self {
            Self::Vertical => Self::Horizontal,
            Self::Horizontal => Self::Vertical,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Vertical => "Vertical",
            Self::Horizontal => "Horizontal",
        }
    }
}

pub const IMMERSIVE_LAYOUT_MODES: [ImmersiveLayout; 2] =
    [ImmersiveLayout::Vertical, ImmersiveLayout::Horizontal];

/// How the launcher restores the game highlight (game axis only;
/// controller selection persistence is out of scope and never gated).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherSelectionMode {
    /// Match the stored `play_key` (default; survives reorders).
    #[default]
    ByGame,
    /// Clamp the stored row index (`index.min(len - 1)`).
    ByPosition,
}

impl LauncherSelectionMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::ByGame => Self::ByPosition,
            Self::ByPosition => Self::ByGame,
        }
    }
    pub fn next(self) -> Self {
        self.cycle()
    }
    pub fn prev(self) -> Self {
        self.cycle()
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::ByGame => "By game",
            Self::ByPosition => "By position",
        }
    }
}

impl std::fmt::Display for LauncherSelectionMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

pub const SELECTION_MODES: [LauncherSelectionMode; 2] = [
    LauncherSelectionMode::ByGame,
    LauncherSelectionMode::ByPosition,
];

/// Immersive position-rail visibility.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavbarVisibility {
    /// Auto-hide after 2s idle (default).
    #[default]
    WhenNavigating,
    /// Rail stays pinned visible; the hide timer is skipped.
    AlwaysOn,
}

impl NavbarVisibility {
    pub fn cycle(self) -> Self {
        match self {
            Self::WhenNavigating => Self::AlwaysOn,
            Self::AlwaysOn => Self::WhenNavigating,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::WhenNavigating => "When navigating",
            Self::AlwaysOn => "Always on",
        }
    }
}

pub const NAVBAR_MODES: [NavbarVisibility; 2] =
    [NavbarVisibility::WhenNavigating, NavbarVisibility::AlwaysOn];

/// Launcher reduce-motion preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReducedMotion {
    /// Follow the OS "Show animations" toggle (default).
    #[default]
    System,
    /// Always skip movement animations (keep opacity fades).
    On,
    /// Always animate, ignoring the OS toggle.
    Off,
}

impl ReducedMotion {
    pub fn cycle(self) -> Self {
        match self {
            Self::System => Self::On,
            Self::On => Self::Off,
            Self::Off => Self::System,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

pub const REDUCED_MOTION_MODES: [ReducedMotion; 3] =
    [ReducedMotion::System, ReducedMotion::On, ReducedMotion::Off];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default = "default_true")]
    pub notify_low: bool,
    #[serde(default = "default_true")]
    pub notify_charged: bool,
    #[serde(default = "default_true")]
    pub notify_connect: bool,
    #[serde(default = "default_true")]
    pub notify_disconnect: bool,
    #[serde(default = "default_low_battery_percent")]
    pub low_battery_percent: u8,
    #[serde(default)]
    pub toast_position: ToastPosition,
    /// Toast card opacity percent (whole card). 100 is fully opaque;
    /// the default reproduces the shipped glass look (fill ≈ 0.6,
    /// text/rail/ring fully opaque).
    #[serde(default = "default_toast_opacity")]
    pub toast_opacity: u8,
    /// Show a "running in the tray" toast on manual starts (default on).
    /// Login (autostart) launches stay quiet.
    #[serde(default = "default_true")]
    pub notify_startup: bool,
    /// Keep the Settings window above other windows (default on).
    /// Off restores a normal window; toasts may then starve its presents.
    #[serde(default = "default_true")]
    pub configure_always_on_top: bool,
    /// Check GitHub releases for a newer version at boot (default on).
    /// The manual check in Settings → System → Version always runs.
    #[serde(default = "default_true")]
    pub update_boot_check: bool,
    #[serde(default)]
    pub spectrum: BatterySpectrum,
    /// Opt-in local charge/play duration analytics (default off).
    #[serde(default)]
    pub analytics_enabled: bool,
    /// Drive DualSense lightbar from battery spectrum (default on).
    #[serde(default = "default_true")]
    pub lightbar_enabled: bool,
    /// Open the launcher launcher on 0→1 connect / reopen gesture (default on).
    /// Master switch: when off, Home never opens.
    #[serde(default = "default_true")]
    pub home_enabled: bool,
    /// Automatically open Home when a controller connects.
    /// `never` disables it (gesture / manual open still work);
    /// `bluetooth` ignores USB pads for open and close; `any` counts every
    /// controller (default).
    #[serde(default)]
    pub home_auto_open: HomeAutoOpen,
    /// Show the clock widget at the top while the launcher is visible (default on).
    #[serde(default = "default_true")]
    pub launcher_clock_enabled: bool,
    /// Immersive idle dim after this many seconds (default 30). Snapped to idle steps.
    #[serde(default = "default_launcher_inactive_secs")]
    pub launcher_inactive_secs: u32,
    /// Immersive sleep (full black) after this many seconds (default 120). Snapped to sleep steps.
    #[serde(default = "default_launcher_sleep_secs")]
    pub launcher_sleep_secs: u32,
    /// Idle-mode black overlay percent 0–100 (default 50). Sleep is always 100%.
    #[serde(default = "default_launcher_inactive_dim_percent")]
    pub launcher_inactive_dim_percent: u8,
    /// Reopen chord while a pad is connected.
    /// Always forced to PS on load/save; custom chords are no longer honored.
    #[serde(default = "default_gesture")]
    pub launcher_gesture: Vec<GestureControl>,
    /// Standalone app-install download cap in KB/s (`0` = unlimited).
    /// Home Settings owns the control; every managed-app installer shares the
    /// live policy.
    #[serde(default)]
    pub apps_download_limit_kbps: u32,
    /// Play UI cues while navigating the UI (default on).
    #[serde(default = "default_true")]
    pub ui_sounds_enabled: bool,
    /// Master volume for UI sounds (0–100, default 60).
    #[serde(default = "default_ui_sound_volume")]
    pub ui_sound_volume: u8,
    /// Play DualSense rumble cues while navigating the UI (default on).
    #[serde(default = "default_true")]
    pub ui_haptics_enabled: bool,
    /// Master strength for UI haptic cues (0–100, default 60).
    #[serde(default = "default_ui_haptics_strength")]
    pub ui_haptics_strength: u8,
    /// Launcher games list sort (default last played).
    #[serde(default)]
    pub games_sort_mode: GamesSortMode,
    /// Show owned-but-uninstalled Steam games in the launcher and the
    /// edit checklist (default off). `None` means the user never set it —
    /// new installs and pre-1.7.1 files alike — so unset always follows the
    /// current default; `Some` is an explicit choice and wins. Skipped on
    /// save while unset so a mere save never fabricates a choice. Old files
    /// that already carry a bool keep it (`false` was always explicit;
    /// `true` may be a saved default, kept on conservatively).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_bool"
    )]
    pub show_uninstalled_games: Option<bool>,
    /// Remember the launcher game highlight across shell restarts.
    /// Hidden feature, always off: no UI exposes it and `normalize` forces
    /// it off on load. Off keeps the clamped index and never re-pins by key.
    /// Game axis only; the controller axis is never gated.
    #[serde(default)]
    pub launcher_selection_persist: bool,
    /// How the game highlight restores when persistence is on (default by game).
    #[serde(default)]
    pub launcher_selection_mode: LauncherSelectionMode,
    /// Controllers slide: include remembered disconnected pads (default off).
    #[serde(default)]
    pub show_all_controllers: bool,
    #[serde(default)]
    pub launcher_immersive_layout: ImmersiveLayout,
    /// Immersive position-rail visibility (default hides after 2s idle).
    #[serde(default)]
    pub launcher_navbar: NavbarVisibility,
    /// Launcher movement animations (default follows the OS toggle).
    #[serde(default)]
    pub reduced_motion: ReducedMotion,
    /// Throttle immersive Launcher to anim-driven frames only (default off = always 60Hz).
    /// When on, an idle immersive Launcher subscribes to no `LauncherFrame` tick;
    /// backdrop ken-burns freeze until input/nav/art wakes frames.
    #[serde(default)]
    pub perf_throttle_immersive: bool,
    /// Renderer antialiasing (default on). Boot-only: applies on restart.
    #[serde(default = "default_true")]
    pub perf_antialiasing: bool,
    /// Vsync present mode (default on). Boot-only: applies on restart.
    #[serde(default = "default_true")]
    pub perf_vsync: bool,
    #[serde(default)]
    pub extra_steam_paths: Vec<std::path::PathBuf>,
    /// Default OSK delivery for universal sessions (default buffered:
    /// type into the card, commit explicitly). Immediate sends every key
    /// to the pre-shell app live.
    #[serde(default)]
    pub universal_input_default: OskDelivery,
    /// Per-app OSK delivery overrides, keyed by lowercase exe basename
    /// (e.g. `"eldenring.exe"`), most-recent-first, capped. Set from the
    /// in-card R3 toggle; managed in Home Settings → Text input.
    #[serde(default)]
    pub universal_input_apps: Vec<AppInputOverride>,
}

/// One per-app OSK delivery override. See [`Prefs::universal_input_apps`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInputOverride {
    /// Lowercase exe basename the override applies to.
    pub exe: String,
    pub mode: OskDelivery,
}

/// Cap for [`Prefs::universal_input_apps`]: keeps prefs small while the R3
/// toggle accumulates games. Most-recent-first; overflow drops the tail.
pub const MAX_OSK_APP_OVERRIDES: usize = 64;

impl Prefs {
    /// Effective universal delivery for `exe` (lowercase basename, if the
    /// foreground app could be resolved): per-app override, else the global
    /// default.
    pub fn resolve_osk_delivery(&self, exe: Option<&str>) -> OskDelivery {
        exe.and_then(|exe| {
            self.universal_input_apps
                .iter()
                .find(|entry| entry.exe == exe)
                .map(|entry| entry.mode)
        })
        .unwrap_or(self.universal_input_default)
    }

    /// Record a per-app override (R3 toggle / Settings). Normalizes the key,
    /// dedupes, moves it to the front, and caps the list.
    pub fn set_app_osk_delivery(&mut self, exe: &str, mode: OskDelivery) {
        let key = exe.to_ascii_lowercase();
        self.universal_input_apps.retain(|entry| entry.exe != key);
        self.universal_input_apps
            .insert(0, AppInputOverride { exe: key, mode });
        self.universal_input_apps.truncate(MAX_OSK_APP_OVERRIDES);
    }

    /// Drop every per-app override (Home Settings → Text input).
    pub fn clear_app_osk_overrides(&mut self) {
        self.universal_input_apps.clear();
    }
}

fn default_true() -> bool {
    true
}

/// Deserialize an optional bool that older files may carry as a bare bool:
/// missing → `None` (via `#[serde(default)]`, this fn is never called),
/// `null` → `None`, `true`/`false` → `Some`.
fn de_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OptBool;
    impl<'de> serde::de::Visitor<'de> for OptBool {
        type Value = Option<bool>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a bool or null")
        }
        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }
        fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
        where
            D2: serde::Deserializer<'de>,
        {
            serde::Deserialize::deserialize(deserializer)
        }
        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(v))
        }
    }
    deserializer.deserialize_option(OptBool)
}

fn default_low_battery_percent() -> u8 {
    LOW_BATTERY_PERCENT
}

fn default_toast_opacity() -> u8 {
    TOAST_OPACITY_DEFAULT
}

fn default_ui_sound_volume() -> u8 {
    60
}

fn default_ui_haptics_strength() -> u8 {
    60
}

fn default_launcher_inactive_secs() -> u32 {
    30
}

fn default_launcher_sleep_secs() -> u32 {
    120
}

fn default_launcher_inactive_dim_percent() -> u8 {
    50
}

/// Allowed immersive idle timeouts (seconds): 5s, 15s, 30s, 1m, 2m, 3m, 5m, 10m.
pub const LAUNCHER_IDLE_SECS_STEPS: &[u32] = &[5, 15, 30, 60, 120, 180, 300, 600];
/// Allowed immersive sleep timeouts (seconds): 1m–5m like idle, then 5m gaps to 60m.
pub const LAUNCHER_SLEEP_SECS_STEPS: &[u32] = &[
    60, 120, 180, 300, 600, 900, 1_200, 1_500, 1_800, 2_100, 2_400, 2_700, 3_000, 3_300, 3_600,
];

pub fn clamp_low_battery_percent(value: u8) -> u8 {
    let clamped = value.clamp(LOW_BATTERY_PERCENT_MIN, LOW_BATTERY_PERCENT_MAX);
    // Floor to the greatest observable mid-point ≤ clamped (preserves fire points
    // for legacy prefs like 10/20/30/40 that DualSense never reports).
    LOW_BATTERY_OBSERVABLE
        .iter()
        .copied()
        .rev()
        .find(|&p| p <= clamped)
        .unwrap_or(LOW_BATTERY_PERCENT_MIN)
}

pub fn clamp_ui_sound_volume(value: u8) -> u8 {
    value.min(100)
}

/// Clamp the toast opacity slider into its allowed range.
pub fn clamp_toast_opacity(value: u8) -> u8 {
    value.clamp(TOAST_OPACITY_MIN, TOAST_OPACITY_MAX)
}

pub fn clamp_ui_haptics_strength(value: u8) -> u8 {
    value.min(100)
}

pub fn clamp_launcher_inactive_dim_percent(value: u8) -> u8 {
    value.min(100)
}

/// Snap `value` to the nearest entry in a sorted ascending step table.
/// Ties prefer the shorter timeout.
pub fn snap_to_secs_steps(value: u32, steps: &[u32]) -> u32 {
    let Some(&first) = steps.first() else {
        return value;
    };
    let mut best = first;
    let mut best_dist = value.abs_diff(first);
    for &step in steps.iter().skip(1) {
        let dist = value.abs_diff(step);
        if dist < best_dist || (dist == best_dist && step < best) {
            best = step;
            best_dist = dist;
        }
    }
    best
}

/// Index of `secs` in `steps`, or nearest step index.
pub fn secs_step_index(secs: u32, steps: &[u32]) -> usize {
    let snapped = snap_to_secs_steps(secs, steps);
    steps.iter().position(|&s| s == snapped).unwrap_or(0)
}

/// Format a timeout for Settings labels (`5 seconds`, `3 minutes`).
pub fn format_timeout_duration(secs: u32) -> String {
    if secs < 60 {
        if secs == 1 {
            "1 second".into()
        } else {
            format!("{secs} seconds")
        }
    } else {
        let mins = secs / 60;
        if mins == 1 {
            "1 minute".into()
        } else {
            format!("{mins} minutes")
        }
    }
}

/// Earliest allowed sleep step that is strictly after `idle_secs` (one breakpoint ahead).
pub fn min_sleep_secs_for_idle(idle_secs: u32) -> u32 {
    let idle = snap_to_secs_steps(idle_secs, LAUNCHER_IDLE_SECS_STEPS);
    LAUNCHER_SLEEP_SECS_STEPS
        .iter()
        .copied()
        .find(|&s| s > idle)
        .unwrap_or(*LAUNCHER_SLEEP_SECS_STEPS.last().unwrap_or(&idle))
}

/// Clamp idle/sleep to allowed steps; sleep is always at least one breakpoint ahead of idle.
pub fn clamp_launcher_idle_timeouts(idle_secs: u32, sleep_secs: u32) -> (u32, u32) {
    let idle = snap_to_secs_steps(idle_secs, LAUNCHER_IDLE_SECS_STEPS);
    let min_sleep = min_sleep_secs_for_idle(idle);
    let sleep = snap_to_secs_steps(sleep_secs, LAUNCHER_SLEEP_SECS_STEPS).max(min_sleep);
    (idle, sleep)
}

/// True when the live renderer prefs differ from the boot values, i.e. the UI
/// must reload to apply them (AA/vsync are boot-only iced settings).
pub fn renderer_restart_needed(
    cur_aa: bool,
    cur_vsync: bool,
    boot_aa: bool,
    boot_vsync: bool,
) -> bool {
    cur_aa != boot_aa || cur_vsync != boot_vsync
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            notify_low: true,
            notify_charged: true,
            notify_connect: true,
            notify_disconnect: true,
            low_battery_percent: LOW_BATTERY_PERCENT,
            toast_position: ToastPosition::default(),
            toast_opacity: default_toast_opacity(),
            notify_startup: true,
            configure_always_on_top: true,
            update_boot_check: true,
            spectrum: BatterySpectrum::default_spectrum(),
            analytics_enabled: false,
            lightbar_enabled: true,
            home_enabled: true,
            home_auto_open: HomeAutoOpen::Any,
            launcher_clock_enabled: true,
            launcher_inactive_secs: default_launcher_inactive_secs(),
            launcher_sleep_secs: default_launcher_sleep_secs(),
            launcher_inactive_dim_percent: default_launcher_inactive_dim_percent(),
            launcher_gesture: default_gesture(),
            apps_download_limit_kbps: 0,
            ui_sounds_enabled: true,
            ui_sound_volume: default_ui_sound_volume(),
            ui_haptics_enabled: true,
            ui_haptics_strength: default_ui_haptics_strength(),
            games_sort_mode: GamesSortMode::default(),
            show_uninstalled_games: None,
            // Hidden feature: selection persistence is always off (no UI).
            // `normalize` forces it off so older prefs files converge too.
            launcher_selection_persist: false,
            launcher_selection_mode: LauncherSelectionMode::default(),
            show_all_controllers: false,
            launcher_immersive_layout: ImmersiveLayout::default(),
            launcher_navbar: NavbarVisibility::default(),
            reduced_motion: ReducedMotion::default(),
            perf_throttle_immersive: false,
            perf_antialiasing: true,
            perf_vsync: true,
            extra_steam_paths: Vec::new(),
            universal_input_default: OskDelivery::default(),
            universal_input_apps: Vec::new(),
        }
    }
}

impl Prefs {
    pub fn load() -> Self {
        let path = prefs_path();
        let Ok(bytes) = fs::read(&path) else {
            return Self::default();
        };
        let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(&bytes) else {
            app_log::warn(format!(
                "failed to parse prefs at {}: not a JSON object; using defaults",
                path.display()
            ));
            return Self::default();
        };
        match serde_json::from_value::<Prefs>(Value::Object(root)) {
            Ok(mut prefs) => {
                prefs.normalize();
                prefs
            }
            Err(err) => {
                app_log::warn(format!(
                    "failed to parse prefs at {}: {err}; using defaults",
                    path.display()
                ));
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let path = prefs_path();
        // Rewrite stale custom / empty chords as PS on disk.
        let mut prefs = self.clone();
        prefs.launcher_gesture = default_gesture();
        crate::persist::store::save_pretty("prefs", &path, &prefs);
    }

    /// Clamp numeric prefs, force the reopen chord to PS, and force the
    /// hidden selection-persistence feature off.
    pub fn normalized(mut self) -> Self {
        self.normalize();
        self
    }

    /// Effective show-uninstalled state: an explicit user choice wins,
    /// unset follows the current default (off).
    pub fn show_uninstalled_games_enabled(&self) -> bool {
        self.show_uninstalled_games.unwrap_or(false)
    }

    /// Clamp numeric prefs, force the reopen chord to PS, and force the
    /// hidden selection-persistence feature off.
    fn normalize(&mut self) {
        self.low_battery_percent = clamp_low_battery_percent(self.low_battery_percent);
        self.toast_opacity = clamp_toast_opacity(self.toast_opacity);
        self.ui_sound_volume = clamp_ui_sound_volume(self.ui_sound_volume);
        self.ui_haptics_strength = clamp_ui_haptics_strength(self.ui_haptics_strength);
        self.launcher_inactive_dim_percent =
            clamp_launcher_inactive_dim_percent(self.launcher_inactive_dim_percent);
        let (inactive, sleep) =
            clamp_launcher_idle_timeouts(self.launcher_inactive_secs, self.launcher_sleep_secs);
        self.launcher_inactive_secs = inactive;
        self.launcher_sleep_secs = sleep;
        self.launcher_gesture = default_gesture();
        self.launcher_selection_persist = false;
    }
}

fn prefs_path() -> PathBuf {
    crate::persist::paths::data_dir().join("prefs.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_prefs_default_to_bottom_center() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"notify_low":true,"notify_charged":true,"notify_connect":true}"#,
        )
        .unwrap();
        assert_eq!(prefs.toast_position, ToastPosition::BottomCenter);
        assert!(prefs.notify_disconnect);
        assert_eq!(prefs.low_battery_percent, LOW_BATTERY_PERCENT);
        assert!(!prefs.analytics_enabled);
        assert!(prefs.lightbar_enabled);
        assert!(prefs.home_enabled);
        assert_eq!(prefs.launcher_gesture, default_gesture());
    }

    #[test]
    fn older_prefs_default_analytics_off() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"notify_low":true,"notify_charged":true,"notify_connect":true,"notify_disconnect":true}"#,
        )
        .unwrap();
        assert!(!prefs.analytics_enabled);
        assert!(prefs.lightbar_enabled);
    }

    #[test]
    fn older_prefs_default_launcher_on_with_default_gesture() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"notify_low":true,"notify_charged":true,"notify_connect":true,"notify_disconnect":true}"#,
        )
        .unwrap();
        assert!(prefs.home_enabled);
        assert_eq!(prefs.launcher_gesture, default_gesture());
    }

    #[test]
    fn empty_gesture_list_normalizes_to_ps() {
        let mut prefs: Prefs =
            serde_json::from_str(r#"{"home_enabled":true,"launcher_gesture":[]}"#).unwrap();
        assert!(prefs.launcher_gesture.is_empty());
        prefs.normalize();
        assert_eq!(prefs.launcher_gesture, default_gesture());
    }

    #[test]
    fn custom_gesture_normalizes_to_ps() {
        let mut prefs: Prefs =
            serde_json::from_str(r#"{"home_enabled":true,"launcher_gesture":["l2","r2"]}"#)
                .unwrap();
        assert_ne!(prefs.launcher_gesture, default_gesture());
        prefs.normalize();
        assert_eq!(prefs.launcher_gesture, default_gesture());
    }

    #[test]
    fn older_prefs_default_ui_sounds_on() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"home_enabled":true,"launcher_gesture":["ps"]}"#).unwrap();
        assert!(prefs.ui_sounds_enabled);
        assert_eq!(prefs.ui_sound_volume, 60);
    }

    #[test]
    fn older_prefs_default_ui_haptics_on() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"home_enabled":true,"launcher_gesture":["ps"]}"#).unwrap();
        assert!(prefs.ui_haptics_enabled);
        assert_eq!(prefs.ui_haptics_strength, 60);
    }

    #[test]
    fn clamp_ui_sound_volume_bounds() {
        assert_eq!(clamp_ui_sound_volume(0), 0);
        assert_eq!(clamp_ui_sound_volume(60), 60);
        assert_eq!(clamp_ui_sound_volume(100), 100);
        assert_eq!(clamp_ui_sound_volume(255), 100);
    }

    #[test]
    fn clamp_ui_haptics_strength_bounds() {
        assert_eq!(clamp_ui_haptics_strength(0), 0);
        assert_eq!(clamp_ui_haptics_strength(60), 60);
        assert_eq!(clamp_ui_haptics_strength(100), 100);
        assert_eq!(clamp_ui_haptics_strength(255), 100);
    }

    #[test]
    fn older_prefs_default_toast_opacity_startup_and_on_top() {
        let prefs: Prefs = serde_json::from_str(r#"{"notify_low":true}"#).unwrap();
        assert_eq!(prefs.toast_opacity, TOAST_OPACITY_DEFAULT);
        assert!(prefs.notify_startup);
        assert!(prefs.configure_always_on_top);
        assert!(prefs.update_boot_check);
    }

    #[test]
    fn clamp_toast_opacity_bounds() {
        assert_eq!(clamp_toast_opacity(0), TOAST_OPACITY_MIN);
        assert_eq!(clamp_toast_opacity(50), 50);
        assert_eq!(clamp_toast_opacity(255), TOAST_OPACITY_MAX);
    }

    #[test]
    fn clamp_low_battery_percent_bounds() {
        assert_eq!(clamp_low_battery_percent(0), LOW_BATTERY_PERCENT_MIN);
        assert_eq!(clamp_low_battery_percent(5), 5);
        assert_eq!(clamp_low_battery_percent(10), 5);
        assert_eq!(clamp_low_battery_percent(15), 15);
        assert_eq!(clamp_low_battery_percent(20), 15);
        assert_eq!(clamp_low_battery_percent(25), 25);
        assert_eq!(clamp_low_battery_percent(35), 35);
        assert_eq!(clamp_low_battery_percent(45), LOW_BATTERY_PERCENT_MAX);
        assert_eq!(clamp_low_battery_percent(50), LOW_BATTERY_PERCENT_MAX);
        assert_eq!(clamp_low_battery_percent(99), LOW_BATTERY_PERCENT_MAX);
    }

    #[test]
    fn legacy_spectrum_fields_migrate_on_load() {
        let prefs: Prefs = serde_json::from_str(
            r#"{"notify_low":true,"notify_charged":true,"notify_connect":true,"spectrum":{"full":{"r":1,"g":2,"b":3},"mid":{"r":4,"g":5,"b":6},"empty":{"r":7,"g":8,"b":9}}}"#,
        )
        .unwrap();
        assert_eq!(prefs.spectrum.stops.len(), 3);
        assert_eq!(prefs.spectrum.stops[0].percent, 100);
        let encoded = serde_json::to_value(&prefs.spectrum).unwrap();
        assert!(encoded.get("stops").is_some());
        assert!(encoded.get("full").is_none());
    }

    #[test]
    fn toast_position_uses_stable_snake_case_names() {
        assert_eq!(
            serde_json::to_string(&ToastPosition::BottomLeft).unwrap(),
            r#""bottom_left""#
        );
        assert_eq!(
            serde_json::to_string(&ToastPosition::TopCenter).unwrap(),
            r#""top_center""#
        );
        assert_eq!(
            serde_json::to_string(&ToastPosition::BottomCenter).unwrap(),
            r#""bottom_center""#
        );
    }

    #[test]
    fn games_sort_mode_cycles_and_defaults() {
        assert_eq!(GamesSortMode::default(), GamesSortMode::LastPlayed);
        assert_eq!(
            GamesSortMode::LastPlayed.cycle(),
            GamesSortMode::Alphabetical
        );
        assert_eq!(
            GamesSortMode::Alphabetical.cycle(),
            GamesSortMode::LastPlayed
        );
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.games_sort_mode, GamesSortMode::LastPlayed);
    }

    #[test]
    fn older_prefs_default_show_all_controllers_off() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.show_all_controllers);
    }

    #[test]
    fn apps_download_limit_defaults_and_round_trips() {
        let prefs = prefs_from_json("{}");
        assert_eq!(prefs.apps_download_limit_kbps, 0);
        let current = prefs_from_json(r#"{"apps_download_limit_kbps":5120}"#);
        assert_eq!(current.apps_download_limit_kbps, 5120);
        let json = serde_json::to_string(&current).unwrap();
        assert!(json.contains("\"apps_download_limit_kbps\""));
    }

    #[test]
    fn older_prefs_default_selection_persist_off_by_game() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.launcher_selection_persist);
        assert_eq!(prefs.launcher_selection_mode, LauncherSelectionMode::ByGame);
        assert_eq!(
            Prefs::default().launcher_selection_mode,
            LauncherSelectionMode::ByGame
        );
    }

    #[test]
    fn selection_mode_cycles_and_labels() {
        assert_eq!(
            LauncherSelectionMode::ByGame.cycle(),
            LauncherSelectionMode::ByPosition
        );
        assert_eq!(
            LauncherSelectionMode::ByPosition.cycle(),
            LauncherSelectionMode::ByGame
        );
        assert_eq!(
            LauncherSelectionMode::ByGame.next(),
            LauncherSelectionMode::ByPosition
        );
        assert_eq!(
            LauncherSelectionMode::ByPosition.prev(),
            LauncherSelectionMode::ByGame
        );
        assert_eq!(LauncherSelectionMode::ByGame.label(), "By game");
        assert_eq!(LauncherSelectionMode::ByPosition.label(), "By position");
        assert_eq!(
            serde_json::to_string(&LauncherSelectionMode::ByGame).unwrap(),
            r#""by_game""#
        );
        assert_eq!(
            serde_json::to_string(&LauncherSelectionMode::ByPosition).unwrap(),
            r#""by_position""#
        );
        for mode in SELECTION_MODES {
            let encoded = serde_json::to_string(&mode).unwrap();
            let decoded: LauncherSelectionMode = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, mode);
        }
    }

    #[test]
    fn selection_persist_is_always_off() {
        // Raw files may still carry `true`; `normalize` (load path) forces it off.
        let prefs: Prefs = serde_json::from_str(r#"{"launcher_selection_persist":false}"#).unwrap();
        assert!(!prefs.launcher_selection_persist);
        let prefs: Prefs = serde_json::from_str::<Prefs>(r#"{"launcher_selection_persist":true}"#)
            .unwrap()
            .normalized();
        assert!(!prefs.launcher_selection_persist);
        let prefs: Prefs =
            serde_json::from_str(r#"{"launcher_selection_mode":"by_position"}"#).unwrap();
        assert!(!prefs.launcher_selection_persist);
        assert_eq!(
            prefs.launcher_selection_mode,
            LauncherSelectionMode::ByPosition
        );
    }

    #[test]
    fn older_prefs_default_immersive_idle_timeouts() {
        let prefs: Prefs =
            serde_json::from_str(r#"{"home_enabled":true,"launcher_gesture":["ps"]}"#).unwrap();
        assert_eq!(prefs.launcher_inactive_secs, 30);
        assert_eq!(prefs.launcher_sleep_secs, 120);
        assert_eq!(prefs.launcher_inactive_dim_percent, 50);
    }

    #[test]
    fn clamp_launcher_idle_timeouts_orders_and_bounds() {
        assert_eq!(clamp_launcher_idle_timeouts(30, 180), (30, 180));
        // Sleep must be ≥ one sleep breakpoint ahead of idle (2m → 3m).
        assert_eq!(clamp_launcher_idle_timeouts(120, 60), (120, 180));
        assert_eq!(clamp_launcher_idle_timeouts(120, 120), (120, 180));
        assert_eq!(clamp_launcher_idle_timeouts(0, 10), (5, 60));
        assert_eq!(min_sleep_secs_for_idle(600), 900);
        assert_eq!(clamp_launcher_idle_timeouts(9_999, 9_999), (600, 3_600));
        assert_eq!(snap_to_secs_steps(20, LAUNCHER_IDLE_SECS_STEPS), 15);
        assert_eq!(snap_to_secs_steps(45, LAUNCHER_IDLE_SECS_STEPS), 30);
        assert_eq!(snap_to_secs_steps(90, LAUNCHER_SLEEP_SECS_STEPS), 60);
        assert_eq!(clamp_launcher_inactive_dim_percent(30), 30);
        assert_eq!(clamp_launcher_inactive_dim_percent(255), 100);
    }

    #[test]
    fn format_timeout_duration_units() {
        assert_eq!(format_timeout_duration(5), "5 seconds");
        assert_eq!(format_timeout_duration(1), "1 second");
        assert_eq!(format_timeout_duration(60), "1 minute");
        assert_eq!(format_timeout_duration(180), "3 minutes");
    }

    /// Parse helper mirroring [`Prefs::load`] (minus the filesystem read).
    fn prefs_from_json(json: &str) -> Prefs {
        let Value::Object(root) = serde_json::from_str(json).unwrap() else {
            panic!("expected object");
        };
        let mut prefs: Prefs = serde_json::from_value(Value::Object(root)).unwrap();
        prefs.normalize();
        prefs
    }

    #[test]
    fn start_auto_open_defaults_to_any() {
        let prefs = prefs_from_json("{}");
        assert!(prefs.home_enabled);
        assert_eq!(prefs.home_auto_open, HomeAutoOpen::Any);
        assert_eq!(Prefs::default().home_auto_open, HomeAutoOpen::Any);
        // Serializes as a plain string (single key, no legacy bool cruft).
        let value = serde_json::to_value(Prefs::default()).unwrap();
        assert_eq!(value["home_auto_open"], "any");
    }

    #[test]
    fn start_auto_open_modes_parse_and_persist() {
        for (raw, mode) in [
            ("never", HomeAutoOpen::Never),
            ("bluetooth", HomeAutoOpen::Bluetooth),
            ("any", HomeAutoOpen::Any),
        ] {
            let prefs = prefs_from_json(&format!(r#"{{"home_auto_open":{raw:?}}}"#));
            assert_eq!(prefs.home_auto_open, mode);
        }
    }

    #[test]
    fn start_auto_open_cycles_with_wrap_and_labels() {
        assert_eq!(HomeAutoOpen::Never.next(), HomeAutoOpen::Bluetooth);
        assert_eq!(HomeAutoOpen::Bluetooth.next(), HomeAutoOpen::Any);
        assert_eq!(HomeAutoOpen::Any.next(), HomeAutoOpen::Never);
        assert_eq!(HomeAutoOpen::Never.prev(), HomeAutoOpen::Any);
        assert_eq!(HomeAutoOpen::Any.prev(), HomeAutoOpen::Bluetooth);
        assert_eq!(HomeAutoOpen::Never.label(), "Never");
        assert_eq!(
            HomeAutoOpen::Bluetooth.label(),
            "When a Bluetooth controller connects"
        );
        assert_eq!(HomeAutoOpen::Any.label(), "When any controller connects");
        assert_eq!(
            HomeAutoOpen::Bluetooth.to_string(),
            "When a Bluetooth controller connects"
        );
        assert!(HomeAutoOpen::Any.auto_opens());
        assert!(HomeAutoOpen::Bluetooth.auto_opens());
        assert!(!HomeAutoOpen::Never.auto_opens());
        assert!(HomeAutoOpen::Any.includes_usb());
        assert!(!HomeAutoOpen::Bluetooth.includes_usb());
        assert!(!HomeAutoOpen::Never.includes_usb());
    }

    #[test]
    fn launcher_clock_defaults_on() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.launcher_clock_enabled);
        assert!(Prefs::default().launcher_clock_enabled);
        let prefs: Prefs = serde_json::from_str(r#"{"launcher_clock_enabled":false}"#).unwrap();
        assert!(!prefs.launcher_clock_enabled);
    }

    #[test]
    fn immersive_layout_round_trips_with_extra_steam_paths() {
        let prefs = Prefs {
            launcher_immersive_layout: ImmersiveLayout::Horizontal,
            extra_steam_paths: vec![PathBuf::from("/steam/extra")],
            ..Prefs::default()
        };
        let encoded = serde_json::to_string(&prefs).unwrap();
        let decoded: Prefs = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.launcher_immersive_layout,
            ImmersiveLayout::Horizontal
        );
        assert_eq!(
            decoded.extra_steam_paths,
            vec![PathBuf::from("/steam/extra")]
        );
    }

    #[test]
    fn older_prefs_default_to_vertical_layout_and_no_extra_paths() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.launcher_immersive_layout, ImmersiveLayout::Vertical);
        assert!(prefs.extra_steam_paths.is_empty());
        assert_eq!(
            Prefs::default().launcher_immersive_layout,
            ImmersiveLayout::Vertical
        );
        assert!(Prefs::default().extra_steam_paths.is_empty());
    }

    #[test]
    fn show_uninstalled_games_defaults_off_until_set() {
        // Unset (new installs and pre-toggle files) follows the default:
        // off. An explicit choice round-trips and survives a save.
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.show_uninstalled_games, None);
        assert!(!prefs.show_uninstalled_games_enabled());
        assert!(!Prefs::default().show_uninstalled_games_enabled());
        // Old files carrying a bare bool keep it (`false` was always an
        // explicit opt-out; `true` may be a saved default, kept on).
        let off: Prefs = serde_json::from_str(r#"{"show_uninstalled_games":false}"#).unwrap();
        assert_eq!(off.show_uninstalled_games, Some(false));
        assert!(!off.show_uninstalled_games_enabled());
        let on: Prefs = serde_json::from_str(r#"{"show_uninstalled_games":true}"#).unwrap();
        assert_eq!(on.show_uninstalled_games, Some(true));
        assert!(on.show_uninstalled_games_enabled());
        // Unset stays absent on disk (a save never fabricates a choice);
        // set values persist.
        let encoded = serde_json::to_string(&Prefs::default()).unwrap();
        assert!(!encoded.contains("show_uninstalled_games"));
        let chosen = Prefs {
            show_uninstalled_games: Some(true),
            ..Prefs::default()
        };
        let decoded: Prefs =
            serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert!(decoded.show_uninstalled_games_enabled());
    }

    #[test]
    fn navbar_visibility_round_trips() {
        let prefs = Prefs {
            launcher_navbar: NavbarVisibility::AlwaysOn,
            ..Prefs::default()
        };
        let encoded = serde_json::to_string(&prefs).unwrap();
        let decoded: Prefs = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.launcher_navbar, NavbarVisibility::AlwaysOn);
    }

    #[test]
    fn older_prefs_default_to_when_navigating_navbar() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.launcher_navbar, NavbarVisibility::WhenNavigating);
        assert_eq!(
            Prefs::default().launcher_navbar,
            NavbarVisibility::WhenNavigating
        );
        assert_eq!(
            NavbarVisibility::WhenNavigating.cycle(),
            NavbarVisibility::AlwaysOn
        );
        assert_eq!(
            NavbarVisibility::AlwaysOn.cycle(),
            NavbarVisibility::WhenNavigating
        );
        assert_eq!(NavbarVisibility::WhenNavigating.label(), "When navigating");
        assert_eq!(NavbarVisibility::AlwaysOn.label(), "Always on");
        assert_eq!(
            serde_json::to_string(&NavbarVisibility::WhenNavigating).unwrap(),
            r#""when_navigating""#
        );
        assert_eq!(
            serde_json::to_string(&NavbarVisibility::AlwaysOn).unwrap(),
            r#""always_on""#
        );
    }

    #[test]
    fn reduced_motion_round_trips() {
        let prefs = Prefs {
            reduced_motion: ReducedMotion::On,
            ..Prefs::default()
        };
        let encoded = serde_json::to_string(&prefs).unwrap();
        let decoded: Prefs = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.reduced_motion, ReducedMotion::On);
    }

    #[test]
    fn older_prefs_default_to_system_reduced_motion() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.reduced_motion, ReducedMotion::System);
        assert_eq!(Prefs::default().reduced_motion, ReducedMotion::System);
        assert_eq!(ReducedMotion::System.cycle(), ReducedMotion::On);
        assert_eq!(ReducedMotion::On.cycle(), ReducedMotion::Off);
        assert_eq!(ReducedMotion::Off.cycle(), ReducedMotion::System);
        assert_eq!(ReducedMotion::System.label(), "System");
        assert_eq!(ReducedMotion::On.label(), "On");
        assert_eq!(ReducedMotion::Off.label(), "Off");
        assert_eq!(
            serde_json::to_string(&ReducedMotion::System).unwrap(),
            r#""system""#
        );
        assert_eq!(
            serde_json::to_string(&ReducedMotion::On).unwrap(),
            r#""on""#
        );
        assert_eq!(
            serde_json::to_string(&ReducedMotion::Off).unwrap(),
            r#""off""#
        );
        // Every committed value round-trips through the modes table.
        for mode in REDUCED_MOTION_MODES {
            let encoded = serde_json::to_string(&mode).unwrap();
            let decoded: ReducedMotion = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, mode);
        }
    }

    #[test]
    fn perf_prefs_round_trip() {
        let prefs = Prefs {
            perf_throttle_immersive: true,
            perf_antialiasing: false,
            perf_vsync: false,
            ..Prefs::default()
        };
        let encoded = serde_json::to_string(&prefs).unwrap();
        let decoded: Prefs = serde_json::from_str(&encoded).unwrap();
        assert!(decoded.perf_throttle_immersive);
        assert!(!decoded.perf_antialiasing);
        assert!(!decoded.perf_vsync);
    }

    #[test]
    fn older_prefs_default_perf_flags() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.perf_throttle_immersive);
        assert!(prefs.perf_antialiasing);
        assert!(prefs.perf_vsync);
        assert!(!Prefs::default().perf_throttle_immersive);
        assert!(Prefs::default().perf_antialiasing);
        assert!(Prefs::default().perf_vsync);
    }

    #[test]
    fn renderer_restart_needed_only_on_boot_mismatch() {
        assert!(!renderer_restart_needed(true, true, true, true));
        assert!(renderer_restart_needed(false, true, true, true));
        assert!(renderer_restart_needed(true, false, true, true));
        assert!(renderer_restart_needed(false, false, true, true));
    }

    #[test]
    fn osk_delivery_defaults_to_buffered() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.universal_input_default, OskDelivery::Buffered);
        assert!(prefs.universal_input_apps.is_empty());
        assert_eq!(prefs.resolve_osk_delivery(None), OskDelivery::Buffered);
        assert_eq!(
            prefs.resolve_osk_delivery(Some("eldenring.exe")),
            OskDelivery::Buffered
        );
    }

    #[test]
    fn osk_delivery_overrides_resolve_and_persist() {
        let mut prefs = Prefs::default();
        prefs.set_app_osk_delivery("EldenRing.EXE", OskDelivery::Immediate);
        assert_eq!(
            prefs.resolve_osk_delivery(Some("eldenring.exe")),
            OskDelivery::Immediate
        );
        assert_eq!(
            prefs.resolve_osk_delivery(Some("other.exe")),
            OskDelivery::Buffered
        );
        // Re-setting moves the entry to the front without duplicating.
        prefs.set_app_osk_delivery("other.exe", OskDelivery::Buffered);
        prefs.set_app_osk_delivery("eldenring.exe", OskDelivery::Buffered);
        assert_eq!(prefs.universal_input_apps.len(), 2);
        assert_eq!(prefs.universal_input_apps[0].exe, "eldenring.exe");
        assert_eq!(
            prefs.resolve_osk_delivery(Some("eldenring.exe")),
            OskDelivery::Buffered
        );
        let encoded = serde_json::to_string(&prefs).unwrap();
        let decoded: Prefs = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.universal_input_apps, prefs.universal_input_apps);
        prefs.clear_app_osk_overrides();
        assert!(prefs.universal_input_apps.is_empty());
        assert_eq!(
            prefs.resolve_osk_delivery(Some("eldenring.exe")),
            OskDelivery::Buffered
        );
    }
}
