# Notes

Documentation is organized by **document type**, not by topic alone:

| Layer | Purpose | Authority |
|---|---|---|
| [`agent/`](agent/) | Current subsystem contracts | Normative. Read the matching contract before changing that subsystem. |
| [`reference/`](reference/) | Living deep-dives and tooling | Current detail. Read only when the contract links you here. |
| [`work/`](work/) | Open or deferred work | Plans and investigations. Not a description of current behavior. |
| Git history | Landed work orders, fixed bugs, superseded designs | Narrative only. Do not treat removed notes as current. |

**Read only what your task touches.** Do not load unrelated contracts. If a
task spans subsystems, read each matching contract.

Debugging a symptom? Start with [`reference/logs.md`](reference/logs.md) for
the file/token index, then the owning contract.

## Current contracts

| Contract | Open when you touch… |
|---|---|
| [shell.md](agent/shell.md) | The shared shell HWND, Home, Launcher, PS/Circle screen behavior, focus recovery, backdrop, shell cursor, toast hosting, screen transitions. |
| [browser.md](agent/browser.md) | Browser window, CEF engine, tabs/grid, bookmarks, URL editing, page cursor/input, security, system OSK, Browser DLC. |
| [controller.md](agent/controller.md) | HID polling/sampling, battery/lightbar, USB+Bluetooth links, pad input transport, emulator, multi-controller seam. |
| [navigation.md](agent/navigation.md) | Focus movement, no-wrap lists, menu/dropdown behavior, held-stick repeat, cue ownership. |
| [rendering.md](agent/rendering.md) | Per-window clocks, animated widgets, cursor/scroll integration, shaders, theme, reduced motion, transparency/backend. |
| [testing.md](agent/testing.md) | CI order, tests, flaky tests, automated/offscreen QA, visual captures, diagnostics/tracing. |

## Reference

| Note | Use for |
|---|---|
| [browser-engine.md](reference/browser-engine.md) | CEF layout, DOM/cursor internals, build prerequisites, runtime paths, engine gaps. |
| [cef-api.md](reference/cef-api.md) | CEF 156 API map, thread/ownership rules, adding a browser capability. |
| [logs.md](reference/logs.md) | Log/trace/shot locations, build matrix, lane map, symptom-to-token index, portable read commands. |
| [launcher-immersive.md](reference/launcher-immersive.md) | Launcher enter ceremony, idle/sleep, art pipeline, strip/position-rail mechanics. |
| [toast-troubleshooting.md](reference/toast-troubleshooting.md) | Toast z-order, remount, slide, connect/open races, log tokens. |
| [tracing.md](reference/tracing.md) | `SDSC_TRACE` sessions, redraw counters, pad/action traces, replay CLI. |
| [install-qa.md](reference/install-qa.md) | Loopback install/update console, CEF DLC flow, private appdata, QA env. |
| [ui-lockup-playbook.md](reference/ui-lockup-playbook.md) | Chasing UI/pad freezes, hitch marks, HID stalls, log signatures. |
| [wgpu-atlas-crash.md](reference/wgpu-atlas-crash.md) | Image-atlas panic, crash-restart, atlas/transparent-window stress. |
| [single-process-browser.md](reference/single-process-browser.md) | Why the Browser add-on process was reverted; do not reintroduce IPC without a packaging requirement. |

## Open work

| Note | Status |
|---|---|
| [browser-frame-shell-reveal.md](work/browser-frame-shell-reveal.md) | Partially landed: BF-1 + reveal gate; remaining Windows compositor/pixel proof. |
| [browser-home-pivot.md](work/browser-home-pivot.md) | In progress: Store/optional-package DLC and packaging. |
| [browser-youtube-snap-clip.md](work/browser-youtube-snap-clip.md) | Open, fix decided: YouTube root-scroller clip drops all snap targets; CDP probe plan. |
| [browser-security-phase3.md](work/browser-security-phase3.md) | Deferred: cosmetic filtering, list updates, decision UI, safe browsing. |
| [hot-enumeration-freeze.md](work/hot-enumeration-freeze.md) | Mitigated/latent: second-pad discovery while input is hot. |
| [speech-dlc.md](work/speech-dlc.md) | Proposed: local Vosk STT as a speech service, dynamic DLC runtime + separate model installs, no WinRT fallback. |
| [osk-stt-candidates.md](work/osk-stt-candidates.md) | Proposed: replace OSK dictation auto-commit with an STT candidate layer (confidence-ranked alternatives, explicit commit/cancel). |
| [speech-mic-normalization.md](work/speech-mic-normalization.md) | Proposed: fix quiet/left-only mic STT input with dominant-channel selection and software gain/AGC before Vosk. |
| [ui-refresh.md](work/ui-refresh.md) | In progress: remaining popup/Settings/toast restyle phases. |

## Conventions

- Every note starts with **Status**, **Last verified**, and **When to read**.
  Contracts also list **Owns**, **Reference**, and **Open work**.
- One canonical home per invariant: the contract states it, references explain
  mechanics, work notes describe what is not done yet. Do not copy the same rule
  into all three.
- When a work order lands or a bug is fixed, move its durable rules into the
  matching contract and delete the work note. Git history keeps the narrative.
- Run `python scripts/check_docs.py` after moving/renaming notes or changing
  documented paths/symbols.
