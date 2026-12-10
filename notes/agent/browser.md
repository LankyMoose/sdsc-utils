# Browser — current contract

**Status:** current · **Last verified:** 2026-12-10 (12-col Esc/Shift/caret grid, L2/R2 buttons, uncommitted)
**When to read:** changing the Browser window, CEF engine, tabs/grid,
bookmarks, URL editing, page cursor/input, security, system data input, or Browser
packaging/DLC.
**Owns:** `src/browser/`, `src/ui/browser/`, `src/app/browser/`,
`src/ui/data_input/`, `src/app/data_input.rs`, `src/app/actions.rs`, `src/hosted/`
**Deep detail:** [browser-engine.md](../reference/browser-engine.md),
[cef-api.md](../reference/cef-api.md)
**Open work:** [browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md),
[browser-home-pivot.md](../work/browser-home-pivot.md),
[browser-security-phase3.md](../work/browser-security-phase3.md),
[browser-youtube-snap-clip.md](../work/browser-youtube-snap-clip.md)

## Decision: in-process CEF OSR

- The Browser is a **managed app conceptually, in-process in reality**. The
  shell owns input, focus, text input, lifecycle, overlays, and theming; the
  Browser owns the page surface and page semantics.
- CEF is offscreen-rendered into an iced texture. `wry`/WebView2 was rejected
  because a native child HWND draws above the iced/wgpu canvas (toasts, sleep
  veils, and overlays cannot composite over it) and is Windows-only. Servo was
  removed: it could not pass managed bot challenges, and the reader fallback is
  gone.
- The `sdsc-browser` add-on process was implemented and reverted. Do not
  reintroduce IPC without a committed packaging requirement and a plan for the
  input/launch/lifecycle costs. See the decision history in
  [single-process-browser.md](../reference/single-process-browser.md).
- `--no-default-features` is the UI-only iteration build. A missing engine shows
  the Home install state; it never falls back to a text reader.

## Architecture

| Path | Responsibility |
|---|---|
| `src/browser/engine.rs` | Engine seam: `EngineCommand` down, `EngineEvent` up, `EngineHandle` channel pair. |
| `src/browser/cef_backend.rs` | CEF worker: init, one async OSR browser per tab, `OnPaint` → `FrameSlot`, navigation/tabs/resize/visibility/suspend/back/forward/reload/mouse/key/wheel/click-at/DOM reseed. |
| `src/browser/dom.rs` | DOM target query JS; stable ids, viewport boxes, visibility, overflow clipping, scroll truth, autofocus id. |
| `src/browser/cursor.rs` | Controller cursor: analog free point, magnet dock, D-pad flights, row-locked horizontals, R2 turbo. |
| `src/browser/frame_slot.rs`, `src/ui/browser/browser_frame.rs` | Per-tab latest RGBA; a custom `iced_wgpu` primitive uploads unseen generations into one stable texture. |
| `src/browser/tabs.rs`, `src/browser/bookmarks.rs` | Tab constants; persisted `bookmarks.json` (tabs are not restored across restarts). |
| `src/browser/nav.rs`, `src/browser/keys.rs` | URL funnel; iced → engine key mapping. |
| `src/ui/browser/grid.rs` | Tabs view geometry, focus/scroll, FLIP/card shell, bookmark strip. |
| `src/ui/browser/state.rs`, `view.rs` | Panel state, standalone-window rendering, `BrowserMessage`. |
| `src/app/browser/` | `BrowserAppState` and Browser-owned `impl App` methods split by responsibility: `mod.rs` (state/hosted/types), `replay.rs` (replay/trace/history), `grid.rs` (grid/tabs/bookmarks/URL), `input.rs` (pad/pointer/key/IME/text), `lifecycle.rs` (window/shell transitions), `install.rs` (engine install/status), `runtime.rs` (session/navigation/engine events). |
| `src/app/shell.rs` | Shell-level raw-key dispatch (`on_shell_raw_key`) routes Home/Browser/Launcher key handling. |
| `src/ui/data_input/`, `src/app/data_input.rs` | System data-input overlay and routing. |
| `src/app/actions.rs`, `src/hosted/` | Semantic action bindings and the hosted-app contract. |

The UI depends on the engine seam, not CEF types. Keep CEF callbacks thin
adapters over pure policy cores.

### Hosted contract v0 (`src/hosted/`)

