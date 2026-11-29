#!/usr/bin/env python3
"""Pixel smoke test for Home and Home Settings, plus a frozen transition pose.

Runs replay flows offscreen and asks the debug build for named-window
screenshots (`target: "home"`). Asserts the card/tiles/text actually rendered
so a blank or broken widget tree cannot pass, then inspects a deterministic
mid-entrance frame via `SDSC_DEBUG_SHELL_PROGRESS`.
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
import qa_png

ROOT = Path(__file__).resolve().parent.parent

# Static Home + Settings capture. The screenshot step names its own target so
# the replay never auto-opens the Browser.
HOME_ACTIONS = [
    {"app": "browser", "action": "screen.home", "params": {}},
    {
        "app": "browser",
        "action": "screenshot",
        "params": {"target": "home", "label": "home-card"},
    },
    {"app": "launcher", "action": "home.settings", "params": {}},
    {
        "app": "browser",
        "action": "screenshot",
        "params": {"target": "home", "label": "home-settings", "delay_ms": 200},
    },
]

# Frozen entrance pose: no waiting, deterministic card scale/alpha.
ENTRANCE_ACTIONS = [
    {"app": "browser", "action": "screen.home", "params": {}},
    {
        "app": "browser",
        "action": "screenshot",
        "params": {"target": "home", "label": "home-entrance", "delay_ms": 120},
    },
]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument(
        "--no-transition", action="store_true", help="skip the frozen entrance shot"
    )
    parser.add_argument("--keep", action="store_true", help="keep the app running")
    return parser.parse_args()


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


def run_flow(
    exe: Path,
    session: Path,
    actions: list[dict],
    labels: list[str],
    env_extra: dict[str, str],
    keep: bool,
) -> tuple[dict[str, Path], bool]:
    """Run one replay flow and return its label→PNG map plus offscreen verdict."""
    write_actions(session, actions)
    replay_root = Path(tempfile.gettempdir()) / "sdsc-replay"
    prefix = session.name
    before = set(replay_root.glob(f"{prefix}-*")) if replay_root.is_dir() else set()

    env = os.environ.copy()
    qa_offscreen.apply_env(env)
    env.update(env_extra)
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
    deadline = time.time() + 60
    try:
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
            time.sleep(0.5)
        if not done:
            raise RuntimeError("replay.done not observed before timeout")

        shots: dict[str, Path] = {}
        deadline = time.time() + 10
        while time.time() < deadline and len(shots) < len(labels):
            for label in labels:
                matches = sorted(
                    (sandbox / "shots").glob(f"shot-{label}-*.png"),
                    key=lambda path: path.stat().st_mtime_ns,
                )
                if matches:
                    shots[label] = matches[-1]
            if len(shots) < len(labels):
                time.sleep(0.25)
        missing = [label for label in labels if label not in shots]
        if missing:
            raise RuntimeError(f"no debug screenshot for: {', '.join(missing)}")
        offscreen_ok = offscreen.report()
        return shots, offscreen_ok
    finally:
        if not keep:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()


def center_stats(path: Path) -> tuple[int, int, int, int]:
    """`(width, height, distinct_center_colors, brightest_center_sum)`."""
    width, height, rgba = qa_png.read_png(path)
    x0, x1 = width // 4, width * 3 // 4
    y0, y1 = height // 4, height * 3 // 4
    step = max(1, min(width, height) // 160)
    colors = set()
    brightest = 0
    for y in range(y0, y1, step):
        for x in range(x0, x1, step):
            color = qa_png.pixel(rgba, width, x, y)
            colors.add(color)
            brightest = max(brightest, sum(color))
    return width, height, len(colors), brightest


def check_shot(path: Path, label: str, min_colors: int, min_bright: int) -> bool:
    width, height, colors, brightest = center_stats(path)
    print(
        f"{label}: shot={path} size={width}x{height} "
        f"center_colors={colors} brightest={brightest}"
    )
    if colors < min_colors or brightest < min_bright:
        print(
            f"error: {label} looks blank (colors={colors} brightest={brightest})",
            file=sys.stderr,
        )
        return False
    return True


def main() -> int:
    args = parse_args()
    exe = args.exe or ROOT / "target" / "debug" / "sdsc-utils.exe"
    if not exe.is_file():
        print(f"error: executable not found: {exe}", file=sys.stderr)
        return 2

    stamp = time.strftime("%Y%m%d-%H%M%S")
    base = Path(tempfile.gettempdir()) / "sdsc-home-visual-qa" / stamp
    failures: list[str] = []
    offscreen_ok = True

    try:
        shots, ok = run_flow(
            exe,
            base / "static",
            HOME_ACTIONS,
            ["home-card", "home-settings"],
            {},
            args.keep,
        )
        offscreen_ok &= ok
        if not check_shot(shots["home-card"], "home-card", min_colors=8, min_bright=300):
            failures.append("home-card")
        if not check_shot(
            shots["home-settings"], "home-settings", min_colors=6, min_bright=300
        ):
            failures.append("home-settings")

        if not args.no_transition:
            shots, ok = run_flow(
                exe,
                base / "entrance",
                ENTRANCE_ACTIONS,
                ["home-entrance"],
                {"SDSC_DEBUG_SHELL_PROGRESS": "0.6"},
                args.keep,
            )
            offscreen_ok &= ok
            # At 60% entrance opacity the card is dim but must still render.
            if not check_shot(
                shots["home-entrance"],
                "home-entrance",
                min_colors=4,
                min_bright=150,
            ):
                failures.append("home-entrance")
    except RuntimeError as err:
        print(f"error: {err}", file=sys.stderr)
        return 1

    if not offscreen_ok:
        failures.append("offscreen")
    if failures:
        print(f"error: failed checks: {', '.join(failures)}", file=sys.stderr)
        return 1
    print("home visual qa: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
