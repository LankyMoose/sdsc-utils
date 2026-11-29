//! DualSense discovery and battery reading.

use crate::controller::dualsense::identity::{
    is_dualsense_device, is_storable_serial, resolve_device_identity,
};
use crate::controller::model::Capabilities;
use crate::controller::model::ControllerKind;
use crate::domain::protocol::{
    BT_CONTROL_FEATURE_REPORT, BT_CONTROL_FEATURE_SIZE, BT_CONTROL_FEATURE_SIZE_ALT,
    BT_CONTROL_FEATURE_SIZE_PADDED, BT_REPORT_FULL, BT_REPORT_SIZE, BT_REPORT_TRUNCATED,
    CALIBRATION_FEATURE_REPORT, CALIBRATION_FEATURE_SIZE, USB_REPORT_ID, USB_REPORT_SIZE,
};
use crate::platform::app_log;
use crate::{AppError, AppResult};
use hidapi::{BusType, HidApi, HidDevice};
use std::thread;
use std::time::Duration;

pub use crate::controller::model::{Connection, ControllerStatus, Links, PowerState, Serial};

/// DualSense battery-state nibble decoding (upper nibble of the power byte).
///
/// Moved out of the shared model: only the DualSense impl speaks nibbles —
/// the shared model takes a plain [`PowerState`], never a nibble.
impl PowerState {
    pub fn from_nibble(value: u8) -> Self {
        match value {
            0x00 => Self::Discharging,
            0x01 => Self::Charging,
            0x02 => Self::Complete,
            0x0A => Self::AbnormalVoltage,
            0x0B => Self::AbnormalTemperature,
            0x0F => Self::ChargingError,
            _ => Self::Unknown,
        }
    }
}
const USB_POWER_OFFSET: usize = 53;
const BT_POWER_OFFSET: usize = 54;

const BT_CONTROL_ON: u8 = 0x01;
const BT_CONTROL_OFF: u8 = 0x02;
/// Feature-report CRC seeds: Linux hid-playstation uses 0xA3; dualsensectl uses 0x53.
const FEATURE_CRC32_SEEDS: [u8; 2] = [0xA3, 0x53];

const POWER_LEVEL_MASK: u8 = 0x0F;
const POWER_STATE_SHIFT: u8 = 4;
const MAX_POWER_LEVEL: u8 = 0x0A;

/// Lowest DualSense reporting bucket (mid-point 5% ≈ 0–9%).
pub const LOW_BATTERY_PERCENT: u8 = 5;

#[derive(Debug, Clone)]
pub struct BatteryReading {
    pub percent: u8,
    pub state: PowerState,
    pub connection: Connection,
}

fn is_known_serial(serial: &str) -> bool {
    is_storable_serial(serial)
}

/// Merge the same physical pad enumerated on USB and Bluetooth.
///
/// Links are a set (USB + Bluetooth is valid), so union them instead of
/// discarding the second node. The USB reading wins when both are present
/// because it is the electrical truth (`Charging`/`Complete`); BT-only pads
/// keep their `Discharging` reading.
pub(crate) fn merge_statuses(mut statuses: Vec<ControllerStatus>) -> Vec<ControllerStatus> {
    let mut unique: Vec<ControllerStatus> = Vec::with_capacity(statuses.len());

    for mut status in statuses.drain(..) {
        if !is_known_serial(status.serial.as_ref()) {
            unique.push(status);
            continue;
        }

        if let Some(existing) = unique
            .iter_mut()
            .find(|s| is_known_serial(s.serial.as_ref()) && s.serial == status.serial)
        {
            let merged = existing.links.union(status.links);
            if status.links.has_usb() && !existing.links.has_usb() {
                status.links = merged;
                *existing = status;
            } else {
                existing.links = merged;
            }
        } else {
            unique.push(status);
        }
    }

    unique
}

pub fn dualsense_status(
    index: usize,
    product: impl Into<String>,
    links: impl Into<Links>,
    serial: impl Into<Serial>,
    percent: u8,
    state: PowerState,
) -> ControllerStatus {
    ControllerStatus {
        index,
        kind: ControllerKind::DualSense,
        product: product.into(),
        links: links.into(),
        serial: serial.into(),
        percent,
        state,
        capabilities: Capabilities::FULL,
    }
}

pub fn read_battery(device: &HidDevice) -> Result<BatteryReading, hidapi::HidError> {
    read_battery_with_attempts(device, 6)
}

