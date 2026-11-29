//! Single-threaded DualSense HID owner for the iced daemon.
//!
//! Owns **all** DualSense HID I/O: lightbar / battery poll / Identify / power-off /
//! rumble, plus short input reads published to a shared snapshot. The UI PadPoll path
//! only clones that snapshot — it never opens HID — so Identify cannot stall iced.
//!
//! **Lightbar writes never use the input cache handle.** Long-lived read handles on
//! Windows/DualSense often accept `write` with `Ok` without updating the bar.
//! SetRgb / Identify always drop the cached device, then open-write-close (claim-once
//! `LIGHT_OUT` only when needed); input sampling may reopen afterward.
//!
//! **Rumble uses a separate long-lived output handle** (not `write_rgb_exclusive`) so
//! start-nav pulses do not drop the input cache. Opens ranked DualSense collections
//! (same order as lightbar) and requests BT calibration once per rumble handle.
//! Poll / Shutdown drop all rumble handles; PowerOff drops only the target pad's
//! rumble + input handle so a sibling USB pad stays live. PowerOff waits for any
//! in-flight rumble pulse on the target to finish first (hold cue), then runs.
//!
//! Timing lines (grep `hid-worker:`) record enumerate / open / io / total.

use crate::controller::driver::{self, DRIVERS, RumbleBackend};
use crate::controller::dualsense::battery;
use crate::controller::dualsense::identity::{
    hid_serial, is_dualsense_device, is_dualsense_gamepad, is_storable_serial, product_name,
    resolve_device_identity,
};
use crate::controller::dualsense::lightbar::{
    self, ClaimStore, HidPhaseTiming, IDENTIFY_FLASH_COUNT, IDENTIFY_FLASH_MS, LOW_BATTERY_ORANGE,
    LOW_BATTERY_PULSE_GAP_MS, LOW_BATTERY_PULSE_ON_MS,
};
use crate::controller::hid::launch_paths::LaunchPaths;
use crate::controller::hid::policy::Policy;
use crate::controller::hid::poll::{
    self, POLL_LIVE_BATTERY_STALE, PRESENCE_INTERVAL, PRESENCE_INTERVAL_EMPTY,
};
use crate::controller::model::{Connection, ControllerKind, ControllerStatus, Links, Serial};
use crate::domain::color::{Rgb, SpectrumService};
use crate::domain::pad::{
    self as launcher_input, InputHub, NavReading, PadAction, PadId, PadInterpreterBank,
    ShortSampleOutcome, SnapshotMeta, SnapshotReason,
};
use crate::platform::app_log;
use crate::platform::host::Host;
use crate::{AppError, AppResult};
use hidapi::{BusType, HidApi, HidDevice};
use iced::futures::channel::oneshot;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const PULSE_SAMPLE_LOG_INTERVAL: Duration = Policy::DEFAULT.pulse_sample_log_interval;
const SLOW_CMD_LOG_MS: u128 = Policy::DEFAULT.slow_cmd_log_ms;
/// A pad with a pressed/held control inside this window is actively in use:
/// battery must come from that stream, never a blocking HID probe.
const ACTIVE_INPUT_WINDOW: Duration = Duration::from_secs(3);
/// Cold-idle presence heartbeat: how long the worker blocks when input is not
/// live and no output is pending. Refreshes the device list on timeout so
/// arrival still works on platforms without an OS watcher (macOS); watcher
/// hints (`RefreshPresence`) cover the fast path everywhere else. One
/// `refresh_devices` (~10ms) per 2s is ~40x cheaper than the old 50ms sample
/// loop it replaces — never sample here, battery comes from Poll on demand.
const COLD_PRESENCE_HEARTBEAT: Duration = Policy::DEFAULT.cold_heartbeat;
/// Active input wake ≈ one wired DualSense report (`bInterval` 4).
const ACTIVE_POLL: Duration = Policy::DEFAULT.active_poll;
/// While waiting for the next Identify flash, still sample this often.
const IDENTIFY_SAMPLE_POLL: Duration = Policy::DEFAULT.identify_sample_poll;
const IDENTIFY_WRITES: u32 = IDENTIFY_FLASH_COUNT * 2;
const SAMPLE_STALL_MS: u128 = Policy::DEFAULT.sample_stall_ms;
/// Consecutive sample timeouts before dropping a pad from the hot-path live map
/// (~200ms at [`ACTIVE_POLL`] / wired report interval). HID handle stays open.
const LIVE_SILENCE_TIMEOUTS: u32 = Policy::DEFAULT.live_silence_threshold;
/// Upper bound on hot enumeration deferral: force `refresh_devices()` at least
/// this often even while input is hot. Bounds the arrival blind window on every
/// OS (see notes/work/hot-enumeration-freeze.md); a routine refresh costs ~10ms.
pub const HOT_ENUM_MAX_DEFER: Duration = Policy::DEFAULT.hot_enum_max_defer;
/// Minimum gap between OS arrival-hint refreshes (burst collapse).
const REFRESH_HINT_THROTTLE: Duration = Policy::DEFAULT.refresh_hint_throttle;
/// Consecutive open failures before a path backs off (ghost-path churn guard).
const OPEN_BACKOFF_THRESHOLD: u32 = Policy::DEFAULT.open_backoff_threshold;
/// How long a backed-off path is skipped (re-probed sooner on list change).
const OPEN_BACKOFF_WINDOW: Duration = Policy::DEFAULT.open_backoff_window;
/// First probe-failure hold. Ghost HID nodes (listed but never readable) cost
/// ~1s per open, but a transient boot-time failure (a sleeping pad or a just-
/// woken BT link) must retry fast or presence/lightbar/auto-open lag by the
/// whole hold. Start at 1s and double from there.
const PROBE_BACKOFF_FIRST: Duration = Policy::DEFAULT.probe_backoff_first;
/// Probe backoff cap (further consecutive failures stay at this window).
const PROBE_BACKOFF_MAX: Duration = Policy::DEFAULT.probe_backoff_max;

/// Pure decision: is the last enumeration older than `max_age` (or never ran)?
fn refresh_overdue_at(last_refresh: Option<Instant>, now: Instant, max_age: Duration) -> bool {
    last_refresh.is_none_or(|at| now.saturating_duration_since(at) >= max_age)
}

/// Pure decision: a pad is actively used when a non-resting sample arrived
/// inside [`ACTIVE_INPUT_WINDOW`]. Active pads are never battery-probed.
fn pad_input_active_at(last_input_at: Option<Instant>, now: Instant) -> bool {
    last_input_at.is_some_and(|at| now.saturating_duration_since(at) < ACTIVE_INPUT_WINDOW)
}

/// Poll identity for one HID path. A real serial hint wins; serial-less
/// interfaces fall back to the path's previously resolved serial so a hot
/// poll can still report a pad that is only known from the sample loop.
fn poll_key_for_hint(hint: &str, resolved: Option<&Serial>) -> Option<Serial> {
    if is_storable_serial(hint) {
        Some(Serial::normalize(hint))
    } else {
        resolved.cloned()
    }
}

/// Pure decision: skip opening a path with `fails` consecutive failures as of
/// `last`, evaluated at `now`.
fn backoff_skip_at(fails: u32, last: Instant, now: Instant) -> bool {
    fails >= OPEN_BACKOFF_THRESHOLD && now.saturating_duration_since(last) < OPEN_BACKOFF_WINDOW
}

/// Exponential hold after `fails` consecutive full-probe failures:
/// 1s, 2s, 4s, 8s, 16s, 32s, ... capped at 5 minutes. The short first holds
/// keep boot-time presence discovery fast; only a persistent ghost reaches
/// the long windows.
fn probe_backoff_window(fails: u32) -> Duration {
    if fails == 0 {
        return Duration::ZERO;
    }
    let mut window = PROBE_BACKOFF_FIRST;
    for _ in 1..fails {
        window = window.saturating_mul(2).min(PROBE_BACKOFF_MAX);
        if window >= PROBE_BACKOFF_MAX {
            return PROBE_BACKOFF_MAX;
        }
    }
    window
}

/// Pure decision: is a path with `fails` failed probes still inside its hold?
fn probe_skip_at(fails: u32, last: Instant, now: Instant) -> bool {
    fails > 0 && now.saturating_duration_since(last) < probe_backoff_window(fails)
}

/// Cold-idle heartbeat: refresh soon when no handles are open (first connect
/// depends on it where no OS watcher runs), otherwise the hot-enumeration
/// heartbeat cap is plenty (App liveness polls refresh sooner anyway).
fn cold_heartbeat_timeout(devices_empty: bool) -> Duration {
    if devices_empty {
        COLD_PRESENCE_HEARTBEAT
    } else {
        HOT_ENUM_MAX_DEFER
    }
}

/// Pure check: an `input_hot` store only needs to wake the worker when the
/// value actually flips (steady-state subscription rebuilds must not spam
/// the command channel and defeat cold-idle blocking).
fn hot_store_wakes(previous: bool, next: bool) -> bool {
    previous != next
}

/// Pure cold-idle wait: a pending low-battery pulse deadline wins, otherwise
/// the presence heartbeat bounds the block; 1ms floor for clock skew.
fn idle_timeout_for(pulse_wake: Option<Instant>, devices_empty: bool, now: Instant) -> Duration {
    let heartbeat = cold_heartbeat_timeout(devices_empty);
    pulse_wake
        .map(|t| t.saturating_duration_since(now))
        .unwrap_or(heartbeat)
        .min(heartbeat)
        .max(Duration::from_millis(1))
}

/// Consecutive open failures per HID path (ghost devices linger in Windows
/// enumeration while un-openable: `open_device: file not found`).
struct OpenBackoff {
    fails: u32,
    last: Instant,
}

/// Consecutive **full-probe** (open + battery read) failures per HID path.
/// Separate from [`OpenBackoff`]: a ghost can open fine and still never stream
/// a battery report, and each probe costs ~1s of worker time.
struct ProbeBackoff {
    fails: u32,
    last: Instant,
}

enum HidCmd {
    Poll {
        previously: Vec<Serial>,
        reply: oneshot::Sender<AppResult<Vec<ControllerStatus>>>,
    },
    Identify {
        serial: Serial,
        percent: u8,
    },
    PowerOff {
        serial: Serial,
        /// USB is also present: turn the radio off but keep the pad.
        link_only: bool,
    },
    SetRgb {
        serial: Serial,
        color: Rgb,
    },
    /// Pulse DualSense motors; worker schedules a stop after `duration_ms`.
    Rumble {
        serial: Serial,
        right: u8,
        left: u8,
        duration_ms: u64,
    },
    /// Zero motors on every open rumble handle and drop them.
    RumbleStopAll,
    /// Replace the low-battery orange pulse target list (empty = stop pulsing).
    SetLowBatteryTargets {
        targets: Vec<(Serial, u8)>,
    },
    /// OS arrival/removal hint (device_watch): refresh the device list only.
    /// Sampling opens newcomers; session ticks pick up membership.
    RefreshPresence,
    /// Prompt the loop to re-evaluate without other work (e.g. `input_hot`
    /// flipped while cold-idle in a long heartbeat block). No HID I/O.
    Wake,
    Shutdown,
}

struct OpenDevice {
    device: HidDevice,
    is_bluetooth: bool,
    product: String,
    /// Driver family that claimed the HID node (dispatches battery/rumble).
    kind: ControllerKind,
    /// Consecutive [`ShortSampleOutcome::Timeout`] while this pad is sampled.
    /// Stored on the open handle so Identify-only sampling does not age other pads.
    silence_timeouts: u32,
}

/// After one sample timeout: new streak and whether the pad should leave `live_pads`.
fn advance_silence_streak(prev: u32) -> (u32, bool) {
    let next = prev.saturating_add(1);
    (next, next >= LIVE_SILENCE_TIMEOUTS)
}

fn open_device(
    device: HidDevice,
    is_bluetooth: bool,
    product: String,
    kind: ControllerKind,
) -> OpenDevice {
    OpenDevice {
        device,
        is_bluetooth,
        product,
        kind,
        silence_timeouts: 0,
    }
}

/// Keeps `HidApi` alive with per-serial open handles for **input** sampling.
/// Lightbar writes must not use these handles — see [`write_rgb_exclusive`].
struct DeviceCache {
    api: HidApi,
    devices: HashMap<Serial, OpenDevice>,
    last_enum_at: Option<Instant>,
    /// Last *actual* `refresh_devices()` (unlike `last_enum_at`, deferrals do
    /// not bump this). Drives the heartbeat cap while input is hot.
    last_refresh_at: Option<Instant>,
    /// Consecutive open failures per HID path; backed-off paths are skipped by
    /// the sampling open loop (pruned to the listed set on every refresh).
    /// Keyed by HID path (not serial) — filesystem-style identities stay `String`.
    open_backoff: HashMap<String, OpenBackoff>,
    /// Consecutive full-probe failures per HID path; poll skips these until the
    /// exponential window expires (pruned to the listed set on refresh).
    probe_backoff: HashMap<String, ProbeBackoff>,
    /// Throttles the per-poll `probe skip` diag line to once per 30s.
    last_probe_skip_log: Option<Instant>,
    /// HID path → serial resolved by opening the device. Some DualSense USB
    /// interfaces expose no serial-number string, so the hot poll path needs
    /// this to recognize an already-sampled pad without a full probe.
    resolved_paths: HashMap<String, Serial>,
    presence: Arc<Mutex<Vec<String>>>,
    launch_paths: LaunchPaths,
    launch_serials: Arc<Mutex<Vec<Serial>>>,
    spectrum: SpectrumService,
    claims: Arc<ClaimStore>,
}

/// Last battery + product label observed while sampling (hot path).
struct LivePadStatus {
    product: String,
    reading: battery::BatteryReading,
    /// Every link proven for this pad (USB + Bluetooth can both be up).
    links: Links,
    /// Driver family that produced the reading (dispatches status/rumble/power-off).
    kind: ControllerKind,
    /// When the reading was last confirmed (sample or poll read). Drives the
    /// incremental poll: fresh entries skip the blocking battery read.
    updated_at: Instant,
    /// Last non-resting sample (button/stick/dpad/trigger held). Active pads
    /// are never HID-probed; their battery comes from the input stream.
    last_input_at: Option<Instant>,
}

/// Snapshot tuple used by the incremental poll (product, reading, update
/// time, last input, family, proven links).
type LivePadSnapshot = (
    String,
    battery::BatteryReading,
    Instant,
    Option<Instant>,
    ControllerKind,
    Links,
);

/// Map a HID bus to the single-link connection it carries.
fn connection_for_bus(bus: BusType) -> Option<Connection> {
    match bus {
        BusType::Usb => Some(Connection::Usb),
        BusType::Bluetooth => Some(Connection::Bluetooth),
        _ => None,
    }
}

