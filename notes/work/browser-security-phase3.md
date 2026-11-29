# Browser security phase 3 — deferred work

**Status:** deferred · **Last verified:** 2026-11-30 (`ea74ac7`)
**When to read:** before implementing cosmetic filtering, filter-list updates,
saved-decision management, or safe-browsing/reputation.
**Contract:** [browser.md](../agent/browser.md) (deny-by-default, nav guard,
adblock, persistence rules).

Phase 1 (permissions, cross-site navigation guard) and phase 2
(`adblock-rust` network filtering) are landed. Do not re-litigate those.

## Deferred scope

- Cosmetic filtering: specific CSS before DOM, generic class/id hiding after
  load, procedural operators, scriptlets, DOM collapse for blocked resources.
- HTTPS list updater with version/checksum, differential updates, and a
  “last updated” UI.
- Saved-prefs management UI (view/remove remembered navigation decisions),
  per-site filter disable, and clear-site-data for blocked origins.
- Safe-browsing/reputation feed.
