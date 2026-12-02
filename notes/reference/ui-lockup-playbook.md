# UI lock-up / HID fight playbook

**Status:** playbook · **Last verified:** 2026-12-03 (`888f226`)
**When to read:** chasing UI/pad freezes, extending debug diagnostics, or
reading hitch marks.
**Contracts:** [testing.md](../agent/testing.md) (diagnostics),
[controller.md](../agent/controller.md) (HID sampling).
**Related:** [toast-troubleshooting.md](toast-troubleshooting.md),
[launcher-immersive.md](launcher-immersive.md),
[wgpu-atlas-crash.md](wgpu-atlas-crash.md)

Hand-off notes. **Fix landed (reuse HidApi):** worker keeps one long-lived `HidApi`, refreshes via `refresh_devices()` on a throttle (not every sample), shares that api into Poll/Identify/lightbar/power-off, **does not clear** the input snapshot on Poll, publishes presence paths for the UI tick (no UI-thread `HidApi::new`), runs process enum via `Task::perform`, and Identify is **4 flashes / 1s** (`IDENTIFY_FLASH_COUNT=4`, `IDENTIFY_FLASH_MS=125`).

**Follow-up (2026-10):** hot-path `hidapi_refresh` stall — while `input_hot` and pads are already open, skip blocking `refresh_devices()` so Windows enum cannot freeze the ~4ms sample loop; presence still refreshes when cold or when no handles are open. Shell-client F8 no longer reports local `NeverPublished` (service owns HID); marks use last IPC pad/controllers context + `client=1`.

**Diagnostics are debug-build only** (`cfg(debug_assertions)`): `hid-trace.log`, hitch F7/F8 + report buttons, worker phase watchdog / `enter_op` traces, and investigation-volume `hid-diag:` / `ui-diag:` lines no-op or omit in `--release`. Future agents: see [`.cursor/rules/debug-diagnostics.mdc`](../../.cursor/rules/debug-diagnostics.mdc) — new work must include a similar level of non-release diagnostics.

Historical evidence of the ~5s freezes is preserved below (`last_op=hidapi_new`, later `last_op=hidapi_refresh`). BT lightbar silent no-ops (closed): [controller.md](../agent/controller.md).

## Symptoms (pre-fix)

1. Occasional Launcher pad nav lock-up (keyboard/mouse may still work).
2. Occasional full freeze (pad + UI) lasting multiple seconds.
3. Occasional lightbar write that appears to do nothing.
4. Early hypothesis: Steam Input holding the DualSense interface — **not supported by the captured input hitches** (no `err=` / access denied; all opens/reads `ok`, `steam=1`).

## Log locations

Resolve paths with `python scripts/logs.py paths`; the full platform/build map
is in [logs.md](logs.md).

| File | Role |
|------|------|
| `<log dir>/app.log` | Edge summaries, second timestamps, 1 MB rotate → `app.log.1` |
| `<log dir>/hid-trace.log` | Every HID open / write / read, **ms** timestamps, 16 MB rotate → `hid-trace.log.1`; debug only |

On Windows `<log dir>` is `%APPDATA%\sdsc-utils`; on macOS/Linux it is the
state directory (`$XDG_STATE_HOME/sdsc-utils` or `~/.local/state/sdsc-utils`).
Logger: [`src/platform/app_log.rs`](../../src/platform/app_log.rs). Phase + watchdog: [`src/controller/hid/diag.rs`](../../src/controller/hid/diag.rs).

## Known internal causes (historical)

### A. Poll snapshot wipe (pad-only, short) — **fixed**

Poll no longer publishes an empty `ClearedPoll` snapshot. It still `drop_all()`s input handles so Poll can open, then `refresh_devices` + poll on the shared api; samples reopen afterward.

### B. ~5s `HidApi::new()` hang (full freeze) — **fixed (mitigated)**

Was: `ensure_all_pads` / `refresh_api` called **`HidApi::new()` every sample** (16–50 ms), plus UI `list_presence_paths` and Poll/Identify each constructing their own api. Hang typically `slow op=hidapi_new ms=5010–5011`.

Now: one worker `HidApi`; `enter_op("hidapi_refresh")` + `refresh_devices()` only when empty / presence cadence / Poll / open miss. Verify: `slow op=hidapi_new` should be gone; `hidapi_refresh` rare.

### C. Identify duration — **shortened**

