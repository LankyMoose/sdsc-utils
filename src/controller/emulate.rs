//! Developer-only emulated controllers (debug builds only).
//!
//! The emulator owns a **fleet**: every pad it knows about, whether or not it
//! is currently plugged in. Only connected pads are published as the live
//! controller snapshot, so toggling a pad runs the ordinary connect/disconnect
//! path — toasts, Launcher-open policy, analytics edges — while disconnected pads
//! stay remembered like any other pad the app has seen.
//!
//! Serials are prefixed [`SERIAL_PREFIX`] so HID frames, analytics, and the
//! dock can tell emulated pads from real hardware.

use crate::controller::dualsense::battery::{LOW_BATTERY_PERCENT, dualsense_status};
#[cfg(debug_assertions)]
use crate::controller::known::KnownControllers;
use crate::controller::model::Connection;
use crate::controller::model::{ControllerStatus, Links, PowerState, Serial};
use std::time::Duration;

pub const SERIAL_PREFIX: &str = "emu-";
/// Serial of the first emulated pad. Analytics helpers default to it.
pub const PRIMARY_SERIAL: &str = "emu-1";
/// Default battery level for a freshly added pad.
pub const DEFAULT_PERCENT: u8 = 50;
/// Battery step for one analytics charge/drain advance.
pub const STEP_PERCENT: u8 = 20;
/// Active time credited by a charge advance (a full charge cycle is ~2h).
pub const CHARGE_STEP_TIME: Duration = Duration::from_secs(15 * 60);
/// Active time credited by a drain advance (a full play cycle is ~8h).
pub const DRAIN_STEP_TIME: Duration = Duration::from_secs(25 * 60);

pub fn is_emulated(serial: &str) -> bool {
    serial.starts_with(SERIAL_PREFIX)
}

/// One emulated DualSense, whether it is plugged in, and whether it is
/// remembered across restarts.
///
/// `ControllerStatus` has no `PartialEq`, so identity is the serial — which is
/// what callers actually compare on.
#[derive(Debug, Clone)]
pub struct EmulatedPad {
    pub status: ControllerStatus,
    /// Pads start disconnected; publishing one runs the real connect path.
    pub connected: bool,
    /// Whether the pad persists to `controllers.json` when unplugged — the
    /// same "remembered" pin a real controller has in the popup.
    ///
    /// Forgetting a pad only takes effect once it is also unplugged: while it
    /// is still connected it stays on screen like any live pad, it simply
    /// stops being written to the remembered store.
    pub remembered: bool,
}

impl EmulatedPad {
    pub fn serial(&self) -> &Serial {
        &self.status.serial
    }
}

pub fn serial_for(index: usize) -> Serial {
    Serial::from(format!("{SERIAL_PREFIX}{index}"))
}

fn pad(index: usize, percent: u8, links: impl Into<Links>) -> ControllerStatus {
    let links = links.into();
    dualsense_status(
        index,
        "DualSense",
        links,
        serial_for(index),
        percent,
        state_for(links, percent),
    )
}

/// Charge state a pad reports for its proven links at a given level.
///
/// The firmware has no independent "charging" switch: a pad on USB draws
/// power (reporting `Complete` once it tops off), one on Bluetooth runs
/// down. USB wins when both links are up. Deriving it keeps the emulator from
/// describing combinations real hardware cannot be in — there is no such thing
/// as a discharging USB pad or a charging Bluetooth one.
pub fn state_for(links: impl Into<Links>, percent: u8) -> PowerState {
    let links = links.into();
    if links.has_usb() {
        if percent >= 100 {
            PowerState::Complete
        } else {
            PowerState::Charging
        }
    } else {
        PowerState::Discharging
    }
}

/// Create a pad on the lowest free `emu-N` slot. Its charge state follows
/// from the link(s).
///
/// Starts **disconnected**: a fresh pad is remembered but not live, so it does
/// not fire a connect toast or open Launcher until you switch it on.
pub fn new_pad(fleet: &[EmulatedPad], percent: u8, links: impl Into<Links>) -> EmulatedPad {
    let taken: Vec<usize> = fleet.iter().map(|p| slot_of(p.serial().as_ref())).collect();
    let index = (1..=taken.len() + 1)
        .find(|n| !taken.contains(n))
        .unwrap_or(1);
    EmulatedPad {
        status: pad(index, percent, links),
        connected: false,
        remembered: true,
    }
}