/// Fail-fast variant for known pads on liveness ticks: fewer waits for a
/// streaming input report. New/unknown pads still get the full attempts.
pub fn read_battery_fast(device: &HidDevice) -> Result<BatteryReading, hidapi::HidError> {
    read_battery_with_attempts(device, 2)
}

fn read_battery_with_attempts(
    device: &HidDevice,
    attempts: u8,
) -> Result<BatteryReading, hidapi::HidError> {
    let bus_type = device.get_device_info()?.bus_type();
    let (_connection, report_size, power_offset, is_bluetooth) = match bus_type {
        BusType::Usb => (Connection::Usb, USB_REPORT_SIZE, USB_POWER_OFFSET, false),
        BusType::Bluetooth => (Connection::Bluetooth, BT_REPORT_SIZE, BT_POWER_OFFSET, true),
        other => {
            return Err(hidapi::HidError::HidApiError {
                message: format!("unsupported connection type: {other:?}"),
            });
        }
    };

    let mut requested_full_report = false;

    // DualSense streams input reports when awake; a dead/sleeping pad must fail fast
    // so disconnect is visible within a couple of liveness ticks.
    for _ in 0..attempts.max(1) {
        let mut buf = vec![0u8; report_size];
        let n = device.read_timeout(&mut buf, 150)?;
        if n == 0 {
            continue;
        }

        if is_bluetooth && buf[0] == BT_REPORT_TRUNCATED {
            if !requested_full_report {
                request_full_bt_report(device)?;
                requested_full_report = true;
                thread::sleep(Duration::from_millis(200));
            }
            continue;
        }

        let expected_id = if is_bluetooth {
            BT_REPORT_FULL
        } else {
            USB_REPORT_ID
        };

        if buf[0] != expected_id {
            return Err(hidapi::HidError::HidApiError {
                message: format!(
                    "unexpected report id {:#04x} (expected {:#04x})",
                    buf[0], expected_id
                ),
            });
        }

        if n <= power_offset {
            return Err(hidapi::HidError::HidApiError {
                message: format!("input report too short ({n} bytes)"),
            });
        }

        if let Some(reading) = parse_battery_from_report(&buf[..n], is_bluetooth) {
            return Ok(reading);
        }
        return Err(hidapi::HidError::HidApiError {
            message: "input report missing battery fields".into(),
        });
    }

    Err(hidapi::HidError::HidApiError {
        message: "timed out waiting for a DualSense input report with battery data".into(),
    })
}

/// Parse battery from an already-validated DualSense input report buffer.
///
/// `buf[0]` must be the report ID (`USB_REPORT_ID` or `BT_REPORT_FULL`). Used by the
/// hot input sampler so battery does not need a second exclusive read.
pub fn parse_battery_from_report(buf: &[u8], is_bluetooth: bool) -> Option<BatteryReading> {
    let (connection, power_offset) = if is_bluetooth {
        (Connection::Bluetooth, BT_POWER_OFFSET)
    } else {
        (Connection::Usb, USB_POWER_OFFSET)
    };
    if buf.len() <= power_offset {
        return None;
    }
    let power = buf[power_offset];
    let level = (power & POWER_LEVEL_MASK).min(MAX_POWER_LEVEL);
    let state = PowerState::from_nibble(power >> POWER_STATE_SHIFT);
    let percent = percent_from_level(level, state);
    Some(BatteryReading {
        percent,
        state,
        connection,
    })
}

/// DualSense reports battery in 11 coarse steps (0..=10).
/// Linux maps each step to the mid-point of its 10% bucket:
/// 0 → 0–9% (5%), 1 → 10–19% (15%), …, 9 → 90–99% (95%), 10/full → 100%.
pub fn percent_from_level(level: u8, state: PowerState) -> u8 {
    match state {
        PowerState::Complete => 100,
        PowerState::AbnormalVoltage
        | PowerState::AbnormalTemperature
        | PowerState::ChargingError => 0,
        PowerState::Discharging | PowerState::Charging | PowerState::Unknown => {
            if level >= MAX_POWER_LEVEL {
                100
            } else {
                (u16::from(level) * 10 + 5).min(100) as u8
            }
        }
    }
}

