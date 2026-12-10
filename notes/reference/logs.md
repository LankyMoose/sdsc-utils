# Logs and trace map

**Status:** living reference · **Last verified:** 2026-12-03
**When to read:** finding `app.log`, `hid-trace.log`, a trace session, a lane,
browser shots, or the right log token for a symptom.
**Contract:** [testing.md](../agent/testing.md).
**Deep detail:** [tracing.md](tracing.md), [ui-lockup-playbook.md](ui-lockup-playbook.md),
[toast-troubleshooting.md](toast-troubleshooting.md).

`app.log` is the human-readable chronological stream (INFO/WARN/ERROR).
Trace sessions are structured JSONL for causal explanation and replay. They are
different files in different places on some platforms, so resolve paths with the
tool, not by guessing from a `--trace-path` result.

## Start here

```bash
python scripts/logs.py paths
python scripts/logs.py list
python scripts/logs.py summary
python scripts/logs.py find "cursor dock"
```

`scripts/logs.py` is stdlib-only and never calls `rg`, `grep`, `jq`, `tail`, or a
platform-specific shell. Use it from cmd, PowerShell, Git Bash, or POSIX. It
works before the app has run and when tracing is off.

For QA webserver launches (`scripts/install_qa_web.py`), each Build & Launch
creates a per-session data dir and prints/displays a **session ID**. Use that ID
directly:

```bash
python scripts/logs.py summary --session <qa-session-id>
python scripts/logs.py tail app --session <qa-session-id> --lines 120
python scripts/logs.py find "speech:" --session <qa-session-id>
```

The session ID is shown on the QA web page and in the console log line
(`launch: ... session=<id> data=...`).

## Paths

| Platform | Data / trace / shots | `app.log`, `hid-trace.log` |
|---|---|---|
| Windows | `%APPDATA%\sdsc-utils` | same directory |
| macOS | `~/Library/Application Support/sdsc-utils` | `$XDG_STATE_HOME/sdsc-utils` or `~/.local/state/sdsc-utils` |
| Linux | `$XDG_CONFIG_HOME/sdsc-utils` or `~/.config/sdsc-utils` | `$XDG_STATE_HOME/sdsc-utils` or `~/.local/state/sdsc-utils` |
| Any, `SDSC_DATA_DIR` set | that directory | that directory |

`SDSC_DATA_DIR` is the QA/replay sandbox override and wins on every platform.
On macOS/Linux the trace root and `app.log` are deliberately in different
directories. `--trace-path` prints the trace session directory, not the log
directory; on Windows `app.log` is two levels above it.

Replay sandboxes live under `<temp>/sdsc-replay/<session>-<flow>-<epoch>/`.
QA webserver launches use per-session appdata under
`<repo>/target/install-qa/appdata/sessions/<qa-session-id>/sdsc-utils/`
(shown on the QA page as the session ID; pass it via `--session
<qa-session-id>`). A legacy fallback root is
`<temp>/sdsc-qa-appdata/sessions/<qa-session-id>/sdsc-utils/`.
Other QA scripts may use `<temp>/sdsc-*-qa/<stamp>/` and
`<temp>/sdsc-idle-redraw/<scenario>-<stamp>/`.
`python scripts/logs.py list --include-temp` shows the newest session from
recent sandboxes **including QA console sessions**; pass a printed path to
inspect an older one. When hunting a console-session log, start with
`list --include-temp` or `--session <qa-session-id>` — never assume it is
under the main data dir.

`%APPDATA%` can be virtualized for Store/MSIX installs. If `paths` reports no
log where one is expected, pass `--data-dir` with the path from Settings →
System → Open data folder or the QA console.

## What exists per build

| Source | Debug build | Release build |
|---|---|---|
| `app.log` | INFO/WARN/ERROR, `ui-diag`/`hid-diag` | INFO/WARN/ERROR (fewer diagnostic lines) |
| `hid-trace.log` | present | absent |
| Trace | `full` by default | `actions` by default |
| Browser cursor trace | `cursor.dock` live; `cursor.jump`/`cursor.frame` replay | `cursor.dock` only with `SDSC_TRACE=full` |
| Browser shots | F10/debug captures | absent |

`SDSC_TRACE=full` raises the trace level in release, but it cannot restore
`cfg(debug_assertions)`-only events such as `cursor.jump` / `cursor.frame`.
If a report needs behavioral detail, reproduce on a debug build.

## Session identity and time

- The trace directory is `trace/session-<id>`, where `<id>` is the epoch-ms
  session id in `manifest.json`.
- `app.log` starts with `starting session=<id>` for the app process. CLI
  queries currently also initialize the logger and write a `starting session=`
  line without creating a trace directory; do not correlate the newest
  `app.log` start line to a trace session. Use `logs.py paths`/`list`.
- `app.log` timestamps are epoch seconds. Trace `ts` is epoch milliseconds;
  `up_ms` is time since trace init. `logs.py timeline`/`flow` print `up_ms` as
  `mm:ss.mmm`.
- Lane files are created lazily. A missing `browser.jsonl` means “no browser
  lane events in this session”, not a broken session.
- Trace lanes rotate at 8 MB to `<lane>.1.jsonl`; `app.log` rotates at 1 MB to
  `app.log.1`; `hid-trace.log` rotates at 16 MB to `hid-trace.log.1`.
  `logs.py find` searches rotations by default.

