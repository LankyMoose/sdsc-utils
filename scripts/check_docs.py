#!/usr/bin/env python3
"""Validate agent documentation: links, paths, index coverage, metadata, drift.

Run from the repo root: python scripts/check_docs.py
No third-party dependencies.
"""

from __future__ import annotations

import datetime as dt
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AGENTS = ROOT / "AGENTS.md"
NOTES = ROOT / "notes"
README = NOTES / "README.md"
CURSOR_RULES = ROOT / ".cursor" / "rules"

DOC_GLOBS = [
    "notes/agent/*.md",
    "notes/reference/*.md",
    "notes/work/*.md",
]
SOURCES = [AGENTS, ROOT / "README.md", README, *sorted(CURSOR_RULES.glob("*.mdc"))]
for pattern in DOC_GLOBS:
    SOURCES.extend(sorted(ROOT.glob(pattern)))
SOURCES = sorted(set(SOURCES))

LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
BACKTICK_RE = re.compile(r"`([^`\n]+)`")
DATE_RE = re.compile(r"\*\*Last verified:\*\*\s*(\d{4}-\d{2}-\d{2})")
WINDOW_WORDS_RE = re.compile(r"\b(\d[\d,]*)\s+words?\b")
CODE_FENCE_RE = re.compile(r"```([^\n]*)\n(.*?)```", re.S)

# Agent-facing commands must not depend on tools that are not repo prerequisites.
# Python is required by QA/CI; rg, jq, sed, and the usual Unix text tools are not.
NON_PORTABLE_TAGS = {
    "",
    "bash",
    "sh",
    "shell",
    "console",
    "cmd",
    "powershell",
    "pwsh",
}
NON_PORTABLE_COMMANDS = {
    "rg",
    "ripgrep",
    "grep",
    "egrep",
    "fgrep",
    "ag",
    "ack",
    "sed",
    "awk",
    "jq",
    "xargs",
    "find",
    "ls",
    "head",
    "tail",
    "sort",
    "uniq",
    "cut",
    "wc",
    "python3",
}
NON_PORTABLE_PIPE_RE = re.compile(
    r"(?<!\|)\|(?!\|)\s*(" + "|".join(sorted(NON_PORTABLE_COMMANDS)) + r")\b"
)
COMMAND_START_RE = re.compile(r"^(?:\$|PS>|>)?\s*(" + "|".join(sorted(NON_PORTABLE_COMMANDS)) + r")\b")

ROOT_FILES = {
    "AGENTS.md",
    "README.md",
    "CHANGELOG.md",
    "THIRD_PARTY_NOTICES.md",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "build.rs",
    "LICENSE",
}
PATH_PREFIXES = (
    "src/",
    "scripts/",
    "notes/",
    "packaging/",
    "assets/",
    ".githooks/",
    ".github/",
    ".cursor/",
)

# Names that no longer exist or that must not reappear in current docs.
REMOVED = {
    "ui::start": "the Start screen was renamed to Launcher",
    "with_spectrum_lock": "the process-wide spectrum was replaced by SpectrumService",
    "set_active_spectrum": "the process-wide spectrum was replaced by SpectrumService",
    "PadAction::Tap": "PadAction is a struct; use PadButtonAction::Tap",
    "notes/pull-model.md": "absorbed into notes/agent/rendering.md",
    "notes/browser-embedding.md": "absorbed into notes/agent/browser.md + reference/browser-engine.md",
    "notes/browser-tab-grid.md": "absorbed into notes/agent/browser.md",
    "notes/controller-links.md": "absorbed into notes/agent/controller.md",
    "notes/hid-live-session.md": "absorbed into notes/agent/controller.md",
    "notes/device-arrival-watch.md": "absorbed into notes/agent/controller.md",
    "notes/navigation-dispatcher-work-order.md": "absorbed into notes/agent/navigation.md",
    "notes/refresh-navigation-work-order.md": "absorbed into notes/agent/navigation.md + rendering.md",
    "notes/shell-feedback-transition-work-order.md": "absorbed into notes/agent/shell.md",
    "notes/windows-toast.md": "moved to notes/reference/toast-troubleshooting.md",
    "notes/launcher-immersive.md": "moved to notes/reference/launcher-immersive.md",
    "notes/ui-lockup-investigation.md": "moved to notes/reference/ui-lockup-playbook.md",
    "notes/wgpu-image-atlas-crash.md": "moved to notes/reference/wgpu-atlas-crash.md",
    "notes/session-snapshot.md": "superseded by the single-process cutover",
    "notes/browser-osk.md": "superseded by the system OSK",
    "notes/shell-known-stale.md": "fixed in 1.7.0",
    "notes/windows-bt-lightbar.md": "absorbed into notes/agent/controller.md",
    "notes/transparent-windows-dx12.md": "absorbed into notes/agent/rendering.md",
    "notes/multi-controller.md": "absorbed into notes/agent/controller.md",
    "notes/flaky-tests.md": "absorbed into notes/agent/testing.md",
}

MAX_AGENTS_WORDS = 2200
MAX_STALE_DAYS = 180


def rel(path: Path) -> str:
    return str(path.relative_to(ROOT)).replace("\\", "/")


def line_of(text: str, index: int) -> int:
    return text.count("\n", 0, index) + 1


