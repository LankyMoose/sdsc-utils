# Browser target clip — YouTube snap failure

**Status:** implemented, YouTube verified · **Last verified:** 2026-12-02 (`8b8ee34`)
**When to read:** YouTube (or similar apps with a zero-height/root-scrolled
document) shows no cursor snap targets, while other tabs snap normally.
**Contracts:** [browser.md](../agent/browser.md), [testing.md](../agent/testing.md).
**Related:** [browser-engine.md](../reference/browser-engine.md).

## Problem

In session `1795990715716`, YouTube could not snap to anything while the
wealthyexile stash tab worked. The R3 issue flag on the YouTube watch page
reported `wells=0` (zero focusables) at 12:37:58. Google was also reported as
frozen, but that was not reproduced and is tracked separately below.

## Findings

- YouTube uses a root-scrolled document: `<body>` has `height:0` and
  `overflow-y: scroll/auto`, while `<html>` stays `overflow:visible`.
  Body overflow propagates to the viewport; the body itself is not a local
  clip box.
- `dom.rs::clipRect` walks every `overflow != visible` ancestor and intersects
  against that ancestor's `getClientRects()` box. It therefore clips every
  target against body's 0-height box and rejects all of them.
- Controlled fixtures confirm the predicate is overflow, not height alone:
  - `body{height:0;overflow:visible}` → targets preserved.
  - `body{height:0;overflow:hidden|auto}` with `<html>` visible → all targets
    rejected, even though `elementFromPoint` still hits them.
  - Normal-size `overflow:hidden` body, or an inner `overflow:hidden` wrapper →
    clipping works correctly.
- YouTube pages at 1920×1080: zero targets. The clip census points at body:
  home 51/51, results 110/110, watch 126/154 (the other 28 are a real inner
  `#items` auto-scroller).
- A root-viewport variant of `clipRect` restores targets: home 0→50,
  results 0→86, watch 0→61. Inner `overflow:hidden` clipping still works.

Hit testing (`elementFromPoint`/CDP) confirmed the current target list drops
real elements: 49/77/67 hittable interactive elements on YouTube
home/results/watch. This is diagnostic only; per-target/per-frame hit testing
is far too expensive for the runtime path.

## Decided fix path

1. In `clipRect`, treat `html`/`body` as the root scroller: clip against the
   viewport, not the element's own client rect. Do not treat propagated body
   overflow as a local clip.
2. Keep inner `overflow:hidden|auto|scroll` clipping unchanged; hidden menus
   and scrollers must still be excluded.
3. Add regression fixtures:
   - `html{overflow:visible} body{height:0;overflow:hidden|auto}` with a
     visible link/button → must be returned.
   - inner `overflow:hidden` wrapper with a positioned child outside its box →
     must still be excluded.
   - YouTube home/results/watch → non-empty target set.
4. Verify snapping, D-pad jumps, and links on YouTube; confirm stash is
   unchanged.

IntersectionObserver was considered for cheaper visibility checks. It can help
with geometric intersection, but it does not cover `visibility`/`opacity` or
z-order, and it adds async cache/invalidation complexity. The current query is
6–20 ms per pull in desktop Chromium, with visibility/clip only a few ms, so IO
is deferred as a possible later optimization, not part of this fix.

## Debugging / testing via CDP

For real CEF ground truth, use a temporary debug-only remote-debugging port:

```rust
#[cfg(debug_assertions)]
if let Ok(port) = std::env::var("SDSC_CEF_DEBUG_PORT") {
    settings.remote_debugging_port = port.parse().unwrap_or(0);
}
```

in `initialize_cef`. The `cef 156.7.0` binding exposes
`Settings.remote_debugging_port`; no CLI/child-process plumbing is needed.
Launch the normal offscreen replay with `SDSC_CEF_DEBUG_PORT=9222`, connect via
`http://127.0.0.1:9222` (or Playwright `connectOverCDP`), and inspect:

- `Runtime.evaluate` — body/html boxes, computed overflow,
  `document.scrollingElement`, `document.visibilityState`, `wasDiscarded`,
  and the app's `window.__sdsc_ax` cache.
- `DOM.getNodeForLocation` — Blink hit test at points the app reports empty.
- `DOMSnapshot.captureSnapshot` — layout/paint tree and clip state.
- `Overlay.highlightNode` / `Page.captureScreenshot` — visual confirmation.
- `Page.addScriptToEvaluateOnNewDocument` — early `freeze`/`resume`/
  `visibilitychange` listeners for the Google background-tab question.

Caveats: DevTools attachment can disable BFCache/freezing and mask the Google
symptom; install passive listeners before load and attach after the state is
reproduced. The endpoint is unauthenticated — localhost only, debug builds
only, and remove the hook after the investigation.

## Implementation

- `src/browser/dom.rs`: `clipRect` treats `document.documentElement`/`document.body` as the root scroller and clips against the viewport (`vw`/`vh`) instead of the element's own client rect. Inner overflow clipping unchanged.
- `src/browser/dom.rs` tests: added `clip_walk_treats_html_body_as_viewport_scroller`.
- `scripts/fixtures/browser_snap_clip/`: local regression fixtures for root-scroller body (`overflow:auto`/`hidden`) and inner `overflow:hidden` wrapper.
- `src/browser/cef_backend.rs`: kept debug-only `SDSC_CEF_DEBUG_PORT` env hook behind `cfg(debug_assertions)` for future CDP investigations (per request).
- Verification: `bash scripts/ci.sh` passed (fmt, clippy, test, build, release clippy/build). User verified YouTube is working well.

## Open questions

- Google tab "frozen": not reproduced in a clean replay; check page lifecycle
  (`freeze`/`resume`, visibility, discard) and background duration.
- `EngineEvent::A11yTree` and `FocusChanged` currently ignore `tab` and apply to
  the active panel. A delayed result from another tab can overwrite targets or
  dock the cursor against the wrong document. Likely worth fixing separately.
