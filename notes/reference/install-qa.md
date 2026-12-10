# Install QA console

**Status:** living tooling · **Last verified:** 2026-12-10 (speech DLC e2e, uncommitted)
**When to read:** exercising standalone install/update, the CEF DLC flow, the
Dictation speech DLC flow, private-appdata staging, or automated/quiet launches.
**Contract:** [testing.md](../agent/testing.md) (automation rules).

Local, loopback-only web console for exercising the standalone install and
update flows without touching the real user data.

```bash
python scripts/install_qa_web.py --open          # http://127.0.0.1:8765/
```

Speech fixtures default to install-shape stubs (see below); to serve a
runtime that actually loads, point the console at the genuine store files:

```bash
SDSC_SHERPA_QA_RUNTIME_DIR=%APPDATA%\sdsc-utils\lib\sherpa\runtimes\<runtime-ver> \
SDSC_SHERPA_QA_MODEL_DIR=%APPDATA%\sdsc-utils\lib\sherpa\models\<model-id> \
  python scripts/install_qa_web.py               # no --open: dashboard is at the URL anyway
```

Store-direct fixtures always track the installed version and survive
reboots (no 100 MB copy to go stale). The dashboard speech pill reports
`STUB (activation fails)` while stubs are served.

Everything lives under `target/install-qa/` (gitignored): staged portable
zips, the CEF DLC zip, installed copies, and private `APPDATA` dirs.

## What it covers

- **Version & manifest.** The web page has one version field, one release URL,
  and an editable manifest JSON (tag, URL, notes, assets). Saving updates the
  mock `/repos/.../releases/latest` payload immediately, so Settings → System →
  Version can show “update available” or “up to date”. (The binary itself is
  compiled at the Cargo version; the field is the manifest/install version.)
- **Build & launch.** One button runs the selected Cargo build, stages a
  standalone install under `target/install-qa/installs/<tag>`, and starts it
  with a private `APPDATA`. **Debug** is fast; **Release (qa-feed)** builds
  with the feature that lets a release binary honor the mock feed. Preparing
  runs in a background worker, so the page keeps polling and shows
  `building` → `packaging engine` → `installing` → `launching`.
- **No CEF by default.** With the engine row's **Preinstall in appdata** unchecked, the
  staged install contains only `sdsc-utils.exe` (plus the exe's non-CEF
  runtime) and the private appdata has no `cef-engine`. The app binary delay-loads
  `libcef.dll`, so it starts cleanly and Home shows Browser as not
  installed. **Apps → Browser → Install** downloads the engine zip from this
  server, verifies the SHA-256, extracts it under the private appdata, and
  attaches CEF in the same process — no relaunch required.
- **Installed state.** Check **Preinstall in appdata** on a DLC row to copy that payload
  into the private `%APPDATA%\sdsc-utils\cef-engine-qa` store; the portable zip
  stays exe-only. Use **Relaunch** to run the last install again; a
  previously downloaded engine in the private appdata survives relaunches.
  Install and uninstall both show the active phase and an in-tile meter
  (`Downloading`, `Verifying`, `Installing`, `Uninstalling`); there is no
  separate progress panel.
- **Dictation speech DLC.** The console also serves the two-step Dictation
  install: the sherpa runtime tarball plus the per-file model set. Both DLCs
  share one list with the same controls per row — version, **Publish update**,
  **Preinstall in appdata**, **Save** — plus a payload-size pill. Engine rows
  add changelog + MSIX mock; speech rows add model id + label. One Install
  action on the Dictation tile downloads, verifies, and installs the runtime
  first, then the model automatically, with step-labeled progress; Info shows
  one row per step and Cancel/Uninstall mirror the Browser flow. Home open
  re-checks both manifests: a newer runtime version or a different model id
  offers Update on the tile (same badge/menu pattern as the engine), and
  Update reinstalls both steps as one action. There are no
  speech rows in Home Settings — the tile menu owns install/manage. Builtin
  manifests ask for download consent (size/license/source) up front; loopback
  manifests skip the consent gate.
- **Reset.** **Rebuild** recreates the install dir and wipes its
  private appdata, including any engine downloaded during the last
  walk-through, so the clean flow can be repeated.
- **Launch controls.** `APPDATA` is rewritten to the QA dir and the mock feed
  + engine env appended. A tracked PID is stopped with `taskkill /T` (CEF
  subprocesses included). **Allow controller input** is on by default for
  manual testing; uncheck it for automation.