Was ~1.7s (5×150 ms×2). Now 4 flashes × 125 ms × 2 half-steps = **1.0s**.

### D. Hot-path `hidapi_refresh` (~5s pad stall) — **fixed**

Was: `enum_due` used `PRESENCE_INTERVAL_EMPTY` (500 ms) whenever `input_hot`, so Launcher / pad-input put `HidApi::refresh_devices()` on the hot sample path. On Windows that enum often takes ~5 s (`slow op=hidapi_refresh ms≈5012` + `pad-input stall gap_ms≈5005`).

Now: empty device cache still uses EMPTY cadence (first connect); once pads are open, use `PRESENCE_INTERVAL` and **defer** refresh while `input_hot` so sampling keeps reading open handles. Debug: `hidapi_refresh begin` / `end ms=` / `deferred input_hot=1` / `sample_all ensure_ms=`.

### E. Shell-client F8 `NeverPublished` — **fixed (diag honesty)**

Shell client mode has no local `INPUT_SNAPSHOT` (`shell: client mode (service owns HID + tray)`). Pre-fix F8 showed `pads=0 reason=NeverPublished` even with live pads via IPC — a red herring. Marks now stamp last PadInput / Controllers context and include `client=1`.

## Log tokens

### `hid-trace.log`

- `open caller=` / `write caller=` / `read caller=`
- `steam=0|1`; failures also `fg=` / `fs=`
- `hid-diag: slow op=hid_trace_io` — sync append to the trace file took ≥50ms
- `hid-diag: worker stall ...` — watchdog (also in `app.log`)
- `HITCH_MARK`
- Lightbar transport / `bytes=547 expected=78` — see [controller.md](../agent/controller.md)

### `app.log`

- `hid-diag: cmd begin=` / `snapshot clear` / `snapshot restore` / `sample short` / `sample stalled`
- `hid-diag: slow op=` — completed op ≥50ms (`open_device`, `read_timeout`, `hid_write`, `hidapi_refresh`, …)
- `hid-diag: hidapi_refresh begin` / `end ms=` / `deferred input_hot=1` / `sample_all ensure_ms=`
- `hid-diag: worker stall kind=op|idle last_op=... gap_ms=... tier=250|500|1000|2000|5000`
- `start-nav: no … snapshot` / `snapshot restored` / `snapshot stale`
- `ui-diag: pad-input stall` / `pad-poll stall` / `pad-poll slow` / `process-enum`
- `ui-diag: shell cursor hide|show` — idle cursor hide shared by Home/Browser/Launcher (debug builds)
- `HITCH_MARK kind=lightbar|input source=hotkey|button` — shell client also `client=1`
- `shell: client mode (service owns HID + tray)` — local snapshot is unused; do not trust `NeverPublished` on F8 without `client=1`
- `PANIC at file:line:col: …` — custom hook in [`app_log::init`](../../src/platform/app_log.rs); required because `windows_subsystem = "windows"` discards stderr panic text (exit 101 with an empty console)
- `PANIC_BACKTRACE …` — capped `Backtrace::force_capture()` right after `PANIC at` (all builds); use to tell iced atlas/main-thread from the image worker
- `crash-restart: scheduled` / `launching` / `giving up after N` — panic hook arms a delayed self-relaunch ([`crash_restart`](../../src/platform/crash_restart.rs)); budget file `crash-restart.json` caps 3 restarts / 10 min
- `crash-restart: notice toast` — post-relaunch (or `--test-crash-toast`) one-shot toast with bug icon; `notice` flag in `crash-restart.json`
- **Sibling:** wgpu `iced_wgpu::image texture atlas` / `Texture::create_view` panics (seen on **v1.4.1** after the stable-Rgba mitigation) → [`wgpu-atlas-crash.md`](wgpu-atlas-crash.md). Not fixed by toast/Launcher slide latch work.

## How to tell causes apart

| Signature | Meaning |
|-----------|---------|
| `worker stall … last_op=hidapi_new` / `slow op=hidapi_new ms≈5000` | Pre-fix primary freeze |
| `worker stall … last_op=hidapi_refresh` + `pad-input stall gap_ms≈5000` | Hot-path enum stall (cause D; should be gone after defer fix) |
| `slow op=hidapi_refresh` rare / large while cold / empty | Expected: throttled enum still slow on Windows |
| `HITCH_MARK … pads=0 reason=NeverPublished` without `client=1` | Real empty local snapshot |
| `HITCH_MARK … client=1` | Shell client — pads/age from IPC, not local snapshot |
| `ClearedPoll` + restore | Pre-fix Poll wipe (should no longer appear) |
| `pad-poll stall gap_ms` / `pad-input stall gap_ms` thousands | Iced UI / IPC pad edge gap |
| Identify `total_ms≈1000` | Expected Identify after timing change |
| Identify `total_ms≈1700` | Pre-change Identify |
| `open`/`write`/`read` `err=` + `steam=1` | Device fight (not seen on freeze marks) |

