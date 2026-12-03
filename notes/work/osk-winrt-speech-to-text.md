# OSK WinRT speech-to-text

**Status:** in progress · **Last verified:** 2026-12-04
**When to read:** adding controller-driven dictation/speech-to-text to the system OSK, or evaluating Windows-native STT options.
**Contracts:** [browser.md](../agent/browser.md), [shell.md](../agent/shell.md), [navigation.md](../agent/navigation.md), [testing.md](../agent/testing.md)

## Problem

The system OSK is controller-first and currently limited to QWERTY/symbol key
input. Users can type into Browser page fields, the Browser URL well, and
Launcher manual-add fields, but there is no speech-to-text path. For
living-room/controller use, dictation is a natural input method.

This work order proposes a Windows-native WinRT speech-to-text implementation
for the OSK.

## Recommendation

Implement STT as an OSK capability backed by Windows WinRT speech recognition,
preferably `Windows.Media.SpeechRecognition` with a headless/continuous
recognition session. Do not use a focus-taking system dictation UI as the
primary path.

This is the best native fit for the current app: Windows-first, already using
the `windows` crate, no telemetry/local-data posture, and an OSK that is a
no-activate overlay.

## Current progress

- Landed on `browser/osk-stt`: OSK Mic bottom-row key + toggle, dictation status UI, app speech event wiring, platform speech module, and bulk CEF IME commit for multi-char browser page text.
- Windows `Windows.Media.SpeechRecognition` continuous backend compiles behind `cfg(windows)`; emits hypothesis/result/error/stopped events. Real-device QA still needed.
- Debug/CI mock: `SDSC_MOCK_STT_TEXT` (optional `SDSC_MOCK_STT_DELAY_MS`, `SDSC_MOCK_STT_ERROR`) makes `platform::speech::start()` emit a deterministic mock session; debug replay `osk.dictation` injects events at app level. No VB-CABLE/virtual mic driver needed for CI.
- Added microphone `DeviceCapability` to `packaging/AppxManifest.xml`.
- Remaining: real-device/permission/error QA, hypothesis display policy, OSK QA script updates, contract/doc updates when behavior lands, full CI.

## Dependencies / prerequisites

- **OSK text-input decoupling is landed.** OSK emits semantic output and
  delegates to a consumer-provided `OskSession` (`src/app/osk.rs`; see the OSK
  section in [browser.md](../agent/browser.md)). STT should emit text through the
  same session path as normal OSK typing, not add target-specific branches.
- **Microphone capability / privacy UX.** MSIX packaging will need microphone
  capability. The app must handle permission denied, privacy settings disabled,
  unsupported language, no microphone, and recognizer unavailable states.
- **Windows feature additions.** The `windows` crate will likely need WinRT
  speech features (e.g. `Media_SpeechRecognition`, possibly `Globalization` and
  related media/capture features depending on implementation). Keep additions
  target-scoped and minimal.

## Proposed UX

- Add an explicit OSK dictation affordance. Because face buttons are already
  assigned (`Cross/ Triangle/ Square/ Options/ Circle`), the affordance should
  be controller-discoverable without overloading existing semantics. Candidates:
  - a dedicated focusable OSK key (e.g. Mic/Dictate in the bottom row), or
  - a shoulder button with hint text, if layout space is constrained.
- Show clear OSK-local state: idle, listening, processing, error/unavailable.
- Dictation is intentional: user starts/stops it; do not auto-start from focus.
- While listening, OSK remains the same no-activate overlay and keeps normal
  close/cancel rules.
- Partial hypotheses may be shown in the OSK UI, but only final recognized text
  should be committed to the active text host unless a careful preview model is
  designed.

## Proposed architecture

1. **Recognition worker/subscription.**
   - Run WinRT speech recognition off the UI path; communicate by messages/events.
   - Never block the iced/UI executor.
   - Own recognizer lifecycle: start, stop, cancel, dispose, session reset.