def check_links(path: Path, text: str, errors: list[str]) -> None:
    for match in LINK_RE.finditer(text):
        target = match.group(1).strip()
        if target.startswith(("http://", "https://", "mailto:", "#")):
            continue
        target = target.split("#", 1)[0].strip()
        if not target:
            continue
        target_path = (path.parent / target).resolve()
        if not target_path.exists():
            errors.append(
                f"{rel(path)}:{line_of(text, match.start())}: broken link `{target}`"
            )


def looks_like_repo_path(token: str) -> bool:
    token = token.strip().rstrip(".,;:)")
    if not token or any(ch in token for ch in "*<>| "):
        return False
    if token in ROOT_FILES:
        return True
    return token.startswith(PATH_PREFIXES)


def check_paths(path: Path, text: str, errors: list[str]) -> None:
    if "check-docs: allow-missing" in text:
        return
    for match in BACKTICK_RE.finditer(text):
        token = match.group(1).strip()
        if not looks_like_repo_path(token):
            continue
        token = token.split(":", 1)[0]
        token = token.rstrip(".,;:)")
        if not token:
            continue
        if not (ROOT / token).exists():
            errors.append(
                f"{rel(path)}:{line_of(text, match.start())}: missing path `{token}`"
            )


def check_metadata(path: Path, text: str, errors: list[str], warnings: list[str]) -> None:
    if path == AGENTS or path.name == "README.md" or path.parent == CURSOR_RULES:
        return
    name = rel(path)
    for required in ("**Status:**", "**When to read:**", "**Last verified:**"):
        if required not in text:
            errors.append(f"{name}: missing `{required}`")
    date = DATE_RE.search(text)
    if date:
        try:
            verified = dt.date.fromisoformat(date.group(1))
        except ValueError:
            errors.append(f"{name}: invalid Last verified date `{date.group(1)}`")
        else:
            age = (dt.date.today() - verified).days
            if age > MAX_STALE_DAYS:
                warnings.append(
                    f"{name}: Last verified is {age} days old ({verified}); re-check the contract"
                )


def check_removed(path: Path, text: str, errors: list[str]) -> None:
    if path.parent == ROOT / "notes" / "reference" and path.name == "single-process-browser.md":
        return
    for needle, reason in REMOVED.items():
        for match in re.finditer(re.escape(needle), text):
            errors.append(
                f"{rel(path)}:{line_of(text, match.start())}: stale reference `{needle}` - {reason}"
            )


def check_portability(path: Path, text: str, errors: list[str]) -> None:
    """Reject runnable examples that assume rg/grep/sed/jq or shell-specific tools."""
    for fence in CODE_FENCE_RE.finditer(text):
        tag = fence.group(1).strip().lower().split(" ", 1)[0]
        if tag not in NON_PORTABLE_TAGS:
            continue
        block = fence.group(2)
        block_start = line_of(text, fence.start(2))
        for offset, line in enumerate(block.splitlines()):
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            match = COMMAND_START_RE.match(stripped)
            if match:
                tool = match.group(1)
                errors.append(
                    f"{rel(path)}:{block_start + offset}: non-portable `{tool}` "
                    "in an agent command; use python scripts/logs.py or scripts/search.py"
                )
                continue
            pipe = NON_PORTABLE_PIPE_RE.search(stripped)
            if pipe:
                errors.append(
                    f"{rel(path)}:{block_start + offset}: non-portable pipe to `{pipe.group(1)}`; "
                    "put filtering in a checked-in Python script"
                )
                continue
            if "$(" in stripped or "`" in stripped:
                errors.append(
                    f"{rel(path)}:{block_start + offset}: shell command substitution in an "
                    "agent command; use a checked-in Python script"
                )


def check_index(errors: list[str]) -> None:
    if not README.exists():
        errors.append("notes/README.md is missing")
        return
    index = README.read_text(encoding="utf-8")
    docs = []
    for pattern in DOC_GLOBS:
        docs.extend(ROOT.glob(pattern))
    for doc in sorted(docs):
        rel_from_notes = str(doc.relative_to(NOTES)).replace("\\", "/")
        if rel_from_notes not in index and doc.name not in index:
            errors.append(f"notes/README.md: `{rel_from_notes}` is not listed")


def main() -> int:
    errors: list[str] = []
    warnings: list[str] = []

    if not AGENTS.exists():
        errors.append("AGENTS.md is missing")
    else:
        words = len(AGENTS.read_text(encoding="utf-8").split())
        if words > MAX_AGENTS_WORDS:
            errors.append(
                f"AGENTS.md is {words} words (limit {MAX_AGENTS_WORDS}); move subsystem detail to notes/agent"
            )

    for path in SOURCES:
        if not path.exists():
            errors.append(f"missing source `{rel(path)}`")
            continue
        text = path.read_text(encoding="utf-8")
        check_links(path, text, errors)
        check_paths(path, text, errors)
        check_metadata(path, text, errors, warnings)
        check_removed(path, text, errors)
        check_portability(path, text, errors)

    check_index(errors)

    for warning in warnings:
        print(f"warning: {warning}")
    for error in errors:
        print(f"error: {error}")

    if errors:
        print(f"\n{len(errors)} documentation error(s).")
        return 1

    print(f"docs ok: {len(SOURCES)} sources checked")
    return 0


if __name__ == "__main__":
    sys.exit(main())