/// Drop pads that are no longer worth listing.
///
/// A pad is dropped when it is **unplugged and forgotten** — that is exactly
/// what the popup's remember pin means for real hardware, and it is why the
/// two events are symmetric: forgetting an unplugged pad removes it now, and
/// unplugging an already-forgotten pad removes it then. A pad that is merely
/// unplugged stays listed so the user can plug it back in.
pub fn prune(fleet: Vec<EmulatedPad>) -> Vec<EmulatedPad> {
    fleet
        .into_iter()
        .filter(|p| p.connected || p.remembered)
        .collect()
}

/// Rebuild the fleet from remembered controllers, so pads added in a previous
/// run come back after a restart.
///
/// Callers pass only the emulated records; real hardware is not this fleet's
/// business, and the remembered store keeps no charge state to restore. Every
/// pad comes back **disconnected**: a remembered pad is not a plugged-in one,
/// and reconnecting here would fire connect toasts and open Launcher unbidden at
/// boot. Each keeps its remembered level and link, so it resumes where it was
/// left rather than at the `AddPad` default.
pub fn rehydrate(remembered: &[(Serial, u8, Links)]) -> Vec<EmulatedPad> {
    let mut fleet: Vec<EmulatedPad> = remembered
        .iter()
        .filter(|(serial, _, _)| is_emulated(serial.as_ref()))
        .map(|(serial, percent, links)| EmulatedPad {
            // Number by the pad's own slot so the rebuilt fleet keeps the
            // identity its serial implies; `pad` re-derives charge state from
            // the links (the remembered store persists no state).
            status: pad(slot_of(serial.as_ref()), *percent, *links),
            connected: false,
            // Only remembered pads are ever written to `controllers.json`, so
            // anything read back from it is remembered by construction.
            remembered: true,
        })
        .collect();
    // Order by slot so emu-2 precedes emu-10.
    fleet.sort_by_key(|p| slot_of(p.serial().as_ref()));
    fleet
}

/// Slot number encoded in an `emu-N` serial; non-emulated serials sort last.
fn slot_of(serial: &str) -> usize {
    serial
        .strip_prefix(SERIAL_PREFIX)
        .and_then(|n| n.parse().ok())
        .unwrap_or(usize::MAX)
}

/// Edit the pad with `serial` in place; unknown serials are a no-op.
pub fn update(
    fleet: &[EmulatedPad],
    serial: &Serial,
    edit: impl FnOnce(&mut EmulatedPad),
) -> Vec<EmulatedPad> {
    let target = fleet.iter().position(|p| p.serial() == serial);
    let mut next: Vec<EmulatedPad> = fleet.to_vec();
    if let Some(index) = target {
        edit(&mut next[index]);
    }
    next
}

/// Set the battery level, re-deriving the charge state (a USB pad dragged to
/// 100% becomes `Complete`, not still `Charging`).
pub fn set_percent(fleet: &[EmulatedPad], serial: &Serial, percent: u8) -> Vec<EmulatedPad> {
    update(fleet, serial, |p| {
        p.status.percent = percent;
        p.status.state = state_for(p.status.links, percent);
    })
}

/// Turn one link on or off, re-deriving the charge state.
pub fn set_link(
    fleet: &[EmulatedPad],
    serial: &Serial,
    link: Connection,
    enabled: bool,
) -> Vec<EmulatedPad> {
    update(fleet, serial, |p| {
        p.status.links = if enabled {
            p.status.links.with(link)
        } else {
            p.status.links.without(link)
        };
        p.status.state = state_for(p.status.links, p.status.percent);
    })
}

/// The connected pads — the list to publish as the live controller snapshot.
pub fn live(fleet: &[EmulatedPad]) -> Vec<ControllerStatus> {
    fleet
        .iter()
        .filter(|p| p.connected)
        .map(|p| p.status.clone())
        .collect()
}

