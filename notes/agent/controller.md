# Controller I/O — current contract

**Status:** current · **Last verified:** 2026-12-10 (L2/R2 pad buttons, uncommitted)
**When to read:** changing HID polling/sampling, battery or lightbar behavior,
USB/Bluetooth link state, pad input transport, controller navigation sources,
or the developer emulator.
**Owns:** `src/controller/` (`hid/`, `dualsense/`, `driver.rs`, `model.rs`,
`emulate.rs`), `src/domain/pad.rs`, `src/domain/color.rs`
**Open issue:** [hot-enumeration-freeze.md](../work/hot-enumeration-freeze.md)

## HID worker and polling

- One HID worker thread owns device enumeration, opens, reads, writes, and the
  live-pad store. The UI never does blocking `hidapi` I/O.
- While a UI surface is hot (Home/Browser/Launcher/pad-input), battery is parsed
  from the same USB `0x01` / BT `0x31` reports the sample loop already drains
  (`parse_battery_from_report`). Do **not** run an exclusive battery `Poll`
  (`drop_all` + `read_timeout`) on the hot path.
- **Never HID-probe a controller that is actively being used.** "Active" means
  a non-resting sample (button/stick/D-pad/trigger/bumper) within ~3 s.
  `poll_incremental` skips both the cached-handle battery read and any full
  probe for active pads. Battery comes from the live stream.
- Idle/new/ghost paths remain probeable. Failed paths use exponential backoff:
  first retry 1 s, doubling to a 5-minute cap, so boot-time presence/lightbar/
  auto-open do not wait out a ghost hold.
- Serial-less USB HID interfaces resolve their serial only by opening.
  `DeviceCache::resolved_paths` maps path → serial so a hot poll can emit a
  status from `live_pads` without a full probe. Without it, one missed poll
  during active input could drop a pad permanently.
- **Silence drop:** a powered-off pad can linger in the Windows HID list while
  stopping input reports. Short sample timeouts keep the open handle and last
  reading (no reconnect/BT traffic). After ~200 ms of consecutive sample
  timeouts (~50 × 4 ms), drop it from `live_pads` and stop republishing its stale
  nav reading. The silence streak lives on the open handle so Identify-only
  sampling does not age other pads.
- **Empty-tray startup retry:** while `session.controllers` is empty, request the
  normal poll on the fast presence cadence even when `last_discovered` is empty,
  so a pad already on before launch is found within ~2 s.
- **Hot enumeration is bounded:** `HOT_ENUM_MAX_DEFER` (20 s) forces a refresh
  while input is hot; the OS arrival watcher (`src/platform/device_watch.rs`)
  fires list-only refresh hints (~1 s). Poll/sampling changes must be validated
  with Launcher open + a second pad connecting, not just tray-idle.
- **Arrival watcher:** Windows uses `CM_Register_Notification` with the HID
  device-interface GUID; Linux snapshots `/dev` (std-only, 1 s, no libudev);
  macOS is heartbeat-only. The watcher only *triggers* a refresh; enumeration +
  session gates decide truth. `HidCmd::RefreshPresence` is list-only and
  throttled to ≥1 s; arrival/removal storms are debounced. False positives cost
  one refresh; misses fall back to the heartbeat. The Linux thread is
  compile-unverified on the Windows checkout/CI; keep it std-only and validate
  on Linux before relying on it.
- Keep the open handle on a short read timeout; drop it only on a real I/O
  error. Do not add output/feature reports or handle churn just to read faster.

## USB and Bluetooth are a link set

`ControllerStatus.links` is the pad state; `Connection` is only the transport
that produced a `BatteryReading`. Keep **one status per serial**, never one per
link.

- `Links { usb, bluetooth }`; both can be up at once. Merge by union and prefer
  the **USB reading** for percent/state (USB is the electrical truth:
  `Charging`/`Complete`; BT-only stays `Discharging`).
- Enumeration is not proof. A link is set by a successful read/sample on a path
  whose bus is that link. A BT node can linger >30 s after Windows reports
  `Disconnected`. Prove with `0x05` + a successful read on a cold/liveness poll
  (or `BluetoothGetDeviceInfo(...).fConnected` if a HID-free check is added).