The Browser is conceptually a managed app. The contract is intentionally tiny:

- `Manifest` — id/name/icon/version/required capabilities.
- `SurfaceSpec` — native content surface only; geometry/hit-testing stay
  app-owned. There is no widget/toolbar/status toolkit in v0.
- `ActionSpec` — semantic id/label/enabled. The OS owns the controller binding
  table and sends `ActionInvoked { id }`; the app never knows which button was
  pressed. Browser v0 actions: `back`, `forward`, `reload`.
- `TextSessionState` — the app reports whether page text owns input; the OS
  opens system data input. Framing/autofocus never opens it.
- Lifecycle is OS-owned (launch/pause/resume/close).

Do not grow this into a general UI toolkit until a second managed app needs it.

## Page contract

- **One header row:** `‹ L1` · URL well · `R1 ›` inside the 16:9 card. The URL
  well is 420–680 px; side slots keep it centred. The page starts below the
  44 px row + 1 px rule. No tab strip/toolbar/bookmark/status chrome in page
  mode.
- **Home → Browser opens the tabs view**, not the page.
- **Circle** toggles page ↔ tabs: from the page it opens the tabs view; from the
  tabs view it returns Home and persists the focused card as the active tab.
  While URL editing, Circle cancels the edit first. Escape cancels the edit but
  never leaves.
- **PS** dismisses the Browser to the desktop; the next PS restores the same
  Browser mode. Engine state and grid state stay warm.
- **L1/R1/Options** are semantic back/forward/reload actions in page mode only;
  tap only. They are disabled while the tabs view owns the surface. Share/Create
  is unbound on both surfaces and must not open the grid. Semantic action
  dispatch is generic (`app::actions::HostedApp`); Browser owns
  bindings/spec/enabled/invoke via `BrowserHostedActions` in `app/browser.rs`.
- **Triangle** opens the URL editor through system data input (Browser URL host),
  separate from page text/IME. Long URLs ellipsize at
  the end; while editing, show the draft tail (leading ellipsis) so the caret is
  visible.
- **Cross** clicks the docked page target (exact-element click, else point
  click). Cross on a page text field requests system data input. In page mode,
  Cross is not a tab-strip or chrome action; in the tabs view it opens the
  focused card.
- **Cursor:** left stick moves with velocity/friction; magnet docks on arrival;
  centre-snap on fresh acquisition; hold while scrolling. D-pad jumps spatially
  between focusables (vertical cone, row-locked horizontal); each nudge is a
  150 ms smoothstep that resets its clock at the press (integration cap in
  [rendering.md](rendering.md)). The Browser D-pad repeat is 180 ms so a held
  direction lands each hop instead of retargeting mid-flight. R2 doubles
  acceleration/cap and scroll speed and disables docking; release re-snaps.
- **Scroll:** right stick scrolls only over the page; instant JS deltas, no
  wheel animation. Real wheel input keeps Chromium's native scroll animator.
  Chromium owns the page scrollbar.
- **Keyboard:** page input is `RAWKEYDOWN` + `CHAR` + `KEYUP` (text needs the
  separate `CHAR` leg). `Ctrl+R` / `Alt+Left` / `Alt+Right` stay app shortcuts.
  While the URL well edits, printable keys/backspace/Enter/Escape route to the
  draft. There is no `Ctrl+L`.
- **Mouse:** left click, double/triple-click word/paragraph selection, drag
  selection, native CEF wheel; CEF cursor shapes drive the OS cursor over the
  page. Right/middle click and a custom context menu are unwired.
- **Popups are denied entirely:** `window.open` / `target=_blank` does nothing;
  no native popup, no new tab, no navigation. Trace as
  `browser.popup_denied`.
- **Pixel path:** the OSR texture is `Rgba8Unorm`, **not** `Rgba8UnormSrgb`;
  iced renders into a non-sRGB target and an sRGB view decoded every midtone.
  `--force-color-profile=srgb` and a white CEF background keep the buffer
  aligned. Never render the same tab id twice in one frame.
- **Window geometry:** live browser cursor/page/panel/app-state are constructed
  with the known page viewport; no 800x600 live default is corrected later.
  Navigation calls `reset_for_page()` (recenter, keep the live viewport). Window
  size comes from `window::resize_events()`, not a creation-time `window::size()`.