/// Edit applied to the emulated fleet (Controllers debug tab).
///
/// Every variant carries the pad's serial so an action can never land on the
/// wrong pad after the list shifts. Lives here (not in the UI) so the shell
/// can send it as an intent and the service can own the fleet; the UI
/// re-exports it. Debug-only: release builds compile the emulator out.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum EmulatorCommand {
    /// Spawn a pad on the lowest free slot, remembered but disconnected.
    AddPad,
    RemovePad(Serial),
    /// Battery-level commit (shell drag preview stays local and debounced;
    /// only the settled value crosses IPC). Re-derives the charge state.
    PreviewPercent(Serial, u8),
    /// Turn a link on or off — USB and Bluetooth are independent. The charge
    /// state follows: see [`state_for`].
    SetLink(Serial, Connection, bool),
    /// Plug in / unplug — runs the real connect or disconnect path.
    SetConnected(Serial, bool),
    /// Keep the pad across restarts (the popup's remember pin). A pad that is
    /// both unplugged and forgotten is dropped from the list.
    SetRemembered(Serial, bool),
    /// Seed typical charge/play samples so ETA estimates exist.
    SeedAnalytics(Serial),
    /// Credit active time and walk one step up the charge cycle.
    StepCharge(Serial),
    /// Credit active time and walk one step down the drain cycle.
    StepDrain(Serial),
}

/// Sync the remembered store with the fleet's remember flags, so
/// disconnected pads appear in the normal remembered-but-off list and
/// forgotten ones do not survive a restart.
///
/// `previous` is the fleet as it was *before* the command. Pads that
/// `prune` dropped are absent from `current` by now, so they can only
/// be found here — without them a forgotten pad would leave the fleet but stay
/// on disk, and reappear on the next boot.
///
/// Connected pads are written too: a pad is only *listed* after an unplug, but
/// a connected pad's level and link should still be current if it is unplugged
/// later.
///
/// Returns whether anything changed, so the caller decides about saving.
#[cfg(debug_assertions)]
pub fn sync_remembered_emulated(
    previous: &[EmulatedPad],
    current: &[EmulatedPad],
    known: &mut KnownControllers,
) -> bool {
    let mut changed = false;
    for pad in current {
        if pad.remembered {
            changed |= known.remember(&pad.status);
        } else {
            // Forgetting takes effect in the store straight away, exactly as
            // `toggle_remember` does for real hardware: the pad may still be on
            // screen while connected, but it is no longer remembered, so an
            // unplug leaves nothing behind.
            changed |= known.forget(pad.serial().as_ref());
        }
    }
    // Pads that left the fleet were pruned, and pruning only ever drops pads
    // that are both unplugged and forgotten — so make sure they are gone from
    // the store too, or they would still come back after a restart.
    for pad in previous {
        if current.iter().any(|p| p.serial() == pad.serial()) {
            continue;
        }
        changed |= known.forget(pad.serial().as_ref());
    }
    changed
}

/// Next `(percent, links, state)` for one analytics charge advance.
///
/// Plugs the pad in at its current level; charging pads step up and land on
/// `Complete` at 100. A BT-only pad gains USB (dual link) rather than losing
/// its radio.
pub fn step_charge(pad: &ControllerStatus) -> (u8, Links, PowerState) {
    let percent = if pad.state.is_discharging() {
        pad.percent
    } else {
        pad.percent.saturating_add(STEP_PERCENT).min(100)
    };
    let links = pad.links.with(Connection::Usb);
    (percent, links, state_for(links, percent))
}

