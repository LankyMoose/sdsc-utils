//! Hardware-neutral controller status types shared by drivers and UI.

use serde::{Deserialize, Serialize};

/// Family of gamepad this status describes.
///
/// Single variant today; kept as an enum (not a unit struct) so future
/// families slot in without churning every constructor and match site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ControllerKind {
    #[default]
    DualSense,
}

/// How the pad is attached to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    Usb,
    Bluetooth,
}

impl Connection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Bluetooth => "Bluetooth",
        }
    }

    pub fn is_usb(self) -> bool {
        matches!(self, Self::Usb)
    }

    pub fn is_bluetooth(self) -> bool {
        matches!(self, Self::Bluetooth)
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "USB" | "usb" => Some(Self::Usb),
            "Bluetooth" | "bluetooth" => Some(Self::Bluetooth),
            _ => None,
        }
    }
}

impl std::fmt::Display for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The set of links currently proven for one physical pad.
///
/// USB and Bluetooth are not mutually exclusive: a DualSense can be attached
/// over the cable while its radio link is still up. Keep [`Connection`] as the
/// single report transport (a reading comes from one bus); this is the pad's
/// state. One `ControllerStatus` per serial, never one per link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Links {
    #[serde(default)]
    pub usb: bool,
    #[serde(default)]
    pub bluetooth: bool,
}

impl Links {
    pub const NONE: Self = Self {
        usb: false,
        bluetooth: false,
    };
    pub const USB: Self = Self {
        usb: true,
        bluetooth: false,
    };
    pub const BLUETOOTH: Self = Self {
        usb: false,
        bluetooth: true,
    };
    pub const BOTH: Self = Self {
        usb: true,
        bluetooth: true,
    };

    pub fn has_usb(self) -> bool {
        self.usb
    }

    pub fn has_bluetooth(self) -> bool {
        self.bluetooth
    }

    pub fn any(self) -> bool {
        self.usb || self.bluetooth
    }

    pub fn is_empty(self) -> bool {
        !self.any()
    }

    pub fn is_usb_only(self) -> bool {
        self.usb && !self.bluetooth
    }

    pub fn is_bluetooth_only(self) -> bool {
        self.bluetooth && !self.usb
    }

    pub fn is_dual(self) -> bool {
        self.usb && self.bluetooth
    }

    pub fn contains(self, link: Connection) -> bool {
        match link {
            Connection::Usb => self.usb,
            Connection::Bluetooth => self.bluetooth,
        }
    }

    pub fn with(self, link: Connection) -> Self {
        match link {
            Connection::Usb => Self { usb: true, ..self },
            Connection::Bluetooth => Self {
                bluetooth: true,
                ..self
            },
        }
    }

    pub fn without(self, link: Connection) -> Self {
        match link {
            Connection::Usb => Self { usb: false, ..self },
            Connection::Bluetooth => Self {
                bluetooth: false,
                ..self
            },
        }
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            usb: self.usb || other.usb,
            bluetooth: self.bluetooth || other.bluetooth,
        }
    }

    /// Active links in stable USB-then-Bluetooth order.
    pub fn iter(self) -> impl Iterator<Item = Connection> {
        [Connection::Usb, Connection::Bluetooth]
            .into_iter()
            .filter(move |link| self.contains(*link))
    }

    /// "USB", "Bluetooth", "USB + Bluetooth", or "None".
    pub fn as_str(self) -> &'static str {
        match (self.usb, self.bluetooth) {
            (true, true) => "USB + Bluetooth",
            (true, false) => "USB",
            (false, true) => "Bluetooth",
            (false, false) => "None",
        }
    }

    /// Parse a persisted label. Accepts the old single-link values and the
    /// combined form written by [`Self::as_str`].
    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim().to_ascii_lowercase().as_str() {
            "usb" => Some(Self::USB),
            "bluetooth" | "bt" => Some(Self::BLUETOOTH),
            "usb + bluetooth" | "usb+bluetooth" | "usb,bluetooth" | "both" => Some(Self::BOTH),
            "none" | "disconnected" => Some(Self::NONE),
            _ => None,
        }
    }
}

impl From<Connection> for Links {
    fn from(link: Connection) -> Self {
        match link {
            Connection::Usb => Self::USB,
            Connection::Bluetooth => Self::BLUETOOTH,
        }
    }
}

impl std::fmt::Display for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the Bluetooth-control action does for a connected pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluetoothAction {
    /// Only link is Bluetooth: send OFF and the pad leaves.
    PowerOff,
    /// USB is also present: send OFF but keep the pad and the cable link.
    DisconnectLink,
}