## Multi-session hitch hunting

- Session id: `session=` on start lines in both logs.
- **F7** / button → `kind=lightbar`; **F8** / button → `kind=input` (`RegisterHotKey`, stamps even if iced is stuck).
- Look **5–10 s before** each `HITCH_MARK`.

## Suggested verify after this fix

- Pad nav >30 s; Identify (~1s, 4 flashes); F7/F8 if anything still freezes.
- Search `slow op=hidapi_new` / `last_op=hidapi_new` — should be **absent**.
- Search `hidapi_refresh` — should not fire every sample; while Launcher is open with pads, prefer `deferred input_hot=1` over `begin`/`slow op=hidapi_refresh ms=5xxx`.
- Shell client: F8 should show `client=1` and non-zero pads when IPC edges are flowing (not `NeverPublished`).
- Confirm Identify / lightbar / power-off / running badge / connect-disconnect.

## 5–30s playbook (hidapi_refresh + client F8)

1. Reproduce pad stall on Launcher / pad-input (debug build). Note wall clock or press **F8**.
2. Search `app.log` for the session id, then **5–30 s before** the mark
   (`python scripts/logs.py find "<session-id>" --source app`):
   - `worker stall … last_op=hidapi_refresh` → `slow op=hidapi_refresh ms≈5xxx`
   - matching `ui-diag: pad-input stall gap_ms≈5xxx`
3. If the process logged `shell: client mode`, ignore bare `pads=0 reason=NeverPublished` on F8 unless the line also lacks `client=1` (pre-honesty builds). Prefer service-side `hid-diag` / shell `pad-input stall`.
4. After the defer fix: hot window should show `hidapi_refresh deferred` on the presence cadence, not multi-second `ensure_ms` / sample gaps.

## Out of scope (still)

- hid-trace I/O buffering (only if stalls show `slow op=hid_trace_io`).

---

## Session `1791118659116` (2026-10 — hidapi_refresh hot stall)

Shell client + service. DualSense live; pad nav froze ~5s.

| | Evidence |
|--|----------|
| ~T−20s | `worker stall … last_op=hidapi_refresh` → `slow op=hidapi_refresh ms=5012` |
| Same window | `ui-diag: pad-input stall gap_ms=5005` |
| F8 mark | `pads=0 reason=NeverPublished` — **misleading**: `shell: client mode (service owns HID + tray)`; local `read_nav_readings()` has no snapshot |

Root cause: hot sample path blocked on `HidApi::refresh_devices()` (cause D). F8 red herring: cause E.

---

## Captured sessions (2026-09-23 evening)

Pre-watchdog. Machine: Windows, DualSense **BT** serial `444648156926`, `steam=1`, F8 marks. Quiet gaps were visible but `last_op` unknown at the time.

| | Hitch 1 | Hitch 2 |
|--|---------|---------|
| `session=` | `1790145725366` | `1790146291895` |
| Mark epoch ms | `1790145868924` | `1790146352649` |
| `up_ms` | `143558` | `60753` |
| Pattern | Identify + **5.0s quiet** mid-flash | **5.0s quiet** + UI stall 4230ms |
| At F8 | `age_ms=10` fresh | `age_ms=15` fresh |

### Hitch 1 — excerpts

```text
[1790145859] INFO: hid-diag: cmd begin=Identify …
[1790145860] WARN: start-nav: snapshot stale age_ms=105 … reason=Identify
[1790145866] INFO: hid-worker: cmd=Identify flashes=10 … total_ms=6791
[1790145868] INFO: hid-diag: snapshot clear reason=ClearedPoll …
[1790145868] WARN: HITCH_MARK session=1790145725366 up_ms=143558 kind=input … age_ms=10 …
```

```text
[1790145859912] write caller=lightbar phase=rgb … rgb=4403ff … ok
# ← ~5016ms NO hid-trace →
[1790145864928] open caller=sample …
[1790145868924] HITCH_MARK session=1790145725366 …
```

