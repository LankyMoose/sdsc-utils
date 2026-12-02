#!/usr/bin/env python3
"""QA: browser cursor hover should persist across tabs-view round-trip.

Expected behavior:
  1. Cursor hovers an element at top of page; :hover state applies.
  2. User presses Circle to return to the tabs view.
  3. User presses Cross to re-enter the page view.
  4. The previously hovered element maintains its hovered state.

On grid close the Browser page mouse_area remounts; in real use iced fires
on_move for the OS pointer over that area. The app must not let that spurious
remount move steal the restored gamepad cursor hover. Offscreen QA has no OS
pointer, so we simulate the remount on_move with a synthetic mouse.move replay
action.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import qa_offscreen
import qa_png

ROOT = Path(__file__).resolve().parent.parent

# Three hoverable boxes at the top of the page. Default is neutral gray;
# :hover turns each box red/blue/green. The QA docks on the red box.
PAGE = """<!doctype html>
<html><head><meta charset="utf-8"><title>hover persist qa</title>
<style>
  html, body { margin:0; width:100%; height:100%; background:#f4f1ea; }
  .box {
    position:absolute; top:40px; width:120px; height:70px;
    border-radius:8px; background:#7f8c8d; color:#fff;
    font:24px/70px sans-serif; text-align:center; user-select:none;
  }
  #r { left:60px; }
  #g { left:220px; }
  #b { left:380px; }
  #r:hover { background:#e74c3c; }
  #g:hover { background:#27ae60; }
  #b:hover { background:#3498db; }
</style></head>
<body>
  <div id="r" class="box">R</div>
  <div id="g" class="box">G</div>
  <div id="b" class="box">B</div>
</body></html>
"""

# Red box center in page-viewport coordinates.
HOVER_X = 120.0
HOVER_Y = 75.0
# Red box bounds in page-viewport coordinates (for pixel sampling).
RED_BOX = (60, 40, 120, 70)  # x, y, w, h

RED_HOVER = (231, 76, 60)
GRAY_DEFAULT = (127, 140, 141)
CREAM_BG = (244, 241, 234)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument("--keep", action="store_true", help="keep app running")
    parser.add_argument("--timeout", type=float, default=90.0)
    return parser.parse_args()


def browser_page_rect(width: int, height: int) -> tuple[int, int, int, int]:
    """Browser page rect in window screenshot coordinates.

    Mirrors the standalone Browser card layout: 50px outer breather, 16:9
    height-driven card, 4px card padding, 45px header above the page.
    """
    outer = 50.0
    card_pad = 4.0
    header = 45.0
    avail_w = max(width - 2 * outer, 320.0)
    avail_h = max(height - 2 * outer, 240.0)
    card_h = avail_h
    card_w = card_h * 16 / 9
    if card_w > avail_w:
        card_w = avail_w
        card_h = card_w * 9 / 16
    page_w = round(card_w - 2 * card_pad)
    page_h = round(card_h - 2 * card_pad - header)
    card_x = (width - round(card_w)) / 2
    card_y = (height - round(card_h)) / 2
    return (
        int(card_x + card_pad),
        int(card_y + card_pad + header),
        int(page_w),
        int(page_h),
    )


def page_to_shot(
    page_rect: tuple[int, int, int, int], px: float, py: float
) -> tuple[int, int]:
    x, y, _w, _h = page_rect
    return int(x + px), int(y + py)


def sample_box(
    rgba: bytes,
    shot_w: int,
    page_rect: tuple[int, int, int, int],
    box: tuple[int, int, int, int],
) -> dict[tuple[int, int, int], int]:
    bx, by, bw, bh = box
    counts: dict[tuple[int, int, int], int] = {}
    # Sample interior, avoiding border/radius edges.
    for yy in range(by + 8, by + bh - 8, 2):
        for xx in range(bx + 8, bx + bw - 8, 2):
            sx, sy = page_to_shot(page_rect, xx, yy)
            c = qa_png.pixel(rgba, shot_w, sx, sy)
            counts[c] = counts.get(c, 0) + 1
    return counts


def near(color: tuple[int, int, int], want: tuple[int, int, int], slop: int = 28) -> bool:
    return all(abs(a - b) <= slop for a, b in zip(color, want))


def has_color(
    counts: dict[tuple[int, int, int], int],
    want: tuple[int, int, int],
    slop: int = 28,
    minimum: int = 8,
) -> bool:
    return sum(n for c, n in counts.items() if near(c, want, slop)) >= minimum


def dominant(counts: dict[tuple[int, int, int], int], top: int = 5) -> list[tuple[tuple[int, int, int], int]]:
    return sorted(counts.items(), key=lambda kv: -kv[1])[:top]


def write_actions(session: Path, actions: list[dict]) -> None:
    session.mkdir(parents=True, exist_ok=True)
    with (session / "actions.jsonl").open("w", encoding="utf-8") as out:
        for index, action in enumerate(actions, 1):
            out.write(
                json.dumps(
                    {
                        "kind": "action",
                        "flow": 1,
                        "seq": index,
                        "repro": action,
                        "requires": [],
                        "pre": {},
                    }
                )
                + "\n"
            )


def main() -> int:
    args = parse_args()
    exe = args.exe or ROOT / "target" / "debug" / "sdsc-utils.exe"
    if not exe.is_file():
        print(f"error: executable not found: {exe}", file=sys.stderr)
        return 2

    stamp = time.strftime("%Y%m%d-%H%M%S")
    session = Path(tempfile.gettempdir()) / "sdsc-browser-hover-persist-qa" / stamp
    session.mkdir(parents=True, exist_ok=True)
    page = session / "hover-persist.html"
    page.write_text(PAGE, encoding="utf-8")

    actions = [
        # Open the test page and let it settle.
        {"app": "browser", "action": "navigate", "params": {"url": page.as_uri()}},
        {"app": "browser", "action": "wait", "params": {}},
        # Dock the gamepad cursor onto the red box and give the cursor surface
        # a chance to send MouseMove to CEF so CSS :hover applies.
        {"app": "browser", "action": "cursor.dock", "params": {"x": HOVER_X, "y": HOVER_Y}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "screenshot", "params": {}},
        # Circle on the page opens the tabs view; Cross on the focused tab
        # re-enters the page view.
        {"app": "browser", "action": "pad.tap", "params": {"button": "circle"}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "screenshot", "params": {}},
        {"app": "browser", "action": "pad.tap", "params": {"button": "cross"}},
        {"app": "browser", "action": "wait", "params": {}},
        # Simulate iced on_move when the page mouse_area remounts over the OS
        # pointer (no OS pointer exists in offscreen QA).
        {"app": "browser", "action": "mouse.move", "params": {"x": 10, "y": 10}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "screenshot", "params": {}},
    ]

    write_actions(session, actions)

    replay_root = Path(tempfile.gettempdir()) / "sdsc-replay"
    prefix = session.name
    before = set(replay_root.glob(f"{prefix}-*")) if replay_root.is_dir() else set()

    env = os.environ.copy()
    qa_offscreen.apply_env(env)
    print(f"session={session}")
    proc = subprocess.Popen(
        [str(exe), "--trace-replay", str(session), "--flow", "1"],
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    offscreen = qa_offscreen.watch(proc.pid)
    sandbox = None
    done = False
    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline and proc.poll() is None:
            if replay_root.is_dir():
                candidates = set(replay_root.glob(f"{prefix}-*")) - before
                if candidates:
                    sandbox = max(candidates, key=lambda p: p.stat().st_mtime_ns)
                    manifests = list(sandbox.glob("trace/session-*/manifest.jsonl"))
                    if manifests and '"replay.done"' in manifests[0].read_text(
                        encoding="utf-8", errors="replace"
                    ):
                        done = True
                        break
            time.sleep(0.5)
        if not done or sandbox is None:
            print("error: replay.done not observed before timeout", file=sys.stderr)
            return 1

        # Collect screenshots in order (hovered, tabs, returned).
        shots: list[Path] = []
        deadline = time.time() + 15
        while time.time() < deadline:
            shots = sorted(
                (sandbox / "shots").glob("shot-*.png"),
                key=lambda p: p.stat().st_mtime_ns,
            )
            if len(shots) >= 3:
                break
            time.sleep(0.25)
        if len(shots) < 3:
            print(f"error: expected 3 screenshots, found {len(shots)}", file=sys.stderr)
            return 1

        print(f"sandbox={sandbox}")
        names = ["hovered", "tabs", "returned"]
        for name, path in zip(names, shots[:3]):
            print(f"{name}={path}")

        # Analyze hovered and returned states in page coordinates.
        hovered_w, hovered_h, hovered_rgba = qa_png.read_png(shots[0])
        returned_w, returned_h, returned_rgba = qa_png.read_png(shots[2])
        page_rect_h = browser_page_rect(hovered_w, hovered_h)
        page_rect_r = browser_page_rect(returned_w, returned_h)
        print(f"hovered_shot={hovered_w}x{hovered_h} page_rect={page_rect_h}")
        print(f"returned_shot={returned_w}x{returned_h} page_rect={page_rect_r}")

        hovered_counts = sample_box(hovered_rgba, hovered_w, page_rect_h, RED_BOX)
        returned_counts = sample_box(returned_rgba, returned_w, page_rect_r, RED_BOX)

        hovered_is_red = has_color(hovered_counts, RED_HOVER)
        hovered_is_gray = has_color(hovered_counts, GRAY_DEFAULT)
        returned_is_red = has_color(returned_counts, RED_HOVER)
        returned_is_gray = has_color(returned_counts, GRAY_DEFAULT)

        print(f"hovered_red={hovered_is_red} hovered_gray={hovered_is_gray}")
        print(f"hovered_dominant={dominant(hovered_counts)}")
        print(f"returned_red={returned_is_red} returned_gray={returned_is_gray}")
        print(f"returned_dominant={dominant(returned_counts)}")

        # Diagnostic: cursor/page_mouse state around the grid round-trip.
        app_log = sandbox / "app.log"
        if app_log.is_file():
            interesting = re.compile(
                r"sync_live_mouse|grid\.open\.begin|grid\.leave\.finish|grid\.close\.reduced"
                r"|browser_pointer_focus_lost|page_mouse_active=false|page_mouse_active=true"
                r"|ShellCursorActivity"
            )
            for line in app_log.read_text(encoding="utf-8", errors="replace").splitlines():
                if interesting.search(line):
                    print(f"diag: {line.strip()[:300]}")

        offscreen_ok = offscreen.report()

        # Sanity: the hover state must be visible before the round-trip.
        if not hovered_is_red:
            print(
                "error: red hover was not observed before tabs round-trip; "
                "QA setup is broken (cursor dock / hover did not apply)",
                file=sys.stderr,
            )
            return 1

        # Expected behavior: hover persists after returning from tabs view.
        if not returned_is_red:
            print(
                "RESULT: fail - previously hovered element lost hover after "
                "Circle (tabs view) -> Cross (re-enter page).",
                file=sys.stderr,
            )
            return 1

        if not offscreen_ok:
            return 1
        print("RESULT: ok - hovered state persisted across tabs-view round-trip")
        return 0
    finally:
        offscreen.stop()
        if not args.keep and proc.poll() is None:
            if os.name == "nt":
                subprocess.run(
                    ["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    check=False,
                )
            else:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()


if __name__ == "__main__":
    raise SystemExit(main())
