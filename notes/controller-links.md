# Controller links are a set, not a mode (USB + Bluetooth)

**Status:** implemented (2026-11-30) — `Links` model, merge, worker link
proof/absence/upgrade, session policy, lucide badges, dual action, emulator
toggles. Hardware spike + quiet-app integration validated. Remaining: manual
popup/Home action check, BT-first→USB upgrade on real hardware, unplug
persistence, Steam. **When to read:** changing `ControllerStatus` links, HID
dedupe, the tray/Home/popup connection label, the emulator's link picker, or the
Bluetooth power-off action. Index: [README.md](README.md).

## Why

A DualSense can be attached over USB **and** Bluetooth at the same time. Windows
then exposes two gamepad HID nodes (same MAC serial, different bus), and games
can bind to one, the other, or both — the classic "controller shows up twice"
symptom. The app currently models the pad as one mutually exclusive
`Connection` and silently throws one node away:

- `battery::dedupe_statuses` collapses same-serial statuses and keeps USB.
- `DeviceCache.devices` is keyed by `Serial` and holds **one** open handle.
- `LivePadStatus` holds **one** `BatteryReading` (which itself carries one
  `Connection`).
- `ControllerStatus.connection` is one transport.
- The popup/Home label is one string, the emulator picker is a two-chip
  exclusive choice, and `show_power_off` literally compares
  `connection == "Bluetooth"`.

Consequences today:

1. Plugging USB into a BT-connected pad is invisible: the pad stays reported as
   Bluetooth, keeps showing `discharging`, and no second icon appears.
2. Worse, if BT won the initial open, the USB gamepad node is **never opened**
   (`ensure_all_pads` skips any path whose serial is already in `devices`), so
   the app keeps sampling the BT link even while the cable is attached. The
   USB-preference only applies at first open (`try_open_serial`).
3. The "Power off" action is unreachable for a dual-link pad: its `connection`
   is USB, so the BT feature report that could terminate the wireless link is
   rejected.
4. `include_usb = false` Home policy reads the collapsed link as "USB only", so
   a dual-link pad does not count as wireless presence.

## Target model

Keep `Connection` as the single **report transport** (`BatteryReading` really
does come from one bus). Change the pad **state** to a set:

```rust
/// Links currently proven for one physical pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Links {
    pub usb: bool,
    pub bluetooth: bool,
}

impl Links {
    pub const NONE: Self = Self { usb: false, bluetooth: false };
    pub const USB: Self = Self { usb: true, bluetooth: false };
    pub const BLUETOOTH: Self = Self { usb: false, bluetooth: true };
    pub const BOTH: Self = Self { usb: true, bluetooth: true };

    pub fn has_usb(self) -> bool;
    pub fn has_bluetooth(self) -> bool;
    pub fn any(self) -> bool;
    pub fn is_usb_only(self) -> bool;
    pub fn is_bluetooth_only(self) -> bool;
    pub fn is_dual(self) -> bool;
    pub fn with(self, link: Connection) -> Self;
    pub fn without(self, link: Connection) -> Self;
    /// "USB", "Bluetooth", "USB + Bluetooth" (USB first, stable for persistence).
    pub fn as_str(self) -> &'static str;
    pub fn from_label(&str) -> Option<Self>; // accepts old single-link labels
}
```

- `ControllerStatus { links: Links, .. }` replaces `connection`.
- `BatteryReading.connection: Connection` stays (source of the reading).
- One `ControllerStatus` per **serial**, never per link. The app is still one
  row per physical pad; the set is the badge.
- Merge rule: union the links; keep the **USB reading** for percent/state when
  one exists (USB is the electrical truth: `Charging`/`Complete`). BT-only keeps
  `Discharging`.
- `capabilities.power_off` is really "supports the 0x08 Bluetooth-control
  feature"; consider renaming to `bluetooth_control` (document both uses).

### Reading state table

| Proven links | Battery source | `PowerState` | Home `include_usb=false` |
|---|---|---|---|
| USB | USB 0x01 report | Charging / Complete | not qualifying |
| Bluetooth | BT 0x31 report | Discharging | qualifying |
| USB + Bluetooth | prefer USB | Charging / Complete | qualifying |

Persistence: `KnownController.connection` is already a free-form label; write
`links.as_str()` and parse old `"USB"` / `"Bluetooth"` files via
`Links::from_label`. No schema migration needed.