### Hitch 2 — excerpts

```text
[1790146343] WARN: start-nav: snapshot stale age_ms=104 …
[1790146348] INFO: ui-diag: pad-poll stall gap_ms=4230
[1790146348] INFO: hid-diag: snapshot clear reason=ClearedPoll …
[1790146352] WARN: HITCH_MARK session=1790146291895 up_ms=60753 kind=input … age_ms=15 …
```

```text
[1790146343147] read caller=sample … ok
# ← ~5034ms NO hid-trace →
[1790146348181] read caller=sample … ok
[1790146352649] HITCH_MARK session=1790146291895 …
```

---

## Watchdog sessions (2026-09-23 later)

Same machine/pad. Build with `enter_op` + hid-watchdog. **Root cause confirmed: `last_op=hidapi_new` ≈ 5.011s.**

| | LB1 (F7) | IN3 (F8) | IN4 (F8) |
|--|----------|----------|----------|
| `session=` | `1790147353650` | `1790147353650` | `1790147843512` |
| Mark epoch (app.log sec) | `1790147471` | `1790147569` | `1790147913` |
| `up_ms` | `117437` | `215633` | `69624` |
| Kind | lightbar | input | input |
| Pattern | F7 mid-**`hidapi_new`** hang (`age_ms=2752`); `slow op=hidapi_new ms=5011` | **`hidapi_new` 5011ms** + UI stall 4867ms + Poll | Two Identifies (~1732 / 1726ms) + Poll wipes; **no** 5s `hidapi_new` |
| At mark | stale snapshot | fresh after restore | fresh |

### LB1 — F7 during `hidapi_new`

```text
[1790147468] WARN: start-nav: snapshot stale age_ms=127 seq=3859 reason=Sample
[1790147468] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=321 tier=250
[1790147468] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=522 tier=500
[1790147469] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=1025 tier=1000
[1790147470] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=2029 tier=2000
[1790147471] WARN: HITCH_MARK session=1790147353650 up_ms=117437 kind=lightbar source=hotkey pads=1 reason=Sample age_ms=2752 seq=3859 steam=1 fg=sdsc-utils.exe fs=0
[1790147473] INFO: hid-diag: slow op=hidapi_new ms=5011
```

### IN3 — classic full freeze

```text
[1790147562] WARN: start-nav: snapshot stale age_ms=107 …
[1790147562] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=330 tier=250
[1790147562] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=531 tier=500
[1790147563] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=1034 tier=1000
[1790147564] WARN: hid-diag: worker stall kind=op last_op=hidapi_new gap_ms=2038 tier=2000
[1790147567] INFO: hid-diag: slow op=hidapi_new ms=5011
[1790147567] INFO: ui-diag: pad-poll stall gap_ms=4867
[1790147567] INFO: hid-diag: snapshot clear reason=ClearedPoll …
[1790147569] WARN: HITCH_MARK session=1790147353650 up_ms=215633 kind=input source=hotkey pads=1 reason=Sample age_ms=0 seq=7016 steam=1 fg=sdsc-utils.exe fs=0
```

### IN4 — Identify/Poll without 5s enum

```text
[1790147905] INFO: hid-diag: cmd begin=Identify …
[1790147906] INFO: hid-worker: cmd=Identify flashes=10 … total_ms=1732
[1790147907] INFO: hid-diag: snapshot clear reason=ClearedPoll …
[1790147908] INFO: hid-diag: cmd begin=Identify …
[1790147910] INFO: hid-worker: cmd=Identify flashes=10 … total_ms=1726
[1790147913] WARN: HITCH_MARK session=1790147843512 up_ms=69624 kind=input … age_ms=29 …
[1790147913] INFO: hid-diag: snapshot clear reason=ClearedPoll …
```

No `last_op=hidapi_new` / `slow op=hidapi_new ms=5xxx` in this window — felt hitch is Identify ownership + Poll wipe (causes A/C), not the enum hang.

### Additional unmarked blackout (same session as LB1/IN3)

```text
[1790147681]–[1790147686] worker stall last_op=hidapi_new … tier through 5000
[1790147686] INFO: hid-diag: slow op=hidapi_new ms=5010
```

### Side notes

