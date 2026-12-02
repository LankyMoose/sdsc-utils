#!/usr/bin/env python3
"""Repeat the newest test binary to reproduce flaky tests.

Replaces the bash-only `ls -t ... | head` + `grep` recipe. Standard library
only; works from cmd, PowerShell, and POSIX shells.

Usage:
    cargo test --lib
    python scripts/repeat_tests.py --iterations 400 --test-threads 16
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path
from typing import Sequence


def default_exe_name() -> str:
    return "sdsc-utils.exe" if os.name == "nt" else "sdsc-utils"


def newest_test_binary(root: Path) -> Path | None:
    deps = root / "target" / "debug" / "deps"
    if not deps.is_dir():
        return None
    suffix = ".exe" if os.name == "nt" else ""
    candidates = [
        path
        for path in deps.glob(f"sdsc_utils-*{suffix}")
        if path.is_file() and not path.name.endswith((".d", ".pdb"))
    ]
    if not candidates:
        return None
    return max(candidates, key=lambda path: path.stat().st_mtime)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Repeat the newest test binary until it fails.",
        epilog="Run `cargo test --lib` first so a test binary exists.",
    )
    parser.add_argument("--iterations", type=int, default=400)
    parser.add_argument("--test-threads", type=int, default=16)
    parser.add_argument("--exe", type=Path, help="explicit test binary")
    parser.add_argument(
        "--timeout",
        type=float,
        default=0,
        help="per-run timeout in seconds (0 = no timeout)",
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    root = Path(__file__).resolve().parent.parent
    exe = args.exe or newest_test_binary(root)
    if exe is None or not exe.is_file():
        print(
            "error: no test binary found; run `cargo test --lib` or pass --exe",
            file=sys.stderr,
        )
        return 2

    command = [str(exe), f"--test-threads={args.test_threads}"]
    print(f"binary={exe}")
    print(f"command={' '.join(command)}")
    print(f"iterations={args.iterations}")

    for iteration in range(1, args.iterations + 1):
        try:
            result = subprocess.run(
                command,
                cwd=str(root),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=args.timeout or None,
            )
        except subprocess.TimeoutExpired as error:
            output = error.stdout or ""
            print(f"iteration {iteration}: TIMEOUT after {args.timeout}s")
            print(output)
            return 1
        except OSError as error:
            print(f"error: could not run {exe}: {error}", file=sys.stderr)
            return 2

        if result.returncode != 0:
            print(f"iteration {iteration}: FAILED (exit {result.returncode})")
            print(result.stdout)
            return 1
        if iteration == 1 or iteration % 25 == 0 or iteration == args.iterations:
            print(f"iteration {iteration}/{args.iterations}: ok")

    print(f"all {args.iterations} iterations passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