/// Every percent a DualSense can actually report: the firmware's 11 coarse
/// levels mid-pointed by [`percent_from_level`].
///
/// UI that must land on an observable value (the developer emulator's battery
/// slider) should pick from this rather than any 0–100 integer.
pub const OBSERVABLE_PERCENTS: [u8; MAX_POWER_LEVEL as usize + 1] =
    [5, 15, 25, 35, 45, 55, 65, 75, 85, 95, 100];

/// Inverse of [`percent_from_level`]: the firmware level whose 10% bucket
/// contains `percent`.
///
/// Level `L` covers `L*10 … L*10+9`, so 12% and 15% both come from level 1.
/// Clamps into range; 100% is the full level.
pub fn level_from_percent(percent: u8) -> u8 {
    match percent {
        100 => MAX_POWER_LEVEL,
        p => (u16::from(p) / 10).min(9) as u8,
    }
}

fn request_full_bt_report(device: &HidDevice) -> Result<(), hidapi::HidError> {
    let mut feature = vec![0u8; CALIBRATION_FEATURE_SIZE];
    feature[0] = CALIBRATION_FEATURE_REPORT;
    device.get_feature_report(&mut feature)?;
    Ok(())
}

/// Bluetooth-control state accepted by feature report `0x08` (`1 = ON`, `2 = OFF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluetoothControl {
    On,
    Off,
}

impl BluetoothControl {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "on" | "1" | "enable" | "enabled" => Some(Self::On),
            "off" | "0" | "disable" | "disabled" => Some(Self::Off),
            _ => None,
        }
    }

    fn state_byte(self) -> u8 {
        match self {
            Self::On => BT_CONTROL_ON,
            Self::Off => BT_CONTROL_OFF,
        }
    }
}

/// HID bus for Bluetooth-control diagnostics.
///
/// `hidapi::BusType` has no `PartialEq`, so the spike keeps a local mirror for
/// comparisons and as the result type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bus {
    Usb,
    Bluetooth,
    Other,
}

impl Bus {
    pub fn from_bus_type(bus: BusType) -> Self {
        match bus {
            BusType::Usb => Self::Usb,
            BusType::Bluetooth => Self::Bluetooth,
            _ => Self::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usb => "usb",
            Self::Bluetooth => "bt",
            Self::Other => "other",
        }
    }
}

/// Which HID bus a diagnostic Bluetooth-control report is sent over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlTransport {
    /// Bluetooth first (leaves the USB input handle untouched), then USB.
    Auto,
    Usb,
    Bluetooth,
}

impl ControlTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Usb => "usb",
            Self::Bluetooth => "bt",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "usb" => Some(Self::Usb),
            "bt" | "bluetooth" => Some(Self::Bluetooth),
            _ => None,
        }
    }

    fn buses(self) -> &'static [Bus] {
        match self {
            Self::Auto => &[Bus::Bluetooth, Bus::Usb],
            Self::Usb => &[Bus::Usb],
            Self::Bluetooth => &[Bus::Bluetooth],
        }
    }

    fn rank(self, bus: Bus) -> usize {
        self.buses()
            .iter()
            .position(|candidate| *candidate == bus)
            .unwrap_or(usize::MAX)
    }
}

/// The exact variant that accepted a Bluetooth-control feature report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothControlSent {
    pub path: String,
    pub bus: Bus,
    pub size: usize,
    /// CRC seed used; `None` is the USB (no-CRC) variant.
    pub crc_seed: Option<u8>,
}

/// Short bus label shared by diagnostics and CLI output.
pub fn bus_label(bus: BusType) -> &'static str {
    Bus::from_bus_type(bus).as_str()
}

fn build_bt_control_report(size: usize, state: u8, crc_seed: Option<u8>) -> Vec<u8> {
    let mut buf = vec![0u8; size];
    buf[0] = BT_CONTROL_FEATURE_REPORT;
    buf[1] = state;
    if let Some(seed) = crc_seed {
        // CRC covers everything except the final 4 bytes (same family as output reports).
        let payload_end = size.saturating_sub(4);
        let mut data = Vec::with_capacity(payload_end + 1);
        data.push(seed);
        data.extend_from_slice(&buf[..payload_end]);
        let crc = crc32fast::hash(&data);
        buf[payload_end..].copy_from_slice(&crc.to_le_bytes());
    }
    buf
}

fn build_bt_control_off_report(size: usize, seed: u8) -> Vec<u8> {
    build_bt_control_report(size, BT_CONTROL_OFF, Some(seed))
}