2. **OSK speech state.**
   - Extend OSK state with dictation status, last error, optional hypothesis.
   - Keep it UI/system state, not consumer-specific text routing.

3. **Text commit path.**
   - Final transcript commits through the same OSK text-output/host contract as
     typed keys.
   - Browser page host should support bulk text commit. Existing CEF IME
     composition+finish behavior is a likely candidate; avoid one synthetic key
     event per character for long phrases.
   - Browser URL and Launcher text hosts append to their draft/string buffers.

4. **Lifecycle rules.**
   - Stop/cancel recognition on OSK close, target change, shell hide, app exit,
     or explicit user stop.
   - Do not leave microphone capture active while OSK is hidden.
   - Handle recognizer errors by surfacing a non-blocking OSK status and
     returning to idle.

## Affected areas

- `src/ui/osk/mod.rs`, `src/ui/osk/qwerty.rs`, `src/ui/osk/surface.rs` — mic
  affordance, hint, status display.
- `src/app/osk.rs` — dictation commands/events, lifecycle, routing to host
  contract.
- `src/app/mod.rs` — message/subscription wiring if needed.
- `src/platform/` or a dedicated OSK speech module — WinRT recognizer wrapper,
  Windows-only capability checks.
- `packaging/*.appxmanifest` — microphone capability.
- `Cargo.toml` — Windows crate feature additions.
- `notes/agent/browser.md` / relevant contracts — update only when behavior lands.

## Alternatives considered

| Option | Verdict | Reason |
|---|---|---|
| WinRT `Windows.Media.SpeechRecognition` | Recommended | Native Windows fit, no extra model distribution, can be headless. |
| Programmatic Win+H / system voice typing | Rejected as primary | No clean public API; focus/system UI conflicts with no-activate OSK. |
| Local/offline model (Whisper/Vosk) | Deferred option | Better offline/privacy control, but much larger distribution/runtime cost. |
| Cloud STT API | Rejected by default | Conflicts with current no-telemetry/local-data posture unless explicit opt-in. |
| CEF/Web Speech only | Not sufficient | Browser-page only; does not solve OSK/system text targets. |

## Documentation requirements

- Update `notes/agent/browser.md`, `notes/agent/shell.md`, or other affected
  contracts when STT behavior lands; document the actual supported behavior,
  permissions, fallback/error states, and any new OSK controls.
- Update `AGENTS.md` and codebase map entries if new modules/files own the speech
  worker or OSK speech state.
- Update packaging/install notes if microphone capability or Windows feature
  requirements change.
- Keep this work note current while in progress, and delete/move durable rules
  into contracts when the work lands. Run `python scripts/check_docs.py` after
  doc/path/symbol changes.

## Verification

- Unit tests for OSK dictation state transitions and host commit routing.
- Windows-only integration/manual QA for mic permission granted/denied, no mic,
  offline/online speech availability, recognizer errors, and cancel/close
  behavior.
- `python scripts/qa_osk_visual.py` updated/extended for mic affordance and
  listening state visuals.
- Browser page dictation into a focused text field; URL well dictation; Launcher
  manual-add dictation.
- Confirm no microphone capture remains after OSK hide/close/shell dismiss.
- `bash scripts/ci.sh` before landing code.
- `python scripts/check_docs.py` before landing code/docs.

## Risks

- **WinRT desktop threading/activation quirks.** SpeechRecognizer APIs may have
  COM/WinRT threading expectations; isolate behind a small Windows-only wrapper.
- **Privacy settings and OS speech availability.** Online speech recognition or
  language components may be unavailable. Provide clear idle/error states, not
  silent failure.
- **No-activate/focus conflicts.** Do not use default system speech UI if it
  steals focus from the Browser/Launcher host.
- **Long-text insertion behavior.** Browser page insertion must preserve caret
  behavior and avoid flooding CEF with per-character key events.
- **Product/privacy scope creep.** Cloud fallback or telemetry would change the
  app's privacy posture; keep out of scope unless separately decided.