/// USB wins when both links exist: replace a cached Bluetooth input handle
/// as soon as a USB gamepad path for the same serial is enumerated.
fn should_upgrade_to_usb(held_is_bluetooth: bool, candidate_is_usb: bool) -> bool {
    held_is_bluetooth && candidate_is_usb
}

/// True when an enumerated gamepad path belongs to `serial`.
fn path_matches_serial(cache: &DeviceCache, path: &str, hint: &str, serial: &Serial) -> bool {
    poll_key_for_hint(hint, cache.resolved_serial_for_path(path)).as_ref() == Some(serial)
        || Serial::normalize(hint) == *serial
}

impl DeviceCache {
    fn new(
        presence: Arc<Mutex<Vec<String>>>,
        launch_serials: Arc<Mutex<Vec<Serial>>>,
        spectrum: SpectrumService,
        claims: Arc<ClaimStore>,
    ) -> AppResult<Self> {
        let api = HidApi::new()?;
        let mut cache = Self {
            api,
            devices: HashMap::new(),
            last_enum_at: None,
            last_refresh_at: None,
            open_backoff: HashMap::new(),
            probe_backoff: HashMap::new(),
            last_probe_skip_log: None,
            resolved_paths: HashMap::new(),
            presence,
            launch_paths: LaunchPaths::new(),
            launch_serials,
            spectrum,
            claims,
        };
        let _ = cache.refresh_device_list();
        Ok(cache)
    }

    fn queue_launch_serial(&self, serial: Serial) {
        if let Ok(mut guard) = self.launch_serials.lock() {
            guard.push(serial);
        }
    }

    /// Re-enumerate in place (does **not** reconstruct `HidApi`).
    fn refresh_device_list(&mut self) -> AppResult<()> {
        let _op = crate::controller::hid::diag::enter_op("hidapi_refresh");
        let started = Instant::now();
        crate::controller::hid::diag::diag_info("hid-diag: hidapi_refresh begin");
        self.api.refresh_devices()?;
        self.last_enum_at = Some(Instant::now());
        self.last_refresh_at = self.last_enum_at;
        let mut paths: Vec<String> = self
            .api
            .device_list()
            .filter(|d| driver::is_gamepad(d))
            .map(|d| d.path().to_string_lossy().into_owned())
            .collect();
        paths.sort();
        self.launch_paths.on_device_list(paths.iter().cloned());
        // Drop backoff records for paths no longer listed: bounds the map,
        // and a reappearing path retries immediately (no stale skip).
        let listed: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
        self.open_backoff
            .retain(|path, _| listed.contains(path.as_str()));
        self.probe_backoff
            .retain(|path, _| listed.contains(path.as_str()));
        self.resolved_paths
            .retain(|path, _| listed.contains(path.as_str()));
        if let Ok(mut guard) = self.presence.lock() {
            *guard = paths;
        }
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: hidapi_refresh end ms={}",
            started.elapsed().as_millis()
        ));
        Ok(())
    }

    fn enum_due(&self, input_hot: bool) -> bool {
        match self.last_enum_at {
            None => true,
            Some(at) => at.elapsed() >= presence_enum_interval(self.devices.is_empty(), input_hot),
        }
    }

    fn drop_all(&mut self) {
        self.devices.clear();
    }

    /// Paths currently skipped by the sampling open loop (borrow ends here).
    fn backoff_skipped_paths(&self) -> Vec<String> {
        let now = Instant::now();
        self.open_backoff
            .iter()
            .filter(|(_, backoff)| backoff_skip_at(backoff.fails, backoff.last, now))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Record an open outcome (call after any `device_list` borrow ends).
    fn note_open_result(&mut self, path: &str, ok: bool) {
        if ok {
            self.open_backoff.remove(path);
        } else if let Some(backoff) = self.open_backoff.get_mut(path) {
            backoff.fails = backoff.fails.saturating_add(1);
            backoff.last = Instant::now();
        } else {
            self.open_backoff.insert(
                path.to_string(),
                OpenBackoff {
                    fails: 1,
                    last: Instant::now(),
                },
            );
        }
    }

    /// Remember the serial a HID path resolved to after an open. Serial-less
    /// USB gamepad interfaces depend on this for hot polls.
    fn note_resolved_path(&mut self, path: &str, serial: &str) {
        if !is_storable_serial(serial) {
            return;
        }
        self.resolved_paths
            .insert(path.to_string(), Serial::normalize(serial));
    }

    fn resolved_serial_for_path(&self, path: &str) -> Option<&Serial> {
        self.resolved_paths.get(path)
    }

    fn drop_serial(&mut self, serial: &str) {
        self.devices.remove(&Serial::normalize(serial));
    }

    /// Paths currently held off by the full-probe failure backoff.
    fn probe_skipped_paths(&self) -> Vec<String> {
        let now = Instant::now();
        self.probe_backoff
            .iter()
            .filter(|(_, backoff)| probe_skip_at(backoff.fails, backoff.last, now))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Every path that has failed at least one full probe (regardless of the
    /// backoff clock). Used to defer re-probes while live input is hot.
    fn failed_probe_paths(&self) -> Vec<String> {
        self.probe_backoff.keys().cloned().collect()
    }

    fn probe_fails(&self, path: &str) -> u32 {
        self.probe_backoff.get(path).map_or(0, |b| b.fails)
    }

    /// Record a full-probe outcome (call after any `device_list` borrow ends).
    fn note_probe_result(&mut self, path: &str, ok: bool) {
        if ok {
            self.probe_backoff.remove(path);
            return;
        }
        let now = Instant::now();
        let fails = match self.probe_backoff.get_mut(path) {
            Some(backoff) => {
                backoff.fails = backoff.fails.saturating_add(1);
                backoff.last = now;
                backoff.fails
            }
            None => {
                self.probe_backoff.insert(
                    path.to_string(),
                    ProbeBackoff {
                        fails: 1,
                        last: now,
                    },
                );
                1
            }
        };
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: probe backoff path={path} fails={fails} hold_ms={}",
            probe_backoff_window(fails).as_millis()
        ));
    }

    /// Arrival hint: a real (re)connect invalidates prior failure holds.
    fn clear_probe_backoff(&mut self) {
        if !self.probe_backoff.is_empty() {
            crate::controller::hid::diag::diag_info(format!(
                "hid-diag: probe backoff cleared paths={}",
                self.probe_backoff.len()
            ));
            self.probe_backoff.clear();
        }
    }

    /// Rate-limit the `probe skip` line (one per 30s across paths).
    fn probe_skip_log_due(&mut self, now: Instant) -> bool {
        if self
            .last_probe_skip_log
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(30))
        {
            self.last_probe_skip_log = Some(now);
            true
        } else {
            false
        }
    }

    /// Try to open `serial` from the current device list (no refresh).
    fn try_open_serial(&mut self, serial: &str) -> Option<OpenDevice> {
        let target = Serial::normalize(serial);
        let mut best: Option<(OpenDevice, bool)> = None;
        // Collected for backoff bookkeeping after the `device_list` borrow ends.
        let mut open_failed: Vec<String> = Vec::new();
        let mut open_ok: Vec<String> = Vec::new();
        for info in self.api.device_list().filter(|d| driver::is_gamepad(d)) {
            let open_started = Instant::now();
            let hint = info.serial_number().unwrap_or("");
            let path = info.path().to_string_lossy().into_owned();
            let device = {
                let _op = crate::controller::hid::diag::enter_op("open_device");
                match info.open_device(&self.api) {
                    Ok(d) => {
                        crate::controller::hid::diag::trace_open(
                            "sample",
                            info,
                            hint,
                            open_started.elapsed().as_millis(),
                            Ok(()),
                        );
                        open_ok.push(path.clone());
                        d
                    }
                    Err(err) => {
                        crate::controller::hid::diag::trace_open(
                            "sample",
                            info,
                            hint,
                            open_started.elapsed().as_millis(),
                            Err(&err.to_string()),
                        );
                        open_failed.push(path);
                        continue;
                    }
                }
            };
            let identity = resolve_device_identity(info, &device);
            if Serial::normalize(identity.as_str()) != target {
                continue;
            }
            if is_storable_serial(identity.as_ref()) {
                self.resolved_paths
                    .insert(path.clone(), Serial::normalize(identity.as_ref()));
            }
            let is_bluetooth = matches!(info.bus_type(), BusType::Bluetooth);
            let is_usb = matches!(info.bus_type(), BusType::Usb);
            let kind = driver::find_for_info(info)
                .map(|d| d.kind())
                .unwrap_or_default();
            let replace = match &best {
                None => true,
                Some((_, prev_usb)) => is_usb && !*prev_usb,
            };
            if replace {
                best = Some((
                    open_device(
                        device,
                        is_bluetooth,
                        product_name(info.product_id()).to_string(),
                        kind,
                    ),
                    is_usb,
                ));
            }
        }
        for path in open_failed {
            self.note_open_result(&path, false);
        }
        for path in open_ok {
            self.note_open_result(&path, true);
        }
        best.map(|(open, _)| open)
    }

    /// Open (or reuse) the DualSense matching `serial`. Prefers USB when both exist.
    fn ensure(&mut self, serial: &str) -> AppResult<&OpenDevice> {
        let target = Serial::normalize(serial);
        if self.devices.contains_key(&target) {
            return Ok(self.devices.get(&target).expect("contains"));
        }

        if let Some(open) = self.try_open_serial(serial) {
            self.devices.insert(target.clone(), open);
            return Ok(self.devices.get(&target).expect("just inserted"));
        }

        self.refresh_device_list()?;
        let Some(open) = self.try_open_serial(serial) else {
            return Err(AppError::Hid(format!("controller {serial} not found")));
        };
        self.devices.insert(target.clone(), open);
        Ok(self.devices.get(&target).expect("just inserted"))
    }

    /// Ensure every connected DualSense gamepad has a cached handle (USB preferred).
    /// Refreshes the device list only when empty or on the presence cadence.
    ///
    /// While input is hot and pads are already open, skip blocking
    /// `HidApi::refresh_devices()` so a multi-second Windows enum cannot freeze
    /// the ~4ms sample loop. Presence still refreshes when cold or when no
    /// handles are open (EMPTY cadence for first connect).
    fn ensure_all_pads(&mut self, input_hot: bool) {
        if self.devices.is_empty() || self.enum_due(input_hot) {
            // Heartbeat cap: never defer past HOT_ENUM_MAX_DEFER even while
            // input is hot (bounds the arrival blind window on every OS).
            let overdue =
                refresh_overdue_at(self.last_refresh_at, Instant::now(), HOT_ENUM_MAX_DEFER);
            if input_hot && !self.devices.is_empty() && !overdue {
                // Defer enum: sample open handles without waiting on refresh.
                // Advance the cadence clock so we do not re-enter every ~4ms sample.
                crate::controller::hid::diag::diag_info(format!(
                    "hid-diag: hidapi_refresh deferred input_hot=1 open={}",
                    self.devices.len()
                ));
                self.last_enum_at = Some(Instant::now());
            } else if self.refresh_device_list().is_err() {
                return;
            } else {
                // Drop handles for pads that vanished from the list.
                let live: std::collections::HashSet<Serial> = self
                    .api
                    .device_list()
                    .filter(|d| driver::is_gamepad(d))
                    .filter_map(|d| {
                        d.serial_number()
                            .filter(|s| !s.is_empty())
                            .map(Serial::normalize)
                    })
                    .collect();
                if !live.is_empty() {
                    self.devices.retain(|id, _| live.contains(id));
                }
            }
        }

        let mut best: HashMap<Serial, (OpenDevice, bool)> = HashMap::new();
        // Ghost paths linger in Windows enumeration while un-openable; skip
        // backed-off paths here (re-probed on list change) instead of burning
        // an open per sample. Full-probe failures add a second hold: while
        // input is hot, never reopen a path that already failed a probe.
        // Outcomes recorded after the borrow ends.
        let skipped = self.backoff_skipped_paths();
        let mut probe_skipped = self.probe_skipped_paths();
        if input_hot {
            probe_skipped.extend(self.failed_probe_paths());
        }
        let mut open_failed: Vec<String> = Vec::new();
        let mut open_ok: Vec<String> = Vec::new();
        for info in self.api.device_list().filter(|d| driver::is_gamepad(d)) {
            let identity_hint = info.serial_number().filter(|s| !s.is_empty()).unwrap_or("");
            let is_bluetooth = matches!(info.bus_type(), BusType::Bluetooth);
            let is_usb = matches!(info.bus_type(), BusType::Usb);
            // Skip open if we already hold this pad (second open often fails exclusive)
            // unless the held handle is Bluetooth and this path is USB: the cable must
            // win for latency and charging state, even when BT opened first.
            let upgrade = should_upgrade_to_usb(
                self.devices
                    .get(&Serial::normalize(identity_hint))
                    .is_some_and(|open| open.is_bluetooth),
                is_usb,
            );
            if !identity_hint.is_empty()
                && !upgrade
                && self.devices.contains_key(&Serial::normalize(identity_hint))
            {
                let path = info.path().to_string_lossy().into_owned();
                if is_storable_serial(identity_hint) {
                    self.resolved_paths
                        .insert(path.clone(), Serial::normalize(identity_hint));
                }
                let identity = Serial::normalize(identity_hint);
                if let Some(serial) = self
                    .launch_paths
                    .take_serial_for_path(&path, identity.as_ref())
                {
                    self.queue_launch_serial(serial);
                }
                continue;
            }
            let path = info.path().to_string_lossy().into_owned();
            if skipped.contains(&path) || probe_skipped.contains(&path) {
                continue;
            }
            let open_started = Instant::now();
            let device = {
                let _op = crate::controller::hid::diag::enter_op("open_device");
                match info.open_device(&self.api) {
                    Ok(d) => {
                        crate::controller::hid::diag::trace_open(
                            "sample",
                            info,
                            identity_hint,
                            open_started.elapsed().as_millis(),
                            Ok(()),
                        );
                        open_ok.push(path.clone());
                        d
                    }
                    Err(err) => {
                        crate::controller::hid::diag::trace_open(
                            "sample",
                            info,
                            identity_hint,
                            open_started.elapsed().as_millis(),
                            Err(&err.to_string()),
                        );
                        open_failed.push(path);
                        continue;
                    }
                }
            };
            let identity = resolve_device_identity(info, &device);
            if is_storable_serial(identity.as_ref()) {
                self.resolved_paths
                    .insert(path.clone(), Serial::normalize(identity.as_ref()));
            }
            if let Some(serial) = self.launch_paths.take_serial_for_path(&path, &identity) {
                self.queue_launch_serial(serial);
            }
            if let Some(held) = self.devices.get(identity.as_str()) {
                if !should_upgrade_to_usb(held.is_bluetooth, is_usb) {
                    continue;
                }
                crate::controller::hid::diag::diag_info(format!(
                    "hid-diag: link upgrade serial={identity} bt->usb"
                ));
            }
            let kind = driver::find_for_info(info)
                .map(|d| d.kind())
                .unwrap_or_default();
            let replace = match best.get(identity.as_str()) {
                None => true,
                Some((_, prev_usb)) => is_usb && !*prev_usb,
            };
            if replace {
                best.insert(
                    Serial::normalize(identity.as_str()),
                    (
                        open_device(
                            device,
                            is_bluetooth,
                            product_name(info.product_id()).to_string(),
                            kind,
                        ),
                        is_usb,
                    ),
                );
            }
        }
        for path in open_failed {
            self.note_open_result(&path, false);
        }
        for path in open_ok {
            self.note_open_result(&path, true);
        }
        for (id, (open, _)) in best {
            self.devices.insert(id, open);
        }
    }
}