/// Diagnostic: send feature report `0x08` (Bluetooth control ON/OFF) to the
/// DualSense with `serial` over the requested transport.
///
/// The USB variant is the spike: the USB descriptor also exposes report
/// `0x08`, so a dual-link pad can be told to drop its radio over the cable
/// without releasing the USB input handle. Windows transport wants report ID
/// + 47 data bytes, no CRC; BT keeps the existing CRC seeds and size sweep.
///
/// Only interfaces whose resolved identity matches `serial` are used. Unlike
/// power-off, there is no `unknown`-identity fallback: a diagnostic command
/// must never hit a stranger's pad.
pub fn set_bluetooth_control(
    api: &HidApi,
    serial: &str,
    control: BluetoothControl,
    transport: ControlTransport,
) -> AppResult<BluetoothControlSent> {
    let target = Serial::normalize(serial);
    let mut matched: Vec<(String, Bus, HidDevice)> = Vec::new();
    let mut unknown = 0usize;
    for info in api.device_list().filter(|d| is_dualsense_device(d)) {
        let bus = Bus::from_bus_type(info.bus_type());
        if !transport.buses().contains(&bus) {
            continue;
        }
        let path = info.path().to_string_lossy().into_owned();
        let device = match info.open_device(api) {
            Ok(d) => d,
            Err(err) => {
                app_log::warn(format!(
                    "bt-control: open failed bus={} path={path}: {err}",
                    bus.as_str()
                ));
                continue;
            }
        };
        let identity = resolve_device_identity(info, &device);
        if Serial::normalize(identity.as_str()) == target {
            matched.push((path, bus, device));
        } else if !is_known_serial(&identity) {
            unknown += 1;
        }
    }
    matched.sort_by_key(|(_, bus, _)| transport.rank(*bus));

    if matched.is_empty() {
        let unknown_note = if unknown > 0 {
            format!(" ({unknown} interface(s) without a usable serial were ignored)")
        } else {
            String::new()
        };
        return Err(AppError::Hid(format!(
            "DualSense {serial} not found (transport={}, control={}){unknown_note}",
            transport.as_str(),
            control.as_str()
        )));
    }

    let sizes = [
        BT_CONTROL_FEATURE_SIZE,
        BT_CONTROL_FEATURE_SIZE_ALT,
        BT_CONTROL_FEATURE_SIZE_PADDED,
    ];
    let mut attempts = 0usize;
    let mut last_error = None;

    for (path, bus, device) in &matched {
        let variants: Vec<Option<u8>> = if *bus == Bus::Bluetooth {
            FEATURE_CRC32_SEEDS.iter().copied().map(Some).collect()
        } else {
            vec![None]
        };
        for crc_seed in variants {
            for &size in &sizes {
                let report = build_bt_control_report(size, control.state_byte(), crc_seed);
                attempts += 1;
                let tail = &report[report.len().saturating_sub(4)..];
                app_log::info(format!(
                    "bt-control: try {} bus={} path={path} size={size} crc={crc_seed:?} id={:#04x} state={:#04x} tail={tail:02x?}",
                    control.as_str(),
                    bus.as_str(),
                    report[0],
                    report[1],
                ));
                match device.send_feature_report(&report) {
                    Ok(()) => {
                        app_log::info(format!(
                            "bt-control: sent {} over {} size={size} crc={crc_seed:?} path={path}",
                            control.as_str(),
                            bus.as_str()
                        ));
                        return Ok(BluetoothControlSent {
                            path: path.clone(),
                            bus: *bus,
                            size,
                            crc_seed,
                        });
                    }
                    Err(err) => {
                        app_log::warn(format!(
                            "bt-control: failed over {} size={size} crc={crc_seed:?}: {err}",
                            bus.as_str()
                        ));
                        last_error = Some(err.to_string());
                    }
                }
            }
        }
    }

    Err(AppError::Hid(format!(
        "bt-control {} failed after {attempts} attempt(s): {}",
        control.as_str(),
        last_error.unwrap_or_else(|| "no attempts".into())
    )))
}

