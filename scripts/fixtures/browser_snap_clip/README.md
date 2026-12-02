# Browser snap-clip regression fixtures

Local fixtures for `notes/work/browser-youtube-snap-clip.md`.

- `root_scroller_body.html` - `html{overflow:visible} body{height:0;overflow-y:auto}`; visible link/button must be snap targets.
- `root_scroller_body_hidden.html` - same with `body{overflow:hidden}`; visible link must be a snap target.
- `inner_overflow_hidden.html` - positioned child outside an inner `overflow:hidden` wrapper must remain excluded.

Live smoke (manual): YouTube home/results/watch should report a non-empty snap target set.
