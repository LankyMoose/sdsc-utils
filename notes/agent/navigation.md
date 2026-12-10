# Navigation and feedback — current contract

**Status:** current · **Last verified:** 2026-12-10 (12-col Esc/Shift/caret grid, L2/R2 buttons, uncommitted)
**When to read:** adding or changing controller focus movement, list bounds,
menu/dropdown behavior, held-stick repeat, or UI sound/haptic cue ownership.
**Owns:** `src/domain/navigation.rs`, `src/domain/pad.rs`
(`NavStepper`/`NavBank`/`PadActionGate`), `src/app/actions.rs`, and the
surface reducers that call them.
**Work-order history:** removed after landing; see git history for the
navigation-dispatcher and refresh work orders.

## The rules

1. **No navigation list wraps.** Default `Wrap::Never`; clamp at the ends.
   Applies to Home tiles/actions/dock/settings, Browser tabs/bookmarks,
   Launcher selector menus, and every future list. The Games strip keeps its
   linear skip/scroll logic.
2. **Rejected input is silent.** If a direction cannot move focus, or an action
   cannot run, consume it with no sound and no haptic.
3. **One accepted move/action, one cue.** Exactly one `play_ui_cue`, with the
   pad that produced the input.
4. **Cue is an outcome, not a call-site side effect.** Domain operations
   (`close_browser_tab`, `navigate_browser_to`, bookmark mutation) are silent
   state transitions. The dispatcher/surface returns the cue.
5. **Held analog is sampled, not inferred from edges.** The active surface
   ticks a `NavStepper` from the latest `InputHub` snapshot on its frame clock.
   Edges remain for taps and PS. `browser_listening` may filter the cursor path;
   it must not starve list navigation.
6. **One dispatcher per active surface.** Per-surface `NavStepper`/`NavBank`
   fields are implementation details behind the dispatcher.
7. **Action validity is explicit.** `try_action` returns accepted/rejected;
   rejected actions produce no cue and no fallthrough.
8. **The rules live in tests.** No-wrap boundaries, no-cue rejection, exactly one
   close cue, held-stick repeat, and duplicate-tap delivery are covered.

## Shape

```text
NavList      { id, focus, len, axis, wrap: Wrap::Never, enabled }
NavSurface   { lists, focused, try_move(dir), try_action(button), scroll(delta) }
MoveOutcome  { Moved { cue }, Rejected }
ActionOutcome{ Accepted { cue }, Rejected }
NavEffect    { focus, scroll, cue, task }
NavDispatcher{ per-pad NavBank, arming, active surface, snapshot tick }
```

The dispatcher owns:

- per-pad bank/arming and the shared menu profile,
- snapshot/frame ticking for held analog,
- move/action validity and wrap policy,
- the single `play_ui_cue` call and haptic pad selection,
- converting outcomes into app tasks/scroll operations.

Surfaces provide list state and mutations. They do **not** call `play_ui_cue`
and do not inspect raw `NavAction` to decide feedback. Route outcomes through
`App::apply_move_outcome` / `apply_action_outcome` / `apply_nav_cue`.

## Input feel

Preserve `NavBank` feel unless a deliberate tuning change is requested:

- MENU profile: per-axis deadzone `0.9` + residual `0.15`, 280 ms initial
  repeat, 90 ms repeat, 100 ms neutral grace, axis lock, per-pad arming.
- D-pad profile: immediate press + repeat schedule. Browser D-pad jumps use
  180 ms repeat so a held direction lands each 150 ms nudge instead of
  retargeting mid-flight.
- Cursor/scroll profiles stay soft/proportional; they do not emit per-step
  cues.
- First non-resting pad wins per tick/half; do not send duplicate text or
  actions from two pads.
- Analog repeat comes from the snapshot on the surface's own frame tick. Do not
  flood the edge stream to make a held stick repeat.
- Taps/PS remain source-side edges. `PadActionGate` handles edge-level
  dedupe/latch; PS is release-only (`ChordReleaseDetector` +
  `consume_ps_release`).

## Surface coverage

| Surface | List(s) | Notes |
|---|---|---|
| Home | Tiles, app actions, controller dock, settings rows/dropdowns | Clamp-only; settings holds; reduced motion. |
| Browser tabs | Tab row (plus + tabs), bookmark strip | Horizontal row + bookmark list; Down/Up are graph edges. |
| Browser bookmark strip | Bookmarks | Triangle removes; opening creates a new tab. |
| Launcher | Games strip, selector menus, settings drawer | Games strip keeps linear skip/scroll; selectors use `NavList`. |
| Data input | ModeSelect chooser, key grid + suggestion strip, dictation rows | Pull-model `DataInputSurface` + `DataInputSlot`; menu profile. See below. |
| Settings/Configure | Mouse/keyboard only | No pad navigation in the current contract. |

### Data-input text field, suggestion strip, and chooser

