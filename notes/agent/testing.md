# Testing, QA, and diagnostics — current contract

**Status:** current · **Last verified:** 2026-12-03 (`888f226`)
**When to read:** running CI, adding tests, chasing a flaky test, writing or
running QA, capturing screenshots, or adding diagnostics/tracing.
**Owns:** `scripts/ci.sh`, `scripts/qa_*.py`, `scripts/logs.py`,
`scripts/test_logs.py`, `scripts/search.py`, `scripts/test_search.py`,
`scripts/repeat_tests.py`, `.github/workflows/ci.yml`,
`.githooks/`, `src/platform/redraw_stats.rs`, `src/platform/trace/`
**Deep detail:** [tracing.md](../reference/tracing.md),
[logs.md](../reference/logs.md), [install-qa.md](../reference/install-qa.md),
[ui-lockup-playbook.md](../reference/ui-lockup-playbook.md)

## CI order

**Always fmt → clippy → test → build.** This is the CI order and the pre-push
hook order.

```bash
bash scripts/ci.sh
# or individually:
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build
```

`scripts/ci.sh` also runs `python scripts/check_docs.py`,
`python scripts/test_logs.py`, `python scripts/test_search.py`, and release
clippy/build:

```bash
cargo clippy --release --all-targets -- -D warnings
cargo build --release
```

Why the order matters: clippy can emit warnings that fmt would reformat; running
fmt first avoids the "clippy fixes fmt" cycle. A debug-only clean build does not
prove a clean release because `cfg(debug_assertions)` compiles out whole items.

- Toolchain is pinned in `rust-toolchain.toml`; `ci.yml` pins the same version
  explicitly. `rust-version` in `Cargo.toml` (1.89) is only the MSRV floor —
  never float or sync the pins to it. Bump both pins deliberately, run
  `scripts/ci.sh`, then commit.
- CI's MSRV job runs
  `cargo +1.89 check --locked --all-targets --no-default-features` (UI-only;
  CEF needs the pinned toolchain).
- `.githooks/pre-commit` runs `python scripts/check_docs.py`,
  `python scripts/test_logs.py`, and `python scripts/test_search.py`, then
  `cargo fmt --all` on staged `.rs` files and re-stages them.
  `.githooks/pre-push` runs `scripts/ci.sh`. Bypass only with `--no-verify`.
- GitHub CI triggers are pushes to `main`/`master` (i.e. merges), release
  tags (`v*`), and manual dispatch. Branches and PRs never trigger it;
  verification is local via the pre-push hook (`scripts/ci.sh`).

## Automated UI contract

Automated runs use the install QA app in **Automated (offscreen)** mode.

Required environment:

- `SDSC_DEBUG_OFFSCREEN=1` (default in quiet mode)
- `SDSC_DEBUG_OPEN` + `SDSC_DEBUG_QUIET=1` (QA console `"automated": true` or
  `"controller_input": false`)
- `SDSC_DEBUG_INPUT=0` — locks pad, keyboard, and mouse input.

Rules:

- Every checked-in QA script applies that env and runs
  `scripts/qa_offscreen.py`: every visible app window must have a rect outside
  every monitor for the whole run; the script fails if a window was ever
  displayed.
- Never let physical pad/keyboard/mouse drive the app during automation.
- Never inject OS input (`SendInput`/`SendKeys`).
- Never focus a QA window over a game on the primary monitor.
- Use synthetic replay steps (`text`, `key`, `mouse.click`, `mouse.drag`,
  `mouse.wheel`, `ime.*`, `cursor.dock`, `pad.tap`, `pad.dir`,
  `osk.screenshot`) — they call the same handlers without touching the OS.
- Quiet sessions suppress the startup toast and controller auto-open Home.
  Replay closes the Browser at `replay.done`; kill the QA process promptly.
- Manual QA leaves **Automated** unchecked and opens focused on the primary
  (`SDSC_DEBUG_QUIET=0`). `SDSC_DEBUG_OFFSCREEN=0` opts a manual quiet session
  back onto the secondary monitor; checked-in scripts do not use it.

The full install/update/engine flow is in
[install-qa.md](../reference/install-qa.md).

## Visual QA

**Style work is verified with pixels, not CI.** `cargo test` proves nothing about
a card fill, focus ring, or transition pose.

```bash
python scripts/qa_home_visual.py        # Home card, Home Settings, frozen pose
python scripts/qa_browser_visual.py     # Browser page
python scripts/qa_browser_grid.py       # tabs view: plus card, row, star
python scripts/qa_browser_grid_scroll.py
python scripts/qa_osk_visual.py
python scripts/qa_launcher_osk.py
python scripts/qa_idle_redraw.py --scenario osk --assert
```

- Inspect the PNGs the scripts print, including the transition frame.
- Name the layer before restyling: window backdrop, card fill, row/tile material,
  selection wash, or type scale. Capture reference + target first.