/// Separate open handles for rumble output. Never used for input reads.
/// Dropped on Poll / Shutdown; PowerOff drops only the target serial.
struct RumbleCache {
    devices: HashMap<Serial, OpenDevice>,
    /// Log once when falling back to the input-cache handle.
    fallback_warned: bool,
}

struct ActiveRumble {
    serial: Serial,
    stop_at: Instant,
}

/// Power-off deferred until in-flight rumble pulses reach their stop time.
struct PendingPowerOff {
    serials: Vec<Serial>,
    not_before: Instant,
}

/// Latest future stop among in-flight rumble pulses, if any.
fn rumble_defer_until(active: &[ActiveRumble], now: Instant) -> Option<Instant> {
    active
        .iter()
        .filter(|e| e.stop_at > now)
        .map(|e| e.stop_at)
        .max()
}

fn queue_pending_power_off(
    pending: &mut Option<PendingPowerOff>,
    serial: Serial,
    not_before: Instant,
) {
    let target = serial.clone();
    match pending {
        Some(p) => {
            if !p.serials.contains(&target) {
                p.serials.push(serial);
            }
            if not_before > p.not_before {
                p.not_before = not_before;
            }
        }
        None => {
            *pending = Some(PendingPowerOff {
                serials: vec![serial],
                not_before,
            });
        }
    }
}

/// Ready when the defer deadline has passed, or no pulse is left to wait for.
fn pending_power_off_ready(
    pending: &PendingPowerOff,
    active: &[ActiveRumble],
    now: Instant,
) -> bool {
    now >= pending.not_before || rumble_defer_until(active, now).is_none()
}

fn take_due_power_offs(
    pending: &mut Option<PendingPowerOff>,
    active: &[ActiveRumble],
    now: Instant,
) -> Vec<Serial> {
    let ready = pending
        .as_ref()
        .is_some_and(|p| pending_power_off_ready(p, active, now));
    if ready {
        pending.take().map(|p| p.serials).unwrap_or_default()
    } else {
        Vec::new()
    }
}

impl RumbleCache {
    fn new() -> Self {
        Self {
            devices: HashMap::new(),
            fallback_warned: false,
        }
    }

    fn drop_all(&mut self) {
        self.devices.clear();
    }

    fn drop_serial(&mut self, serial: &str) {
        self.devices.remove(&Serial::normalize(serial));
    }

    fn ensure<'a>(&'a mut self, api: &HidApi, serial: &str) -> AppResult<&'a OpenDevice> {
        let target = Serial::normalize(serial);
        if self.devices.contains_key(&target) {
            return Ok(self.devices.get(&target).expect("contains"));
        }
        let open = open_rumble_device(api, &target).ok_or_else(|| {
            AppError::Hid(format!(
                "rumble: DualSense {target} not found / open failed"
            ))
        })?;
        self.devices.insert(target.clone(), open);
        Ok(self.devices.get(&target).expect("just inserted"))
    }
}

/// Open a DualSense for rumble output using the same collection ranking as lightbar.
/// Bluetooth pads get a one-time calibration feature request so motors are accepted.
fn open_rumble_device(api: &HidApi, target: &Serial) -> Option<OpenDevice> {
    // Prefer USB gamepad, then USB other, then BT gamepad, then BT other.
    let mut best: Option<(OpenDevice, i32)> = None;
    for info in api.device_list().filter(|d| is_dualsense_device(d)) {
        let open_started = Instant::now();
        let hint = info.serial_number().unwrap_or("");
        let device = {
            let _op = crate::controller::hid::diag::enter_op("open_device");
            match info.open_device(api) {
                Ok(d) => {
                    crate::controller::hid::diag::trace_open(
                        "rumble",
                        info,
                        hint,
                        open_started.elapsed().as_millis(),
                        Ok(()),
                    );
                    d
                }
                Err(err) => {
                    crate::controller::hid::diag::trace_open(
                        "rumble",
                        info,
                        hint,
                        open_started.elapsed().as_millis(),
                        Err(&err.to_string()),
                    );
                    continue;
                }
            }
        };
        let identity = resolve_device_identity(info, &device);
        if Serial::normalize(identity.as_str()) != *target {
            continue;
        }
        let is_bluetooth = matches!(info.bus_type(), BusType::Bluetooth);
        let is_usb = matches!(info.bus_type(), BusType::Usb);
        let is_gamepad = is_dualsense_gamepad(info);
        let rank = match (is_usb, is_gamepad) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        let replace = match &best {
            None => true,
            Some((_, prev_rank)) => rank < *prev_rank,
        };
        if replace {
            if is_bluetooth {
                lightbar::prepare_bt_output_mode(&device);
            }
            let kind = driver::find_for_info(info)
                .map(|d| d.kind())
                .unwrap_or_default();
            best = Some((
                open_device(
                    device,
                    is_bluetooth,
                    product_name(info.product_id()).to_string(),
                    kind,
                ),
                rank,
            ));
        }
    }
    best.map(|(open, _)| open)
}

struct IdentifySession {
    serial: Serial,
    normal: Rgb,
    next_write: u32,
    wake_at: Instant,
    timing: HidPhaseTiming,
    flashes: u32,
    started: Instant,
}

/// Worker-owned low-battery orange pulse (replaces the App side thread).
///
/// Timing matches the old pulse thread: gap → for each target orange → restore → gap.
/// Yields to Identify (no RGB writes while an Identify session is live) and to the
/// lightbar enable flag.
struct LowBatteryPulse {
    targets: Vec<(Serial, u8)>,
    phase: PulsePhase,
}

enum PulsePhase {
    /// Waiting before the next orange burst.
    Gap { until: Instant },
    /// Holding orange on `targets[index]` until restore.
    Orange { index: usize, until: Instant },
}

impl LowBatteryPulse {
    fn new() -> Self {
        Self {
            targets: Vec::new(),
            phase: PulsePhase::Gap {
                until: Instant::now() + Duration::from_millis(LOW_BATTERY_PULSE_GAP_MS),
            },
        }
    }

    fn set_targets(&mut self, targets: Vec<(Serial, u8)>) {
        self.targets = targets;
        if self.targets.is_empty() {
            self.phase = PulsePhase::Gap {
                until: Instant::now() + Duration::from_millis(LOW_BATTERY_PULSE_GAP_MS),
            };
        }
    }

    fn wake_at(&self) -> Option<Instant> {
        if self.targets.is_empty() {
            return None;
        }
        Some(match &self.phase {
            PulsePhase::Gap { until } | PulsePhase::Orange { until, .. } => *until,
        })
    }

    /// Advance the pulse schedule. Returns true when an RGB write ran.
    fn tick(
        &mut self,
        cache: &mut DeviceCache,
        spectrum: &SpectrumService,
        claims: &ClaimStore,
        identifying: bool,
        now: Instant,
    ) -> bool {
        if self.targets.is_empty() {
            return false;
        }
        match self.phase {
            PulsePhase::Gap { until } if now >= until => {
                if identifying || !claims.is_enabled() {
                    // Reschedule gap without writing — Identify / disable owns the bar.
                    self.phase = PulsePhase::Gap {
                        until: now + Duration::from_millis(LOW_BATTERY_PULSE_GAP_MS),
                    };
                    return false;
                }
                let (serial, _) = &self.targets[0];
                let _ = write_rgb_exclusive(cache, claims, serial.as_ref(), LOW_BATTERY_ORANGE);
                self.phase = PulsePhase::Orange {
                    index: 0,
                    until: now + Duration::from_millis(LOW_BATTERY_PULSE_ON_MS),
                };
                true
            }
            PulsePhase::Orange { index, until } if now >= until => {
                if identifying || !claims.is_enabled() {
                    self.phase = PulsePhase::Gap {
                        until: now + Duration::from_millis(LOW_BATTERY_PULSE_GAP_MS),
                    };
                    return false;
                }
                let (serial, percent) = self.targets[index].clone();
                let color = spectrum.color_at(percent);
                let _ = write_rgb_exclusive(cache, claims, serial.as_ref(), color);
                let next = index + 1;
                if next < self.targets.len() {
                    let (serial, _) = &self.targets[next];
                    let _ = write_rgb_exclusive(cache, claims, serial.as_ref(), LOW_BATTERY_ORANGE);
                    self.phase = PulsePhase::Orange {
                        index: next,
                        until: now + Duration::from_millis(LOW_BATTERY_PULSE_ON_MS),
                    };
                } else {
                    self.phase = PulsePhase::Gap {
                        until: now + Duration::from_millis(LOW_BATTERY_PULSE_GAP_MS),
                    };
                }
                true
            }
            _ => false,
        }
    }
}

/// Cloneable handle to enqueue DualSense HID work.
#[derive(Clone)]
pub struct HidWorkerHandle {
    tx: Sender<HidCmd>,
    identifying: Arc<AtomicBool>,
    input_hot: Arc<AtomicBool>,
    presence: Arc<Mutex<Vec<String>>>,
    /// Latest battery/product per serial from the input sample path.
    live_pads: Arc<Mutex<HashMap<Serial, LivePadStatus>>>,
    /// Serials resolved from HID paths present at first enum (suppress Connected toast).
    launch_serials: Arc<Mutex<Vec<Serial>>>,
    spectrum: SpectrumService,
    /// Owned pad-input publication + edge bridge shared with the worker thread
    /// and the iced subscription (no process-global).
    input_hub: Arc<InputHub>,
    /// Owned lightbar-claim unit shared with the worker thread and the
    /// presence-empty fast path (no process-global).
    claims: Arc<ClaimStore>,
}

impl HidWorkerHandle {
    pub fn start(spectrum: SpectrumService) -> Self {
        let (tx, rx) = mpsc::channel::<HidCmd>();
        let identifying = Arc::new(AtomicBool::new(false));
        let identifying_worker = Arc::clone(&identifying);
        let input_hot = Arc::new(AtomicBool::new(false));
        let input_hot_worker = Arc::clone(&input_hot);
        let presence = Arc::new(Mutex::new(Vec::new()));
        let presence_worker = Arc::clone(&presence);
        let live_pads = Arc::new(Mutex::new(HashMap::new()));
        let live_pads_worker = Arc::clone(&live_pads);
        let launch_serials = Arc::new(Mutex::new(Vec::new()));
        let launch_serials_worker = Arc::clone(&launch_serials);
        let spectrum_worker = spectrum.clone();
        // Fresh worker start owns a new input Home (seq restarts at 0).
        let input_hub = Arc::new(InputHub::new());
        let input_hub_worker = Arc::clone(&input_hub);
        // Fresh worker start owns the lightbar-claim unit.
        let claims = Arc::new(ClaimStore::new());
        let claims_worker = Arc::clone(&claims);
        let last_noisy_log = Arc::new(Mutex::new(Instant::now() - PULSE_SAMPLE_LOG_INTERVAL));
        let last_noisy_log_worker = Arc::clone(&last_noisy_log);

        thread::Builder::new()
            .name("hid-worker".into())
            .spawn(move || {
                crate::controller::hid::diag::start_worker_watchdog();
                worker_loop(
                    rx,
                    identifying_worker,
                    input_hot_worker,
                    last_noisy_log_worker,
                    input_hub_worker,
                    presence_worker,
                    live_pads_worker,
                    launch_serials_worker,
                    spectrum_worker,
                    claims_worker,
                );
            })
            .expect("spawn hid-worker");

        let handle = Self {
            tx,
            identifying,
            input_hot,
            presence,
            live_pads,
            launch_serials,
            spectrum,
            input_hub,
            claims,
        };
        // OS arrival/removal watcher (Windows/Linux; no-op elsewhere): fires
        // throttled list-only refresh hints so hot enumeration cannot freeze
        // discovery indefinitely. Heartbeat cap covers the rest.
        let watched = Host::spawn({
            let handle = handle.clone();
            move || handle.notify_device_list_changed()
        });
        if watched {
            crate::platform::app_log::info("device watch: OS arrival watcher armed");
        }
        handle
    }