## Spike results (2026-11-30, pad `444648164f65`)

The diagnostic CLI was run with no tray app attached:

```
sdsc-utils --bt-control SERIAL on|off [--over auto|usb|bt] [--settle-ms N]
```

It logs the exact report (size, CRC seed, bytes), probes each gamepad HID node
with a `get_feature_report(0x05)` + 150 ms read, and watches the BT node. The
Windows Bluetooth stack (`BluetoothDevice.ConnectionStatus`) was the oracle;
HID enumeration alone proved misleading.

| Test | Wire variant | Result |
|---|---|---|
| `off --over usb`, dual link | 48 bytes, **no CRC**, USB gamepad `MI_03` | BT `Disconnected` in ~0.4 s; USB kept streaming (`read=64`); pad stayed 100% / fully charged |
| `on --over usb`, USB only | 48 bytes, no CRC | BT reconnected in ~1–3 s; both links streamed (`bt report=78` `0x31`, `usb report=64` `0x01`) |
| `off --over bt`, dual link | 48 bytes, CRC seed `0x53` | BT `Disconnected` in ~0.2 s; USB kept streaming |

Key details:

- USB transport is real: the 48-byte `ID 0x08 + 47 data` report (no CRC) is
  accepted on the USB gamepad collection and acts on the radio.
- BT seed order matters: `0xA3` was rejected, `0x53` accepted on this stack
  (matches dualsensectl and the existing fallback order).
- **HID enumeration is not link state.** After `OFF`, the BT gamepad node
  stayed listed for >30 s while Windows reported `Disconnected`; a read on it
  returned `ReadFile: (0x0000048F) The device is not connected` — the same
  signature as [windows-bt-lightbar.md](windows-bt-lightbar.md). Do not show a
  BT badge because the path is enumerated.
- **A successful BT read is a valid proof**, but only after requesting full
  reports: a 0 ms read without `get_feature_report(0x05)` returned `no-report`
  even while connected; with the request + 150 ms it returned a 78-byte `0x31`
  report. This is exactly what the existing BT sample path does.
- The pad stayed powered and charging over USB through `OFF` — the core UX
  goal ("kill the wireless link, keep charging") is validated.
- `ON` while USB-attached works and restores the wireless link without
  unplugging. `OFF` over either transport leaves USB streaming.

Remaining hardware unknowns are only: does `OFF` persist across an unplug
(does PS / replug re-enable BT), and does Steam or another exclusive opener
change the result.

Spike code: `battery::{BluetoothControl, ControlTransport, Bus,
set_bluetooth_control, bus_label}` (the existing `power_off_bluetooth_*` path is
untouched; `build_bt_control_off_report` remains a wrapper over the generalized
builder) plus `sdsc-utils --bt-control` (`bt_control_cli`,
`probe_serial_links`, `bt_link_probe`). The CLI is available in release builds
too, as a field diagnostic.

## Implementation landed (2026-11-30)

- **Model:** `Links { usb, bluetooth }` on `ControllerStatus`;
  `BluetoothAction { PowerOff, DisconnectLink }`; `Connection` stays the single
  reading transport. One status per serial, links unioned by
  `battery::merge_statuses`, USB reading preferred. Persisted labels write
  `links.as_str()`; old `"USB"`/`"Bluetooth"` parse.
- **Worker:** `prove_other_links` on cold/liveness polls re-reads the non-input
  node (`0x05` + read), clears a link whose path vanished from a fresh list,
  and refreshes the stored reading once after a BT→USB handle upgrade. The
  sampler replaces a cached BT handle with USB when the cable appears, and
  `remember_live_pad` never lets a BT read overwrite a USB charging reading.
  `HidCmd::PowerOff { link_only }` keeps the pad, USB handle, and live status
  for a link-only off; it only sends report `0x08` and clears the BT link.
- **Session/UI:** `has_home_presence` reads `links.has_bluetooth`; auto-close
  and the ghost cooldown use raw all-pads-gone (a BT→USB switch no longer
  closes Home); `controllers_equivalent` compares links; toasts render the link
  glyph(s) next to the name (no text label) and `--list-controllers` keeps a text
  label for diagnostics. Popup/Home render the lucide
  USB/Bluetooth active-link glyph(s), the dual action is `bluetooth-off`
  ("Disconnect Bluetooth"), and the Settings emulator has independent USB/BT
  toggles with the same glyphs. Tray tooltip is count-only (no text link type).