- Replay `screenshot` steps accept `target` (`home`, `browser`, `launcher`,
  `popup`, `settings`, `osk`), `label`, and `delay_ms`; set `{"settle": false}`
  on the preceding step to skip its settle gate.
- `SDSC_DEBUG_SHELL_PROGRESS=0.5` freezes the shell at that entrance pose for a
  deterministic capture.
- Visual experiments go on a branch/worktree and are timeboxed. If the first
  capture is wrong, restore the last good state before trying another approach.
- Do not patch `capture_browser_window`/debug hooks temporarily; extend the QA
  tooling instead.

## Flaky tests

`cargo test` runs tests on N threads in one process, so any
`static`/`OnceLock`/`LazyLock` is shared. If a test fails intermittently, check
shared globals first.

- Reproduce with a loop and `--test-threads=16` rather than re-running:
  ```bash
  cargo test --lib
  python scripts/repeat_tests.py --iterations 400 --test-threads 16
  ```
  The script finds the newest test binary on any platform and prints the failing
  iteration output; no shell glob/pipe recipe.
- Any test that mutates a process-global must take that global's test lock.
  Current Launcher image cache:
  `ui::launcher::icon_cache::with_cache_lock` → `CACHE.with_test_lock`; tests
  that need isolation use `with_isolated_cache`. `art_worker::shutdown()` wipes
  the shared icon cache via `wipe_art_caches()`, so tests that call it must hold
  that lock.
- `domain::color` no longer has a process-wide `SPECTRUM`; `SpectrumService` is
  an owned unit (`3f1bd3d`). Do not add a new global for it.
- A test that scans a shared directory for leftovers must scope the scan to a
  directory only it uses. The open `persist::atomic` temp-file race is an
  example; pid filtering is not enough because threads share the process.
- Suspicious slowness is evidence: a run 4× slower is a wider race window.

## Diagnostics

**Where to look first:** [logs.md](../reference/logs.md) has the path rules,
build matrix, lane map, and symptom-to-token index. Resolve paths and search
with `python scripts/logs.py` (never assume `rg`, `grep`, `jq`, or `tail`).
Debug builds default to `full` tracing; release defaults to `actions`, and
some detail events are debug-only.

- Add **debug-only** diagnostic logging for new work (`cfg(debug_assertions)` or
  helpers that no-op in release: `hid_diag::diag_info`/`diag_warn`,
  `app_log::hid_trace`/`mark_hitch`). Release builds stay quiet and cheap.
- When chasing hangs/races, add phase markers/slow-op timing (`hid_diag::enter_op`),
  correlate-able log tokens, and enough context to reconstruct 5–10 s after a
  user mark.
- If the UI can freeze, add a debug-only mark that does not rely on the iced UI
  thread (F7/F8 + `HITCH_MARK`).
- Keep `app.log` low-volume; warnings/errors for real user-facing failures stay
  in all builds. Debug-only detail goes to `hid-trace.log` or a trace lane.
- Never leave high-volume HID traces or hitch-report UI enabled in `--release`.

Tracing levels (`SDSC_TRACE`):

| Value | Behavior |
|---|---|
| `off` | No session directory. |
| `actions` | `actions.jsonl` + manifest only. |
| `full` | Actions plus every lane's detail events. |

Debug builds default to `full`; release defaults to `actions`. Use
`python scripts/logs.py timeline`, `python scripts/logs.py flow <id>`, and
`python scripts/logs.py find`; the native `--trace-*`/`--trace-replay` commands
remain available when the binary is built. See
[tracing.md](../reference/tracing.md).

## Verification matrix

| Change | Minimum verification |
|---|---|
| Any Rust change | `bash scripts/ci.sh` (or fmt + clippy + test + build) |
| UI/theme/shell | `qa_home_visual.py`, `qa_browser_visual.py`, inspect PNGs |
| Browser tabs/grid | `qa_browser_grid.py`, `qa_browser_grid_scroll.py` |
| Browser input/IME/OSK | `qa_browser_input.py`, `qa_browser_osk.py`, `qa_osk_visual.py` |
| Browser actions/popups | `qa_browser_actions.py`, `qa_browser_popup.py` |
| Redraw/animation | `qa_idle_redraw.py --scenario ... --assert`, `qa_browser_cursor.py` |
| Speech install/update | `qa_speech_install.py` (loopback qa-1 → qa-2; install-shape only, never activates) |
| Speech activation | `qa_speech_activate.py` (installs loopback DLC, launches Dictation, asserts `started` on real fixtures / exact stub error on stubs) |
| HID/links/battery | manual matrix in [controller.md](controller.md) |
| Shell transition | `qa_home_visual.py` frozen pose + PS stress |

## Do not regress

- Do not reorder fmt/clippy/test/build.
- Do not run automated UI on the primary monitor or with real input.
- Do not inject OS input.
- Do not patch QA hooks temporarily; extend the scripts.
- Do not remove debug-only diagnostics or make release noisy.
- Do not "fix" a flaky test by retrying it without understanding the race.