## Lane map

| File | Owns |
|---|---|
| `actions.jsonl` | Semantic user actions and outcomes (always recorded). |
| `input.jsonl` | Pad edges, `pad.action`, `pad.route`, `pad.gated`, `pad.gap`. |
| `app.jsonl` | Top-level iced message dispatch. |
| `home.jsonl`, `launcher.jsonl` | Surface-specific events/actions. |
| `browser.jsonl` | Browser actions, grid, clicks, IME, live `cursor.dock`, `cursor.jump`/`cursor.frame` (replay), security blocks. |
| `engine.jsonl` | CEF commands, address/load/history, favicon, popup, cursor-shape. |
| `device.jsonl`, `games.jsonl`, `persist.jsonl`, `platform.jsonl` | Device, Steam/library, persistence, shell/platform events. |
| `manifest.json` / `manifest.jsonl` | Build/profile/OS/env and starting state; replay lifecycle. |

## Symptom index

| Words / symptom | Start with | Tokens or command |
|---|---|---|
| Browser cursor will not dock, docks wrong, click misses | `app.log`, `browser.jsonl` | `cursor dock`, `cursor.dock`, `browser autofocus dock`, `ISSUE-FLAG`, `shot saved ... dock=...` |
| Browser action/history/URL went wrong | `actions.jsonl`, `browser.jsonl`, `engine.jsonl` | `logs.py timeline`, `logs.py flow <id>` |
| CEF load/address/security/history | `engine.jsonl` | `logs.py find "history" --source trace --lane engine` |
| Pad freeze/stall, link fights | `app.log`, `hid-trace.log` | `HITCH_MARK`, `worker stall`, `slow op=`, `pad-input stall` |
| Shell/Home/Launcher transitions, PS | `app.log`, `platform.jsonl` | `ui-diag: shell`, `ui-diag: PS`, `screen.*` |
| Toast z-order/remount/connect race | `app.log` | `ui-diag: toast`, `ui-diag: place toast`, `toast show` |
| Idle redraw/animation | `app.log` | `ui-redraw:`, `view.`, `redraw.`, `msg.` |
| Replay/QA behavior | sandbox `app.log` + `trace/session-*` | `logs.py list --include-temp`, `logs.py flow <id>` |
| Crash/atlas/panic | `app.log` | `PANIC at`, `PANIC_BACKTRACE`, `create_renderer` |

Live browser docking is logged in `app.log` as `cursor dock <before> -> <after>`
with target id/kind/rect, stick, scroll, and cursor position, and as
`browser.jsonl` events named `cursor.dock` with the same ids/position. F10/
Diagnostics frame dumps add `shot saved ... dock=... blend=... rect=...` lines
under `<data>/shots/`; R3 writes an `ISSUE-FLAG` bundle. `cursor.jump` and
`cursor.frame` remain debug/replay-only.

## Read recipes

```bash
# Where is everything?
python scripts/logs.py paths

# Newest session digest, then action timeline
python scripts/logs.py summary
python scripts/logs.py timeline

# One causal flow across every lane
python scripts/logs.py flow 42

# Tail a log or lane
python scripts/logs.py tail app --lines 80
python scripts/logs.py tail trace --lane browser --lines 40

# Search all surfaces, or only one
python scripts/logs.py find "cursor dock"
python scripts/logs.py find "history" --source trace --lane browser
python scripts/logs.py find --source trace --event "cursor.*"
```

The native `sdsc-utils --trace-*` commands remain useful when the app binary is
already built. `--trace-last` and `--trace-find` read `actions.jsonl` only;
`--trace-follow <flow>` reads every lane. `--trace-path` prints only the latest
trace session directory. Bare `sdsc-utils` is not on `PATH` in a source
checkout; use `./target/debug/sdsc-utils` (Windows:
`.\target\debug\sdsc-utils.exe`) or the Python tool.

## Portability rules

Agent-facing commands must be a single checked-in program invocation. Do not
document `rg`, `grep`, `sed`, `awk`, `jq`, `find`, `head`, `tail`, `xargs`,
shell pipes, `$(...)`, or `%VAR%`/`$VAR` expansion in runnable blocks. Put
filtering in `scripts/logs.py` or `scripts/search.py`; use
`scripts/repeat_tests.py` for flaky-test loops. `scripts/check_docs.py` enforces
this for AGENTS, README, notes, and Cursor rules.

Python is a repo prerequisite (QA and CI already use it). `python` is the
documented command; on Windows, `py -3` is equivalent if `python` is not
available.

## Gotchas

- Do not infer `app.log` from `--trace-path`: the session dir is under `trace/`,
  and on macOS/Linux the log is in the state directory.
- `hid-trace.log` is debug-only; release reports will not have it.
- Trace `full` in release is not the same as debug `full`.
- `--trace-find` does not search lanes; use `logs.py find --source trace`.
- A `browser.jsonl` may exist with no cursor events; live docking is `app.log`
  plus `cursor.dock`, while `cursor.jump`/`cursor.frame` are replay-only.
- Rotated files matter: check `app.log.1` / `<lane>.1.jsonl` before concluding
  an event is absent.