- **Integration evidence (quiet app, real pad):** `--list-controllers` reports
  `USB + Bluetooth` with the USB `fully charged` reading. App log:
  `ui-diag: links serial=… usb=1 bt=1 state=fully charged`; an external BT off
  produced `link absent` + `ui-diag: links … usb=1 bt=0 state=fully charged`
  with no `Disconnected`/`CloseHome`; an external BT on produced `link proof`
  and `usb=1 bt=1` again.

Still manual: press the popup/Home **Disconnect Bluetooth** action on real
hardware (the in-process worker path), start BT-only then plug the cable to see
the `hid-diag: link upgrade … bt->usb` line, and answer the unplug/Steam
questions above.

## How links are proven (worker work)

Enumeration is not proof: the spike left a BT gamepad node listed for >30 s
after Windows already reported `Disconnected`, and reads on that ghost failed
with `0x48F`. A link should be set by a successful read or sample on a path
whose bus is that link:

1. `LivePadStatus` gains `links: Links` plus per-link `last_proven` timestamps.
   `remember_live_pad` / sample success sets the corresponding link.
2. `poll::status_from_reading` gains an explicit `links` argument (the cold poll
   already reads each path, so its reading's bus is correct; the incremental
   live-snapshot branch must not pretend a USB reading came from the BT path).
3. `battery::dedupe_statuses` becomes `merge_statuses`: union links, prefer the
   USB reading, keep unknown-serial rows separate, then sort/index as before.
4. Keep **one sampling handle** per serial (input/battery source), and do the USB
   upgrade in `ensure_all_pads`: if `devices[serial].is_bluetooth` and a USB
   gamepad path for the same serial is listed, open it, replace the handle (drop
   the old BT one), and update `links`. Apply the same check before the
   `devices.contains_key(identity)` `continue` (including the serial-less USB
   path that resolves only after open). A second node may be opened transiently
   (or cached separately) for link proof only; it must never feed input.
5. Silence drop becomes "all links silent", not "the one open handle silent".
   A BT-only pad still drops on the existing ~200 ms silence streak; a dual-link
   pad never drops because BT stopped.
6. Hot path: do **not** probe an actively used pad. The cold liveness poll is
   where a BT read proves the link: request `0x05`, read one report, and record
   the proof. While input is hot, keep the last proof and let an intentional
   `OFF` clear it optimistically; the next cold poll (or a successful ON) is the
   re-check. A 0 ms read is not enough — measured `no-report` while connected.
7. After an intentional `OFF`, suppress re-proof until a successful read or ON;
   the lingering BT node must not re-light the badge.
8. Diagnostics: one `hid-diag: links serial=… usb=… bt=…` line per membership
   change (not per sample) so a hardware trace can settle the ghost question.
   On Windows, `BluetoothGetDeviceInfo(..., &mut info).fConnected` is a cheap
   synchronous oracle if a HID-free check is preferred (needs
   `Win32_Devices_Bluetooth`, not yet enabled).

The existing 5 s liveness `Poll` is enough to refresh links: `poll_incremental`
already enumerates both paths every tick. The missing piece is attributing each
path to its bus and merging, not new polling.

## UI plan (lucide)

Existing icon assets are compact lucide SVGs with `currentColor`; add the same
style:

- `assets/icons/usb.svg` — `circle(10,7,1)`, `circle(4,20,1)`, `M4.7 19.3 19 5`,
  `m21 3-3 1 2 2Z`, `M9.26 7.68 5 12l2 5`, `m10 14 5 2 3.5-3.5`,
  `m18 12 1-1 1 1-1 1Z`.
- `assets/icons/bluetooth.svg` — `m7 7 10 10-5 5V2l5 5L7 17`.
- `assets/icons/bluetooth-off.svg` (action) — `m17 17-5 5V12l-5 5`,
  `m2 2 20 20`, `M14.5 9.5 17 7l-5-5v4.5`.
- Expose `USB_SVG`, `BLUETOOTH_SVG`, `BLUETOOTH_OFF_SVG` from
  `src/ui/svg_icon.rs`.