The keyboard card shows the committed buffer in a text field above the
suggestion strip (typed context with a `<` `>` caret, placeholder when
empty), then a normalized 12-column key grid with no header row and no
superscript digits. Alpha row one is `Esc | q w e r t y u i o p | Bksp`;
row two is `Shift | a s d f g h j k l , | Enter`; row three centers
`z x c v b n m . ? !`; the bottom row is `&123 | Space | < | >`. Symbol
row one is `Esc | 1 2 3 4 5 6 7 8 9 0 | Bksp`; row two is
`! @ # $ ^ & _ - = + | Enter` (leading gap); row three centers
`; : ( ) ' " < > * /`; the bottom row matches alpha. Special keys show a
Lucide center icon (delete, arrow-big-up-dash, menu) with the pad binding
as a top-right badge: ○ Esc, □ Bksp, L3 Shift, ≡/Options Enter, L2 layer,
△ Space, L1/R1 caret. There is no footer hint row. Shift (L3 or the key)
arms one-shot caps for the next typed letter, then clears; field and
universal sessions behave the same. The overlay caret inserts/deletes at
position; L1/R1 and the on-screen `<` `>` keys move it (CEF page fields
mirror with ArrowLeft/Right). Universal sessions label the Enter key
**OK** (copy + close + auto-paste); field sessions keep **Enter** (submit
to the host). OK is the only universal commit path: Circle, Esc, PS,
and physical keys dismiss and drop the draft (dictation cancel discards
only the unconfirmed candidate, as in field flows). A background
page losing focus never dismisses a universal
session (`page_blur` guard); field flows still close on blur.

Word-complete suggestions (`src/predict/`: ESDB lexicon + recency-ordered game-title overlay) render above the QWERTY grid while the trailing word has completions. Same clamp-only, cue-on-accept rules as every list.

- **Up** from the top grid row enters the strip (nearest cell); **Left/Right** move with clamp-only bounds (silent at the ends); **Down** returns to the grid; **Up** while in the strip is a silent no-op.
- **Cross** inserts only the completion remainder through the normal text path (`osk.predict.commit`, wire-stable trace name); **Circle** steps back to the ModeSelect chooser on field flows and dismisses (draft dropped) on universal flows. No auto-insert, no trailing space; the strip hides when the word is complete.
- Rejected/no-op moves are silent; accepted moves and the commit own exactly one cue each. `osk.predict.suggest` traces only when suggestions exist.
- ModeSelect moves (Up/Down between Keyboard/Dictation) and activation (Cross) follow the same one-cue rule; Left/Right are silent no-ops.

## Cue ownership


- **Action** = an accepted commit that changes screen/app/tab state: launch from
  Home, activate/open a tab or bookmark, close a tab, close Browser/Launcher to
  Home, close Home settings.
- **Nav** = focus movement/scroll, or dismissing a transient in-screen overlay
  (dropdown/menu) that leaves the screen active.
- Exactly one cue per accepted operation; rejected/no-op paths are silent.
- Browser tab close: a real close owns one `Action`; the final-tab reset owns one
  `Nav`. The domain close is silent and returns `TabCloseOutcome`.
- Plus-card/new-tab and bookmark navigation already cue from the open/navigate
  call, so their grid close is silent.
- Selecting a tab card cues at the FLIP start; the late activation is silent.
- Do not add a second cue at a delayed transition completion.

## Verification

- Unit tests in `src/domain/navigation.rs` / `src/domain/pad.rs`: no-wrap
  boundaries, silent rejection, one-cue, held-stick repeat, duplicate taps.
- Browser grid QA asserts exactly one close cue:
  `python scripts/qa_browser_grid.py`.
- Home/Launcher visual QA after focus/selection changes:
  `python scripts/qa_home_visual.py`, `python scripts/qa_browser_grid_scroll.py`.
- Idle redraw QA after clock changes:
  `python scripts/qa_idle_redraw.py --scenario osk --assert`.

## Diagnostics

Start with [logs.md](../reference/logs.md). Focus/routing detail is in
`input.jsonl` (`pad.route`, `pad.action`, `pad.gated`, `pad.gap`) and cue output
is in `app.log` (`ui-diag: ui cue kind=`, `ui-diag: pad owner=`). Search a flow
with `python scripts/logs.py flow <id>`; resolve paths with
`python scripts/logs.py paths`.

## Do not regress

- No `rem_euclid` or re-enabled wrapping.
- No direct `play_ui_cue` in a shell reducer.
- No second move cue or cue on rejected input.
- Preserve MENU deadzone/repeat/neutral grace/arming.
- Preserve source-side taps, `PadActionGate` sequencing/latch, and
  one-tap-per-frame behavior.
- Preserve PS release-only semantics.
- Preserve Browser tabs FLIP, newest-first order, reserved scrollbar lane,
  focus carry-over, and Circle persistence.
- Do not widen the Browser edge filter to compensate for held-stick repeat.
