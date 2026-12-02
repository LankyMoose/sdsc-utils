#!/usr/bin/env python3
"""Repro: clicking a tabindex=0 element can redock cursor to a different target.

Synthetic replay, no OS input. Builds a page with a wide focusable row and a
small tabindex="0" control on the same row. Clicks the small control via pad
Cross and reports whether autofocus/snap redocked the cursor away.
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

PAGE = """<!doctype html>
<html><head><meta charset="utf-8"><title>tabindex redock qa</title>
<style>
  html, body { margin:0; width:100%; height:100%; background:#f4f1ea; font:16px sans-serif; }
  .row { position:absolute; left:108px; top:236px; width:877px; height:34px;
         background:#34495e; color:#fff; line-height:34px; padding-left:12px;
         box-sizing:border-box; }
  .small { position:absolute; left:985px; top:236px; width:125px; height:34px;
           background:#7f8c8d; color:#fff; line-height:34px; text-align:center;
           box-sizing:border-box; user-select:none; }
  .small.active { background:#27ae60; }
  .wide2 { position:absolute; left:1110px; top:236px; width:251px; height:34px;
           background:#95a5a6; color:#fff; line-height:34px; text-align:center; }
</style></head>
<body>
  <div id="wide" class="row" role="button" tabindex="0">Wide filter row</div>
  <div id="small" class="small" tabindex="0" role="button">Small</div>
  <div id="wide2" class="wide2" role="button" tabindex="0">Wide 2</div>
  <script>
    document.getElementById('small').addEventListener('click', function() {
      this.classList.toggle('active');
      this.focus();
    });
  </script>
</body></html>
"""


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument("--keep", action="store_true", help="keep the app running")
    parser.add_argument("--timeout", type=float, default=60.0)
    return parser.parse_args()


def read_jsonl(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return rows


def main() -> int:
    args = parse_args()
    root = Path(__file__).resolve().parent.parent
    exe = args.exe or root / "target" / "debug" / "sdsc-utils.exe"
    if not exe.is_file():
        print(f"error: executable not found: {exe}", file=sys.stderr)
        return 2

    stamp = time.strftime("%Y%m%d-%H%M%S")
    session = Path(tempfile.gettempdir()) / "sdsc-browser-tabindex-redock-qa" / stamp
    session.mkdir(parents=True, exist_ok=True)
    page = session / "tabindex-redock.html"
    page.write_text(PAGE, encoding="utf-8")

    actions = [
        {"app": "browser", "action": "navigate", "params": {"url": page.as_uri()}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "cursor.dock", "params": {"x": 1047, "y": 253}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "pad.tap", "params": {"button": "cross"}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "wait", "params": {}},
        {"app": "browser", "action": "screenshot", "params": {}},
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
    done = False
    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline and proc.poll() is None:
            if replay_root.is_dir():
                candidates = set(replay_root.glob(f"{prefix}-*")) - before
                if candidates:
                    sandbox = max(candidates, key=lambda path: path.stat().st_mtime_ns)
                    manifests = list(sandbox.glob("trace/session-*/manifest.jsonl"))
                    if manifests and '"replay.done"' in manifests[0].read_text(
                        encoding="utf-8", errors="replace"
                    ):
                        done = True
                        break
            time.sleep(0.25)
        if not done or sandbox is None:
            print("error: replay.done not observed before timeout", file=sys.stderr)
            return 1

        trace_dir = next(sandbox.glob("trace/session-*"), None)
        actions_rows = read_jsonl(trace_dir / "actions.jsonl") if trace_dir else []
        app_log = sandbox / "app.log"
        log_text = (
            app_log.read_text(encoding="utf-8", errors="replace")
            if app_log.is_file()
            else ""
        )

        print(f"sandbox={sandbox}")
        print(f"app_log={app_log} exists={app_log.is_file()}")
        click_actions = [r for r in actions_rows if r.get("action") == "browser.click"]
        print(f"click_actions={len(click_actions)}")
        for row in click_actions:
            print(f"  click: {row.get('params')}")

        autofocus = [
            line for line in log_text.splitlines() if "browser autofocus dock" in line
        ]
        docks = [line for line in log_text.splitlines() if "cursor dock " in line]
        issue_flags = [
            line for line in log_text.splitlines() if "ISSUE-FLAG cursor=" in line
        ]

        print(f"autofocus_docks={len(autofocus)}")
        for line in autofocus:
            print(f"  {line}")
        print(f"cursor_docks={len(docks)}")
        for line in docks[-40:]:
            print(f"  {line}")
        print(f"issue_flags={len(issue_flags)}")
        for line in issue_flags:
            print(f"  {line[:300]}")

        bad = []
        last_autofocus = None
        for line in log_text.splitlines():
            if "browser autofocus dock" in line:
                last_autofocus = line
            if (
                "cursor dock " in line
                and last_autofocus
                and "stick=(0.00,0.00)" in line
                and "scrolling=0" in line
            ):
                try:
                    aid = last_autofocus.rsplit("autofocus dock ", 1)[1].strip()
                except Exception:
                    aid = None
                from_part = line.split(" -> ", 1)[0]
                if aid and f"#{aid} " in from_part and f"-> #{aid} " not in line:
                    bad.append((last_autofocus, line))

        for a, d in bad:
            print("REDOCK_AFTER_AUTOFOCUS:")
            print(f"  autofocus: {a}")
            print(f"  redock:    {d}")

        if not offscreen.report():
            return 1

        if bad:
            print(
                "RESULT: reproduced - cursor redocked away after tabindex/autofocus click"
            )
            return 1
        if not click_actions:
            print("error: no browser.click action observed", file=sys.stderr)
            return 1
        print("RESULT: not reproduced in this run")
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