- After an intentional BT **OFF**, suppress re-proof until a successful read or
  ON; the lingering node must not re-light the badge.
- `HidCmd::PowerOff { link_only }`:
  - BT-only → power off (`0x08/0x02`); the pad leaves.
  - USB + BT → disconnect Bluetooth only; the pad stays on USB and keeps
    charging. Do not set `powering_off`, do not arm the ghost cooldown, do not
    mark `skip_next_connect_cooldown`.
- `has_home_presence` reads `links.has_bluetooth`; auto-open uses qualifying
  presence, but auto-close/ghost cooldown use **all pads gone**
  (`controllers.is_empty()`), so a BT→USB transition never closes Home.
- One input source per pad. A second node may be opened transiently for link
  proof only; it must never feed input.
- Persisted labels write `links.as_str()`; old `"USB"`/`"Bluetooth"` labels
  parse through `Links::from_label`.

## Battery and lightbar

- DualSense firmware reports battery in 11 coarse steps (0–10). Map with the
  Linux mid-point formula: step 0 → 5%, step 9 → 95%, step 10/full → 100%.
  Windows may report different percentages; the mapping is fixed.
- Lightbar color is Blue → Purple → Red as battery drops; reapply on change
  (new pad / color-bucket flip) plus a slow ~30 s backstop.
- **Low-battery pulse** uses the separate warning color `LOW_BATTERY_ORANGE`
  (not the battery spectrum). It runs while
  `ControllerStatus::is_low_battery(prefs.low_battery_percent)` is true:
  discharging only, default 5%, configurable 5–35%. Pulse/restore writes bypass
  `ClaimStore::note_applied` so the warning color is never treated as canonical;
  restore uses `SpectrumService::color_at(percent)`. The default spectrum's low
  end is already near red, so changing the pulse to red needs a visibility check.
- On Windows BT, lightbar writes use the interrupt path; `transport=control`
  was a silent no-op on the observed hardware. Skip `LIGHT_OUT` while
  `steam.exe` is running; try every DualSense HID collection for the serial;
  request calibration before BT writes. Poll still drops the battery-read
  handle before lightbar writes.
- Rumble is a **separate long-lived output handle** (`HidCmd::Rumble`). Never
  route rumble through `write_rgb_exclusive` (that drops the input-cache handle
  and reopens). Poll/Shutdown drop rumble handles; PowerOff drops only the
  target pad's handles and live status.

## Pad transport

- **Action-first.** Taps/holds publish immediately; analog is change-gated to
  display rate with a ~140 ms neutral tail for stepper release. `InputHub` drops
  resting neutral edges, so an idle pad produces no `PadInput` messages.
- `PadInterpreter` consumes ordered raw HID reports (not the merged snapshot),
  debounces press/release, and emits `PadAction` with
  `PadButtonAction::{Tap, Hold}`. `PadActionGate` dedupes UI sequence and arms
  pads only after rest following an owner change.
- Home/Browser/Launcher route these actions centrally. Do not add per-surface
  edge detection for face/Options/Create/L1/R1/L3/R3 taps. Analog/D-pad repeat
  and Cross/Triangle hold meters still use the legacy per-surface bank.
- **PS is release-edge only** (`ChordReleaseDetector`): a held sample can never
  toggle a screen. After an open/close, `consume_ps_release` swallows the
  current hold so a duplicate open cannot fire. Do not restore press-edge PS.
- Continuous state (analog axes, hold decay, cursor velocity) is pulled from
  the latest snapshot on the surface clock, never reconstructed from edges.
- Keep a short neutral tail; it is the release edge for the stepper and cursor
  friction. Do not remove it without moving those consumers to the snapshot.

## Multi-controller seam

- `src/controller/driver.rs` is the only dispatch point: `ControllerDriver`
  registry (`DRIVERS`), `Capabilities { lightbar, rumble, power_off }`, and
  optional `LightbarBackend` / `RumbleBackend`.
- `ControllerStatus` keeps one `capabilities` field; UI branches on
  capabilities, never on a wire family name.