Shared renderer (e.g. `src/ui/link_icons.rs`):

```rust
/// Only the proven links, USB first. 12–13 px.
pub fn link_icons<'a, Message: 'a>(
    links: Links,
    size: f32,
    color: Color,
) -> Element<'a, Message>;
```

Placements:

| Surface | Change |
|---|---|
| Popup row (`src/ui/popup/mod.rs`) | Meta line is the active link glyph(s); connected `discharging` and all disconnected rows show no status text. Keep `low battery`/`charging`/`fully charged`. Replace the `connection == "Bluetooth"` string check with `links.has_bluetooth()`; add `show_disconnect_bluetooth()` for dual. |
| Home controller dock (`src/ui/home/mod.rs`) | Same active-link glyph(s); suppress `discharging` and `Disconnected` text, size the remaining state text to the glyph count. Hint label becomes "Power off" (BT-only) or "Disconnect Bluetooth" (dual). |
| Tray tooltip (`src/ui/icon.rs`) | Count only; no text connection type. |
| Toast (`NotifyEvent` → `ToastMessage`) | Heading is just the name; `links` carries the badge rendered immediately after it. Disconnect events carry `None`, so a disconnected controller shows no link icon. |
| Settings → Controllers (emulator) | Replace the exclusive `Link` segmented control with two independent toggle chips (USB / Bluetooth) using the icons, so QA can create USB-only, BT-only, and dual pads. |
| CLI `--list-controllers` | Print `links.as_str()`. |

Colors: draw only the proven links, using the row's normal ink (or `MUTED` for a
non-selected/disconnected Home row). Do not reuse the battery spectrum accent
(the ring already owns that color). Add tooltips where the surface has room.

## Bluetooth link termination — known API

The DualSense vendor feature report is the right primitive:

> **Feature report `0x08` — Set Bluetooth Control**
> `byte 0 = 0x08`, `byte 1 = state` where **1 = ON, 2 = OFF**, rest zero.
> Source: Game Controller Collective wiki; `nowrep/dualsensectl` `main.c`
> (`DS_FEATURE_REPORT_BLUETOOTH_CONTROL`, `DS_BLUETOOTH_CONTROL_ON/OFF`).

That is exactly the report the repo already uses for power-off:
`battery::build_bt_control_off_report` sets id `0x08`, byte 1 = `0x02`
(`BT_CONTROL_OFF` in `src/controller/dualsense/battery.rs`), with sizes 48/47/64
and CRC seeds `0xA3`/`0x53`. `protocol.rs` already carries
`BT_CONTROL_FEATURE_*`.

### Transport details

- The **USB HID descriptor** also declares feature report `0x08`
  (Report Count 47), so the command can be sent over the cable. This is the
  piece the current implementation does not try: `power_off_bluetooth_timed`
  filters to `BusType::Bluetooth` only.
- **BT transport:** Windows expects report ID + 47 data bytes (48 total);
  CRC32 seed `0x53` in the last 4 bytes (dualsensectl uses 47 total on Linux
  hidraw — keep the existing size sweep).
- **USB transport:** send ID + 47 data bytes with the CRC area zeroed;
  no CRC is used on USB.
- Recommended:
  - **OFF on a dual-link pad:** try **BT first** (the existing path; it does not
    disturb the USB input handle), then fall back to USB. Both were measured
    (~0.2 s BT, ~0.4 s USB) and both leave USB streaming.
  - **ON from a USB-only pad:** USB only. The lingering BT node is a ghost when
    the link is down, so a BT send there can fail; the cable is the reliable
    path.
  - The final link-only path must not use `execute_power_off`'s handle drop /
    `ClearedPowerOff` snapshot. It was not tested with the app holding a USB
    input handle; if the USB fallback opens the same collection, verify the
    second open or reuse the existing handle-drop rule for that fallback only.
  - For a BT-only pad, behavior is unchanged.
- Current `execute_power_off` drops the input handle and publishes a
  `ClearedPowerOff` snapshot *before* the send. A link-only off must not do
  that: keep the pad, keep its USB handle/status, and only clear the BT bit.
  Don't set `powering_off` (it is cleared only when the pad leaves
  `session.controllers`, so it would stick forever).

### Things that are *not* the answer

