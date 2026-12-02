# SDSC Utils

System tray app for DualSense wireless controllers (and DualSense Edge): battery levels, lightbar colors from charge, identify flash, overlay toasts, an optional DualSense **Launcher** (fullscreen game console), and local battery analytics.

**Unofficial.** DualSense, DualSense Edge, PlayStation, and related marks are trademarks of Sony Interactive Entertainment Inc. This project is not affiliated with, endorsed by, or sponsored by Sony.

## Screenshots

Current as of 1.7.0 (`assets/screenshots/1.7.0/`; previous sets are kept under `assets/screenshots/<version>/`).

<p align="center">
  <img src="assets/screenshots/1.7.0/start-idle.png" alt="Launcher: fullscreen game console" width="640" />
</p>

<p align="center">Launcher — fullscreen game console with Playing status, footer hints, clock, and controller battery rings</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/start-settings.png" alt="Launcher settings drawer" width="640" />
</p>

<p align="center">Launcher settings drawer — Opening, Immersive (layout, position rail, reduced motion), Feedback, and Performance sections</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/controllers-popup.png" alt="Controller popup with battery rings and ETA" width="420" />
</p>

<p align="center">Controller popup — battery %, remaining-time estimate, remember pin, nicknames, and Identify / Turn off</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/config-tab-system.png" alt="Settings System tab" width="520" />
</p>

<p align="center">Settings → System — autostart, open data folder, changelog viewer, and app version</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/config-tab-notifications.png" alt="Settings Notifications tab" width="520" />
</p>

<p align="center">Settings → Notifications — connect/disconnect and battery toggles, low-battery threshold, and toast position picker</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/config-tab-lightbar.png" alt="Settings lightbar spectrum editor" width="520" />
</p>

<p align="center">Settings → Lightbar colors — enable toggle, multi-stop gradient editor, and per-stop colors</p>

<p align="center">
  <img src="assets/screenshots/1.7.0/config-tab-analytics.png" alt="Settings battery analytics" width="520" />
</p>

<p align="center">Settings → Analytics — opt-in local charge/drain learning with measured/estimated coverage charts</p>

## Download

