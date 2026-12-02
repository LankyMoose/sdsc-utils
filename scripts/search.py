#!/usr/bin/env python3
"""Portable text search for agent docs and scripts.

Replaces `rg`/`grep` examples that fail when those tools are not installed.
Uses only the Python standard library.

Examples:
    python scripts/search.py "wrap_.*handler" src/browser/cef_backend.rs --regex
    python scripts/search.py "fn navigation_entries" "~/.cargo/registry/src" \
        --glob "x86_64_pc_windows_msvc.rs" --regex
    python scripts/search.py "cef_browser.h" target/debug/build --files-only
"""

from __future__ import annotations

import argparse
import fnmatch
import re
import sys
from pathlib import Path
from typing import Iterator, Sequence

SKIP_DIRS = {".git", "__pycache__", "node_modules", ".idea", ".vscode"}


def expand(path: str) -> Path:
    return Path(path).expanduser()


def iter_files(root: Path, globs: list[str]) -> Iterator[Path]:
    if root.is_file():
        if not globs or any(fnmatch.fnmatchcase(root.name, pattern) for pattern in globs):
            yield root
        return
    if not root.is_dir():
        return
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        if globs and not any(fnmatch.fnmatchcase(path.name, pattern) for pattern in globs):
            continue
        yield path


def is_binary(path: Path) -> bool:
    try:
        with path.open("rb") as handle:
            chunk = handle.read(4096)
    except OSError:
        return True
    return b"\x00" in chunk


def iter_lines(path: Path) -> Iterator[tuple[int, str]]:
    try:
        with path.open("r", encoding="utf-8", errors="replace") as handle:
            for number, line in enumerate(handle, 1):
                yield number, line.rstrip("\r\n")
    except OSError:
        return


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Search files without rg/grep; stdlib only.",
        epilog="Use quotes for patterns with spaces or shell metacharacters.",
    )
    parser.add_argument("pattern")
    parser.add_argument("paths", nargs="*", default=["src"])
    parser.add_argument("--glob", action="append", default=[], help="file-name glob")
    parser.add_argument("--regex", action="store_true")
    parser.add_argument("--ignore-case", action="store_true")
    parser.add_argument("--context", type=int, default=0)
    parser.add_argument("--limit", type=int, default=200)
    parser.add_argument("--files-only", action="store_true")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    flags = re.IGNORECASE if args.ignore_case else 0
    try:
        pattern = re.compile(args.pattern if args.regex else re.escape(args.pattern), flags)
    except re.error as error:
        print(f"error: invalid regex: {error}", file=sys.stderr)
        return 2

    roots = [expand(path) for path in args.paths]
    shown = 0
    matched_files: set[str] = set()
    for root in roots:
        for path in iter_files(root, args.glob):
            if args.files_only and pattern.search(path.name):
                matched_files.add(str(path))
                print(path)
                continue
            if is_binary(path):
                continue
            lines = list(iter_lines(path))
            path_matched = False
            for index, (number, line) in enumerate(lines):
                if not pattern.search(line):
                    continue
                path_matched = True
                if args.files_only:
                    break
                if shown >= args.limit:
                    break
                start = max(0, index - args.context)
                end = min(len(lines), index + args.context + 1)
                for context_index in range(start, end):
                    context_number, context_line = lines[context_index]
                    prefix = ":" if context_index == index else "-"
                    print(f"{path}{prefix}{context_number}{prefix}{context_line}")
                shown += 1
            if path_matched:
                matched_files.add(str(path))
                if args.files_only:
                    print(path)
            if shown >= args.limit and not args.files_only:
                break
        if shown >= args.limit and not args.files_only:
            break

    if not matched_files:
        print(f"No matches for {args.pattern!r}.")
        return 1
    if not args.files_only and shown >= args.limit:
        print(f"  (limit {args.limit} reached)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