- `0x0A` Set Bluetooth Pairing writes a host MAC — pairing, not disconnect.
- Output report `0x02` power-save flags disable touch/motion/haptics/audio,
  not the radio link.
- Windows `BluetoothRemoveDevice` unpairs (bad). `BluetoothSetServiceState` can
  disable the HID-over-BT service for the device as a host-side fallback, but
  the disabled state persists and re-enabling is a separate problem.
  `IOCTL_BTH_DISCONNECT_DEVICE` is driver-level, needs a radio handle/admin,
  and Windows can immediately reconnect. None is as durable as telling the
  pad's firmware to turn its radio off.

### Hardware unknowns

Answered by the 2026-11-30 spike (pad `444648164f65`):

- `0x08/0x02` over USB turns the BT radio off while the pad stays alive on USB
  and keeps charging (100% / `Complete` throughout).
- `0x08/0x02` over BT works while USB is attached.
- `0x08/0x01` over USB restores the BT link (~1–3 s) without a power cycle.
- The BT link drops in <0.5 s on either transport; the Windows HID node lingers
  >30 s and reads then fail with `0x48F`.
- USB kept streaming 64-byte input reports through the transition.

Still open:

- Does `OFF` persist across an unplug? Does pressing PS or replugging re-enable
  BT, or does it stay radio-off until `0x08/0x01`?
- Does Steam / another exclusive opener change the result?
- Same behavior on DualSense Edge / other firmware?

The spike is checked in as `sdsc-utils --bt-control SERIAL on|off
[--over auto|usb|bt] [--settle-ms N]`; it logs the exact size/CRC and probes
links with `0x05` + a 150 ms read.

## Action semantics

| Proven links | Action | Icon | Result |
|---|---|---|---|
| USB only | none | — | nothing to turn off |
| Bluetooth only | **Power off** | `power` | existing `0x08/0x02`; pad leaves |
| USB + Bluetooth | **Disconnect Bluetooth** | `bluetooth-off` | `0x08/0x02`; BT nodes leave, pad stays on USB and keeps charging |

Policy details for the dual case:

- Do **not** set `launcher_state.powering_off` / `home_state.powering_off`; the
  pad does not leave. Optionally track a `bluetooth_off_pending: Serial` to dim
  the BT icon until the next snapshot.
- Optimistically clear `links.bluetooth` for that serial (with a timeout) so the
  icon and action change immediately; the next poll confirms.
- Do **not** mark `skip_next_connect_cooldown`: no qualifying presence edge
  should occur.
- Do **not** let a BT→USB transition auto-close Home or arm the ghost-flap
  cooldown. Today `should_auto_close_home` and the cooldown key off the
  **qualifying** presence (`include_usb=false`), so dropping BT while USB
  remains would close the screen. Change the close/cooldown edge to **all pads
  gone** (`controllers.is_empty()`), keeping the qualifying presence only for
  auto-open. This also covers a BT link dropping on its own while the cable is
  attached.
- `has_home_presence` should read `links.has_bluetooth()` (not the collapsed
  `connection`), so a dual pad counts as wireless presence, while a USB-only
  pad still does not. Update the `HomeAutoOpen::Bluetooth` doc comment
  ("ignored for open and close") to match the new close rule.

## Impact map

| Area | Symbol |
|---|---|
| Model | `src/controller/model.rs`: `Connection`, new `Links`, `ControllerStatus`, `Capabilities` |
| Protocol | `src/domain/protocol.rs`: `BT_CONTROL_FEATURE_*` (already present) |
| DualSense | `src/controller/dualsense/battery.rs`: `dedupe_statuses`, `BatteryReading`, `read_battery*`, `parse_battery_from_report`, `build_bt_control_off_report`, `power_off_bluetooth_*` |
| Driver | `src/controller/driver.rs`: `ControllerDriver::power_off`, `FakeDriver` |
| Poll | `src/controller/hid/poll.rs`: `status_from_reading`, dedupe adapter |
| Worker | `src/controller/hid/worker.rs`: `DeviceCache.devices`, `ensure_all_pads`, `LivePadStatus`, `live_controllers`, `poll_incremental`, `execute_power_off`, `HidCmd::PowerOff` |
| Session | `src/session/gate.rs` (`has_home_presence`, `should_skip_connect_cooldown_on_power_off`), `src/session/mod.rs` (`controllers_equivalent`, auto-close/cooldown edge), `src/session/notify.rs` (`format_event` heading) |
| App | `src/app/mod.rs::power_off`, `src/app/home.rs::home_power_off_selected`, `src/app/popup.rs` row sync, `src/app/configure.rs` emulator commands |
| Persist | `src/controller/known.rs`: `KnownController.connection` label (keep field name, write `links.as_str()`) |
| Emulator | `src/controller/emulate.rs`: `state_for`, `new_pad`, `set_link`, `step_charge`, `step_drain`, `EmulatorCommand` |
| UI | `src/ui/popup/mod.rs` row/meta/actions, `src/ui/home/mod.rs` dock row/hints, `src/ui/configure/mod.rs` link chips, `src/ui/icon.rs` tray tooltip, `src/ui/svg_icon.rs` constants, new `src/ui/link_icons.rs` |
| CLI | `src/bin/sdsc-utils.rs::print_controllers` |