- BT writes still log `ok bytes=547 expected=78` (see [controller.md](../agent/controller.md)).
- Shorter `slow op=hidapi_new ms=50–166` also appear; user-visible multi-second freezes match the **~5010ms** completions.
- Pre-watchdog Hitch 1 `Identify total_ms=6791` is consistent with a ~5s `hidapi_new` buried inside Identify flash reopen/enumerate.

---

## Session `1792985422518` (2026-10-26 — heartbeat `hidapi_refresh` 5s stall)

Single process (post-cutover; no shell/service split). Same machine/pad as prior
sessions: DualSense BT serial `444648156926`, `steam=1`. F8 mark landed **4s
after** the stall (`Sample age_ms=1` at mark — pipeline already recovered), so
the felt hitch was the stall below, marked late.

```text
[1792985487] INFO: hid-diag: cmd begin=Poll since_publish_ms=0
[1792985487] INFO: hid-diag: hidapi_refresh begin
[1792985487] WARN: hid-diag: worker stall kind=op last_op=hidapi_refresh gap_ms=307 tier=250
[1792985487] WARN: hid-diag: worker stall kind=op last_op=hidapi_refresh gap_ms=508 tier=500
[1792985488] WARN: hid-diag: worker stall kind=op last_op=hidapi_refresh gap_ms=1011 tier=1000
[1792985489] WARN: hid-diag: worker stall kind=op last_op=hidapi_refresh gap_ms=2014 tier=2000
[1792985492] WARN: hid-diag: worker stall kind=op last_op=hidapi_refresh gap_ms=5025 tier=5000
[1792985492] INFO: hid-diag: hidapi_refresh end ms=5073
[1792985492] INFO: hid-diag: slow op=hidapi_refresh ms=5073
[1792985492] INFO: hid-diag: slow op=cmd_Poll ms=5074
[1792985492] INFO: hid-worker: cmd=Poll enumerate_ms=0 open_ms=0 io_ms=0 total_ms=5074
[1792985492] INFO: hid-diag: sample stalled gap_ms=5075 in_cmd=none
[1792985492] INFO: ui-diag: pad-input stall gap_ms=5059
[1792985496] WARN: HITCH_MARK session=1792985422518 up_ms=73521 kind=input source=hotkey pads=1 reason=Sample age_ms=1 seq=35535 steam=1 fg=sdsc-utils.exe fs=0
```

### Mechanism

The hot-deferral from cause D is working (`hidapi_refresh deferred input_hot=1`
throughout the session), but `HOT_ENUM_MAX_DEFER` (20s heartbeat cap,
[`policy.rs`](../../src/controller/hid/policy.rs), `worker.rs:433-448`
`ensure_all_pads`) punched through: once the cap went overdue, the blocking
`HidApi::refresh_devices()` ran **on the sample thread inside a Poll command**
(`total_ms=5074`, all of it the refresh). The ~4ms sample loop and UI pad-input
both starved for 5s. This is the heartbeat fix from
[hot-enumeration-freeze.md](../work/hot-enumeration-freeze.md) working as designed for
discovery but carrying the old blocking cost.

### Chronic layer (same session)

Normal refreshes cost **70–72ms** (129× `slow op=hidapi_refresh ms=70|71|72`),
each producing an ~80–117ms `pad-input`/`sample` stall roughly every 6s.
Tolerable per-incident, but it means the sample loop already pays a ~100ms
jitter tax on every presence cadence — the 5s outlier is the same tax at
Windows-enum scale.

### Unknown (not in the logs)

*Why* Windows took 5s for this one enum: no device arrival/removal is recorded
around `:487–:492`, no `err=`/access-denied, `steam=1` throughout. Candidates
(BT-stack hiccup, USB enum stall, Steam holding handles) are unconfirmed —
deliberately not patched blind.

### Proposed structural fix (for a follow-up agent — NOT implemented here)

Move `refresh_devices()` off the sample path: run enumeration on a dedicated
enum thread (or as an async job) with latest-wins handoff to the worker, so a
slow Windows enum can never starve sampling. Touch points:
`worker.rs` `refresh_device_list` / `ensure_all_pads`, `policy.rs`
`hot_enum_max_defer` (keep the 20s bound on the *blind window*, just not on the
sample thread), arrival-hint throttle. Acceptance: a synthetic/real >1s enum
shows no `sample stalled` / `pad-input stall` beyond the chronic ~100ms, and
second-pad discovery latency stays ~1s via the arrival watcher. No code changed
for this incident; existing watchdog + `enter_op` diagnostics caught it cleanly.