impl BluetoothAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::PowerOff => "Power off",
            Self::DisconnectLink => "Disconnect Bluetooth",
        }
    }

    pub fn is_link_only(self) -> bool {
        matches!(self, Self::DisconnectLink)
    }
}

/// DualSense-style coarse battery state (also used as the shared UI model).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    Discharging,
    Charging,
    Complete,
    AbnormalVoltage,
    AbnormalTemperature,
    ChargingError,
    Unknown,
}

impl PowerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discharging => "discharging",
            Self::Charging => "charging",
            Self::Complete => "fully charged",
            Self::AbnormalVoltage => "abnormal voltage",
            Self::AbnormalTemperature => "abnormal temperature",
            Self::ChargingError => "charging error",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_discharging(self) -> bool {
        matches!(self, Self::Discharging)
    }
}

/// Per-family feature flags (runtime only — never persisted).
///
/// A fork adds a family by returning honest flags here (absent backends in
/// the driver read as all-false); UI branches only on these, never on kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub lightbar: bool,
    pub rumble: bool,
    /// Supports feature report `0x08`: power off a BT-only pad, or drop the
    /// Bluetooth link while keeping a dual-link pad on USB.
    pub power_off: bool,
}

impl Capabilities {
    /// Full DualSense feature set (the only driver today).
    pub const FULL: Self = Self {
        lightbar: true,
        rumble: true,
        power_off: true,
    };
    /// No optional backends (fake drivers / future minimal families).
    pub const NONE: Self = Self {
        lightbar: false,
        rumble: false,
        power_off: false,
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControllerStatus {
    pub index: usize,
    pub kind: ControllerKind,
    pub product: String,
    pub links: Links,
    pub serial: Serial,
    pub percent: u8,
    pub state: PowerState,
    pub capabilities: Capabilities,
}

/// Normalized DualSense identity (MAC-style serial, lowercase, no separators).
///
/// `#[serde(transparent)]` keeps the on-disk JSON shape byte-compatible:
/// `"serial": "abc123"` serializes exactly like the old `String` field, and
/// map keys stay plain strings (`{"abc123": {...}}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct Serial(String);

impl Serial {
    /// Normalize a raw HID serial so `AA:BB:…` and `aabb…` map to one pad.
    ///
    /// Single implementation of the strip-separators + lowercase rule;
    /// [`crate::controller::dualsense::identity::normalize_identity`] delegates here.
    pub fn normalize(serial: &str) -> Self {
        Self(
            serial
                .chars()
                .filter(|c| *c != ':' && *c != '-')
                .flat_map(|c| c.to_lowercase())
                .collect(),
        )
    }

    /// True when the serial names a real pad (not empty / `"unknown"`).
    ///
    /// Single implementation of the storability rule; the `identity` helper delegates here.
    pub fn is_storable(&self) -> bool {
        !self.0.is_empty() && self.0 != "unknown"
    }

    /// Unwrap back to the raw string (for the `identity` delegation).
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Display for Serial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Serial {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for Serial {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Serial {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for Serial {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl ControllerStatus {
    /// Low battery while discharging (toast, orange pulse, popup label).
    pub fn is_low_battery(&self, threshold: u8) -> bool {
        self.percent <= threshold && self.state.is_discharging()
    }

    /// Which Bluetooth-control action this pad offers, if any.
    pub fn bluetooth_action(&self) -> Option<BluetoothAction> {
        if !self.capabilities.power_off || !self.links.has_bluetooth() {
            return None;
        }
        Some(if self.links.has_usb() {
            BluetoothAction::DisconnectLink
        } else {
            BluetoothAction::PowerOff
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn serial_normalize_strips_separators_and_lowercase() {
        assert_eq!(
            Serial::normalize("AA:BB:CC:DD:EE:FF"),
            Serial::normalize("aa-bb-cc-dd-ee-ff")
        );
        assert_eq!(Serial::normalize("AA:BB").as_ref(), "aabb");
        // Already-normal values are untouched (idempotent).
        assert_eq!(Serial::normalize("aabbccddeeff").as_ref(), "aabbccddeeff");
    }

    #[test]
    fn serial_is_storable_rejects_empty_and_unknown() {
        assert!(!Serial::from("").is_storable());
        assert!(!Serial::from("unknown").is_storable());
        assert!(Serial::from("aabbccddeeff").is_storable());
    }

    #[test]
    fn serial_string_conversions_round_trip() {
        let serial = Serial::from("abc123");
        assert_eq!(serial.as_ref(), "abc123");
        assert_eq!(serial.to_string(), "abc123");
        assert_eq!(String::from("abc123"), "abc123");
        let owned = String::from("abc123");
        assert_eq!(Serial::from(owned.clone()), Serial::from("abc123"));
        assert_eq!(Serial::from(owned).to_string(), "abc123");
        assert_eq!(format!("{serial}"), "abc123");
    }

    #[test]
    fn serial_map_lookup_accepts_plain_str() {
        let mut map = HashMap::new();
        map.insert(Serial::from("abc"), 1u8);
        // `Borrow<str>` keeps `&str` lookups working after the migration.
        assert_eq!(map.get("abc"), Some(&1));
        assert!(map.contains_key("abc"));
        assert_eq!(map["abc"], 1);
    }

    #[test]
    fn serial_json_shape_stays_a_string() {
        let serial = Serial::from("abc123");
        let value = serde_json::to_value(&serial).unwrap();
        assert_eq!(value, serde_json::Value::String("abc123".to_string()));
        let back: Serial = serde_json::from_value(value).unwrap();
        assert_eq!(back, serial);
    }

    #[test]
    fn controller_status_json_serial_stays_a_string() {
        let status = ControllerStatus {
            index: 1,
            kind: ControllerKind::DualSense,
            product: "DualSense".to_string(),
            links: Links::BLUETOOTH,
            serial: Serial::from("abc123"),
            percent: 50,
            state: PowerState::Discharging,
            capabilities: Capabilities::FULL,
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(
            value.get("serial"),
            Some(&serde_json::Value::String("abc123".to_string()))
        );
        // Full round trip: the shape still deserializes.
        let back: ControllerStatus = serde_json::from_value(value).unwrap();
        assert_eq!(back.serial, status.serial);
        assert_eq!(back.links, Links::BLUETOOTH);
    }

    #[test]
    fn links_labels_and_parse_include_the_combined_form() {
        assert_eq!(Links::USB.as_str(), "USB");
        assert_eq!(Links::BLUETOOTH.as_str(), "Bluetooth");
        assert_eq!(Links::BOTH.as_str(), "USB + Bluetooth");
        assert_eq!(Links::from_label("USB"), Some(Links::USB));
        assert_eq!(Links::from_label("bluetooth"), Some(Links::BLUETOOTH));
        assert_eq!(Links::from_label("USB + Bluetooth"), Some(Links::BOTH));
        assert_eq!(Links::from_label("usb,bluetooth"), Some(Links::BOTH));
        assert_eq!(Links::from_label("nope"), None);
        assert_eq!(Links::BOTH.to_string(), "USB + Bluetooth");
    }

    #[test]
    fn links_union_and_membership() {
        let both = Links::USB.union(Links::BLUETOOTH);
        assert_eq!(both, Links::BOTH);
        assert!(both.is_dual());
        assert!(both.has_usb() && both.has_bluetooth());
        assert_eq!(
            both.iter().collect::<Vec<_>>(),
            vec![Connection::Usb, Connection::Bluetooth]
        );
        assert_eq!(Links::BOTH.without(Connection::Bluetooth), Links::USB);
        assert_eq!(Links::USB.without(Connection::Usb), Links::NONE);
        assert!(!Links::NONE.any());
        assert_eq!(Links::from(Connection::Bluetooth), Links::BLUETOOTH);
    }

    #[test]
    fn bluetooth_action_distinguishes_power_off_from_link_off() {
        let mut status = ControllerStatus {
            index: 1,
            kind: ControllerKind::DualSense,
            product: "DualSense".to_string(),
            links: Links::BLUETOOTH,
            serial: Serial::from("abc"),
            percent: 50,
            state: PowerState::Discharging,
            capabilities: Capabilities::FULL,
        };
        assert_eq!(status.bluetooth_action(), Some(BluetoothAction::PowerOff));
        status.links = Links::BOTH;
        assert_eq!(
            status.bluetooth_action(),
            Some(BluetoothAction::DisconnectLink)
        );
        assert!(BluetoothAction::DisconnectLink.is_link_only());
        status.links = Links::USB;
        assert_eq!(status.bluetooth_action(), None);
        status.links = Links::BLUETOOTH;
        status.capabilities = Capabilities::NONE;
        assert_eq!(status.bluetooth_action(), None);
    }
}