- **Display target.** Manual launches (`Automated` unchecked) use the primary
  monitor with normal focus and `SDSC_DEBUG_QUIET=0`. Automated launches
  (checkbox on, or `controller_input: false` via the API) set
  `SDSC_DEBUG_QUIET=1` + `SDSC_DEBUG_OFFSCREEN=1` for fully-hidden placement
  outside every monitor with no focus steal; the console runs the same
  `scripts/qa_offscreen.py` watcher and reports `last_offscreen_ok`.
  `SDSC_DEBUG_INPUT=0` drops pad edges in either mode.

## Why an engine-less exe starts

`libcef.dll` is a normal import of `sdsc-utils.exe`, but `build.rs` adds
`/DELAYLOAD:libcef.dll` for the app binary. The process only loads CEF when a
CEF entry point is first called. Every entry point resolves the runtime
directory and calls `SetDllDirectoryW` first (`browser::cef_backend`), so:

- no runtime → `execute_subprocess()` returns `None`, the app starts, Home
  offers Install;
- runtime installed later → the next `spawn_engine` loads `libcef.dll` from
  the resolved directory and initializes CEF in-process.

This is why the QA console no longer needs a “loader-only” sidecar: a truly
empty install is the default test state.

## Local engine store

Local DLC installs land in `%APPDATA%\sdsc-utils\cef-engine-<stamp>` and
`cef-engine.current` points at the active copy. A running CEF keeps
`libcef.dll` mapped, so uninstall drops the pointer immediately and schedules
the directory for cleanup on the next boot. Reinstall works in the same
session because it writes a new versioned directory; the still-loaded old
runtime is left intact until exit. The next boot deletes the pending old
copies and loads the pointer target.

Each install writes `engine.json` (version, CEF/Chromium source versions,
changelog, measured size). The app checks `/engine-manifest` on Home open and
compares that version with the installed copy; a newer feed shows an Update
badge and the Update action. Updates use the same versioned store, so the
running CEF stays loaded until restart (`Restart to finish` in Info).

## Local speech store

Speech DLC installs land versioned under `<data>/lib/sherpa/` (runtimes beside
models) with current-pointer files selecting the active copy, mirroring the
engine store. The runtime step needs `sherpa-onnx-c-api.dll` +
`onnxruntime.dll`; the model step needs `encoder*.onnx` + `decoder*.onnx` +
`joiner*.onnx` + `tokens.txt`. The loopback console builds both payloads from
local fixtures (`SDSC_SHERPA_QA_RUNTIME_DIR` /
`SDSC_SHERPA_QA_MODEL_DIR`) and serves `/sherpa-runtime-manifest`,
`/sherpa-model-manifest`, and `/downloads/sherpa/<file>`; the app side reads
the loopback URLs from `SDSC_SHERPA_RUNTIME_MANIFEST_URL` /
`SDSC_SHERPA_MODEL_MANIFEST_URL`. `SDSC_SHERPA_RUNTIME_DIR` /
`SDSC_SHERPA_MODEL_DIR` point the resolvers straight at usable dirs and skip
installs entirely, so headless QA pops the `QA_*` fixture vars from the app
environment — the loopback manifests must be the only source.

Loopback speech fixtures are install-shape stubs, not working binaries: the
fixture `onnxruntime.dll` / `sherpa-onnx-c-api.dll` are a few bytes of text,
so the payload installs, verifies, and receipts cleanly, but any real STT
activation in a console session fails at load
(`Dictation error: failed to load onnxruntime.dll ... (0x800700C1)`,
`osk.dictation.error` in trace, `speech: prewarm failed` / `sherpa worker
error` in app.log). `qa_speech_install.py` asserts install + update only and
never starts recognition. The console flags stub payloads in the server
log, on the dashboard speech pill (`STUB (activation fails)`), and on
`console.speech.stub`; `qa_speech_activate.py` asserts the exact stub error
so a *changed* failure still fails loudly. Do not read an activation error
in a `*-installed-*` console session as an app regression without checking
that the runtime under `<session-data>/lib/sherpa/runtimes/` is real first.

Seed working fixtures from the local store (one copy, ~100 MB) and point
the loopback at them; console sessions then serve a runtime that actually
loads, and activation reaches Started:

```bash
python scripts/qa_speech_seed_fixtures.py --real
SDSC_SHERPA_QA_RUNTIME_DIR=<temp>/opencode/qa-rt-real \
SDSC_SHERPA_QA_MODEL_DIR=<temp>/opencode/qa-md-real \
  python scripts/qa_speech_activate.py
```