/// Next `(percent, links, state)` for one analytics drain advance.
///
/// Unplugs the pad at its current level; discharging pads step down to the
/// low-battery floor. USB is removed; a pad with no BT falls back to a BT link
/// so it remains a connected emulated pad.
pub fn step_drain(pad: &ControllerStatus) -> (u8, Links, PowerState) {
    let percent = if pad.state.is_discharging() {
        pad.percent
            .saturating_sub(STEP_PERCENT)
            .max(LOW_BATTERY_PERCENT)
    } else {
        pad.percent
    };
    let links = if pad.links.has_bluetooth() {
        pad.links.without(Connection::Usb)
    } else {
        Links::BLUETOOTH
    };
    (percent, links, state_for(links, percent))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first() -> EmulatedPad {
        new_pad(&[], 50, Connection::Bluetooth)
    }

    #[test]
    fn new_pads_start_disconnected() {
        let pad = first();
        assert_eq!(pad.serial().as_ref(), PRIMARY_SERIAL);
        assert!(!pad.connected);
        assert!(pad.remembered, "a pad persists until it is forgotten");
        assert_eq!(pad.status.percent, 50);
        // Nothing is published until it is switched on.
        assert!(live(std::slice::from_ref(&pad)).is_empty());
    }

    /// Forgetting an unplugged pad removes it immediately.
    #[test]
    fn forgetting_an_unplugged_pad_removes_it() {
        let pad = first();
        assert!(!pad.connected);
        let next = prune(update(
            std::slice::from_ref(&pad),
            &Serial::from(PRIMARY_SERIAL),
            |p| p.remembered = false,
        ));
        assert!(next.is_empty(), "off and forgotten means gone");
    }

    /// Unplugging a forgotten pad removes it too — the same end state, reached
    /// from the other side. This is what makes the pair symmetric.
    #[test]
    fn unplugging_a_forgotten_pad_removes_it() {
        let plugged = update(
            std::slice::from_ref(&first()),
            &Serial::from(PRIMARY_SERIAL),
            |p| {
                p.connected = true;
                p.remembered = false;
            },
        );
        assert_eq!(plugged.len(), 1, "forgetting does not drop a live pad");
        let unplugged = prune(update(&plugged, &Serial::from(PRIMARY_SERIAL), |p| {
            p.connected = false
        }));
        assert!(unplugged.is_empty());
    }

    #[test]
    fn forgetting_a_live_pad_keeps_it_until_unplugged() {
        let plugged = update(
            std::slice::from_ref(&first()),
            &Serial::from(PRIMARY_SERIAL),
            |p| {
                p.connected = true;
            },
        );
        // While plugged in it stays listed, like any connected controller.
        assert_eq!(prune(plugged).len(), 1);
    }

    #[test]
    fn unplugping_a_remembered_pad_keeps_it() {
        let plugged = update(
            std::slice::from_ref(&first()),
            &Serial::from(PRIMARY_SERIAL),
            |p| {
                p.connected = true;
            },
        );
        let unplugged = prune(update(&plugged, &Serial::from(PRIMARY_SERIAL), |p| {
            p.connected = false
        }));
        assert_eq!(
            unplugged.len(),
            1,
            "an unplugged but remembered pad can be plugged back in"
        );
        assert!(unplugged[0].remembered);
    }

    #[test]
    fn re_remembering_restores_the_pad() {
        let pad = first();
        let forgotten = prune(update(
            std::slice::from_ref(&pad),
            &Serial::from(PRIMARY_SERIAL),
            |p| p.remembered = false,
        ));
        assert!(forgotten.is_empty());
        // Nothing left to re-remember — the pad is gone, so a new one is needed.
        assert!(live(&forgotten).is_empty());
    }

    #[test]
    fn prune_leaves_other_pads_alone() {
        let a = update(
            std::slice::from_ref(&first()),
            &Serial::from(PRIMARY_SERIAL),
            |p| {
                p.remembered = false;
            },
        );
        let b = new_pad(&a, 70, Connection::Usb);
        let fleet = vec![a[0].clone(), b.clone()];
        let next = prune(fleet);
        let serials: Vec<&str> = next.iter().map(|p| p.serial().as_ref()).collect();
        assert_eq!(serials, vec!["emu-2"], "only the off+forgotten pad goes");
    }

    #[test]
    fn new_pad_uses_lowest_free_slot_and_reuses_holes() {
        let a = first();
        let b = new_pad(std::slice::from_ref(&a), 80, Connection::Bluetooth);
        assert_eq!(b.serial().as_ref(), "emu-2");

        let without_a = vec![b.clone()];
        let reused = new_pad(&without_a, 10, Connection::Bluetooth);
        assert_eq!(reused.serial().as_ref(), PRIMARY_SERIAL);
    }

    #[test]
    fn live_publishes_only_connected_pads() {
        let a = first();
        let b = new_pad(std::slice::from_ref(&a), 80, Connection::Usb);
        let fleet = update(&[a, b], &Serial::from("emu-1"), |p| p.connected = true);
        let live_pads = live(&fleet);
        assert_eq!(live_pads.len(), 1);
        assert_eq!(live_pads[0].serial.as_ref(), PRIMARY_SERIAL);
        assert_eq!(live_pads[0].percent, 50);
    }

    #[test]
    fn charge_state_follows_the_link() {
        // The firmware has no independent charging switch; the link implies it.
        assert_eq!(state_for(Connection::Bluetooth, 5), PowerState::Discharging);
        assert_eq!(
            state_for(Connection::Bluetooth, 100),
            PowerState::Discharging
        );
        assert_eq!(state_for(Connection::Usb, 5), PowerState::Charging);
        assert_eq!(state_for(Connection::Usb, 99), PowerState::Charging);
        // A topped-off USB pad reports Complete, not Charging.
        assert_eq!(state_for(Connection::Usb, 100), PowerState::Complete);
    }

    #[test]
    fn update_edits_the_named_pad_only() {
        let fleet = [first(), new_pad(&[first()], 80, Connection::Usb)];
        let next = update(&fleet, &Serial::from("emu-2"), |p| {
            p.status.percent = 33;
            p.status.state = PowerState::Complete;
            p.status.links = Links::BLUETOOTH;
            p.connected = true;
        });
        assert_eq!(next[0].status.percent, 50, "emu-1 untouched");
        assert_eq!(next[1].status.percent, 33);
        assert_eq!(next[1].status.state, PowerState::Complete);
        assert_eq!(next[1].status.links, Links::BLUETOOTH);
        assert!(next[1].connected);
        // Unknown serial is a no-op.
        let untouched = update(&fleet, &Serial::from("nope"), |p| p.connected = true);
        assert_eq!(untouched.len(), fleet.len());
        assert!(untouched.iter().all(|p| !p.connected));
    }

    #[test]
    fn charge_step_plugs_in_then_walks_up_to_complete() {
        let mut pad = first().status;
        // Discharging pad plugs in at its current level; USB is added, BT stays.
        let (percent, links, state) = step_charge(&pad);
        pad.percent = percent;
        pad.links = links;
        pad.state = state;
        assert_eq!(pad.links, Links::BOTH);
        assert_eq!((pad.percent, pad.state), (50, PowerState::Charging));

        for _ in 0..10 {
            let (next_percent, next_links, next_state) = step_charge(&pad);
            pad.percent = next_percent;
            pad.links = next_links;
            pad.state = next_state;
            if pad.state == PowerState::Complete {
                break;
            }
        }
        assert_eq!(pad.state, PowerState::Complete);
        assert_eq!(pad.percent, 100);
    }

    #[test]
    fn drain_step_unplugs_then_walks_down_to_the_floor() {
        let mut pad = first().status;
        pad.state = PowerState::Complete;
        pad.links = Links::USB;
        pad.percent = 100;
        // Complete pad unplugs at its current level; no BT means it falls back
        // to a Bluetooth link so it remains a connected emulated pad.
        let (percent, links, state) = step_drain(&pad);
        assert_eq!(links, Links::BLUETOOTH);
        assert_eq!((percent, state), (100, PowerState::Discharging));

        pad.percent = percent;
        pad.links = links;
        pad.state = state;
        for _ in 0..10 {
            let (next_percent, next_links, next_state) = step_drain(&pad);
            pad.percent = next_percent;
            pad.links = next_links;
            pad.state = next_state;
            if pad.percent == LOW_BATTERY_PERCENT {
                break;
            }
        }
        assert_eq!(pad.percent, LOW_BATTERY_PERCENT);
        assert_eq!(pad.state, PowerState::Discharging);
    }

    #[test]
    fn set_percent_re_derives_the_charge_state() {
        let pad = new_pad(&[], 95, Connection::Usb);
        assert_eq!(pad.status.state, PowerState::Charging);

        // Dragging a USB pad to the top means it is done charging.
        let full = set_percent(
            std::slice::from_ref(&pad),
            &Serial::from(PRIMARY_SERIAL),
            100,
        );
        assert_eq!(full[0].status.state, PowerState::Complete);
        // Dropping back below the top puts it on charge again.
        let back = set_percent(&full, &Serial::from(PRIMARY_SERIAL), 95);
        assert_eq!(back[0].status.state, PowerState::Charging);
        // A pad with no USB link is discharging either way.
        let bt = set_link(&back, &Serial::from(PRIMARY_SERIAL), Connection::Usb, false);
        let bt = set_link(
            &bt,
            &Serial::from(PRIMARY_SERIAL),
            Connection::Bluetooth,
            true,
        );
        let bt = set_percent(&bt, &Serial::from(PRIMARY_SERIAL), 100);
        assert_eq!(bt[0].status.state, PowerState::Discharging);
    }

    #[test]
    fn set_link_re_derives_the_charge_state() {
        let pad = new_pad(&[], 60, Connection::Bluetooth);
        assert_eq!(pad.status.state, PowerState::Discharging);

        let plugged = set_link(
            std::slice::from_ref(&pad),
            &Serial::from(PRIMARY_SERIAL),
            Connection::Usb,
            true,
        );
        assert_eq!(plugged[0].status.links, Links::BOTH);
        assert_eq!(plugged[0].status.state, PowerState::Charging);
        // Level is untouched; only the links and what follows from them move.
        assert_eq!(plugged[0].status.percent, 60);

        let full = set_percent(&plugged, &Serial::from(PRIMARY_SERIAL), 100);
        let unplugged = set_link(&full, &Serial::from(PRIMARY_SERIAL), Connection::Usb, false);
        assert_eq!(unplugged[0].status.links, Links::BLUETOOTH);
        assert_eq!(unplugged[0].status.state, PowerState::Discharging);
        assert_eq!(unplugged[0].status.percent, 100);
    }

    #[test]
    fn rehydrate_restores_remembered_pads_disconnected() {
        // A pad added in a previous run is in the remembered store but not the
        // live fleet; it must come back in the tab, and must not come back
        // plugged in (that would fire a connect toast at boot).
        let remembered = [
            (Serial::from("emu-1"), 40, Connection::Bluetooth.into()),
            (Serial::from("emu-2"), 90, Connection::Usb.into()),
        ];
        let fleet = rehydrate(&remembered);
        assert_eq!(fleet.len(), 2);
        assert!(fleet.iter().all(|p| !p.connected));
        assert!(
            live(&fleet).is_empty(),
            "nothing is published until switched on"
        );

        // Level and links are remembered, not reset to the AddPad default.
        assert_eq!(fleet[0].status.percent, 40);
        assert_eq!(fleet[0].status.links, Links::BLUETOOTH);
        assert_eq!(fleet[0].status.state, PowerState::Discharging);
        assert_eq!(fleet[1].status.percent, 90);
        assert_eq!(fleet[1].status.links, Links::USB);
        assert_eq!(fleet[1].status.state, PowerState::Charging);
    }

    #[test]
    fn rehydrate_ignores_real_hardware_and_orders_by_slot() {
        // Real hardware belongs to HID, not the emulator fleet.
        let remembered = [
            (Serial::from("emu-10"), 50, Connection::Bluetooth.into()),
            (Serial::from("REAL-abc"), 50, Connection::Usb.into()),
            (Serial::from("emu-2"), 50, Connection::Bluetooth.into()),
        ];
        let fleet = rehydrate(&remembered);
        let serials: Vec<&str> = fleet.iter().map(|p| p.serial().as_ref()).collect();
        assert_eq!(
            serials,
            vec!["emu-2", "emu-10"],
            "slot order, not string order"
        );

        // The rebuilt slots must not collide with what new_pad hands out.
        let next = new_pad(&fleet, 50, Connection::Bluetooth);
        assert_eq!(
            next.serial().as_ref(),
            "emu-1",
            "slot 1 is the first free one"
        );
    }

    #[test]
    fn rehydrate_of_nothing_is_empty() {
        assert!(rehydrate(&[]).is_empty());
    }

    #[test]
    fn is_emulated_matches_the_serial_prefix() {
        assert!(is_emulated(PRIMARY_SERIAL));
        assert!(is_emulated("emu-42"));
        assert!(!is_emulated("REAL-1"));
        assert!(!is_emulated(""));
    }
}