    pub fn identifying(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.identifying)
    }

    /// Owned battery spectrum shared with the worker thread.
    pub fn spectrum(&self) -> SpectrumService {
        self.spectrum.clone()
    }

    /// Owned pad-input Home shared with the worker thread and the iced subscription.
    pub fn input_hub(&self) -> Arc<InputHub> {
        Arc::clone(&self.input_hub)
    }

    /// Owned lightbar-claim unit shared with the worker thread.
    pub fn claims(&self) -> Arc<ClaimStore> {
        Arc::clone(&self.claims)
    }

    /// Latest DualSense gamepad HID paths from the worker's throttled refresh.
    pub fn presence_paths(&self) -> Vec<String> {
        self.presence.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Drain serials identified from paths that were already present at worker start.
    pub fn take_launch_serials(&self) -> Vec<Serial> {
        self.launch_serials
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    /// Controller statuses built from the hot input sample path (no exclusive Poll).
    pub fn live_controllers(&self) -> Vec<ControllerStatus> {
        let Ok(guard) = self.live_pads.lock() else {
            return Vec::new();
        };
        let mut out: Vec<ControllerStatus> = guard
            .iter()
            .filter_map(|(serial, pad)| {
                driver::find_for_kind(pad.kind).map(|d| {
                    poll::status_from_reading_with_links(
                        d,
                        &pad.product,
                        &pad.reading,
                        serial.clone(),
                        pad.links,
                    )
                })
            })
            .collect();
        out.sort_by(|a, b| a.serial.cmp(&b.serial));
        for (i, c) in out.iter_mut().enumerate() {
            c.index = i + 1;
        }
        out
    }

    /// Elevate input sampling to ~60 Hz while start-nav needs it. Wakes the
    /// worker on transitions: a bare atomic store would sit unnoticed until
    /// the cold-idle heartbeat (up to 20s) expires.
    pub fn set_input_hot(&self, hot: bool) {
        if hot_store_wakes(self.input_hot.swap(hot, Ordering::Relaxed), hot) {
            let _ = self.tx.send(HidCmd::Wake);
        }
    }

    pub fn input_hot(&self) -> bool {
        self.input_hot.load(Ordering::Relaxed)
    }

    pub fn poll(
        &self,
        previously: Vec<Serial>,
    ) -> impl std::future::Future<Output = AppResult<Vec<ControllerStatus>>> + Send + use<> {
        let (reply, rx) = oneshot::channel();
        let _ = self.tx.send(HidCmd::Poll { previously, reply });
        async move {
            rx.await
                .map_err(|_| AppError::Hid("hid-worker poll cancelled".into()))?
        }
    }

    pub fn identify(&self, serial: Serial, percent: u8) -> bool {
        if self
            .identifying
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        if self.tx.send(HidCmd::Identify { serial, percent }).is_err() {
            self.identifying.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    pub fn power_off(&self, serial: Serial, link_only: bool) {
        let _ = self.tx.send(HidCmd::PowerOff { serial, link_only });
    }

    pub fn set_rgb(&self, serial: Serial, color: Rgb) {
        let _ = self.tx.send(HidCmd::SetRgb { serial, color });
    }

    /// Pulse DualSense motors for `duration_ms`, then auto-stop.
    pub fn rumble(&self, serial: Serial, right: u8, left: u8, duration_ms: u64) {
        let _ = self.tx.send(HidCmd::Rumble {
            serial,
            right,
            left,
            duration_ms,
        });
    }

    /// Stop all active rumble and drop rumble handles.
    pub fn rumble_stop_all(&self) {
        let _ = self.tx.send(HidCmd::RumbleStopAll);
    }

    /// Replace the low-battery orange pulse targets (empty clears).
    pub fn set_low_battery_targets(&self, targets: Vec<(Serial, u8)>) {
        let _ = self.tx.send(HidCmd::SetLowBatteryTargets { targets });
    }

    /// OS device arrival/removal hint: refresh the device list soon.
    /// List-only and throttled in the worker; sampling opens newcomers.
    pub fn notify_device_list_changed(&self) {
        let _ = self.tx.send(HidCmd::RefreshPresence);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(HidCmd::Shutdown);
    }
}

fn identify_flash_color(step: u32, normal: Rgb) -> Rgb {
    if step.is_multiple_of(2) {
        lightbar::IDENTIFY_FLASH
    } else {
        normal
    }
}

/// Lightbar output must not use the input-pump handle: long-lived read handles on
/// Windows/DualSense often accept `write` with `Ok` without updating the bar.
/// Drop the cached handle, then open fresh for claim-once + RGB (do **not** force
/// `LIGHT_OUT` just because the input handle existed — that fades the bar before
/// every SetRgb while start-nav is sampling).
fn write_rgb_exclusive(
    cache: &mut DeviceCache,
    claims: &ClaimStore,
    serial: &str,
    color: Rgb,
) -> (AppResult<()>, HidPhaseTiming) {
    cache.drop_serial(serial);
    // Dispatch through the registry: the first family offering a lightbar
    // backend owns the write (DualSense today). A future LED family threads
    // its kind through `HidCmd`; until then the single-backend registry is
    // exact. Missing serials keep the old "controller not found" shape.
    let Some(backend) = DRIVERS.iter().copied().find_map(|d| d.lightbar()) else {
        return (
            Err(AppError::Hid(format!("controller {serial} not found"))),
            HidPhaseTiming::default(),
        );
    };
    let (result, mut timing) = backend.apply(&cache.api, serial, color, claims);
    if result.is_err() {
        // Stale device list — refresh once and retry.
        if cache.refresh_device_list().is_ok() {
            let (retry, t2) = backend.apply(&cache.api, serial, color, claims);
            timing.add_assign(t2);
            return (retry, timing);
        }
    }
    (result, timing)
}

fn sample_one(
    cache: &mut DeviceCache,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    serial: &str,
    input_hot: bool,
) -> SampleOneResult {
    let _op = crate::controller::hid::diag::enter_op("sample_one");
    if cache.ensure(serial).is_err() {
        forget_live_pad(live_pads, serial);
        return SampleOneResult::HardFail;
    }
    let key = Serial::normalize(serial);
    let (is_bluetooth, product, kind) = {
        let open = cache.devices.get(&key).expect("ensure inserted");
        (open.is_bluetooth, open.product.clone(), open.kind)
    };
    let outcome = {
        let open = cache.devices.get(&key).expect("ensure inserted");
        let transport = crate::controller::hid::transport::HidapiTransport(&open.device);
        let mut opts = crate::controller::hid::sample::SampleOpts::new(is_bluetooth, serial);
        let _ = input_hot;
        crate::controller::hid::sample::drain_sample(
            &transport,
            &mut opts,
            &crate::controller::hid::policy::Policy::default(),
        )
    };
    match outcome {
        ShortSampleOutcome::Ok {
            sample,
            reports,
            battery,
        } => {
            if let Some(open) = cache.devices.get_mut(&key) {
                open.silence_timeouts = 0;
            }
            if let Some(reading) = battery {
                let input_active = !launcher_input::sample_nav_resting(&sample);
                remember_live_pad(live_pads, serial, product, reading, kind, input_active);
            }
            SampleOneResult::Ok {
                reading: launcher_input::hid_nav_reading(serial, sample),
                reports,
            }
        }
        ShortSampleOutcome::Timeout => {
            let prev = cache
                .devices
                .get(&key)
                .map(|o| o.silence_timeouts)
                .unwrap_or(0);
            let (next, drop_live) = advance_silence_streak(prev);
            if let Some(open) = cache.devices.get_mut(&key) {
                open.silence_timeouts = next;
            }
            if drop_live {
                if next == LIVE_SILENCE_TIMEOUTS {
                    crate::controller::hid::diag::diag_info(format!(
                        "hid-diag: live silence serial={serial} timeouts={next}"
                    ));
                }
                forget_live_pad(live_pads, serial);
                SampleOneResult::Silent
            } else {
                SampleOneResult::Timeout
            }
        }
        ShortSampleOutcome::Fail(_) => {
            cache.drop_serial(serial);
            forget_live_pad(live_pads, serial);
            SampleOneResult::HardFail
        }
    }
}

fn remember_live_pad(
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    serial: &str,
    product: String,
    reading: battery::BatteryReading,
    kind: ControllerKind,
    input_active: bool,
) {
    let key = Serial::normalize(serial);
    let now = Instant::now();
    if let Ok(mut guard) = live_pads.lock() {
        let (last_input_at, links, reading, updated_at) = {
            let existing = guard.get(&key);
            let last_input_at = if input_active {
                Some(now)
            } else {
                existing.and_then(|pad| pad.last_input_at)
            };
            let links = existing
                .map(|pad| pad.links)
                .unwrap_or_default()
                .with(reading.connection);
            // USB is the electrical truth. A BT read (e.g. the second path in
            // a cold poll) must not overwrite a charging USB reading, and must
            // not freshen its timestamp either.
            let (reading, updated_at) = match existing {
                Some(pad)
                    if pad.reading.connection == Connection::Usb
                        && reading.connection != Connection::Usb =>
                {
                    (pad.reading.clone(), pad.updated_at)
                }
                _ => (reading, now),
            };
            (last_input_at, links, reading, updated_at)
        };
        guard.insert(
            key,
            LivePadStatus {
                product,
                reading,
                links,
                kind,
                updated_at,
                last_input_at,
            },
        );
    }
}

/// Union one proven link without replacing the battery reading. Used when the
/// poll reads the non-input link (a dual-link pad keeps the USB reading).
fn remember_link_proof(
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    serial: &str,
    link: Connection,
) {
    let key = Serial::normalize(serial);
    if let Ok(mut guard) = live_pads.lock()
        && let Some(pad) = guard.get_mut(&key)
    {
        pad.links = pad.links.with(link);
    }
}

/// Drop one link after a failed cold probe or an intentional Bluetooth off,
/// unless it is the link currently feeding samples (the caller decides which).
fn forget_link_proof(
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    serial: &str,
    link: Connection,
) {
    let key = Serial::normalize(serial);
    if let Ok(mut guard) = live_pads.lock()
        && let Some(pad) = guard.get_mut(&key)
    {
        pad.links = pad.links.without(link);
    }
}

fn forget_live_pad(live_pads: &Mutex<HashMap<Serial, LivePadStatus>>, serial: &str) {
    let key = Serial::normalize(serial);
    if let Ok(mut guard) = live_pads.lock() {
        guard.remove(&key);
    }
}

fn prune_live_pads(live_pads: &Mutex<HashMap<Serial, LivePadStatus>>, live_serials: &[Serial]) {
    let Ok(mut guard) = live_pads.lock() else {
        return;
    };
    guard.retain(|serial, _| live_serials.contains(serial));
}

enum SampleOneResult {
    Ok {
        reading: NavReading,
        /// Ordered raw reports consumed by the source button interpreter.
        reports: Vec<launcher_input::PadSample>,
    },
    /// Keep handle; caller should reuse the previous snapshot reading.
    Timeout,
    /// Pad went silent long enough: drop from live battery / stop republishing nav.
    /// Handle stays open until a real I/O error or the device leaves the HID list.
    Silent,
    HardFail,
}

fn snapshot_age_ms(hub: &InputHub) -> u128 {
    hub.snapshot_mutex()
        .lock()
        .map(|g| g.published_at.elapsed().as_millis())
        .unwrap_or(0)
}

fn publish_snapshot(
    hub: &InputHub,
    readings: Vec<NavReading>,
    actions: Vec<PadAction>,
    reason: SnapshotReason,
    after_cmd: Option<&str>,
    last_noisy_log: &Mutex<Instant>,
    emit_edge: bool,
) {
    let _op = crate::controller::hid::diag::enter_op("publish_snapshot");
    let prev_pads = hub
        .snapshot_mutex()
        .lock()
        .map(|g| g.readings.len())
        .unwrap_or(0);
    let gap_ms = snapshot_age_ms(hub);
    let was_empty = prev_pads == 0;
    let now_empty = readings.is_empty();
    let pad_count = readings.len();

    // Store through the owned Home (single snapshot lock for write + meta, as before).
    let meta = hub.publish(readings.clone(), reason);

    if emit_edge {
        hub.push_edge(launcher_input::InputEdge::from_snapshot(
            readings, actions, &meta,
        ));
    }

    let clearing = matches!(
        reason,
        SnapshotReason::ClearedPoll
            | SnapshotReason::ClearedPowerOff
            | SnapshotReason::ClearedShutdown
    );
    if clearing && !was_empty {
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: snapshot clear reason={} prev_pads={prev_pads}",
            reason.as_str()
        ));
    } else if !now_empty && was_empty {
        let after = after_cmd.unwrap_or("-");
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: snapshot restore pads={pad_count} gap_ms={gap_ms} after={after}"
        ));
    }
    let _ = last_noisy_log;
}

/// Presence enum cadence: empty list polls often for first connect; once pads are
/// open, use the normal interval even while input is hot (do not put a 500ms
/// `refresh_devices` onto the ~4ms sample path).
fn presence_enum_interval(devices_empty: bool, input_hot: bool) -> Duration {
    let _ = input_hot;
    if devices_empty {
        PRESENCE_INTERVAL_EMPTY
    } else {
        PRESENCE_INTERVAL
    }
}