`--real` copies the newest `runtime-*` + model from
`%APPDATA%\sdsc-utils\lib\sherpa` (override with `--runtime-src` /
`--model-src`); `--runtime-dir` / `--model-dir` choose the fixture target
(defaults are the `qa-rt` / `qa-md` dirs the matrix uses). Real-mode
activation needs a default audio input device on the host. The console's
`App & launch` card shows the active session ID — pass it to `logs.py`
(`--session <qa-session-id>`) to read that session's trace.

## Update, cancel, and settings

- **Publish update** in the DLC list bumps the engine version and saves the
  changelog. The app sees it on the next Home open (relaunch, or close/reopen
  Home) and offers **Update**.
- **Cancel** during Downloading/Verifying/Installing: Circle/Esc or the Cancel
  action row. The worker deletes staging, restores the previous install, and
  leaves the pointer untouched.
- **Download speed** lives in Home → Settings → App installs as a dropdown
  (`Unlimited / 2 / 5 / 10 MB/s`). It is Home-owned policy, shared live with
  every standalone managed-app install (Browser engine today, future catalog
  apps later), and hidden in packaged builds because the Store owns downloads.
  The tile shows the live `current / target` size and MB/s; there is no
  “capped” label.
- **Mock MSIX engine package** stages `cef\` beside the exe and sets
  `SDSC_MSIX_ENGINE_DIR`, so the resolver treats it as the optional package:
  Browser reports **Managed by Store**, Uninstall is hidden, and Info shows the
  version/size without a local uninstall path.

## Home layout and pad input

- The Home card keeps three rows and no outer padding: branding header
  (DualSense mark + `SDSC Utils`), apps (Launcher / Browser / Keyboard /
  Dictation), then action hints left-to-right: **SELECT Controllers** and
  **START Settings**. Hints are display-only; the pad owns every action.
- The controllers list is the restored Launcher-style dock in the monitor's
  top-right corner: collapsed battery-ring column by default; Select/Share
  (Create) expands it in place and moves focus to controllers. It has no
  section title or count. The dock stays visible while Home Settings is open
  (display-only there) and hides only for Info/action modals.
- While the dock is expanded, Up/Down move the controller selection, Cross
  identifies, Triangle hold powers off a live Bluetooth pad, Square toggles
  Connected/All in the dock footer, and Circle collapses the dock (a second
  Circle closes Home). Left/Right are inert in the vertical dock, and Up/Down
  have no row-focus role on the main Home outside the dock.
- **Options** (or the START Settings hint) opens Home Settings. The screen uses
  Launcher-settings sections and controls: **Home** (Auto open, moved here from
  the Launcher drawer), **Feedback** (UI sounds, volume, controller haptics,
  strength), and **App installs** (Download speed, hidden in packaged builds).
  Volume hides while UI sounds are off and Strength hides while haptics are
  off. Auto open and Download speed use the Launcher-style dropdown (✓/○
  options). The cap is Home-owned and applies to every standalone managed-app
  install/update. The disconnected-controller filter is no longer a settings
  row; Square in the dock owns it. Feedback prefs are global (Launcher,
  Browser, and Home).
- Home Settings and the dock are controller/keyboard only. The sole mouse
  binding is clicking the backdrop of the active panel, which acts like
  Circle. Cross launches the focused app; Triangle on the Browser or Dictation
  tile opens its install/update/Info actions popup (the old catalog screen is
  gone). A ready Dictation tile launches the dictation overlay; a missing one
  opens the menu instead.

## Environment overrides

| Variable | Read by |
|---|---|
| `SDSC_UPDATE_API_URL` | updater in debug or `qa-feed` builds |
| `SDSC_CEF_DLC_URL` / `SDSC_CEF_DLC_SHA256` | env-only engine feed (legacy fallback) |
| `SDSC_CEF_DLC_MANIFEST_URL` | version/changelog/download engine manifest |
| `SDSC_MSIX_ENGINE_DIR` | resolver mock for the optional BrowserEngine package |
| `SDSC_SHERPA_RUNTIME_MANIFEST_URL` | loopback/QA sherpa runtime manifest |
| `SDSC_SHERPA_MODEL_MANIFEST_URL` | loopback/QA sherpa model manifest |
| `SDSC_SHERPA_RUNTIME_URL` / `SDSC_SHERPA_RUNTIME_SHA256` / `SDSC_SHERPA_RUNTIME_VERSION` | env-only runtime feed (legacy fallback) |
| `SDSC_SHERPA_RUNTIME_DIR` / `SDSC_SHERPA_MODEL_DIR` | resolver overrides: use these dirs directly, skip installs |
| `SDSC_SHERPA_QA_RUNTIME_DIR` / `SDSC_SHERPA_QA_MODEL_DIR` | fixture dirs the loopback console builds speech payloads from (never passed to the app) |
| `SDSC_CEF_NO_BUILD_FALLBACK` | engine resolver in debug/qa-feed builds |
| `APPDATA` | app data dir (`%APPDATA%\sdsc-utils`) |
| `SDSC_DEBUG_OPEN` | debug builds: open `home`/`launcher`/`browser`/etc. after boot |
| `SDSC_DEBUG_QUIET` | `1` forces quiet secondary placement; `0` opts out of debug-open quiet |
| `SDSC_DEBUG_INPUT` | `1` keeps pad edges live; `0` drops them (even outside quiet mode) |

`SDSC_DEBUG_OPEN` normally enables **debug quiet mode** (no focus, secondary
monitor, pad edges dropped) for screenshotting over a running game. The QA
console sets `SDSC_DEBUG_QUIET=0` for manual launches (primary monitor, normal
focus) and `=1` for automated launches (secondary monitor, no focus steal).
Manual launches default to `SDSC_DEBUG_INPUT=1` so controller navigation works.
Automated launches must pass `"controller_input": false` so
`SDSC_DEBUG_INPUT=0`; the physical controller must never navigate or close the
QA app while a test is running.

## Automation

Call `/api/prepare` with `"controller_input": false` (and leave **Allow
controller input** unchecked in the page). This also defaults
`"automated": true`, so the app opens on the secondary monitor with no focus
steal and pad edges are dropped. Never automate against the primary monitor or
with controller input enabled. Manual runs leave **Automated** unchecked and
open focused on the primary.

## Build prerequisites

CEF builds need CMake + Ninja on `PATH`. The console prepends the winget Links
dir on Windows when present. The first CEF build downloads ~427 MB into the
target `OUT_DIR`; later builds reuse it. The console does **not** set
`CEF_PATH` for cargo (the crate expects its archive layout, not the extracted
runtime dir); `CEF_PATH` is only used by the console to find the runtime for
the engine zip. A clean launch builds the DLC zip on first use; later launches
reuse it.

## Typical flow

1. Set the version/manifest (default `v1.7.4`); the binary is 1.7.3.
2. Leave the engine row's **Preinstall in appdata** unchecked; choose **Debug**; press
   **Build & launch**. Home opens with no engine and clean appdata.
3. **Apps → Browser → Install** (X/Cross). The catalog downloads the local CEF
   zip, verifies the SHA-256, installs under the private `APPDATA`, and starts
   the engine. The Browser tile becomes usable.
4. **Apps → Browser → Info** shows the engine version, `Size on disk`, pending
   cleanup, and the changelog (no app version line).
5. Set a new engine version, press **Publish update**, and reopen Home to
   test Update; cancel mid-download with Circle/Esc.
6. **Relaunch** to exercise a process that finds the downloaded engine at boot.
7. To test the already-installed layout, check **Preinstall in appdata**
   and **Rebuild**, then **Build & launch**; the Browser tile is ready
   immediately. Check **Mock MSIX engine package** for the managed-package path.
8. Uninstall the engine from the apps menu, or **Rebuild** / the
   `/api/clear` endpoint to reset the QA data.

Headless speech e2e (no OS input, offscreen, sandboxed data dir) covers
install *and* OOB update:

```bash
SDSC_SHERPA_QA_RUNTIME_DIR=<dir-with-both-dlls> \
SDSC_SHERPA_QA_MODEL_DIR=<dir-with-onnx-plus-tokens> \
python scripts/qa_speech_install.py
```

Phase A replays `screen.home` → three `home.move_x {"delta": 1}` (Launcher →
Browser → Keyboard → Dictation) → Triangle menu → Confirm, then polls the
replay sandbox until both versioned steps land under `lib/sherpa/`. Phase B
bumps the loopback runtime (`qa-1` → `qa-2`) and rebuilds the payload while
the plan holds on a `wait {"duration_ms": 150000}` floor; the second half
dismisses Home (`screen.ps`) and re-opens it so the open chain re-checks
manifests, the tile offers Update, and Confirm applies it. Move steps take
`delta` (signed tile count, clamped at the row edges) — `dir` belongs to
the unrelated `pad.dir` step and is silently ignored here, which leaves focus
unmoved and the install unstarted.

The updater is check-only by design (README: it never downloads or applies
app updates). This console tests the app-install layout, launch, engine DLC,
and update-check plumbing; it does not add an app self-updater.