/// Power off a DualSense over Bluetooth (feature report 0x08). USB pads are rejected.
///
/// Windows exposes DualSense as multiple HID interfaces; feature report 0x08 may not be
/// on the Gamepad usage we use for battery. Try every Bluetooth DualSense interface and
/// several report sizes/CRC seeds until SetFeature succeeds.
/// Power-off using caller's `HidApi` (hid-worker). CLI can `HidApi::new()` once then call this.
pub fn power_off_bluetooth_timed(
    api: &HidApi,
    serial: &str,
) -> (
    AppResult<()>,
    crate::controller::dualsense::lightbar::HidPhaseTiming,
) {
    let mut timing = crate::controller::dualsense::lightbar::HidPhaseTiming::default();
    let enum_started = std::time::Instant::now();
    let result = power_off_bluetooth_unlocked_timed(api, serial, &mut timing);
    if timing.enumerate_ms == 0 && timing.open_ms == 0 && timing.io_ms == 0 {
        timing.enumerate_ms = enum_started.elapsed().as_millis();
    }
    (result, timing)
}

fn power_off_bluetooth_unlocked_timed(
    api: &HidApi,
    serial: &str,
    timing: &mut crate::controller::dualsense::lightbar::HidPhaseTiming,
) -> AppResult<()> {
    let enum_started = std::time::Instant::now();
    let target = Serial::normalize(serial);

    let mut matched: Vec<(String, HidDevice)> = Vec::new();
    let mut unknown: Vec<(String, HidDevice)> = Vec::new();
    let mut open_ms = 0u128;
    for info in api.device_list().filter(|d| is_dualsense_device(d)) {
        if !matches!(info.bus_type(), BusType::Bluetooth) {
            continue;
        }
        let path = info.path().to_string_lossy().into_owned();
        let open_started = std::time::Instant::now();
        let device = match info.open_device(api) {
            Ok(d) => d,
            Err(err) => {
                open_ms += open_started.elapsed().as_millis();
                app_log::warn(format!("power-off: open failed for {path}: {err}"));
                continue;
            }
        };
        open_ms += open_started.elapsed().as_millis();
        let identity = resolve_device_identity(info, &device);
        if Serial::normalize(identity.as_str()) == target {
            matched.push((path, device));
        } else if !is_known_serial(&identity) {
            // Vendor/audio collections often lack a serial; try after exact matches.
            unknown.push((path, device));
        }
    }
    timing.enumerate_ms += enum_started.elapsed().as_millis().saturating_sub(open_ms);
    timing.open_ms += open_ms;

    // Never mix unknown-identity interfaces into an exact match: if every
    // matched send fails, report failure rather than risk powering off a
    // stranger's pad (see notes/work/hot-enumeration-freeze.md, power-off verdict).
    let candidates = if matched.is_empty() { unknown } else { matched };

    if candidates.is_empty() {
        return Err(AppError::Hid(format!(
            "Bluetooth controller {serial} not found (power-off is Bluetooth-only)"
        )));
    }

    let sizes = [
        BT_CONTROL_FEATURE_SIZE,
        BT_CONTROL_FEATURE_SIZE_ALT,
        BT_CONTROL_FEATURE_SIZE_PADDED,
    ];
    let mut errors = Vec::new();

    let io_started = std::time::Instant::now();
    for (path, device) in &candidates {
        for &seed in &FEATURE_CRC32_SEEDS {
            for &size in &sizes {
                let report = build_bt_control_off_report(size, seed);
                match device.send_feature_report(&report) {
                    Ok(()) => {
                        timing.io_ms += io_started.elapsed().as_millis();
                        app_log::info(format!(
                            "power-off sent for {serial} via {path} (size={size}, seed={seed:#04x})"
                        ));
                        return Ok(());
                    }
                    Err(err) => {
                        errors.push(format!("{path} size={size} seed={seed:#04x}: {err}"));
                    }
                }
            }
        }
    }
    timing.io_ms += io_started.elapsed().as_millis();

    Err(AppError::Hid(format!(
        "power-off feature report failed after {} attempt(s): {}",
        errors.len(),
        errors
            .last()
            .cloned()
            .unwrap_or_else(|| "no attempts".into())
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observable_percents_are_the_firmware_midpoints() {
        // The only values a DualSense can actually report.
        assert_eq!(
            OBSERVABLE_PERCENTS,
            [5, 15, 25, 35, 45, 55, 65, 75, 85, 95, 100]
        );
        for (level, percent) in OBSERVABLE_PERCENTS.iter().enumerate() {
            assert_eq!(
                percent_from_level(level as u8, PowerState::Discharging),
                *percent,
                "level {level}"
            );
        }
        // Fully charged is the only other reported value.
        assert_eq!(percent_from_level(0, PowerState::Complete), 100);
    }

    #[test]
    fn level_from_percent_inverts_the_mapping() {
        for (level, percent) in OBSERVABLE_PERCENTS.iter().enumerate() {
            assert_eq!(
                level_from_percent(*percent),
                level as u8,
                "percent {percent}"
            );
        }
        // Values inside a bucket map to that bucket's level, not the midpoint below.
        assert_eq!(level_from_percent(0), 0);
        assert_eq!(level_from_percent(4), 0);
        assert_eq!(level_from_percent(9), 0);
        assert_eq!(level_from_percent(10), 1);
        assert_eq!(level_from_percent(14), 1);
        assert_eq!(level_from_percent(57), 5);
        assert_eq!(level_from_percent(99), 9);
        // Anything past the last midpoint is the full level.
        assert_eq!(level_from_percent(100), MAX_POWER_LEVEL);
    }

    #[test]
    fn parse_battery_from_usb_and_bt_reports() {
        let mut usb = vec![0u8; USB_REPORT_SIZE];
        usb[0] = USB_REPORT_ID;
        // level 5 (≈55%), discharging
        usb[USB_POWER_OFFSET] = 0x05;
        let usb_reading = parse_battery_from_report(&usb, false).expect("usb");
        assert_eq!(usb_reading.percent, 55);
        assert_eq!(usb_reading.state, PowerState::Discharging);
        assert!(usb_reading.connection.is_usb());

        let mut bt = vec![0u8; BT_REPORT_SIZE];
        bt[0] = BT_REPORT_FULL;
        // level 10, charging (state nibble 0x01)
        bt[BT_POWER_OFFSET] = (0x01 << POWER_STATE_SHIFT) | 0x0A;
        let bt_reading = parse_battery_from_report(&bt, true).expect("bt");
        assert_eq!(bt_reading.percent, 100);
        assert_eq!(bt_reading.state, PowerState::Charging);
        assert!(!bt_reading.connection.is_usb());
    }

    #[test]
    fn percent_buckets_match_linux_midpoints() {
        assert_eq!(percent_from_level(0, PowerState::Discharging), 5);
        assert_eq!(percent_from_level(1, PowerState::Discharging), 15);
        assert_eq!(percent_from_level(9, PowerState::Discharging), 95);
        assert_eq!(percent_from_level(10, PowerState::Discharging), 100);
        assert_eq!(percent_from_level(10, PowerState::Charging), 100);
        assert_eq!(percent_from_level(3, PowerState::Complete), 100);
        assert_eq!(percent_from_level(5, PowerState::AbnormalVoltage), 0);
        assert_eq!(percent_from_level(5, PowerState::ChargingError), 0);
    }

    #[test]
    fn low_battery_requires_discharging() {
        let discharging = dualsense_status(
            1,
            "DualSense",
            Connection::Bluetooth,
            Serial::from("abc"),
            5,
            PowerState::Discharging,
        );
        let charging = ControllerStatus {
            state: PowerState::Charging,
            ..discharging.clone()
        };
        assert!(discharging.is_low_battery(LOW_BATTERY_PERCENT));
        assert!(!charging.is_low_battery(LOW_BATTERY_PERCENT));
    }

    #[test]
    fn low_battery_respects_threshold() {
        let pad = dualsense_status(
            1,
            "DualSense",
            Connection::Usb,
            Serial::from("abc"),
            25,
            PowerState::Discharging,
        );
        assert!(!pad.is_low_battery(15));
        assert!(pad.is_low_battery(25));
        assert!(pad.is_low_battery(35));
    }

    #[test]
    fn normalize_identity_strips_separators_and_case() {
        assert_eq!(
            Serial::normalize("AA:BB:CC:DD:EE:FF"),
            Serial::normalize("aa-bb-cc-dd-ee-ff")
        );
    }

    #[test]
    fn merge_unions_links_and_prefers_the_usb_reading() {
        let bt = dualsense_status(
            0,
            "DualSense",
            Connection::Bluetooth,
            Serial::from("444648156926"),
            35,
            PowerState::Discharging,
        );
        let usb = ControllerStatus {
            links: Links::USB,
            percent: 35,
            state: PowerState::Charging,
            ..bt.clone()
        };
        let other = ControllerStatus {
            serial: "444648164f65".into(),
            percent: 75,
            state: PowerState::Discharging,
            links: Links::BLUETOOTH,
            ..bt.clone()
        };
        let merged = merge_statuses(vec![bt.clone(), usb.clone(), other]);
        assert_eq!(merged.len(), 2);
        let dual = merged
            .iter()
            .find(|s| s.serial.as_ref() == "444648156926")
            .unwrap();
        assert_eq!(dual.links, Links::BOTH);
        assert_eq!(dual.state, PowerState::Charging);
        assert_eq!(dual.percent, 35);

        // Arrival order must not change which reading wins.
        let merged = merge_statuses(vec![usb, bt]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].links, Links::BOTH);
        assert_eq!(merged[0].state, PowerState::Charging);
    }

    #[test]
    fn bt_power_off_report_has_id_command_and_crc() {
        let report = build_bt_control_off_report(BT_CONTROL_FEATURE_SIZE, 0xA3);
        assert_eq!(report.len(), BT_CONTROL_FEATURE_SIZE);
        assert_eq!(report[0], BT_CONTROL_FEATURE_REPORT);
        assert_eq!(report[1], BT_CONTROL_OFF);
        assert!(
            report[2..BT_CONTROL_FEATURE_SIZE - 4]
                .iter()
                .all(|&b| b == 0)
        );
        assert!(
            report[BT_CONTROL_FEATURE_SIZE - 4..]
                .iter()
                .any(|&b| b != 0)
        );

        let mut expected = vec![0u8; BT_CONTROL_FEATURE_SIZE];
        expected[0] = BT_CONTROL_FEATURE_REPORT;
        expected[1] = BT_CONTROL_OFF;
        let mut data = Vec::with_capacity(BT_CONTROL_FEATURE_SIZE - 3);
        data.push(0xA3);
        data.extend_from_slice(&expected[..BT_CONTROL_FEATURE_SIZE - 4]);
        let crc = crc32fast::hash(&data);
        expected[BT_CONTROL_FEATURE_SIZE - 4..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(report, expected);

        let alt = build_bt_control_off_report(BT_CONTROL_FEATURE_SIZE_ALT, 0x53);
        assert_eq!(alt.len(), BT_CONTROL_FEATURE_SIZE_ALT);
        assert_eq!(alt[0], BT_CONTROL_FEATURE_REPORT);
        assert_eq!(alt[1], BT_CONTROL_OFF);
    }

    #[test]
    fn bluetooth_control_parses_state_and_transport() {
        assert_eq!(BluetoothControl::parse("ON"), Some(BluetoothControl::On));
        assert_eq!(BluetoothControl::parse("off"), Some(BluetoothControl::Off));
        assert_eq!(BluetoothControl::parse("toggle"), None);
        assert_eq!(BluetoothControl::On.state_byte(), BT_CONTROL_ON);
        assert_eq!(BluetoothControl::Off.state_byte(), BT_CONTROL_OFF);

        assert_eq!(
            ControlTransport::parse("bt"),
            Some(ControlTransport::Bluetooth)
        );
        assert_eq!(ControlTransport::parse("USB"), Some(ControlTransport::Usb));
        assert_eq!(
            ControlTransport::parse("auto"),
            Some(ControlTransport::Auto)
        );
        assert_eq!(ControlTransport::parse("serial"), None);
        assert_eq!(
            ControlTransport::Auto.buses(),
            &[Bus::Bluetooth, Bus::Usb],
            "auto prefers BT so a live USB handle is untouched"
        );
    }

    #[test]
    fn usb_control_report_is_plain_and_carries_the_state_byte() {
        let report = build_bt_control_report(BT_CONTROL_FEATURE_SIZE, BT_CONTROL_ON, None);
        assert_eq!(report.len(), BT_CONTROL_FEATURE_SIZE);
        assert_eq!(report[0], BT_CONTROL_FEATURE_REPORT);
        assert_eq!(report[1], BT_CONTROL_ON);
        assert!(
            report[2..].iter().all(|&b| b == 0),
            "USB transport must not carry a CRC"
        );
    }

    #[test]
    fn bt_control_on_still_carries_a_crc_when_requested() {
        let report = build_bt_control_report(BT_CONTROL_FEATURE_SIZE, BT_CONTROL_ON, Some(0x53));
        assert_eq!(report[0], BT_CONTROL_FEATURE_REPORT);
        assert_eq!(report[1], BT_CONTROL_ON);
        assert!(
            report[BT_CONTROL_FEATURE_SIZE - 4..]
                .iter()
                .any(|&b| b != 0)
        );
    }
}