- **Backdrop:** on alpha-capable backends the Browser draws a 55% black scrim
  behind the 16:9 card; on opaque backends it keeps the flat backdrop. Browser
  shares the one `ShellBackdrop` timeline with Home/Launcher.

## Tabs view

The tabs view is a headerless, compact card sized to its content: page card
width × 0.70, height from one card row + bookmark strip + footer island. Page
and tabs card rects interpolate on the same draw-time clock as the FLIP.

- **One horizontal row** of page-aspect cards in a themed horizontal
  `scrollable`. Slot 0 is always the plus card; tabs follow **newest first**. A
  tab is never reordered by being entered.
- The row reserves a 9 px scrollbar lane (6 px bar) so overflow never reflows
  the cards or bookmark strip. There is **no pagination and no L1/R1 paging**.
- **Closing a tab keeps the selected slot/index** (`focus_after_close`), not
  necessarily the same logical tab: the next card slides into the freed slot;
  closing the last card selects the new last; closing the final tab resets it to
  the default page and stays in the tabs view. A background close leaves focus
  untouched. Zero tabs are not allowed.
- **Cue ownership follows [navigation.md](navigation.md).** For tabs: every real
  close owns one `Action`; the final-tab reset owns one `Nav`. The domain
  `close_browser_tab` is silent and returns a `TabCloseOutcome`; the caller owns
  the cue. Boundary moves, empty bookmark menus, and no-op actions are silent.
  Plus-card/new-tab and bookmark navigation already cue from the open/navigate
  call, so their grid close is silent. Selecting a card cues at the FLIP start;
  the late activation is silent.
- **Focus:** D-pad and left stick move card focus through the shared
  `NavDispatcher` (per-pad `NavBank` + clamp-only `NavList`; MENU deadzone,
  repeat, neutral grace, arming). Right stick is excluded from focus. The grid's
  frame tick samples `InputHub::latest_reading` while nav is non-neutral, so a
  held stick repeats without waking the Browser edge filter. Cross opens, Square
  closes, Triangle bookmarks. Down enters the bookmark strip; Up returns to the
  row card that had focus. The bank arms when the entrance FLIP lands; a
  direction pressed during the FLIP is buffered.
- **No engine resize.** The FLIP overlay draws the tab's existing `FrameSlot`
  texture at an animating rect; card aspect equals the live page viewport.
  The overlay and card shell are sampled in `draw`, so each presented frame gets
  a new pose without rebuilding the tree. `GridTicker` requests display-rate
  redraws only; it does not publish layout messages.
- **Header** scales with the card during the transition and is drawn as a
  transformed layer, not clipped: iced's nested `with_layer` replaces the parent
  clip, so a plain clip would leak glyphs.
- Background cards show their last painted frame. Restored tabs stay dormant
  (`engine_attached == false`) until first activation; their cards show a
  title/URL placeholder. Each card has an overlaid bottom title footer with
  ellipsis; the footer is a Launcher-glass pill showing Open/Close/Bookmark/Back.
- **Bookmarks** are `bookmarks.json` entries matched by exact URL. The star is
  gold when the current URL is bookmarked, muted otherwise. Triangle on a
  focused bookmark removes it. Opening a bookmark creates a new active tab; it
  never replaces the current page.
- **No tab persistence across restarts.** URL-level history cannot faithfully
  reconstruct CEF's native navigation stack (scroll/form/JS/BFCache state and
  JS history semantics). Until the engine can persist/restore native history,
  the Browser starts fresh each run with the default page. `MAX_SAVED_TABS` in
  `src/browser/tabs.rs` remains the runtime open-tab cap.
- **Reduced motion** snaps between page and grid; the normal path uses
  `GridTicker` display-rate redraws without a global timer.

## System data input

Data input is a **system input method**, not Browser UI.
`src/ui/data_input/` + `src/app/data_input.rs` own a topmost, no-activate
overlay shared by two entry methods: controller keyboard and one-shot
dictation. The Browser ships no keyboard/dictation layout/gesture/mode code.

- `request_data_input(session, preset)`: `None` shows the ModeSelect chooser
  (Keyboard first); `Some(Keyboard/Dictation)` skips it. Callers never carry
  identity — the session trait (`DataInputSession`) is the only contract.
- Keyboard: D-pad moves focus, Cross types the focused key; Triangle
  backspace, Square symbols, Options enter. No Mic key: dictation is entered
  only from the chooser (or a direct preset).