- `BatteryReading` stays shared (`percent`, `state`, `connection`), but
  DualSense nibble parsing stays in `dualsense/`. The 11-step midpoint map is
  DualSense-private.
- Adding a family is additive: implement the trait, add it to `DRIVERS`, add
  capability branches. Do not fork the worker per family.

## Developer emulator

Debug-only (`cfg(debug_assertions)`); release builds compile it out. No Cargo
feature or CLI flag.

- Fleet lives in `App::emulated_pads` and publishes through the local session.
  Configure → **Developer mode** groups **Controllers** (one row per pad,
  inline chevron), **Pad input**, and **Diagnostics**. `EmulatorCommand`
  addresses pads by serial, never row index.
- **Rehydrated at boot** from remembered `emu-` serials
  (`emulate::rehydrate`, fed by `known.remembered_disconnected(&[])`). Pads
  persist to `controllers.json` and come back **disconnected**, so a restart
  never fires a connect toast.
- An emulated pad carries the same **remember** pin as a real controller
  (`EmulatedPad.remembered`). `emulate::prune` drops a pad that is both
  unplugged and forgotten. `sync_remembered_emulated` reconciles the store and
  takes `previous` as well as `current` so pads `prune` already dropped are
  actively forgotten. **Forgetting must delete the record**, not merely stop
  writing it, or the pad resurrects on the next boot (bug `ce85c17`).
- Battery edits preview and debounce by 1 s **only while connected**; a
  disconnected pad applies immediately, and unplugging cancels an armed change.
- Charge state is derived from the link (`emulate::state_for`): USB charges,
  `Complete` at 100%; Bluetooth discharges. There is no separate `SetState`;
  `set_percent`/`set_link` re-derive.
- Diagnostics also has F9 layout boxes and F10 Browser target/frame dumps
  (non-persisted). See [testing.md](testing.md).

## Verification

```bash
python scripts/logs.py timeline
python scripts/logs.py tail hid --lines 80
python scripts/logs.py find "worker stall"
sdsc-utils --list-controllers
sdsc-utils --bt-control <serial> on|off [--over usb|bt]
```

Manual matrix:

- Tray idle: connect/disconnect both links, battery steps, lightbar reassert.
- Launcher/Home open + stable pad 1 + connect pad 2: discovery within ~1 s on
  Windows, toast/Home behavior, no freeze.
- BT-only → plug cable: `link upgrade bt->usb`, no disconnect toast, no Home
  close.
- USB + BT → Disconnect Bluetooth: pad stays, keeps charging, badge updates.
- Power off one of several pads: siblings stay in `live_pads`/nav snapshot.
- Emulator: add/forget/restart; disconnected pad does not toast; battery edit
  debounce/cancel; USB/BT toggles re-derive state.
- Low-battery pulse: no automated RGB assertion; verify visually on a
  discharging pad and check `lightbar write failed` in `app.log`.

Log sources: `app.log` (all builds), `hid-trace.log` (debug only),
`input.jsonl`/`device.jsonl` (trace lanes). Path rules and the symptom index are
in [logs.md](../reference/logs.md). Tokens: `hid-diag: links`, `link proof`,
`link absent`, `link upgrade`, `live silence`, `sample short`, `rumble`,
`power-off drop`, `hidapi_refresh deferred`, `HITCH_MARK`. Lightbar:
`transport=control` / `transport=interrupt`, `bytes=547 expected=78`,
`lightbar write failed`, `HITCH_MARK kind=lightbar`.

## Do not regress

- One input source per pad; no double sampling of USB+BT.
- Never probe an active pad; keep exponential backoff.
- Drop a pad only when all links are gone.
- Do not derive the BT badge from enumeration.
- Do not send ON over a lingering BT node when the link is down; use USB.
- Do not arm ghost cooldown or auto-close Home on BT→USB.
- Do not set `powering_off` for a link-only off.
- Do not remove the neutral tail or throttle actions.
- Do not restore press-edge PS.
- Do not add a separate Tokio runtime or blocking HID I/O on the UI executor.
