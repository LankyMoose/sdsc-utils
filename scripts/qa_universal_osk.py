#!/usr/bin/env python3
"""Universal keyboard QA: buffer field, Done key, and page-blur survival.

Drives Home -> Keyboard tile (universal session, no host field) headlessly:
three Cross taps must type into the overlay buffer (``osk.text`` trace),
the overlay must survive the background Browser auto-open (no ``osk.close``
before the taps — the page-blur guard), and the shot must show the card with
ink in the text-field band.

Checks (no OCR):
- exactly three ``osk.text`` events spelling ``qqq``;
- card spans the window width with key ink on both halves;
- ink pixels in the top band (text field row with buffer + caret).
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import qa_offscreen
from qa_browser_visual import pixel, read_png
from qa_osk_visual import alpha_at, card_background, inspect, opaque_bounds


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument("--keep", action="store_true", help="keep the app running")
    return parser.parse_args()


def write_plan(session: Path) -> None:
    actions = [
        {"app": "browser", "action": "screen.home", "params": {}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.activate", "params": {}},
        # Esc is the initial focus; step Right onto Q, then type it thrice.
        {"app": "browser", "action": "pad.dir", "params": {"dir": "right"}},
        # Pad taps stay on the browser app so they dispatch; the replay
        # auto-open puts the Browser behind the topmost overlay (harmless).
        {"app": "browser", "action": "pad.tap", "params": {"button": "cross"}},
        {"app": "browser", "action": "pad.tap", "params": {"button": "cross"}},
        {"app": "browser", "action": "pad.tap", "params": {"button": "cross"}},
        {"app": "browser", "action": "osk.screenshot", "params": {}},
    ]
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


def trace_events(sandbox: Path) -> list[dict]:
    lanes = sorted((sandbox / "trace").glob("session-*/platform.jsonl"))
    if not lanes:
        return []
    rows = []
    for line in lanes[0].read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if line:
            rows.append(json.loads(line))
    return rows


def field_band_has_ink(shot: Path) -> None:
    """The text field row (top of the card) must render buffer/caret ink."""
    width, height, rgba = read_png(shot)
    x0, y0, x1, _ = opaque_bounds(width, height, rgba)
    bg = card_background(width, height, rgba, (x0, y0, x1, y0 + 60))
    ink = 0
    for y in range(y0, min(y0 + 60, height), 2):
        for x in range(x0, x1 + 1, 3):
            if alpha_at(rgba, width, x, y) < 250:
                continue
            c = pixel(rgba, width, x, y)
            if sum(abs(a - b) for a, b in zip(c, bg)) > 36:
                ink += 1
    print(f"field-band ink samples: {ink}")
    if ink < 20:
        raise ValueError("text field row shows no buffer/caret ink")


def main() -> int:
    args = parse_args()
    root = Path(__file__).resolve().parent.parent
    exe = args.exe or root / "target" / "debug" / "sdsc-utils.exe"
    if not exe.is_file():
        print(f"error: executable not found: {exe}", file=sys.stderr)
        return 2

    stamp = time.strftime("%Y%m%d-%H%M%S")
    session = Path(tempfile.gettempdir()) / "sdsc-universal-osk-qa" / stamp
    session.mkdir(parents=True, exist_ok=True)
    write_plan(session)

    replay_root = Path(tempfile.gettempdir()) / "sdsc-replay"
    prefix = session.name
    before = set(replay_root.glob(f"{prefix}-*")) if replay_root.is_dir() else set()
    env = os.environ.copy()
    qa_offscreen.apply_env(env)
    print(f"session={session}")
    proc = subprocess.Popen(
        [str(exe), "--trace-replay", str(session), "--flow", "1"],
        cwd=str(root),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    offscreen = qa_offscreen.watch(proc.pid)

    sandbox = None
    shots: list[Path] = []
    done = False
    try:
        deadline = time.time() + 90
        while time.time() < deadline and proc.poll() is None:
            if replay_root.is_dir():
                candidates = set(replay_root.glob(f"{prefix}-*")) - before
                if candidates:
                    sandbox = max(candidates, key=lambda p: p.stat().st_mtime_ns)
                    shots = sorted((sandbox / "shots").glob("osk-shot-*.png"))
                    manifests = list(sandbox.glob("trace/session-*/manifest.jsonl"))
                    if manifests and '"replay.done"' in manifests[0].read_text(
                        encoding="utf-8", errors="replace"
                    ):
                        done = True
                        break
            time.sleep(0.5)
        if not done or sandbox is None or not shots:
            print("error: replay.done not observed before timeout", file=sys.stderr)
            return 1

        typed = "".join(
            r.get("text", "")
            for r in trace_events(sandbox)
            if r.get("event") == "osk.text"
        )
        print(f"typed text: {typed!r}")
        if typed != "qqq":
            print(
                f"error: expected three q taps (qqq), got {typed!r} "
                "(overlay closed early or taps misrouted)",
                file=sys.stderr,
            )
            return 1

        inspect(shots[-1], "universal")
        field_band_has_ink(shots[-1])
        if not offscreen.report():
            return 1
        print("universal osk passed")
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