- Dictation: one-shot, explicit candidate commit, Circle discards. A field
  commit dismisses the session (never loops back to the chooser); pre-commit
  Circle steps back to the chooser on field flows, dismisses on direct presets.
  Overlay cards are compact and centered (Home-like) with method icons.
- Home Apps exposes universal Keyboard/Dictation tiles with a buffered
  session by default: keystrokes accumulate in the on-card draft (the shell
  takes focus, so the game pauses), OK copies + closes + auto-pastes into
  the pre-shell app (captured when Home opened over it, usually a game),
  and Circle/PS/Esc drop the draft. Immediate delivery is an opt-in per
  game (R3 in-card toggle, managed in Home Settings → Text input): every
  key is sent to the game as a real keystroke instead, OK submits + closes
  with no auto-paste (the commit copy stays as a manual fallback), and
  exiting leaves already-typed text in place. Quiet/automated runs and
  non-Windows builds always buffer and never inject. No OS key injection
  beyond immediate keystrokes and the paste chord.
- Dictation installs from its own Home tile app menu (Triangle → Install /
  Cancel / Uninstall / Update / Info), not from Home Settings: one Install
  action runs two steps (engine runtime, then speech model) with step-labeled
  progress. Home open re-checks both loopback-or-builtin manifests; a newer
  runtime version or a different model id sets an update badge ("Update
  ready") and offers Update, which reinstalls both steps as one action.
  A ready Dictation tile launches the overlay; a missing one opens the menu.
  The sherpa STT backend is feature-gated (`speech`, default-on): slim builds
  keep install/manage UI, but recognition reports unavailability.
- The keyboard card is buffer + suggestions + grid with no header row.
  Keys sit on a normalized 12-column grid (Esc + letters + Bksp on row one,
  Shift + letters + `,` + Enter on row two, centered `z…!` on row three,
  `&123` + wide Space + `<` `>` on the bottom; symbols mirror with digits
  and `!…+` / `;…/` rows) with Lucide center icons and pad-binding badges
  on the action keys — no superscript digits. A slim universal-only footer
  carries the delivery mode chip + R3 flip hint. The
  overlay caret inserts/deletes at position (L1/R1 move it). Universal
  sessions label the confirm key **OK**
  (copy + close with a restorable clipboard fallback); field
  sessions keep **Enter**. Delivery is per app (`OskDelivery`,
  `domain/osk.rs`): universal defaults to Buffered — type into the buffer,
  OK commits (copy + auto-paste), Circle/PS/Esc drop the draft — with an
  Immediate opt-in per game (R3 toggle): every key is sent to the game as
  a real keystroke (`SendInput` Unicode/VK, first key restores the game to
  the foreground), OK submits (sends Return) + closes with no auto-paste
  (the commit copy stays as a manual fallback), and exits leave typed text
  in place. Flipping buffered→immediate parks the draft as a pinned
  suggestion chip (typing discards it, flipping back restores it);
  immediate mode omits the buffer row (the game is the display). Browser
  hosts stay Immediate (live edits); Launcher stays Buffered
  (draft + confirm). Quiet/automated runs and non-Windows always buffer
  and never inject OS input (headless QA keeps proving the buffer/trace
  contract). PS on a bare desktop parks the
  session instead of closing it; the next PS resumes it verbatim with
  topmost re-asserted (`data_input.suspend/resume`).
  A background page losing focus closes field
  sessions only — universal sessions survive (`page_blur` guard).
- DLC transfer plumbing (throttled download, SHA-256 verify, zip/tar.bz2
  extract, progress/error types) is shared in `src/dlc/`; engine
  (`src/browser/engine_install.rs`) and speech (`src/speech/install.rs`) keep
  only manifests, validation, versioned stores, and orchestration.
- Cross on a page text field requests the page host via the chooser;
  Triangle in the URL well requests the URL host the same way. Page-load
  autofocus and programmatic focus never open it.
- Real mouse/keyboard/IME/touch closes it; the key that closes it is handed to
  the focused host (Escape consumed). A mouse/pad/Home close cancels URL
  editing; keyboard/IME hand-off keeps it.
- Input is pull-model: `DataInputSurface` polls `DataInputSlot` and runs
  `NavBank`; the app only gets discrete move messages plus immediate taps. A
  resting pad does not repaint the overlay.
- Data input emits semantic output only and delegates to a consumer-provided
  `DataInputSession` (`src/app/data_input.rs`). Browser and Launcher own
  their session impls and close/handoff policy.
- Sessions carry a `DataInputContext` (field kind + STT hotwords) supplied at
  open. The Browser URL host passes spoken-domain hotwords from session
  history; page text stays plain. Hotwords bias on-device sherpa recognition
  only — nothing leaves the machine.
- Word-complete suggestions (`src/predict/`, ESDB lexicon + game-title
  overlay) render above the keyboard grid; selection/commit rules live in
  [navigation.md](navigation.md). No auto-insert, no trailing space.
- Do not make keys mouse-clickable. `osk.*` trace names and the
  `osk-shot-*.png` / `osk.screenshot` / `osk.open` QA strings are wire-stable
  for the existing scripts; new events use the `data_input.*` prefix
  (`data_input.delivery.flip`, `data_input.universal.send`; `osk.open`
  carries `delivery` + `exe`).

### Page IME

- `ui::input_method::ime_bridge` enables the platform IME while the page owns
  text input (not URL editing, not an automated session).
- `iced::Event::InputMethod` routes to `on_browser_ime`: preedit →
  `EngineCommand::ImeSetComposition`; empty preedit/closed →
  `ImeCancelComposition`; commit → composition + finish.
- CEF 156's `ImeCommitText` did not insert text in the observed runtime, so
  commit uses `ImeSetComposition` + `ImeFinishComposition` with an invalid
  replacement range (`u32::MAX..u32::MAX`) meaning "current selection".
- Composition underlines are a single full-text span; candidate-window polish
  is intentionally minimal. Text fields inside iframes are top-document only;
  use the manual data-input toggle there.
- Deferred: clipboard history, alternate layouts, pretty key art, and native
  data-input/touch-keyboard integration. (Word-complete suggestions shipped;
  next-word prediction remains future work.)

## Security

`src/browser/security/` (compiled with `cef-engine`) owns pure policy:

- **Permissions are deny-by-default.** Notifications, geolocation, media
  capture, clipboard, MIDI, and every other prompt are denied without UI. No
  per-site grant in v1.
- **Cross-site top-level navigation without a user gesture prompts.** The
  interstitial shows destination + source, defaults to **Stay**, and requires a
  deliberate **Continue**. Same-site and user-gesture navigations proceed unless
  the destination is on the hard denylist or matches a remembered block.
- **One shared engine, no per-request UI.** `adblock-rust` is loaded once at
  engine start and shared by every tab. No telemetry; filter lists come only
  from published HTTPS URLs. Blocked/denied events go to the local trace lane,
  sampled.
- **Blocked destinations are not restorable** (no tab persistence). Remembered
  block decisions live in `browser_prefs.json`, match the registrable domain,
  are capped/dropped oldest-first, and corrupt files fall back to defaults.
- **Do not** add a second popup/window, a background webview, a DNS proxy, or an
  IPC process for filtering. Keep the filter in the existing engine process.
- Phase 3 (cosmetic filtering, HTTPS list updater, saved-decision management UI,
  safe-browsing feed) is deferred; see
  [browser-security-phase3.md](../work/browser-security-phase3.md).

## Engine build and DLC

- `cef-engine` is the default feature. Windows uses the static MSVC CRT via
  `.cargo/config.toml` because `libcef_dll_wrapper` is `/MT`. CEF needs CMake +
  Ninja on `PATH`; its distribution downloads to `OUT_DIR` (~427 MB; `CEF_PATH`
  shares it).
- The exe delay-loads `libcef.dll` via `build.rs`, so an install with no engine
  starts; the Home catalog installs the engine and attaches it in-process
  without a restart.
- Local DLC installs are versioned (`cef-engine-<stamp>` +
  `cef-engine.current`) and carry `engine.json` (version, CEF/Chromium versions,
  changelog, size). Uninstall drops the pointer and defers cleanup of the
  still-mapped directory to the next boot. Reinstall writes a new versioned
  directory, so it never renames onto a locked `cef-engine\`.
- Home checks `SDSC_CEF_DLC_MANIFEST_URL` on open for version/changelog/update
  state. Install/update is cancellable; an in-place update takes effect after
  restart. `SDSC_MSIX_ENGINE_DIR` mocks the optional package.
- Packaging: main MSIX stays lean; `BrowserEngine.AppxManifest.xml` +
  `pack-msix.ps1 -CefDir` emit the optional package. Standalone/portable
  packages are **exe-only**; the engine installs into the
  `%APPDATA%\sdsc-utils` DLC store. The resolver searches `CEF_PATH`, the
  optional package, the APPDATA store, a legacy `cef\` sidecar, then the debug
  build dir.
- Speech DLC mirrors the same shape under `%APPDATA%\sdsc-utils\lib\sherpa\`
  (versioned `runtimes/`, `models/`, `current-*` pointers, Home Settings
  install/manage): sherpa-onnx runtime tarball (pinned SHA-256) and the
  Zipformer model file set (per-file HF SHA-256). See
  [onnx-pivot.md](../work/onnx-pivot.md).

## Known gaps

- CEF sandbox is **off** in the dev backend (`no_sandbox = 1`); enabling it
  needs the Windows bootstrap/helper path.
- Accelerated OSR is not wired; L1 CPU `OnPaint` only. `OnAcceleratedPaint`
  shared-texture import is the L2 step.
- macOS/Linux CEF backend is untested.
- CEF paints do not wake the UI; an idle page can present at ~2–3 Hz. This is
  the open BF-1 item in
  [browser-frame-shell-reveal.md](../work/browser-frame-shell-reveal.md).
- The warm shell can briefly composite a settled frame before the entrance;
  RV-2 in the same work note.
- Store API optional-package install still needs assigned Store IDs.

## Diagnostics

Start with [logs.md](../reference/logs.md); resolve paths with
`python scripts/logs.py paths`.

- **Live cursor docking** is in `app.log` as `cursor dock <before> -> <after>`
  (target id/kind/rect, stick, scroll, position). Page autofocus also emits
  `ui-diag: browser autofocus dock <id>` (debug).
- **Click-missed reports:** R3 writes an `ISSUE-FLAG` bundle (cursor, dock,
  nearest targets, last click). F10/Diagnostics saves
  `shot saved ... dock=... blend=... rect=...` under `<data>/shots/` in debug.
- **Trace:** `browser.jsonl` has browser events plus live `cursor.dock`
  (from/to ids, position, stick); `engine.jsonl` has CEF
  address/load/history/cursor-shape. `cursor.jump`/`cursor.frame` are
  debug/replay-only.
- Search the live tokens with `python scripts/logs.py find "cursor dock"` or
  `python scripts/logs.py find --source trace --event "cursor.dock"`.

## Verification

```bash
python scripts/qa_browser_visual.py      # page render smoke test
python scripts/qa_browser_grid.py        # plus card, row, star, bookmarks
python scripts/qa_browser_grid_scroll.py # scroll into view, focus carry-over
python scripts/qa_browser_input.py       # synthetic text/key/mouse/IME
python scripts/qa_browser_actions.py     # Back/Forward/Reload
python scripts/qa_browser_popup.py       # popup denial
python scripts/qa_browser_flows.py       # search/click/back/URL/Circle
python scripts/qa_browser_cursor.py      # D-pad flights, cursor clock
python scripts/qa_osk_visual.py          # full-width input card + focus
```

All are offscreen/quiet with real input locked; inspect the PNGs they print.

Known coverage gap: `close_outcome_resets_the_final_tab_and_keeps_a_next_for_others`
covers the final-tab `ResetDefault` outcome and `qa_browser_grid.py` asserts one
cue for real closes, but the final reset's actual navigation to
`BROWSER_DEFAULT_URL` is not asserted end-to-end.

## Do not regress

- In-process Browser; no IPC process, no second UI/GPU stack.
- CEF OSR pixel path, `Rgba8Unorm`, stable `FrameSlot` texture, no per-frame
  image handles.
- Tabs view: newest-first, plus card first, no pagination, reserved scrollbar
  lane, focus-index carry-over, one cue per close, Circle persistence.
- Page cursor/docking/D-pad/IME stays with the Browser; data input stays a system
  service.
- Security: deny-by-default, cross-site interstitial, blocked URLs never
  restored, one shared filter engine.
- Popups denied; L1/R1/Options tap-only in page mode.
- Warm HWND, one shell backdrop, no global frame timer for Browser paints.