**Recommended (Windows):** install from the [Microsoft Store](https://apps.microsoft.com/) once the listing is live (search for **SDSC Utils**). Store installs are signed by Microsoft and update automatically through the Store / `winget`.

**Advanced:** portable builds are attached to [GitHub Releases](https://github.com/LankyMoose/sdsc-utils/releases) as an exe-only `sdsc-utils.exe` (tray + HID + UI in one process). The Browser engine is installed separately from Home → Apps → Browser and lands in `%APPDATA%\sdsc-utils`. The executable is **not** Authenticode-signed. Browsers and Windows SmartScreen often warn on uncommon unsigned downloads — that is expected. The app checks the release feed for new versions (Settings → System → Version) and notifies once per version, but it never downloads or installs anything itself; download the next release manually when you want it.

## Features

- Tray icon with a DualSense silhouette
- Tooltip shows how many controllers are connected
- Left-click the tray icon for a dark controller popup with battery state, optional **nicknames** (pencil icon beside each name), **Identify** / Bluetooth **Turn off** icon actions, and an opt-in **Remember** pin icon; right-click for **Settings** and **Exit**
- **Remember** a controller to keep it in the popup after disconnect with its last-known charge % (off by default)
- Assign a **nickname** to any pad with a known serial; nicknames survive forgetting a pad and are used in the popup and overlay toasts
- Bluetooth **Turn off** sends the DualSense soft power-off command (same idea as holding the PS button)
- Steam-style overlay toasts when a pad **connects**, **disconnects**, hits **low battery** (at or below a configurable % while discharging; default ≤5%), or **finishes charging** (tray → **Settings**; on by default)
- Toasts appear in any configurable screen corner as always-on-top cards and dismiss on click or automatically after five seconds
- Dark **iced** Configure window with a floating sidebar: System (autostart, data folder, changelog viewer), Launcher, Notifications (including low-battery % and toast position), Lightbar colors, Analytics (opt-in), and Pad input
- **Battery analytics** (off by default): learns each DualSense battery step for charge and play, shows remaining-time estimates after one qualifying step (interpolating within the current percent bucket; refining as more steps are observed; mid-cycle unplug/charge does not wipe history), and draws per-controller coverage charts in Settings → Analytics (local `analytics.json` only; open the data folder from Settings → System to inspect or delete files)
- Detects controllers connecting/disconnecting within a few seconds
- **Launcher** (Settings → Launcher): fullscreen console quick-launch when the first DualSense connects — curated Steam games and manual shortcuts, DualSense and keyboard nav, vertical or horizontal games layout with position rail. Cross/Enter launches (a successful launch closes Launcher); Circle/Escape closes; Triangle edits the catalog; Square toggles Last played ↔ A–Z; Options opens Launcher settings. Opens with an empty catalog. UI sounds with volume and controller haptics with strength are configured in Home Settings and apply across Launcher, Browser, and Home. Any connected pad can drive the UI (inputs are not merged across pads). Reopen with the **PS** (Guide) button. Catalog lives in `games.json` under the data folder
- **Home** (PS button): topmost app switcher with Launcher/Browser and a top-right vertical controllers dock. Select/Share expands the dock and focuses controllers; Cross identifies, Triangle hold powers off a Bluetooth pad, Square filters Connected/All, Up/Down moves the dock selection, and Circle collapses the dock. Triangle on an app tile opens its install/update/Info actions; Cross launches it. The Home card keeps three rows (branding, apps, action hints); Options/START opens Home settings (Auto open, UI sounds/haptics, and the standalone app-install download cap). Home and dock input are controller/keyboard only; clicking the backdrop of the active panel acts like Circle. The Browser tile owns engine install/update progress inline.
- Lightbar color blends across a customizable **2–5 stop spectrum** (default **blue → purple → red**) as battery drops (reapplied on change, plus a slow ~30s backstop); edit via tray **Settings** with a left-hand tab list. An **Enable lightbar** toggle (on by default) pauses battery-driven colors and the low-battery pulse while leaving Identify available. The Lightbar panel stays fully expanded when active: drag stops along the bar, click empty areas to add stops (up to 5), and drag a stop away to remove it (down to 2). Changes apply immediately.
- At **low battery while discharging** (same configurable threshold as the toast; default ≤5%), the lightbar periodically pulses **orange**
- Icons live in `assets/icons/` (SVG) and are rasterized at build/runtime
- UI is an **iced** daemon (tray via `tray-icon`); Configure, controller popup, Launcher, and toasts are iced windows
- Single-instance with takeover (a fresh launch terminates the running predecessor and takes over; only the internal `--replace` child waits)
- Logs to a file (see Troubleshooting)

## Compatible hardware

- DualSense wireless controller
- DualSense Edge wireless controller

## Build

Requires Rust **1.88+** (edition 2024). Python 3 is required for the
checked-in QA, docs, and log-reading scripts (`python scripts/logs.py`).

```bash
cargo build --release
```

This builds every binary. Run `target/release/sdsc-utils` (`.exe` on Windows); it is the whole app — tray, controller monitoring, and UI in one process.

Release builds do **not** include the developer emulator (it is compiled only into debug builds).

Package identity: `package.name` in `Cargo.toml` is `sdsc-utils`; display name is `DISPLAY_NAME` in `src/platform/app_meta.rs` (runtime paths follow the package name).

### Local git hooks (all branches)

After cloning, point Git at the repo hooks once (stored in `.git/config`, not committed):

```bash
git config core.hooksPath .githooks
```

- **pre-commit** — runs `cargo fmt --all` and re-stages already-staged `.rs` files.
- **pre-push** — runs the same checklist as CI (`scripts/ci.sh`: fmt check, clippy `-D warnings`, tests, debug build) on **every** branch you push.

Bypass with `git commit --no-verify` or `git push --no-verify` when needed. You can also run checks manually: `bash scripts/ci.sh`.

## Run

```bash
cargo run --release
# or
./target/release/sdsc-utils
```

### Developer emulator

For testing notifications without real hardware, just run a debug build:

```bash
cargo run
```

That unlocks a **Developer mode** group in the **Configure** window — separated from the shipped settings by a caption — containing:

- **Controllers** — the emulated fleet, one row per pad. New pads are created remembered but **disconnected**, so adding one is quiet; the per-pad switch plugs them in and out through the normal connect/disconnect path, so toasts and the Launcher-open preference fire exactly as they would for real hardware. Pads are remembered across restarts and come back switched off at their last level. The chevron expands a row's controls inline — battery level (snapped to the levels a DualSense actually reports; a connected pad applies changes after a one-second pause marked by a spinner, and unplugging cancels a pending one), link (USB charges, Bluetooth runs down — the charge state follows from it, as on real hardware), battery analytics (seed estimates, or walk the charge/drain cycle), the remember pin, and remove. Forgetting a pad drops it from the remembered list; once it is also unplugged the row goes away.
- **Pad input** — live DualSense/gamepad readings.
- **Diagnostics** — renderer stress test, plus a layout-bounding-boxes overlay (toggle or F9) that outlines Launcher and Settings-drawer containers (magenta) and fixed-width elements (cyan). Debug-only, off by default, never saved.

The emulator is compiled into every non-release build, so there is no flag to pass; release binaries (`cargo build --release`) never include it.

### CLI

| Flag | Description |
|------|-------------|
| `-h` / `--help` | Print usage and exit |
| `-V` / `--version` | Print version and exit |
| `--install-autostart` | Windows: enable login autostart for this build |
| `--uninstall-autostart` | Windows: disable that autostart entry |
| `--list-controllers` | Print connected DualSense pads and exit |
| `--set-lightbar R G B` | Force-apply a lightbar color to connected pads and exit |

Developer controls need no flag: they are compiled into every non-release build.

Install/update QA: `python scripts/install_qa_web.py --open` serves a local
version-feed mock, portable install/launch controls, and the CEF DLC zip — see
[`notes/reference/install-qa.md`](notes/reference/install-qa.md).

## Windows notes

- Release builds use the Windows subsystem (no console window for the tray app).
- The `.exe` and tray share the same DualSense SVG icon (rasterized at build time via `resvg`, embedded with `winres`).
- Logs: `%APPDATA%\sdsc-utils\app.log` on Windows. From a source checkout, `python scripts/logs.py paths` resolves the correct log, trace-lane, and screenshot locations on every platform; search with `python scripts/logs.py find "<token>"`. `hid-trace.log` and detailed trace lanes are debug-only. `hid-worker:` timing (`enumerate_ms` / `open_ms` / `io_ms` / `total_ms` per poll, Identify, lightbar) is in `app.log`. Launcher pad input is sampled on the hid-worker thread and read as a snapshot on PadPoll (UI never opens DualSense HID).
- Prefs file: `%APPDATA%\sdsc-utils\prefs.json` (notification toggles/threshold/position + lightbar spectrum/enabled + analytics opt-in)
- Remembered controllers: `%APPDATA%\sdsc-utils\controllers.json` (remembered pads + nicknames)
- Battery analytics (when enabled): `%APPDATA%\sdsc-utils\analytics.json` (per-pad step samples + in-progress timer)
- Autostart: portable builds write `sdsc-utils.lnk` into the user Startup folder; Microsoft Store / MSIX builds use a packaged Startup Task (both toggleable in **Configure**). Older portable `.cmd` entries are migrated to `.lnk` automatically.
- Overlay toasts work over desktop, windowed, and borderless-fullscreen content. Exclusive fullscreen and some protected games can remain above all desktop windows.
- The left-click controller popup is available on Windows and macOS. The `tray-icon` Linux backend does not emit tray click events; use the right-click **Settings** menu there.
- MSIX packaging for Store submission: see [`packaging/README.md`](packaging/README.md).

## Platform support

| Platform | Status |
|----------|--------|
| Windows | Primary / tested |
| macOS | Expected to work (`hidapi` + `tray-icon`) |
| Linux | Expected to work; needs GTK for the tray (`tray-icon` gtk feature) and system `hidapi`/udev rules for DualSense access |

### Linux dependencies (typical)

- GTK 3 development libraries (for tray)
- `libhidapi` / pkg-config as required by the `hidapi` crate
- Permission to open the DualSense HID device (udev rule or group membership)

### macOS

- Grant Input Monitoring / accessibility only if macOS prompts for HID access
- Autostart is not automated; use Login Items manually if desired

## Battery accuracy

DualSense firmware reports battery in **11 coarse steps** (0–10). Percentages use the Linux mid-point mapping (e.g. step 0 → 5%, step 9 → 95%, step 10/full → 100%).

## Troubleshooting

- **Log file**
  - Windows: `%APPDATA%\sdsc-utils\app.log`
  - Unix: `$XDG_STATE_HOME/sdsc-utils/app.log` or `~/.local/state/sdsc-utils/app.log`
- **Second launch takes over** — only one instance runs; launching again terminates the running predecessor and takes over (no silent exit).
- **Exe icon looks stale in Explorer** — rebuild release, then refresh the folder or restart Explorer (Windows caches icons).
- **Controller not listed** — wait a few seconds after power-on (presence is scanned every 3s); check the log if open/read fails. For trace lanes, screenshots, and symptom-to-token lookup, see [`notes/reference/logs.md`](notes/reference/logs.md) and run `python scripts/logs.py paths`.
- **Tray slow to show disconnect** — fixed in 0.1.2 (faster liveness probes). Bluetooth pads can linger in Windows HID briefly after power-off.
- **Same controller listed twice (USB + Bluetooth)** — fixed in 0.1.3 (MAC-based identity; USB preferred).
- **Lightbar stuck off or default blue** — fixed in 0.1.6 (separate `LIGHT_OUT` claim, then RGB). If colors stop updating while **Steam is running**, update to 1.4.3 (skips the claim when Steam is open). The app reasserts battery color on change (new pads, color bucket flips, plus a slow backstop) so other software does not keep the bar after a one-shot overwrite. Test with `--set-lightbar 255 100 0`. If it still fails, check the log for HID write errors.

## Releases

See [CHANGELOG.md](CHANGELOG.md) for release notes.

CI builds on Windows. To publish a binary + MSIX artifact:

```bash
git tag v1.7.3
git push origin v1.7.3
```

The release workflow attaches one portable `sdsc-utils.exe` and `sdsc-utils.msix` to the GitHub Release for that tag. Upload the MSIX to Partner Center for Store distribution. You can also run the **Release** workflow manually (`workflow_dispatch`).

## Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

Battery status, notification preferences, lightbar colors, remembered controllers, and (when enabled) battery analytics stay on the local machine (`prefs.json`, `controllers.json`, `analytics.json`, and `app.log` under the app data directory). Toasts are rendered locally by the app. There is no telemetry, account, or analytics network API. The only network call is the release check: at boot (opt out in Settings → System → Version) and when you press "Check for updates", the app fetches the public GitHub release feed to compare version numbers. It sends nothing but a standard app user-agent and never downloads files by itself.

## License

MIT — see [LICENSE](LICENSE).