/// Sample all cached DualSense pads; open any missing connected pads first.
fn sample_all_inputs(
    cache: &mut DeviceCache,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    hub: &InputHub,
    interpreters: &mut PadInterpreterBank,
    input_hot: bool,
    last_noisy_log: &Mutex<Instant>,
    after_cmd: Option<&str>,
) {
    let sample_started = Instant::now();
    cache.ensure_all_pads(input_hot);
    let after_ensure_ms = sample_started.elapsed().as_millis();
    let serials: Vec<Serial> = cache.devices.keys().cloned().collect();
    prune_live_pads(live_pads, &serials);
    let cached = serials.len();
    let prev_by_id: HashMap<String, NavReading> = hub
        .snapshot_mutex()
        .lock()
        .map(|g| {
            g.readings
                .iter()
                .map(|r| (r.id.0.clone(), r.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::with_capacity(serials.len());
    let mut actions = Vec::new();
    for serial in serials {
        match sample_one(cache, live_pads, serial.as_ref(), input_hot) {
            SampleOneResult::Ok { reading, reports } => {
                actions.extend(interpreters.ingest_at(&reading.id, &reports, Instant::now()));
                out.push(reading);
            }
            SampleOneResult::Timeout => {
                let key = format!("hid:{serial}");
                if let Some(prev) = prev_by_id.get(&key) {
                    out.push(prev.clone());
                }
            }
            SampleOneResult::Silent | SampleOneResult::HardFail => {}
        }
    }
    let live_ids: HashSet<PadId> = out.iter().map(|r| r.id.clone()).collect();
    interpreters.retain_live(&live_ids);
    let reason = if out.len() < cached && cached > 0 {
        SnapshotReason::SamplePartial
    } else {
        SnapshotReason::Sample
    };
    // For SamplePartial, also emit the short line with real cached count.
    if matches!(reason, SnapshotReason::SamplePartial) {
        let due = last_noisy_log
            .lock()
            .map(|t| t.elapsed() >= PULSE_SAMPLE_LOG_INTERVAL)
            .unwrap_or(true);
        if due {
            if let Ok(mut guard) = last_noisy_log.lock() {
                *guard = Instant::now();
            }
            crate::controller::hid::diag::diag_info(format!(
                "hid-diag: sample short cached={cached} published={}",
                out.len()
            ));
        }
    }
    publish_snapshot(
        hub,
        out,
        actions,
        reason,
        after_cmd,
        last_noisy_log,
        input_hot,
    );
    let sample_ms = sample_started.elapsed().as_millis();
    if after_ensure_ms >= 50 || sample_ms >= 50 {
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: sample_all ensure_ms={after_ensure_ms} sample_ms={sample_ms} hot={} open={}",
            input_hot as u8, cached
        ));
    }
}

/// Refresh the snapshot entry for one serial (Identify path).
fn sample_serial_into_snapshot(
    cache: &mut DeviceCache,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    hub: &InputHub,
    interpreters: &mut PadInterpreterBank,
    serial: &str,
    input_hot: bool,
) {
    match sample_one(cache, live_pads, serial, input_hot) {
        SampleOneResult::Ok { reading, reports } => {
            let actions = interpreters.ingest_at(&reading.id, &reports, Instant::now());
            let edge = if let Ok(mut guard) = hub.snapshot_mutex().lock() {
                guard.seq = guard.seq.saturating_add(1);
                guard.published_at = Instant::now();
                guard.reason = SnapshotReason::Identify;
                if let Some(slot) = guard.readings.iter_mut().find(|r| r.id.0 == reading.id.0) {
                    *slot = reading;
                } else {
                    guard.readings.push(reading);
                }
                Some(launcher_input::InputEdge::from_snapshot(
                    guard.readings.clone(),
                    actions,
                    &SnapshotMeta {
                        published_at: guard.published_at,
                        seq: guard.seq,
                        reason: guard.reason,
                        pad_count: guard.readings.len(),
                    },
                ))
            } else {
                None
            };
            if input_hot && let Some(edge) = edge {
                hub.push_edge(edge);
            }
        }
        SampleOneResult::Timeout | SampleOneResult::Silent | SampleOneResult::HardFail => {}
    }
}

fn log_cmd_begin(cmd: &str, hub: &InputHub) {
    let since_pub_ms = snapshot_age_ms(hub);
    crate::controller::hid::diag::diag_info(format!(
        "hid-diag: cmd begin={cmd} since_publish_ms={since_pub_ms}"
    ));
}

fn maybe_log_sample_stall(
    hub: &InputHub,
    input_hot: bool,
    in_cmd: &str,
    stall_logged: &mut bool,
    last_noisy_log: &Mutex<Instant>,
) {
    if !input_hot {
        *stall_logged = false;
        return;
    }
    let gap_ms = snapshot_age_ms(hub);
    if gap_ms < SAMPLE_STALL_MS {
        *stall_logged = false;
        return;
    }
    if *stall_logged {
        let due = last_noisy_log
            .lock()
            .map(|t| t.elapsed() >= PULSE_SAMPLE_LOG_INTERVAL)
            .unwrap_or(true);
        if !due {
            return;
        }
    }
    *stall_logged = true;
    if let Ok(mut guard) = last_noisy_log.lock() {
        *guard = Instant::now();
    }
    crate::controller::hid::diag::diag_info(format!(
        "hid-diag: sample stalled gap_ms={gap_ms} in_cmd={in_cmd}"
    ));
}

#[allow(clippy::too_many_arguments)]
fn begin_identify(
    cache: &mut DeviceCache,
    spectrum: &SpectrumService,
    claims: &ClaimStore,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    hub: &InputHub,
    interpreters: &mut PadInterpreterBank,
    serial: Serial,
    percent: u8,
    identifying: &AtomicBool,
    last_noisy_log: &Mutex<Instant>,
    input_hot: bool,
) -> Option<IdentifySession> {
    let normal = spectrum.color_at(percent);
    log_cmd_begin("Identify", hub);
    let started = Instant::now();
    let (result, timing) = {
        let _op = crate::controller::hid::diag::enter_op("cmd_Identify");
        write_rgb_exclusive(
            cache,
            claims,
            serial.as_ref(),
            identify_flash_color(0, normal),
        )
    };
    if let Err(err) = result {
        app_log::warn(format!("identify failed for {serial}: {err}"));
        log_cmd(
            "Identify",
            &timing,
            started.elapsed(),
            Some(1),
            true,
            last_noisy_log,
        );
        identifying.store(false, Ordering::SeqCst);
        return None;
    }
    sample_serial_into_snapshot(
        cache,
        live_pads,
        hub,
        interpreters,
        serial.as_ref(),
        input_hot,
    );
    Some(IdentifySession {
        serial,
        normal,
        next_write: 1,
        wake_at: Instant::now() + Duration::from_millis(IDENTIFY_FLASH_MS),
        timing,
        flashes: 1,
        started,
    })
}

#[allow(clippy::too_many_arguments)]
fn advance_identify(
    session: &mut Option<IdentifySession>,
    cache: &mut DeviceCache,
    claims: &ClaimStore,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    hub: &InputHub,
    interpreters: &mut PadInterpreterBank,
    identifying: &AtomicBool,
    last_noisy_log: &Mutex<Instant>,
    input_hot: bool,
) {
    let Some(s) = session.as_mut() else {
        return;
    };
    if Instant::now() < s.wake_at {
        return;
    }

    if s.next_write >= IDENTIFY_WRITES {
        let finished = session.take().expect("session present");
        // Exclusive writes already dropped the handle; refresh input snapshot.
        log_cmd(
            "Identify",
            &finished.timing,
            finished.started.elapsed(),
            Some(finished.flashes),
            true,
            last_noisy_log,
        );
        identifying.store(false, Ordering::SeqCst);
        sample_all_inputs(
            cache,
            live_pads,
            hub,
            interpreters,
            input_hot,
            last_noisy_log,
            Some("Identify"),
        );
        return;
    }

    log_cmd_begin("IdentifyFlash", hub);
    let color = identify_flash_color(s.next_write, s.normal);
    let serial = s.serial.clone();
    let (result, t) = {
        let _op = crate::controller::hid::diag::enter_op("cmd_IdentifyFlash");
        write_rgb_exclusive(cache, claims, serial.as_ref(), color)
    };
    s.timing.add_assign(t);
    s.flashes += 1;
    if let Err(err) = result {
        app_log::warn(format!("identify failed for {serial}: {err}"));
        let finished = session.take().expect("session present");
        cache.drop_serial(finished.serial.as_ref());
        log_cmd(
            "Identify",
            &finished.timing,
            finished.started.elapsed(),
            Some(finished.flashes),
            true,
            last_noisy_log,
        );
        identifying.store(false, Ordering::SeqCst);
        return;
    }
    sample_serial_into_snapshot(
        cache,
        live_pads,
        hub,
        interpreters,
        serial.as_ref(),
        input_hot,
    );
    s.next_write += 1;
    s.wake_at = Instant::now() + Duration::from_millis(IDENTIFY_FLASH_MS);
}

fn abort_identify(
    session: &mut Option<IdentifySession>,
    cache: &mut DeviceCache,
    identifying: &AtomicBool,
) {
    if let Some(finished) = session.take() {
        cache.drop_serial(finished.serial.as_ref());
        identifying.store(false, Ordering::SeqCst);
    }
}

/// Rumble backend for a known pad kind (`None` = family lacks motors).
///
/// Keys off the pad's kind, never the family name: an all-false-capability
/// pad resolves to `None` here and no wire write runs.
fn rumble_backend_for(kind: ControllerKind) -> Option<&'static dyn RumbleBackend> {
    driver::find_for_kind(kind).and_then(|d| d.rumble())
}

fn stop_all_rumble(rumble: &mut RumbleCache, active: &mut Vec<ActiveRumble>, claims: &ClaimStore) {
    for (serial, open) in rumble.devices.iter() {
        if let Some(backend) = rumble_backend_for(open.kind) {
            let _ = backend.stop_rumble(&open.device, open.is_bluetooth, serial.as_ref(), claims);
        }
    }
    active.clear();
    rumble.drop_all();
}

/// Stop motors and drop the rumble handle for one pad only.
fn stop_rumble_for_serial(
    rumble: &mut RumbleCache,
    active: &mut Vec<ActiveRumble>,
    serial: &str,
    claims: &ClaimStore,
) {
    let target = Serial::normalize(serial);
    active.retain(|e| e.serial != target);
    if let Some(open) = rumble.devices.get(&target)
        && let Some(backend) = rumble_backend_for(open.kind)
    {
        let _ = backend.stop_rumble(&open.device, open.is_bluetooth, target.as_ref(), claims);
    }
    rumble.drop_serial(target.as_ref());
}

/// Drop the powered-off pad from a nav snapshot; keep sibling pads.
fn readings_without_power_off_target(readings: Vec<NavReading>, serial: &str) -> Vec<NavReading> {
    let target = Serial::normalize(serial);
    readings
        .into_iter()
        .filter(|r| {
            let id = r.id.0.as_str();
            let identity = id.strip_prefix("hid:").unwrap_or(id);
            Serial::normalize(identity) != target
        })
        .collect()
}

fn write_rumble_pulse(
    cache: &mut DeviceCache,
    rumble: &mut RumbleCache,
    claims: &ClaimStore,
    serial: &str,
    right: u8,
    left: u8,
) -> AppResult<()> {
    let target = Serial::normalize(serial);

    // Dispatch through the pad's driver: a family without a rumble backend
    // fails here before any HID open. Unknown serials fall back to the first
    // rumble-capable driver (DualSense today), preserving the old behavior of
    // attempting the write regardless.
    let kind = cache.devices.get(&target).map(|open| open.kind);
    let driver = kind
        .and_then(driver::find_for_kind)
        .or_else(|| DRIVERS.iter().copied().find(|d| d.capabilities().rumble));
    let Some(driver) = driver else {
        return Err(AppError::Hid(format!("rumble: no driver for {target}")));
    };
    let Some(backend) = driver.rumble() else {
        return Err(AppError::Hid(format!("rumble: unsupported for {target}")));
    };

    // Prefer long-lived exclusive rumble handle. On write failure, drop and re-probe.
    for attempt in 0..2u8 {
        if attempt > 0 {
            rumble.drop_serial(target.as_ref());
            crate::controller::hid::diag::diag_info(format!(
                "hid-diag: rumble re-probe serial={target}"
            ));
        }
        match rumble.ensure(&cache.api, target.as_ref()) {
            Ok(open) => {
                let is_bt = open.is_bluetooth;
                match backend.set_rumble(&open.device, is_bt, target.as_ref(), right, left, claims)
                {
                    Ok(()) => {
                        crate::controller::hid::diag::diag_info(format!(
                            "hid-diag: rumble ok serial={target} r={right} l={left} bt={}",
                            u8::from(is_bt)
                        ));
                        return Ok(());
                    }
                    Err(err) => {
                        crate::controller::hid::diag::diag_warn(format!(
                            "hid-diag: rumble write fail serial={target} attempt={attempt} err={err}"
                        ));
                        if attempt == 0 {
                            continue;
                        }
                        // Fall through to input-handle fallback below.
                        break;
                    }
                }
            }
            Err(open_err) => {
                crate::controller::hid::diag::diag_warn(format!(
                    "hid-diag: rumble open fail serial={target} err={open_err}"
                ));
                break;
            }
        }
    }

    // Last resort: input-cache handle (often accepts Ok without motors — warn once).
    if let Ok(open) = cache.ensure(target.as_ref()) {
        if !rumble.fallback_warned {
            app_log::warn(
                "rumble: exclusive open/write failed; writing on input handle (may be silent)",
            );
            rumble.fallback_warned = true;
        }
        return backend
            .set_rumble(
                &open.device,
                open.is_bluetooth,
                target.as_ref(),
                right,
                left,
                claims,
            )
            .map_err(AppError::from);
    }
    Err(AppError::Hid(format!("rumble: no handle for {target}")))
}

fn expire_rumble(
    rumble: &mut RumbleCache,
    active: &mut Vec<ActiveRumble>,
    claims: &ClaimStore,
    now: Instant,
) {
    let mut still = Vec::with_capacity(active.len());
    for entry in active.drain(..) {
        if entry.stop_at > now {
            still.push(entry);
            continue;
        }
        if let Some(open) = rumble.devices.get(&entry.serial)
            && let Some(backend) = rumble_backend_for(open.kind)
        {
            let _ = backend.stop_rumble(
                &open.device,
                open.is_bluetooth,
                entry.serial.as_ref(),
                claims,
            );
        }
    }
    *active = still;
}

/// Run the PowerOff body.
///
/// Full power-off: stop the target pad's rumble/input, keep siblings, send the
/// feature report, and publish a cleared snapshot.
///
/// `link_only` (USB also present): keep the pad, its USB handle, and its live
/// status; only send report `0x08` and clear the Bluetooth link. Never publish
/// `ClearedPowerOff` for this case.
#[allow(clippy::too_many_arguments)]
fn execute_power_off(
    serial: &Serial,
    session: &mut Option<IdentifySession>,
    cache: &mut DeviceCache,
    claims: &ClaimStore,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    rumble: &mut RumbleCache,
    active_rumble: &mut Vec<ActiveRumble>,
    hub: &InputHub,
    identifying: &AtomicBool,
    last_noisy_log: &Mutex<Instant>,
    input_hot: bool,
    link_only: bool,
) {
    if session.as_ref().is_some_and(|s| s.serial == *serial) {
        abort_identify(session, cache, identifying);
    }
    // Capture the pad's family before `forget_live_pad` clears it below.
    let kind = live_pads
        .lock()
        .map(|guard| guard.get(serial).map(|pad| pad.kind))
        .unwrap_or(None);
    stop_rumble_for_serial(rumble, active_rumble, serial.as_ref(), claims);

    if link_only {
        // A BT input handle cannot stay open across the feature report; the
        // USB node is opened again by the sampler after the radio is gone.
        if cache
            .devices
            .get(serial)
            .is_some_and(|open| open.is_bluetooth)
        {
            cache.drop_serial(serial.as_ref());
        }
        log_cmd_begin("BluetoothOff", hub);
    } else {
        // Exclusive feature-report open needs this pad's input handle released only.
        cache.drop_serial(serial.as_ref());
        forget_live_pad(live_pads, serial.as_ref());
        let remaining = hub
            .snapshot_mutex()
            .lock()
            .map(|g| readings_without_power_off_target(g.readings.clone(), serial.as_ref()))
            .unwrap_or_default();
        let kept = remaining.len();
        crate::controller::hid::diag::diag_info(format!(
            "hid-diag: power-off drop serial={} kept_live={kept}",
            serial.as_ref()
        ));
        let reason = if remaining.is_empty() {
            SnapshotReason::ClearedPowerOff
        } else {
            SnapshotReason::SamplePartial
        };
        publish_snapshot(
            hub,
            remaining,
            Vec::new(),
            reason,
            Some("PowerOff"),
            last_noisy_log,
            input_hot,
        );
        log_cmd_begin("PowerOff", hub);
    }
    let started = Instant::now();
    // Dispatch through the pad's driver: a family without power-off support
    // skips the feature report. Unknown serials fall back to the first
    // power-capable driver (DualSense today), preserving the old behavior of
    // attempting the write regardless.
    let (result, timing) = {
        let _ = cache.refresh_device_list();
        let driver = kind
            .and_then(driver::find_for_kind)
            .or_else(|| DRIVERS.iter().copied().find(|d| d.capabilities().power_off));
        match driver {
            Some(driver) => driver.power_off(&cache.api, serial.as_ref()),
            None => (
                Err(AppError::Hid(format!("power-off: no driver for {serial}"))),
                HidPhaseTiming::default(),
            ),
        }
    };
    match result {
        Ok(()) if link_only => {
            forget_link_proof(live_pads, serial.as_ref(), Connection::Bluetooth);
            app_log::info(format!("bluetooth off sent for {serial} (link only)"));
        }
        Ok(()) => app_log::info(format!("power-off sent for {serial}")),
        Err(err) if link_only => {
            app_log::warn(format!("bluetooth off failed for {serial}: {err}"));
        }
        Err(err) => app_log::warn(format!("power-off failed for {serial}: {err}")),
    }
    log_cmd(
        if link_only {
            "BluetoothOff"
        } else {
            "PowerOff"
        },
        &timing,
        started.elapsed(),
        None,
        true,
        last_noisy_log,
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_cmd(
    cmd: HidCmd,
    session: &mut Option<IdentifySession>,
    cache: &mut DeviceCache,
    spectrum: &SpectrumService,
    claims: &ClaimStore,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    rumble: &mut RumbleCache,
    active_rumble: &mut Vec<ActiveRumble>,
    pending_power_off: &mut Option<PendingPowerOff>,
    pulse: &mut LowBatteryPulse,
    hub: &InputHub,
    interpreters: &mut PadInterpreterBank,
    identifying: &AtomicBool,
    last_noisy_log: &Mutex<Instant>,
    input_hot: bool,
) -> bool {
    match cmd {
        HidCmd::Wake => false,
        HidCmd::Shutdown => {
            *pending_power_off = None;
            abort_identify(session, cache, identifying);
            stop_all_rumble(rumble, active_rumble, claims);
            pulse.set_targets(Vec::new());
            cache.drop_all();
            if let Ok(mut guard) = live_pads.lock() {
                guard.clear();
            }
            publish_snapshot(
                hub,
                Vec::new(),
                Vec::new(),
                SnapshotReason::ClearedShutdown,
                Some("Shutdown"),
                last_noisy_log,
                false,
            );
            true
        }
        HidCmd::Identify { serial, percent } => {
            abort_identify(session, cache, identifying);
            identifying.store(true, Ordering::SeqCst);
            *session = begin_identify(
                cache,
                spectrum,
                claims,
                live_pads,
                hub,
                interpreters,
                serial,
                percent,
                identifying,
                last_noisy_log,
                input_hot,
            );
            false
        }
        HidCmd::PowerOff { serial, link_only } => {
            // Abort Identify for this pad immediately (going away), even if deferred.
            if session.as_ref().is_some_and(|s| s.serial == serial) {
                abort_identify(session, cache, identifying);
            }
            if link_only {
                // Keep the pad and cable handle; only the radio goes away.
                execute_power_off(
                    &serial,
                    session,
                    cache,
                    claims,
                    live_pads,
                    rumble,
                    active_rumble,
                    hub,
                    identifying,
                    last_noisy_log,
                    input_hot,
                    true,
                );
                return false;
            }
            let now = Instant::now();
            if let Some(not_before) = rumble_defer_until(active_rumble, now) {
                let remain_ms = not_before.saturating_duration_since(now).as_millis();
                crate::controller::hid::diag::diag_info(format!(
                    "hid-diag: power-off deferred serial={} remain_ms={remain_ms}",
                    serial.as_ref()
                ));
                queue_pending_power_off(pending_power_off, serial, not_before);
                return false;
            }
            execute_power_off(
                &serial,
                session,
                cache,
                claims,
                live_pads,
                rumble,
                active_rumble,
                hub,
                identifying,
                last_noisy_log,
                input_hot,
                false,
            );
            false
        }
        HidCmd::SetRgb { serial, color } => {
            if session.as_ref().is_some_and(|s| s.serial == serial) {
                return false;
            }
            log_cmd_begin("SetRgb", hub);
            let started = Instant::now();
            let (result, timing) = write_rgb_exclusive(cache, claims, serial.as_ref(), color);
            if let Err(err) = result {
                app_log::warn(format!("lightbar write failed for {serial}: {err}"));
            } else {
                claims.note_applied(serial.as_ref(), color);
            }
            log_cmd(
                "SetRgb",
                &timing,
                started.elapsed(),
                None,
                false,
                last_noisy_log,
            );
            false
        }
        HidCmd::Rumble {
            serial,
            right,
            left,
            duration_ms,
        } => {
            let target = Serial::normalize(serial.as_ref());
            // Retrigger: replace any pending stop for this serial.
            active_rumble.retain(|e| e.serial != target);
            match write_rumble_pulse(cache, rumble, claims, target.as_ref(), right, left) {
                Ok(()) => {
                    if duration_ms > 0 && (right > 0 || left > 0) {
                        active_rumble.push(ActiveRumble {
                            serial: target,
                            stop_at: Instant::now() + Duration::from_millis(duration_ms),
                        });
                    } else if let Some(open) = rumble.devices.get(&target)
                        && let Some(backend) = rumble_backend_for(open.kind)
                    {
                        let _ = backend.stop_rumble(
                            &open.device,
                            open.is_bluetooth,
                            target.as_ref(),
                            claims,
                        );
                    }
                }
                Err(err) => {
                    crate::controller::hid::diag::diag_warn(format!(
                        "rumble write failed for {target}: {err}"
                    ));
                }
            }
            false
        }
        HidCmd::RumbleStopAll => {
            stop_all_rumble(rumble, active_rumble, claims);
            false
        }
        HidCmd::SetLowBatteryTargets { targets } => {
            pulse.set_targets(targets);
            false
        }
        HidCmd::RefreshPresence => {
            // Arrival/removal hint: list-only refresh, throttled so bursts
            // collapse. Newcomers are opened by sampling; no reads here.
            // A real arrival also clears probe failure holds (replugged ghost).
            cache.clear_probe_backoff();
            let stale =
                refresh_overdue_at(cache.last_refresh_at, Instant::now(), REFRESH_HINT_THROTTLE);
            if stale {
                crate::controller::hid::diag::diag_info("hid-diag: presence hint refresh");
                let _ = cache.refresh_device_list();
            }
            false
        }
        HidCmd::Poll { previously, reply } => {
            // Incremental: keep input/rumble handles and the live map.
            // Continuous sampling already reaps dead handles (HardFail), the
            // session hold covers transient read misses, and rumble re-probes
            // on write failure — no mass drop needed.
            log_cmd_begin("Poll", hub);
            let started = Instant::now();
            let mut quiet = Vec::new();
            let (result, timing) = {
                let _op = crate::controller::hid::diag::enter_op("cmd_Poll");
                let _ = cache.refresh_device_list();
                poll_incremental(
                    cache,
                    spectrum,
                    claims,
                    live_pads,
                    &previously,
                    &mut quiet,
                    input_hot,
                )
            };
            for serial in quiet {
                cache.queue_launch_serial(serial);
            }
            log_cmd(
                "Poll",
                &timing,
                started.elapsed(),
                None,
                true,
                last_noisy_log,
            );
            let _ = reply.send(result);
            false
        }
    }
}

/// Cold-poll link proof for the node the sample loop does **not** own.
///
/// A dual-link pad's input handle is one bus; the other node is never sampled,
/// so its badge would otherwise be whatever was last seen. On a non-hot poll
/// (the pad is idle), open each enumerated non-input path, read it, and union
/// or clear the link. Failures use the existing probe backoff; two consecutive
/// failures drop the link so a disconnected BT ghost cannot leave a stale badge.
///
/// Must run before the live snapshot is taken, and must never run while input
/// is hot or the pad is actively used (the sample loop owns the reports).
fn prove_other_links(
    cache: &mut DeviceCache,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    devices: &[(String, String, Option<Connection>)],
    input_hot: bool,
    now: Instant,
    timing: &mut HidPhaseTiming,
) {
    if devices.is_empty() {
        return;
    }

    let targets: Vec<(Serial, Connection, Connection, Option<Instant>, Links)> = {
        let Ok(guard) = live_pads.lock() else {
            return;
        };
        guard
            .iter()
            .map(|(serial, pad)| {
                let held = cache
                    .devices
                    .get(serial)
                    .map(|open| {
                        if open.is_bluetooth {
                            Connection::Bluetooth
                        } else {
                            Connection::Usb
                        }
                    })
                    .unwrap_or(pad.reading.connection);
                (
                    serial.clone(),
                    held,
                    pad.reading.connection,
                    pad.last_input_at,
                    pad.links,
                )
            })
            .collect()
    };
    let skipped: std::collections::HashSet<String> =
        cache.probe_skipped_paths().into_iter().collect();

    for (serial, held, reading_link, last_input_at, links) in targets {
        // A non-input link that vanished from a freshly refreshed list is gone.
        // The held/sampling link is owned by the sample loop's silence path.
        for link in [Connection::Usb, Connection::Bluetooth] {
            if link == held || !links.contains(link) {
                continue;
            }
            let enumerated = devices.iter().any(|(path, hint, path_link)| {
                *path_link == Some(link) && path_matches_serial(cache, path, hint, &serial)
            });
            if !enumerated {
                forget_link_proof(live_pads, serial.as_ref(), link);
                crate::controller::hid::diag::diag_info(format!(
                    "hid-diag: link absent serial={serial} link={}",
                    link.as_str()
                ));
            }
        }

        if input_hot || pad_input_active_at(last_input_at, now) {
            continue;
        }
        for (path, hint, path_link) in devices {
            let Some(link) = path_link else {
                continue;
            };
            // The sample loop owns the input link; never probe it here unless
            // the stored reading still comes from a different (old) link —
            // e.g. after a BT→USB handle upgrade while idle.
            if *link == held && reading_link == held {
                continue;
            }
            let key = poll_key_for_hint(hint, cache.resolved_serial_for_path(path));
            if key.as_ref() != Some(&serial) && Serial::normalize(hint) != serial {
                continue;
            }
            if skipped.contains(path) {
                continue;
            }

            let read_started = Instant::now();
            let probed: Option<(String, battery::BatteryReading, ControllerKind)> = (|| {
                let api = &cache.api;
                let info = api
                    .device_list()
                    .filter(|d| driver::is_gamepad(d))
                    .find(|d| d.path().to_string_lossy().into_owned() == *path)?;
                let driver = driver::find_for_info(info)?;
                let product = driver.product_name(info.product_id()).to_string();
                let device = info.open_device(api).ok()?;
                let identity = resolve_device_identity(info, &device);
                if Serial::normalize(identity.as_str()) != serial {
                    return None;
                }
                let read = if *link == Connection::Bluetooth {
                    driver.read_battery(&device)
                } else {
                    driver.read_battery_fast(&device)
                };
                read.ok().map(|reading| (product, reading, driver.kind()))
            })(
            );

            match probed {
                Some((product, reading, kind)) => {
                    cache.note_probe_result(path, true);
                    if *link == Connection::Usb && reading_link != Connection::Usb {
                        remember_live_pad(
                            live_pads,
                            serial.as_ref(),
                            product,
                            reading,
                            kind,
                            false,
                        );
                    } else {
                        remember_link_proof(live_pads, serial.as_ref(), *link);
                    }
                    crate::controller::hid::diag::diag_info(format!(
                        "hid-diag: link proof serial={serial} link={} paths={}",
                        link.as_str(),
                        devices.len()
                    ));
                }
                None => {
                    cache.note_probe_result(path, false);
                    if *link != held && cache.probe_fails(path) >= 2 {
                        forget_link_proof(live_pads, serial.as_ref(), *link);
                        crate::controller::hid::diag::diag_info(format!(
                            "hid-diag: link lost serial={serial} link={}",
                            link.as_str()
                        ));
                    }
                }
            }
            timing.io_ms += read_started.elapsed().as_millis();
        }
    }
}

/// Incremental poll: reuse cached input handles, skip blocking battery reads
/// when the sample path has fresh data, and reassert lightbar only where due.
///
/// Blocking reads are reserved for new serials (full attempts) and stale pads
/// (fail-fast on the cached handle, full re-probe only after a drop).
/// Full probes that fail are held off per path (30s doubling to 5min) so a
/// ghost node cannot cost ~1s of worker time on every liveness tick; while
/// input is hot, previously failed paths are deferred outright.
/// Successful reads refresh the live map via [`remember_live_pad`]; pads the
/// poll misses are left alone so sampling (not a map wipe) owns liveness.
fn poll_incremental(
    cache: &mut DeviceCache,
    spectrum: &SpectrumService,
    claims: &ClaimStore,
    live_pads: &Mutex<HashMap<Serial, LivePadStatus>>,
    previously: &[Serial],
    launch_quiet: &mut Vec<Serial>,
    input_hot: bool,
) -> (AppResult<Vec<ControllerStatus>>, HidPhaseTiming) {
    let mut timing = HidPhaseTiming::default();
    let now = Instant::now();

    let enum_started = Instant::now();
    let devices: Vec<(String, String, Option<Connection>)> = cache
        .api
        .device_list()
        .filter(|d| driver::is_gamepad(d))
        .map(|d| {
            (
                d.path().to_string_lossy().into_owned(),
                hid_serial(d),
                connection_for_bus(d.bus_type()),
            )
        })
        .collect();
    timing.enumerate_ms += enum_started.elapsed().as_millis();

    if devices.is_empty() {
        claims.sync(std::iter::empty::<&str>());
        return (Ok(Vec::new()), timing);
    }

    // Cold polls prove/clear the link the sample loop does not own. This must
    // run before the live snapshot so the statuses below carry the new links.
    prove_other_links(cache, live_pads, &devices, input_hot, now, &mut timing);

    // Fresh live batteries (single lock; released before any HID I/O).
    let live_snapshot: HashMap<Serial, LivePadSnapshot> = live_pads
        .lock()
        .map(|guard| {
            guard
                .iter()
                .map(|(serial, pad)| {
                    (
                        serial.clone(),
                        (
                            pad.product.clone(),
                            pad.reading.clone(),
                            pad.updated_at,
                            pad.last_input_at,
                            pad.kind,
                            pad.links,
                        ),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    // Probe-failure holds: skip paths inside their exponential window, and
    // while live input is hot, defer *any* path that already failed a probe so
    // a ghost node cannot stall the ~4ms sample loop between liveness polls.
    // A fresh live reading proves the remaining pads are fine; the deferred
    // path retries when input goes cold (or after an arrival hint clears it).
    let mut skip_probe: std::collections::HashSet<String> =
        cache.probe_skipped_paths().into_iter().collect();
    let live_fresh = live_snapshot
        .values()
        .any(|(_, _, at, _, _, _)| now.saturating_duration_since(*at) < POLL_LIVE_BATTERY_STALE);
    if input_hot && live_fresh {
        skip_probe.extend(cache.failed_probe_paths());
    }
    let log_probe_skip = cache.probe_skip_log_due(now);

    let mut statuses: Vec<ControllerStatus> = Vec::with_capacity(devices.len());
    for (path, hint, _path_link) in devices {
        let key = poll_key_for_hint(&hint, cache.resolved_serial_for_path(&path))
            .unwrap_or_else(|| Serial::normalize(&hint));
        // An actively used pad (input within ~3s) is never probed: its battery
        // comes from the live input stream. Applies even when the cached
        // handle was dropped.
        let actively_used = live_snapshot
            .get(&key)
            .is_some_and(|(_, _, _, input_at, _, _)| pad_input_active_at(*input_at, now));
        // A live sample already proves the pad is present and carries its
        // battery. Emit status straight from it, even when the cached handle
        // is gone and a full probe would be skipped while input is hot.
        // Without this, a serial-less USB interface that missed one poll could
        // never re-enter the session while the user kept using the pad.
        if is_storable_serial(key.as_ref())
            && let Some((product, reading, at, input_at, kind, links)) = live_snapshot.get(&key)
            && (pad_input_active_at(*input_at, now)
                || now.saturating_duration_since(*at) < POLL_LIVE_BATTERY_STALE
                || input_hot)
            && let Some(driver) = driver::find_for_kind(*kind)
        {
            if let Some(serial) = cache.launch_paths.take_serial_for_path(&path, key.as_ref()) {
                launch_quiet.push(serial);
            }
            statuses.push(poll::status_from_reading_with_links(
                driver,
                product,
                reading,
                key.clone(),
                *links,
            ));
            continue;
        }
        // Known pad on a live handle: fresh samples cost zero HID reads.
        if is_storable_serial(key.as_ref()) && cache.devices.contains_key(&key) {
            if let Some((product, reading, at, input_at, _, links)) = live_snapshot.get(&key)
                && (pad_input_active_at(*input_at, now)
                    || now.saturating_duration_since(*at) < POLL_LIVE_BATTERY_STALE
                    // While input is hot, the sample loop is the sole reader:
                    // a battery probe here would consume a report the source
                    // interpreter needs (and can eat a press/release edge).
                    || input_hot)
                && let Some(driver) = cache
                    .devices
                    .get(&key)
                    .and_then(|open| driver::find_for_kind(open.kind))
            {
                if let Some(serial) = cache.launch_paths.take_serial_for_path(&path, key.as_ref()) {
                    launch_quiet.push(serial);
                }
                statuses.push(poll::status_from_reading_with_links(
                    driver, product, reading, key, *links,
                ));
                continue;
            }
            // Stale: fail-fast read on the cached handle (no extra open).
            let io_started = Instant::now();
            let stale = cache.devices.get(&key).and_then(|open| {
                driver::find_for_kind(open.kind).map(|d| {
                    (
                        open.product.clone(),
                        open.kind,
                        d.read_battery_fast(&open.device),
                    )
                })
            });
            timing.io_ms += io_started.elapsed().as_millis();
            match stale {
                Some((product, kind, Ok(reading))) => {
                    cache.note_probe_result(&path, true);
                    if let Some(serial) =
                        cache.launch_paths.take_serial_for_path(&path, key.as_ref())
                    {
                        launch_quiet.push(serial);
                    }
                    remember_live_pad(
                        live_pads,
                        key.as_ref(),
                        product.clone(),
                        reading.clone(),
                        kind,
                        false,
                    );
                    let links = live_snapshot
                        .get(&key)
                        .map(|(_, _, _, _, _, links)| *links)
                        .unwrap_or_default()
                        .with(reading.connection);
                    if let Some(driver) = driver::find_for_kind(kind) {
                        statuses.push(poll::status_from_reading_with_links(
                            driver, &product, &reading, key, links,
                        ));
                    }
                    continue;
                }
                _ => {
                    // Dead handle or unreadable pad: drop and full re-probe below.
                    // Sampling reaps the handle concurrently; the session hold
                    // covers this single miss.
                    cache.drop_serial(key.as_ref());
                }
            }
        }
        // Full probe: new serial, unknown hint, or re-probe after a drop.
        // Re-resolve the device by path (list may have shifted since enumerate).
        // While input is hot the sample loop owns every input report; opening
        // or probing here could consume a press/release before the interpreter.
        if skip_probe.contains(&path) || actively_used || input_hot {
            if log_probe_skip {
                let reason = if actively_used {
                    "active"
                } else if input_hot {
                    "input-hot"
                } else {
                    "backoff"
                };
                crate::controller::hid::diag::diag_info(format!(
                    "hid-diag: probe skip path={path} reason={reason} fails={} input_hot={}",
                    cache.probe_fails(&path),
                    input_hot as u8
                ));
            }
            continue;
        }
        let open_started = Instant::now();
        let probed: Option<(
            String,
            String,
            battery::BatteryReading,
            u128,
            ControllerKind,
        )> = (|| {
            let api = &cache.api;
            let info = api
                .device_list()
                .filter(|d| driver::is_gamepad(d))
                .find(|d| d.path().to_string_lossy().into_owned() == path)?;
            let driver = driver::find_for_info(info)?;
            let product = driver.product_name(info.product_id()).to_string();
            let hid = hid_serial(info);
            let device = match info.open_device(api) {
                Ok(d) => {
                    crate::controller::hid::diag::trace_open(
                        "poll",
                        info,
                        &hid,
                        open_started.elapsed().as_millis(),
                        Ok(()),
                    );
                    d
                }
                Err(err) => {
                    crate::controller::hid::diag::trace_open(
                        "poll",
                        info,
                        &hid,
                        open_started.elapsed().as_millis(),
                        Err(&err.to_string()),
                    );
                    app_log::warn(format!(
                        "failed to open {product} (hid serial {hid}): {err}"
                    ));
                    return None;
                }
            };
            let serial = resolve_device_identity(info, &device);
            let io_started = Instant::now();
            // Known pads re-probe fail-fast; first-seen serials get the full
            // attempt budget for a cold BT report.
            let fast = cache.probe_fails(&path) > 0
                || previously
                    .iter()
                    .any(|s| Serial::normalize(s.as_ref()) == key)
                || live_snapshot.contains_key(&key);
            let read = if fast {
                driver.read_battery_fast(&device)
            } else {
                driver.read_battery(&device)
            };
            match read {
                Ok(reading) => {
                    let io_ms = io_started.elapsed().as_millis();
                    drop(device);
                    Some((serial, product, reading, io_ms, driver.kind()))
                }
                Err(err) => {
                    let io_ms = io_started.elapsed().as_millis();
                    crate::controller::hid::diag::trace_read(
                        "poll",
                        &serial,
                        crate::controller::hid::diag::bus_tag(info.bus_type()),
                        io_ms,
                        &format!("fail=battery err={err}"),
                        false,
                    );
                    app_log::warn(format!(
                        "failed to read {product} (hid serial {hid}): {err}"
                    ));
                    // Pad stays missing this tick; the session hold covers it.
                    None
                }
            }
        })();
        timing.open_ms += open_started.elapsed().as_millis();
        cache.note_probe_result(&path, probed.is_some());
        let Some((serial, product, reading, io_ms, kind)) = probed else {
            continue;
        };
        timing.io_ms += io_ms;
        cache.note_resolved_path(&path, &serial);
        if let Some(serial) = cache.launch_paths.take_serial_for_path(&path, &serial) {
            launch_quiet.push(serial);
        }
        remember_live_pad(
            live_pads,
            &serial,
            product.clone(),
            reading.clone(),
            kind,
            false,
        );
        let Some(driver) = driver::find_for_kind(kind) else {
            continue;
        };
        let links = live_snapshot
            .get(&Serial::normalize(&serial))
            .map(|(_, _, _, _, _, links)| *links)
            .unwrap_or_default()
            .with(reading.connection);
        statuses.push(poll::status_from_reading_with_links(
            driver, &product, &reading, serial, links,
        ));
    }

    let mut statuses = battery::merge_statuses(statuses);
    statuses.sort_by(|a, b| a.serial.cmp(&b.serial));
    for (i, status) in statuses.iter_mut().enumerate() {
        status.index = i + 1;
    }

    poll::reassert_lightbar_for_pads(
        &cache.api,
        spectrum,
        claims,
        previously,
        statuses.iter(),
        &mut timing,
        DRIVERS,
    );
    (Ok(statuses), timing)
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    rx: Receiver<HidCmd>,
    identifying: Arc<AtomicBool>,
    input_hot: Arc<AtomicBool>,
    last_noisy_log: Arc<Mutex<Instant>>,
    input_hub: Arc<InputHub>,
    presence: Arc<Mutex<Vec<String>>>,
    live_pads: Arc<Mutex<HashMap<Serial, LivePadStatus>>>,
    launch_serials: Arc<Mutex<Vec<Serial>>>,
    spectrum: SpectrumService,
    claims: Arc<ClaimStore>,
) {
    let mut cache = match DeviceCache::new(presence, launch_serials, spectrum, Arc::clone(&claims))
    {
        Ok(c) => c,
        Err(err) => {
            app_log::warn(format!("hid-worker: HidApi init failed: {err}"));
            return;
        }
    };
    // Owned copies for HID color reads + lightbar claims; cloned (never held
    // across writes) so the `&mut cache` borrows below never alias the
    // borrowed values.
    let spectrum = cache.spectrum.clone();
    let claims_owned = cache.claims.clone();
    let claims: &ClaimStore = &claims_owned;
    // Clear claims poisoned by prior no-op writes on input-cache handles.
    claims.forget_all();
    let mut rumble = RumbleCache::new();
    let mut active_rumble: Vec<ActiveRumble> = Vec::new();
    let mut pending_power_off: Option<PendingPowerOff> = None;
    let mut pulse = LowBatteryPulse::new();
    let mut session: Option<IdentifySession> = None;
    let mut interpreters = PadInterpreterBank::default();
    let mut stall_logged = false;
    let mut in_cmd = "none";

    loop {
        crate::controller::hid::diag::note_progress("worker_loop");
        let hot = input_hot.load(Ordering::Relaxed);
        let now = Instant::now();
        expire_rumble(&mut rumble, &mut active_rumble, claims, now);
        for serial in take_due_power_offs(&mut pending_power_off, &active_rumble, now) {
            execute_power_off(
                &serial,
                &mut session,
                &mut cache,
                claims,
                &live_pads,
                &mut rumble,
                &mut active_rumble,
                &input_hub,
                &identifying,
                &last_noisy_log,
                hot,
                false,
            );
        }
        let identifying_now = session.is_some() || identifying.load(Ordering::SeqCst);
        if pulse.tick(&mut cache, &spectrum, claims, identifying_now, now) {
            in_cmd = "LowBatteryPulse";
        }
        maybe_log_sample_stall(&input_hub, hot, in_cmd, &mut stall_logged, &last_noisy_log);

        if session
            .as_ref()
            .is_some_and(|s| Instant::now() >= s.wake_at)
        {
            in_cmd = "Identify";
            advance_identify(
                &mut session,
                &mut cache,
                claims,
                &live_pads,
                &input_hub,
                &mut interpreters,
                &identifying,
                &last_noisy_log,
                hot,
            );
            if session.is_none() {
                in_cmd = "none";
            }
            continue;
        }

        // Prefer immediate cmd handling; never sleep before draining HID when hot.
        match rx.try_recv() {
            Ok(cmd) => {
                in_cmd = match &cmd {
                    HidCmd::Poll { .. } => "Poll",
                    HidCmd::Identify { .. } => "Identify",
                    HidCmd::PowerOff { .. } => "PowerOff",
                    HidCmd::SetRgb { .. } => "SetRgb",
                    HidCmd::Rumble { .. } => "Rumble",
                    HidCmd::RumbleStopAll => "RumbleStopAll",
                    HidCmd::SetLowBatteryTargets { .. } => "SetLowBatteryTargets",
                    HidCmd::RefreshPresence => "RefreshPresence",
                    HidCmd::Wake => "Wake",
                    HidCmd::Shutdown => "Shutdown",
                };
                if handle_cmd(
                    cmd,
                    &mut session,
                    &mut cache,
                    &spectrum,
                    claims,
                    &live_pads,
                    &mut rumble,
                    &mut active_rumble,
                    &mut pending_power_off,
                    &mut pulse,
                    &input_hub,
                    &mut interpreters,
                    &identifying,
                    &last_noisy_log,
                    hot,
                ) {
                    break;
                }
                if session.is_none() {
                    in_cmd = "none";
                }
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }

        let pulse_pending = pulse
            .wake_at()
            .is_some_and(|t| t <= Instant::now() + ACTIVE_POLL);
        let power_off_waiting = pending_power_off.is_some();
        if hot
            || session.is_some()
            || !active_rumble.is_empty()
            || pulse_pending
            || power_off_waiting
        {
            if let Some(s) = session.as_ref() {
                let serial = s.serial.clone();
                let until_flash = s
                    .wake_at
                    .saturating_duration_since(Instant::now())
                    .min(IDENTIFY_SAMPLE_POLL);
                sample_serial_into_snapshot(
                    &mut cache,
                    &live_pads,
                    &input_hub,
                    &mut interpreters,
                    serial.as_ref(),
                    hot,
                );
                if !until_flash.is_zero() {
                    thread::sleep(until_flash.min(ACTIVE_POLL));
                }
            } else if hot {
                sample_all_inputs(
                    &mut cache,
                    &live_pads,
                    &input_hub,
                    &mut interpreters,
                    hot,
                    &last_noisy_log,
                    None,
                );
            } else {
                // Rumble/pulse stop pending while input is cold — wake soon, no sample.
                let sleep_for = pulse
                    .wake_at()
                    .map(|t| t.saturating_duration_since(Instant::now()))
                    .unwrap_or(ACTIVE_POLL)
                    .min(ACTIVE_POLL);
                if !sleep_for.is_zero() {
                    thread::sleep(sleep_for);
                }
            }
            continue;
        }

        // Cold idle: input is not live and no output is pending (the branch
        // above owns hot / Identify / rumble / pulse-imminent / power-off).
        // Block until the next command, arrival hint, pulse deadline, or
        // presence heartbeat — never sample here. Battery/liveness come from
        // Poll on App demand, which refreshes the list itself.
        let idle_timeout =
            idle_timeout_for(pulse.wake_at(), cache.devices.is_empty(), Instant::now());
        match rx.recv_timeout(idle_timeout) {
            Ok(cmd) => {
                in_cmd = match &cmd {
                    HidCmd::Poll { .. } => "Poll",
                    HidCmd::Identify { .. } => "Identify",
                    HidCmd::PowerOff { .. } => "PowerOff",
                    HidCmd::SetRgb { .. } => "SetRgb",
                    HidCmd::Rumble { .. } => "Rumble",
                    HidCmd::RumbleStopAll => "RumbleStopAll",
                    HidCmd::SetLowBatteryTargets { .. } => "SetLowBatteryTargets",
                    HidCmd::RefreshPresence => "RefreshPresence",
                    HidCmd::Wake => "Wake",
                    HidCmd::Shutdown => "Shutdown",
                };
                if handle_cmd(
                    cmd,
                    &mut session,
                    &mut cache,
                    &spectrum,
                    claims,
                    &live_pads,
                    &mut rumble,
                    &mut active_rumble,
                    &mut pending_power_off,
                    &mut pulse,
                    &input_hub,
                    &mut interpreters,
                    &identifying,
                    &last_noisy_log,
                    hot,
                ) {
                    break;
                }
                if session.is_none() {
                    in_cmd = "none";
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if pulse.wake_at().is_none() {
                    // Heartbeat: keep presence fresh on platforms without an
                    // OS arrival watcher (macOS); watcher hints cover the rest.
                    let _ = cache.refresh_device_list();
                }
                // Else: pulse deadline reached — loop around so pulse.tick()
                // at the top advances the schedule (no sampling while cold).
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn log_cmd(
    cmd: &str,
    timing: &HidPhaseTiming,
    total: Duration,
    flashes: Option<u32>,
    always: bool,
    last_noisy_log: &Mutex<Instant>,
) {
    let total_ms = total.as_millis();
    if !always {
        let slow = total_ms >= SLOW_CMD_LOG_MS;
        let due = last_noisy_log
            .lock()
            .map(|t| t.elapsed() >= PULSE_SAMPLE_LOG_INTERVAL)
            .unwrap_or(true);
        if !slow && !due {
            return;
        }
        if let Ok(mut guard) = last_noisy_log.lock() {
            *guard = Instant::now();
        }
    }

    let flash_part = flashes.map(|n| format!(" flashes={n}")).unwrap_or_default();
    app_log::info(format!(
        "hid-worker: cmd={cmd}{flash_part} enumerate_ms={} open_ms={} io_ms={} total_ms={}",
        timing.enumerate_ms, timing.open_ms, timing.io_ms, total_ms
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_cable_upgrades_a_bt_handle_only() {
        assert!(should_upgrade_to_usb(true, true));
        assert!(!should_upgrade_to_usb(true, false));
        assert!(!should_upgrade_to_usb(false, true));
        assert!(!should_upgrade_to_usb(false, false));
    }

    #[test]
    fn bus_mapping_keeps_dualsense_links_only() {
        assert_eq!(connection_for_bus(BusType::Usb), Some(Connection::Usb));
        assert_eq!(
            connection_for_bus(BusType::Bluetooth),
            Some(Connection::Bluetooth)
        );
        assert_eq!(connection_for_bus(BusType::Unknown), None);
        assert_eq!(connection_for_bus(BusType::I2c), None);
    }

    #[test]
    fn active_pad_window_is_bounded() {
        let now = Instant::now();
        assert!(!pad_input_active_at(None, now));
        assert!(pad_input_active_at(Some(now), now));
        assert!(pad_input_active_at(
            Some(now),
            now + Duration::from_millis(2999)
        ));
        assert!(!pad_input_active_at(
            Some(now),
            now + Duration::from_secs(3)
        ));
        assert!(!pad_input_active_at(
            Some(now),
            now + Duration::from_secs(30)
        ));
    }

    #[test]
    fn serialless_hid_path_reuses_resolved_serial() {
        let resolved = Serial::normalize("444648164f65");
        assert_eq!(
            poll_key_for_hint("", Some(&resolved)),
            Some(resolved.clone()),
            "empty serial hint must reuse the path's resolved serial"
        );
        assert_eq!(
            poll_key_for_hint("unknown", Some(&resolved)),
            Some(resolved.clone()),
            "non-storable hints fall back to the resolved serial"
        );
        assert_eq!(
            poll_key_for_hint("aa:bb:cc", Some(&resolved)),
            Some(Serial::normalize("aa:bb:cc")),
            "a real hint always wins"
        );
        assert_eq!(poll_key_for_hint("", None), None);
    }

    #[test]
    fn probe_backoff_window_doubles_to_cap() {
        assert_eq!(probe_backoff_window(0), Duration::ZERO);
        assert_eq!(probe_backoff_window(1), Duration::from_secs(1));
        assert_eq!(probe_backoff_window(2), Duration::from_secs(2));
        assert_eq!(probe_backoff_window(3), Duration::from_secs(4));
        assert_eq!(probe_backoff_window(4), Duration::from_secs(8));
        assert_eq!(probe_backoff_window(5), Duration::from_secs(16));
        assert_eq!(probe_backoff_window(6), Duration::from_secs(32));
        assert_eq!(probe_backoff_window(9), Duration::from_secs(256));
        assert_eq!(probe_backoff_window(10), Duration::from_secs(300));
        assert_eq!(probe_backoff_window(50), Duration::from_secs(300));
    }

    #[test]
    fn probe_skip_only_inside_window() {
        let now = Instant::now();
        assert!(!probe_skip_at(0, now, now));
        assert!(probe_skip_at(1, now, now));
        assert!(probe_skip_at(1, now, now + Duration::from_millis(999)));
        assert!(!probe_skip_at(1, now, now + Duration::from_secs(1)));
        assert!(probe_skip_at(3, now, now + Duration::from_secs(3)));
        assert!(!probe_skip_at(3, now, now + Duration::from_secs(4)));
    }

    #[test]
    fn rumble_defer_until_none_when_empty() {
        let now = Instant::now();
        assert!(rumble_defer_until(&[], now).is_none());
    }

    #[test]
    fn rumble_defer_until_ignores_already_due() {
        let now = Instant::now();
        let active = vec![ActiveRumble {
            serial: "a".into(),
            stop_at: now,
        }];
        assert!(rumble_defer_until(&active, now).is_none());
    }

    #[test]
    fn rumble_defer_until_is_latest_future_stop() {
        let now = Instant::now();
        let early = now + Duration::from_millis(40);
        let late = now + Duration::from_millis(90);
        let active = vec![
            ActiveRumble {
                serial: "a".into(),
                stop_at: early,
            },
            ActiveRumble {
                serial: "b".into(),
                stop_at: late,
            },
        ];
        assert_eq!(rumble_defer_until(&active, now), Some(late));
    }

    #[test]
    fn pending_power_off_waits_until_deadline() {
        let now = Instant::now();
        let stop = now + Duration::from_millis(90);
        let mut pending = None;
        queue_pending_power_off(&mut pending, "pad1".into(), stop);

        let active = vec![ActiveRumble {
            serial: "pad1".into(),
            stop_at: stop,
        }];
        assert!(take_due_power_offs(&mut pending, &active, now).is_empty());
        assert!(pending.is_some());

        let due = take_due_power_offs(&mut pending, &[], stop);
        assert_eq!(due, vec![Serial::from("pad1")]);
        assert!(pending.is_none());
    }

    #[test]
    fn pending_power_off_ready_when_pulses_cleared_early() {
        let now = Instant::now();
        let stop = now + Duration::from_millis(90);
        let mut pending = None;
        queue_pending_power_off(&mut pending, "pad1".into(), stop);
        // RumbleStopAll / expire cleared pulses before the clock deadline.
        let due = take_due_power_offs(&mut pending, &[], now);
        assert_eq!(due, vec![Serial::from("pad1")]);
    }

    #[test]
    fn second_power_off_joins_pending_with_shared_deadline() {
        let now = Instant::now();
        let early = now + Duration::from_millis(50);
        let late = now + Duration::from_millis(90);
        let mut pending = None;
        queue_pending_power_off(&mut pending, "a".into(), early);
        queue_pending_power_off(&mut pending, "b".into(), late);
        let p = pending.as_ref().expect("pending");
        assert_eq!(p.serials, vec![Serial::from("a"), Serial::from("b")]);
        assert_eq!(p.not_before, late);
    }

    #[test]
    fn silence_streak_holds_until_threshold() {
        assert_eq!(advance_silence_streak(0), (1, false));
        assert_eq!(
            advance_silence_streak(LIVE_SILENCE_TIMEOUTS - 2),
            (LIVE_SILENCE_TIMEOUTS - 1, false)
        );
        assert_eq!(
            advance_silence_streak(LIVE_SILENCE_TIMEOUTS - 1),
            (LIVE_SILENCE_TIMEOUTS, true)
        );
        assert_eq!(
            advance_silence_streak(LIVE_SILENCE_TIMEOUTS),
            (LIVE_SILENCE_TIMEOUTS + 1, true)
        );
    }

    fn stub_reading(id: &str) -> NavReading {
        NavReading {
            id: launcher_input::PadId(id.to_string()),
            sample: launcher_input::PadSample::default(),
            source: launcher_input::NAV_SOURCE_HID,
        }
    }

    #[test]
    fn power_off_snapshot_keeps_sibling_pad() {
        let readings = vec![
            stub_reading("hid:444648156926"),
            stub_reading("hid:444648164f65"),
        ];
        let kept = readings_without_power_off_target(readings, "44:46:48:15:69:26");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id.0, "hid:444648164f65");
    }

    #[test]
    fn power_off_snapshot_clears_when_last_pad() {
        let readings = vec![stub_reading("hid:aabbccddeeff")];
        let kept = readings_without_power_off_target(readings, "aa-bb-cc-dd-ee-ff");
        assert!(kept.is_empty());
    }

    #[test]
    fn backoff_skips_after_threshold_inside_window() {
        let now = Instant::now();
        assert!(!backoff_skip_at(OPEN_BACKOFF_THRESHOLD - 1, now, now));
        assert!(backoff_skip_at(OPEN_BACKOFF_THRESHOLD, now, now));
        assert!(!backoff_skip_at(
            OPEN_BACKOFF_THRESHOLD,
            now - OPEN_BACKOFF_WINDOW,
            now
        ));
    }

    #[test]
    fn ghost_path_backoff_clears_on_success_and_refresh() {
        let presence = Arc::new(Mutex::new(Vec::new()));
        let launch_serials = Arc::new(Mutex::new(Vec::new()));
        let mut cache = DeviceCache::new(
            presence,
            launch_serials,
            SpectrumService::default(),
            Arc::new(ClaimStore::new()),
        )
        .expect("hidapi init");
        let ghost = "ghost-path".to_string();
        cache.note_open_result(&ghost, false);
        cache.note_open_result(&ghost, false);
        assert!(!cache.backoff_skipped_paths().contains(&ghost));
        cache.note_open_result(&ghost, false);
        assert!(cache.backoff_skipped_paths().contains(&ghost));
        cache.note_open_result(&ghost, true);
        assert!(!cache.backoff_skipped_paths().contains(&ghost));

        // A refresh that no longer lists the path drops its record, so a
        // reappearing device retries immediately instead of waiting out backoff.
        cache.note_open_result(&ghost, false);
        cache.note_open_result(&ghost, false);
        cache.note_open_result(&ghost, false);
        assert!(cache.backoff_skipped_paths().contains(&ghost));
        let _ = cache.refresh_device_list();
        if !cache
            .api
            .device_list()
            .any(|d| d.path().to_string_lossy().into_owned() == ghost)
        {
            assert!(!cache.backoff_skipped_paths().contains(&ghost));
        }
    }

    #[test]
    fn refresh_overdue_bounds_hot_deferral() {
        let now = Instant::now();
        assert!(refresh_overdue_at(None, now, HOT_ENUM_MAX_DEFER));
        assert!(!refresh_overdue_at(Some(now), now, HOT_ENUM_MAX_DEFER));
        assert!(!refresh_overdue_at(
            Some(now - HOT_ENUM_MAX_DEFER + Duration::from_secs(1)),
            now,
            HOT_ENUM_MAX_DEFER
        ));
        assert!(refresh_overdue_at(
            Some(now - HOT_ENUM_MAX_DEFER),
            now,
            HOT_ENUM_MAX_DEFER
        ));
    }

    #[test]
    fn presence_enum_interval_empty_is_fast_open_is_slow() {
        assert_eq!(presence_enum_interval(true, true), PRESENCE_INTERVAL_EMPTY);
        assert_eq!(presence_enum_interval(true, false), PRESENCE_INTERVAL_EMPTY);
        // Hot + open must not use the EMPTY cadence (hidapi_refresh stall).
        assert_eq!(presence_enum_interval(false, true), PRESENCE_INTERVAL);
        assert_eq!(presence_enum_interval(false, false), PRESENCE_INTERVAL);
    }

    #[test]
    fn hot_store_wakes_only_on_flip() {
        assert!(hot_store_wakes(false, true));
        assert!(hot_store_wakes(true, false));
        assert!(!hot_store_wakes(false, false));
        assert!(!hot_store_wakes(true, true));
    }

    #[test]
    fn cold_heartbeat_is_short_empty_long_open() {
        // Empty: first-connect depends on it where no OS watcher runs.
        assert_eq!(cold_heartbeat_timeout(true), COLD_PRESENCE_HEARTBEAT);
        // Open but cold: App liveness polls refresh sooner anyway.
        assert_eq!(cold_heartbeat_timeout(false), HOT_ENUM_MAX_DEFER);
        assert!(COLD_PRESENCE_HEARTBEAT < HOT_ENUM_MAX_DEFER);
    }

    #[test]
    fn idle_timeout_prefers_pulse_deadline_then_heartbeat() {
        let now = Instant::now();
        // No pulse: heartbeat by open state.
        assert_eq!(idle_timeout_for(None, true, now), COLD_PRESENCE_HEARTBEAT);
        assert_eq!(idle_timeout_for(None, false, now), HOT_ENUM_MAX_DEFER);
        // Pulse deadline sooner than heartbeat wins (pulse gap cadence, not 50ms).
        let soon = now + Duration::from_millis(400);
        assert_eq!(
            idle_timeout_for(Some(soon), true, now),
            Duration::from_millis(400)
        );
        // Pulse deadline past the heartbeat is capped.
        let far = now + Duration::from_secs(60);
        assert_eq!(
            idle_timeout_for(Some(far), true, now),
            COLD_PRESENCE_HEARTBEAT
        );
        assert_eq!(idle_timeout_for(Some(far), false, now), HOT_ENUM_MAX_DEFER);
        // Elapsed deadline floors at 1ms (never busy-spins on zero).
        let past = now - Duration::from_millis(10);
        assert_eq!(
            idle_timeout_for(Some(past), true, now),
            Duration::from_millis(1)
        );
    }
}