## Test / QA

Unit: `Links` labels/parse/union/contains/serde; merge keeps USB reading in
both arrival orders; dual `show_power_off`/`show_disconnect_bluetooth`; USB-only
still hides the action; `has_home_presence` with dual; auto-close does not fire
on BT→USB; emulator independent toggles and charge derivation; known-store
round-trip of `"USB + Bluetooth"` plus old fixtures.

Emulator: dual-link pad in the popup and Home dock (both icons lit, charging
state), toggle BT off (USB glyph only, pad stays), toggle USB off (BT glyph only,
discharging), power-off action label changes. This should be a checked-in QA
scenario if the controller QA harness grows.

Real hardware, in order:

1. BT-only baseline: power off still works, pad leaves, no duplicate row.
2. BT + USB (BT first, then cable): both icons, charging, inputs still work,
   serial appears once in `--list-controllers`.
3. USB-first then BT: same, and the sample handle upgrades to USB (log the
   open bus, not just the status).
4. Disconnect Bluetooth: BT nodes leave, USB stays, pad stays in the app,
   Home does not close, charging continues.
5. Unplug after BT off: does the pad stay off? Does PS re-enable BT? Does
   `0x08/0x01` restore it?
6. Hot UI run (Home/Launcher open) with a dual pad: no duplicate input edges,
   no probe of the active pad, no link flapping.
7. Ghost case: power the pad off while both links were up; the pad must drop
   once both links are gone, with no stuck icon.

## Suggested order

0. ✅ Spike `0x08` over USB/BT with the `--bt-control` CLI; results above.
   The core behavior is confirmed; only unplug persistence and Steam remain
   open.
1. ✅ Model: `Links`, `ControllerStatus`, persistence label, CLI, pure consumers.
2. ✅ Merge: `dedupe_statuses` → `merge_statuses`; status construction carries
   explicit links; unit tests.
3. ✅ Worker: per-link proof/absence/hold, USB handle upgrade, all-links rule,
   link diagnostics. Validated with cold poll + external link toggles.
4. ✅ Session policy: dual-link presence, raw-all-gone close, notify label,
   `power_off` gating and link-only outcome.
5. ✅ UI: lucide assets + shared `link_icons`, popup/Home meta, action
   `bluetooth-off`, Settings emulator toggles.
6. Remaining: manual popup/Home action test, BT-first→USB upgrade test,
   unplug-after-OFF behavior, Steam/exclusive-opener check.

## Do-not-regress list

- One input source per pad; do not sample both links for input (duplicate
  taps/edges, doubled HID load).
- Never HID-probe an actively used pad; use 0 ms reads or cold liveness only
  and keep the existing exponential probe backoff.
- Do not drop a pad when one link goes silent; drop only when all are gone.
- Do not derive the BT badge from HID enumeration: the node lingered >30 s
  after Windows reported `Disconnected`. Prove with `0x05` + a successful read
  (or `BluetoothGetDeviceInfo(...).fConnected`), and clear optimistically after
  an intentional OFF.
- Do not send ON over a lingering BT node when the link is down; use USB.
- Do not arm the ghost-flap cooldown or auto-close Home on a BT→USB transition.
- Do not set `powering_off` for a link-only off; it is cleared by pad absence.
- Do not make `Connection` a `Both` variant or `Option`; a set is the shape
  (future dongles/links fit without another enum arm).
