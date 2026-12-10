//! On-screen keyboard delivery: how committed text reaches its target.
//!
//! Buffered holds keystrokes in the session until an explicit commit (OK
//! copies + auto-pastes); the host shell takes focus while typing. Immediate
//! sends every key to the pre-shell app as a real keystroke as it is typed.
//! Field hosts pin a delivery (Browser live, Launcher buffered); universal
//! sessions resolve per app with a global default.

use serde::{Deserialize, Serialize};

/// How OSK output reaches its target. Default is [`Self::Buffered`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OskDelivery {
    /// Buffer keystrokes; commit explicitly (copy + auto-paste for
    /// universal, host apply for field). The shell owns focus.
    #[default]
    Buffered,
    /// Send every key to the pre-shell app as it is typed. The game keeps
    /// focus; nothing is buffered and there is no auto-paste.
    Immediate,
}

impl OskDelivery {
    /// Short display label for settings rows and the in-card chip.
    pub fn label(self) -> &'static str {
        match self {
            Self::Buffered => "Buffered",
            Self::Immediate => "Immediate",
        }
    }

    /// Toggle between the two modes (R3 in-card flip).
    pub fn flip(self) -> Self {
        match self {
            Self::Buffered => Self::Immediate,
            Self::Immediate => Self::Buffered,
        }
    }
}

impl std::fmt::Display for OskDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// All modes in dropdown order.
pub const OSK_DELIVERY_MODES: [OskDelivery; 2] = [OskDelivery::Buffered, OskDelivery::Immediate];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_buffered() {
        assert_eq!(OskDelivery::default(), OskDelivery::Buffered);
    }

    #[test]
    fn flip_round_trips() {
        assert_eq!(OskDelivery::Buffered.flip(), OskDelivery::Immediate);
        assert_eq!(OskDelivery::Immediate.flip().flip(), OskDelivery::Immediate);
    }

    #[test]
    fn labels_and_modes_cover_both() {
        assert_eq!(OSK_DELIVERY_MODES.len(), 2);
        assert_eq!(OskDelivery::Buffered.label(), "Buffered");
        assert_eq!(OskDelivery::Immediate.label(), "Immediate");
    }

    #[test]
    fn serializes_snake_case_and_round_trips() {
        let value = serde_json::to_value(OSK_DELIVERY_MODES).unwrap();
        assert_eq!(value, serde_json::json!(["buffered", "immediate"]));
        let back: [OskDelivery; 2] = serde_json::from_value(value).unwrap();
        assert_eq!(back, OSK_DELIVERY_MODES);
        // Unknown files omit it; the default must stay buffered.
        let missing: OskDelivery =
            serde_json::from_value(serde_json::Value::Null).unwrap_or_default();
        assert_eq!(missing, OskDelivery::Buffered);
    }
}
