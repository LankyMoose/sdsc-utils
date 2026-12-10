#!/usr/bin/env python3
"""Portable reader for SDSC Utils logs and trace sessions.

This is the agent-facing "where are the logs?" tool. It uses only the Python
standard library and never shells out to ``rg``, ``grep``, ``jq``, ``tail``, or
platform-specific path commands, so the same invocation works from cmd,
PowerShell, Git Bash, and POSIX shells.

Examples:
    python scripts/logs.py paths
    python scripts/logs.py list
    python scripts/logs.py summary
    python scripts/logs.py timeline
    python scripts/logs.py flow 42
    python scripts/logs.py tail app --lines 80
    python scripts/logs.py tail trace --lane browser --lines 40
    python scripts/logs.py find "cursor dock"
    python scripts/logs.py find "cursor" --source trace --lane browser --event "cursor.*"

Exit codes: 0 success, 1 not found (no sessions/matches), 2 usage/environment.
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import sys
import tempfile
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Iterable, Iterator, Sequence

PKG_NAME = "sdsc-utils"
SESSION_PREFIX = "session-"
TRACE_DIR = "trace"
SHOTS_DIR = "shots"
REPLAY_DIR = "sdsc-replay"

SUCCESS_OUTCOMES = {
    "accepted",
    "completed",
    "dispatched",
    "handled",
    "installed",
    "launched",
    "load_finished",
    "moved",
    "navigated",
    "ok",
    "opened",
    "pass",
    "pass_resolved",
    "routed",
    "sent",
    "settled",
    "shown",
    "started",
    "surface_closed",
    "updated",
    "url_changed",
}


@dataclass(frozen=True)
class Paths:
    platform: str
    data_dir: Path
    log_dir: Path
    trace_root: Path
    shots_dir: Path
    app_log: Path
    hid_trace: Path
    replay_root: Path

    def as_dict(self) -> dict:
        return {
            "platform": self.platform,
            "data_dir": str(self.data_dir),
            "log_dir": str(self.log_dir),
            "trace_root": str(self.trace_root),
            "shots_dir": str(self.shots_dir),
            "app_log": str(self.app_log),
            "hid_trace": str(self.hid_trace),
            "replay_root": str(self.replay_root),
        }


def normalise_platform(platform: str | None) -> str:
    value = (platform or sys.platform).lower()
    if value.startswith("win"):
        return "win32"
    if value == "darwin" or value.startswith("mac"):
        return "darwin"
    return "linux"


def resolve_paths(
    *,
    platform: str | None = None,
    env: dict[str, str] | None = None,
    home: Path | str | None = None,
    data_dir: Path | str | None = None,
) -> Paths:
    """Resolve the paths the app actually uses.

    Mirrors ``src/platform/app_log.rs`` and ``src/persist/paths.rs``:
    ``SDSC_DATA_DIR`` overrides both; otherwise Windows keeps everything under
    ``%APPDATA%`` while macOS/Linux split config (data/trace/shots) from state
    (app.log/hid-trace.log).
    """
    env = dict(os.environ if env is None else env)
    home_path = Path(home) if home is not None else Path.home()
    platform_name = normalise_platform(platform)

    override = data_dir if data_dir is not None else env.get("SDSC_DATA_DIR")
    if override:
        base = Path(str(override)).expanduser()
        data = base
        log = base
    elif platform_name == "win32":
        appdata = env.get("APPDATA")
        base = Path(appdata) if appdata else home_path / "AppData" / "Roaming"
        data = base / PKG_NAME
        log = data
    elif platform_name == "darwin":
        data = home_path / "Library" / "Application Support" / PKG_NAME
        state = env.get("XDG_STATE_HOME")
        log = Path(state) / PKG_NAME if state else home_path / ".local" / "state" / PKG_NAME
    else:
        config = env.get("XDG_CONFIG_HOME")
        data = Path(config) / PKG_NAME if config else home_path / ".config" / PKG_NAME
        state = env.get("XDG_STATE_HOME")
        log = Path(state) / PKG_NAME if state else home_path / ".local" / "state" / PKG_NAME

    return Paths(
        platform=platform_name,
        data_dir=data,
        log_dir=log,
        trace_root=data / TRACE_DIR,
        shots_dir=data / SHOTS_DIR,
        app_log=log / "app.log",
        hid_trace=log / "hid-trace.log",
        replay_root=Path(tempfile.gettempdir()) / REPLAY_DIR,
    )


def file_info(path: Path) -> dict:
    try:
        stat = path.stat()
    except OSError:
        return {"path": str(path), "exists": False}
    return {
        "path": str(path),
        "exists": True,
        "bytes": stat.st_size,
        "modified": stat.st_mtime,
        "modified_iso": iso_time(stat.st_mtime),
    }


def iso_time(timestamp: float | int | None) -> str | None:
    if timestamp is None:
        return None
    try:
        return datetime.fromtimestamp(float(timestamp), tz=timezone.utc).strftime(
            "%Y-%m-%dT%H:%M:%SZ"
        )
    except (OverflowError, OSError, ValueError):
        return None


def human_bytes(size: int | None) -> str:
    if size is None:
        return "?"
    value = float(size)
    for unit in ("B", "KB", "MB", "GB"):
        if value < 1024 or unit == "GB":
            return f"{value:.0f}{unit}" if unit == "B" else f"{value:.1f}{unit}"
        value /= 1024
    return f"{size}B"


def session_dirs(trace_root: Path) -> list[Path]:
    try:
        entries = list(trace_root.iterdir())
    except OSError:
        return []
    return sorted(
        (
            entry
            for entry in entries
            if entry.is_dir() and entry.name.startswith(SESSION_PREFIX)
        ),
        key=lambda entry: entry.name,
    )


def _qa_session_roots(raw: str) -> list[Path]:
    temp = Path(tempfile.gettempdir())
    cwd = Path.cwd()
    roots = [
        cwd / "target" / "install-qa" / "appdata" / "sessions" / raw,
        temp / "sdsc-qa-appdata" / "sessions" / raw,
        temp / "sdsc-qa-appdata" / raw,
    ]
    # also handle if logs.py is run from elsewhere but repo is the script's parent
    repo = Path(__file__).resolve().parent.parent
    roots.append(repo / "target" / "install-qa" / "appdata" / "sessions" / raw)
    return roots


def _qa_session_trace_root(value: str) -> Path | None:
    # QA webserver launches use per-session appdata under:
    #   <repo>/target/install-qa/appdata/sessions/<session-id>/sdsc-utils/
    raw = value.strip()
    if not raw:
        return None
    for base in _qa_session_roots(raw):
        data = base / PKG_NAME
        trace = data / TRACE_DIR
        if trace.is_dir():
            return trace
        # allow pointing at the appdata root itself
        if (base / TRACE_DIR).is_dir():
            return base / TRACE_DIR
    return None


def select_session(trace_root: Path, value: str | None) -> Path | None:
    if value is None or value.strip().lower() in {"", "latest", "last"}:
        dirs = session_dirs(trace_root)
        return dirs[-1] if dirs else None

    candidate = Path(value).expanduser()
    if candidate.is_dir():
        # Accept a QA data directory or a trace root as well as a concrete
        # session directory; QA scripts print their data dir as `session=`.
        nested = candidate / TRACE_DIR
        if nested.is_dir():
            candidate = nested
        if candidate.name == TRACE_DIR:
            dirs = session_dirs(candidate)
            return dirs[-1] if dirs else None
        return candidate

    wanted = value.strip()
    # QA session id (from install_qa_web.py): resolve to its trace root.
    qa_trace = _qa_session_trace_root(wanted)
    if qa_trace is not None:
        dirs = session_dirs(qa_trace)
        return dirs[-1] if dirs else None

    if wanted.startswith(SESSION_PREFIX):
        wanted = wanted[len(SESSION_PREFIX) :]

    for session in reversed(session_dirs(trace_root)):
        session_id = session.name[len(SESSION_PREFIX) :]
        if session_id == wanted or session_id.startswith(wanted):
            return session
    return None


def session_data_dir(session: Path) -> Path:
    if session.parent.name == TRACE_DIR:
        return session.parent.parent
    return session.parent


def qa_session_data_dir(value: str | None) -> Path | None:
    if not value:
        return None
    raw = value.strip()
    for base in _qa_session_roots(raw):
        data = base / PKG_NAME
        if data.is_dir():
            return data
        if base.is_dir():
            return base
    return None


def resolve_session(paths: Paths, value: str | None) -> tuple[Path | None, Path]:
    session = select_session(paths.trace_root, value)
    if session is not None:
        return session, session_data_dir(session)
    qa = qa_session_data_dir(value)
    if qa is not None:
        return None, qa
    return None, paths.data_dir


def read_manifest(session: Path | None) -> dict:
    if session is None:
        return {}
    try:
        return json.loads((session / "manifest.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def manifest_summary(session: Path | None) -> dict:
    manifest = read_manifest(session)
    app = manifest.get("app") if isinstance(manifest.get("app"), dict) else {}
    started = manifest.get("started_ts")
    if not isinstance(started, (int, float)):
        started = None
    started_seconds = None
    if started is not None:
        # Manifest timestamps are epoch milliseconds; accept seconds too so
        # hand-written fixtures and older manifests keep working.
        started_seconds = started / 1000.0 if abs(started) > 100_000_000_000 else started
    return {
        "session": session.name if session else None,
        "path": str(session) if session else None,
        "profile": app.get("profile"),
        "version": app.get("version"),
        "commit": app.get("commit"),
        "level": manifest.get("level"),
        "started_ts": started,
        "started_iso": iso_time(started_seconds),
    }


def rotated_files(base: Path) -> list[Path]:
    """Return ``base`` plus its rotation siblings, newest generation first."""
    files: list[tuple[int, Path]] = []
    if base.is_file():
        files.append((0, base))

    if base.name.endswith(".jsonl"):
        stem = base.name[: -len(".jsonl")]
        pattern = f"{stem}.*.jsonl"
        for candidate in base.parent.glob(pattern):
            suffix = candidate.name[len(stem) + 1 : -len(".jsonl")]
            if suffix.isdigit():
                files.append((int(suffix), candidate))
    else:
        for candidate in base.parent.glob(f"{base.name}.*"):
            suffix = candidate.name[len(base.name) + 1 :]
            if suffix.isdigit():
                files.append((int(suffix), candidate))

    files.sort(key=lambda item: item[0])
    return [path for _, path in files]


def lane_files(session: Path) -> list[Path]:
    try:
        entries = list(session.iterdir())
    except OSError:
        return []
    return sorted(
        (
            entry
            for entry in entries
            if entry.is_file()
            and entry.suffix == ".jsonl"
            and not entry.name.startswith("manifest")
        ),
        key=lambda entry: entry.name,
    )


def read_lines(path: Path) -> Iterator[tuple[int, str]]:
    try:
        with path.open("r", encoding="utf-8", errors="replace") as handle:
            for number, line in enumerate(handle, 1):
                yield number, line.rstrip("\r\n")
    except OSError:
        return


def read_jsonl(path: Path) -> Iterator[tuple[int, str, dict | None]]:
    for number, line in read_lines(path):
        if not line.strip():
            continue
        try:
            record = json.loads(line)
        except ValueError:
            yield number, line, None
            continue
        yield number, line, record if isinstance(record, dict) else None


def records_for_session(session: Path) -> list[tuple[str, int, dict]]:
    records: list[tuple[str, int, dict]] = []
    for path in lane_files(session):
        for number, _line, record in read_jsonl(path):
            if record is not None:
                records.append((path.name, number, record))
    return records


def record_sort_key(entry: tuple[str, int, dict]) -> tuple[int, int, int]:
    _name, number, record = entry
    seq = record.get("seq")
    ts = record.get("ts")
    return (
        int(seq) if isinstance(seq, (int, float)) else 0,
        int(ts) if isinstance(ts, (int, float)) else 0,
        number,
    )


def stamp(record: dict) -> str:
    up = record.get("up_ms")
    if isinstance(up, (int, float)):
        up = int(up)
        return f"{up // 60_000:02}:{(up // 1_000) % 60:02}.{up % 1_000:03}"
    ts = record.get("ts")
    if isinstance(ts, (int, float)):
        return iso_time(ts / 1000.0) or "?"
    return "?"


def compact(value: object, limit: int = 180) -> str:
    if value is None:
        return ""
    if isinstance(value, str):
        text = value
    else:
        try:
            text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
        except (TypeError, ValueError):
            text = str(value)
    return text if len(text) <= limit else text[: limit - 3] + "..."


def record_name(record: dict) -> str:
    name = record.get("event") or record.get("action")
    if name:
        return str(name)
    kind = record.get("kind")
    return str(kind) if kind else "?"


def record_extras(record: dict) -> str:
    skip = {
        "v",
        "ts",
        "up_ms",
        "seq",
        "kind",
        "action_id",
        "flow",
        "parent",
        "lane",
        "action",
        "event",
        "outcome",
        "duration_ms",
    }
    parts = []
    for key, value in record.items():
        if key in skip or value is None:
            continue
        parts.append(f"{key}={compact(value)}")
    return " ".join(parts)


def format_record(record: dict) -> str:
    lane = record.get("lane") or "?"
    kind = record.get("kind") or "event"
    outcome = record.get("outcome")
    suffix = f" -> {outcome}" if outcome else ""
    extras = record_extras(record)
    line = f"[{stamp(record)}] [{lane}] {kind} {record_name(record)}{suffix}"
    return f"{line} {extras}".rstrip()


def is_failure(outcome: str | None) -> bool:
    return outcome not in SUCCESS_OUTCOMES


def outcome_counts(records: Iterable[tuple[str, int, dict]]) -> tuple[int, int, int]:
    actions = 0
    outcomes = 0
    failures = 0
    for _name, _number, record in records:
        kind = record.get("kind")
        if kind == "action":
            actions += 1
        elif kind == "outcome":
            outcomes += 1
            if is_failure(record.get("outcome")):
                failures += 1
    return actions, outcomes, failures


def event_name(record: dict) -> str | None:
    value = record.get("event") or record.get("action")
    return str(value) if value else None


def install_qa_sessions_root() -> Path:
    """Repo-local root for QA console launch sessions (install_qa_web.py)."""
    return (
        Path(__file__).resolve().parent.parent
        / "target"
        / "install-qa"
        / "appdata"
        / "sessions"
    )


def install_qa_session_data_dirs() -> list[Path]:
    """Per-session appdata dirs for QA console launches, newest first area.

    Each ``<sessions>/<id>/sdsc-utils/`` dir is a full app data dir (trace,
    app.log, DLC state). Returns [] when the console never ran here.
    """
    root = install_qa_sessions_root()
    try:
        entries = [entry for entry in root.iterdir() if entry.is_dir()]
    except OSError:
        return []
    dirs = []
    for entry in entries:
        data = entry / PKG_NAME
        if data.is_dir():
            dirs.append(data)
        elif entry.is_dir():
            dirs.append(entry)
    return dirs


def temp_data_dirs(paths: Paths) -> list[Path]:
    roots: list[Path] = []
    temp = Path(tempfile.gettempdir())
    if paths.replay_root.is_dir():
        roots.extend(path for path in paths.replay_root.iterdir() if path.is_dir())
    for pattern in ("sdsc-*-qa", "sdsc-idle-redraw"):
        roots.extend(path for path in temp.glob(pattern) if path.is_dir())
    for pattern in ("sdsc-*-qa/*", "sdsc-idle-redraw/*"):
        roots.extend(path for path in temp.glob(pattern) if path.is_dir())
    # QA console launches (install_qa_web.py) keep per-session appdata under
    # the repo: target/install-qa/appdata/sessions/<session-id>/sdsc-utils/.
    # These are the only logs for console-driven runs, so list them too.
    roots.extend(install_qa_session_data_dirs())

    def modified(path: Path) -> float:
        try:
            return path.stat().st_mtime
        except OSError:
            return 0.0

    # Replay creates many sandboxes. `list` is for orientation, so show the
    # newest sandboxes only; pass a session path to inspect an older one.
    unique = {str(path.resolve()).lower(): path for path in roots}
    return sorted(unique.values(), key=modified, reverse=True)[:20]


def discover_sessions(paths: Paths, include_temp: bool) -> list[tuple[Path, Path]]:
    entries: list[tuple[Path, Path]] = []
    seen: set[str] = set()

    roots: list[tuple[Path, Path]] = [(paths.data_dir, paths.trace_root)]
    if include_temp:
        roots.extend((data, data / TRACE_DIR) for data in temp_data_dirs(paths))

    for data_dir, trace_root in roots:
        sessions = session_dirs(trace_root)
        # Current-run history keeps all sessions; sandboxes only show their
        # newest session so `--include-temp` stays fast.
        if data_dir != paths.data_dir and sessions:
            sessions = sessions[-1:]
        for session in sessions:
            key = str(session.resolve()).lower()
            if key in seen:
                continue
            seen.add(key)
            entries.append((data_dir, session))
    entries.sort(key=lambda item: item[1].name)
    return entries


def print_paths(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    session_arg = getattr(args, "session", None)
    if session_arg:
        latest = select_session(paths.trace_root, session_arg)
        # If it's a QA session id, select_session may have resolved via qa root.
        # Also handle direct QA data dir selection.
        if latest is None:
            qa_trace = _qa_session_trace_root(session_arg)
            if qa_trace is not None:
                latest = select_session(qa_trace, "latest")
        if latest is not None:
            data_dir = session_data_dir(latest)
            paths = resolve_paths(data_dir=data_dir)
    else:
        latest = select_session(paths.trace_root, "latest")
    info = manifest_summary(latest)
    sessions = len(session_dirs(paths.trace_root))
    payload = {
        **paths.as_dict(),
        "sessions": sessions,
        "latest_session": info,
        "app_log_info": file_info(paths.app_log),
        "hid_trace_info": file_info(paths.hid_trace),
        "latest_session_info": info,
        "replay_exists": paths.replay_root.is_dir(),
        "qa_sessions_root": str(Path(tempfile.gettempdir()) / "sdsc-qa-appdata" / "sessions"),
    }

    if args.json:
        print(json.dumps(payload, indent=2))
        return 0

    print(f"platform={paths.platform}")
    print(f"data_dir={paths.data_dir}")
    if paths.log_dir != paths.data_dir:
        print(f"log_dir={paths.log_dir}")
    print(
        f"app_log={paths.app_log} "
        f"exists={int(paths.app_log.is_file())} "
        f"bytes={human_bytes(file_info(paths.app_log).get('bytes'))}"
    )
    print(
        f"hid_trace={paths.hid_trace} "
        f"exists={int(paths.hid_trace.is_file())} "
        f"debug_only=1 "
        f"bytes={human_bytes(file_info(paths.hid_trace).get('bytes'))}"
    )
    print(f"trace_root={paths.trace_root} sessions={sessions}")
    if latest is None:
        print("latest_session=none")
    else:
        print(
            f"latest_session={latest} "
            f"profile={info.get('profile') or '?'} "
            f"level={info.get('level') or '?'} "
            f"started={info.get('started_iso') or '?'}"
        )
    print(f"shots_dir={paths.shots_dir}")
    print(f"replay_root={paths.replay_root} exists={int(paths.replay_root.is_dir())}")
    qa_root = Path(tempfile.gettempdir()) / "sdsc-qa-appdata" / "sessions"
    print(f"qa_sessions_root={qa_root} exists={int(qa_root.is_dir())}")
    install_qa_root = install_qa_sessions_root()
    install_qa_count = (
        sum(1 for entry in install_qa_root.iterdir() if entry.is_dir())
        if install_qa_root.is_dir()
        else 0
    )
    print(
        f"install_qa_sessions_root={install_qa_root} "
        f"exists={int(install_qa_root.is_dir())} sessions={install_qa_count}"
    )
    return 0


def print_list(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    entries = discover_sessions(paths, args.include_temp)
    if not entries:
        print(f"No trace sessions under {paths.trace_root}.")
        return 1

    payload = []
    for data_dir, session in entries:
        info = manifest_summary(session)
        lanes = lane_files(session)
        action_records: list[tuple[str, int, dict]] = []
        for path in lanes:
            if not path.name.startswith("actions"):
                continue
            for number, _line, record in read_jsonl(path):
                if record is not None:
                    action_records.append((path.name, number, record))
        actions, outcomes, failures = outcome_counts(action_records)
        item = {
            "data_dir": str(data_dir),
            "session": session.name,
            "path": str(session),
            "profile": info.get("profile"),
            "level": info.get("level"),
            "started": info.get("started_iso"),
            "actions": actions,
            "outcomes": outcomes,
            "failures": failures,
            "lanes": len(lanes),
        }
        payload.append(item)
        if not args.json:
            print(
                f"{session.name}  data={data_dir}  "
                f"profile={item['profile'] or '?'}  level={item['level'] or '?'}  "
                f"started={item['started'] or '?'}  "
                f"actions={actions} outcomes={outcomes} failures={failures} "
                f"lanes={len(lanes)}"
            )

    if args.json:
        print(json.dumps(payload, indent=2))
    return 0 if payload else 1


def print_summary(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    session, data_dir = resolve_session(paths, args.session)
    if session is None:
        qa = qa_session_data_dir(args.session)
        if qa is not None:
            app_log = qa / "app.log"
            print(f"qa_session={args.session} data={qa}")
            print(f"app_log={app_log} exists={int(app_log.is_file())} bytes={human_bytes(file_info(app_log).get('bytes'))}")
            hid = qa / "hid-trace.log"
            if hid.is_file():
                print(f"hid_trace={hid} bytes={human_bytes(file_info(hid).get('bytes'))}")
            print("trace_session=none")
            return 0 if app_log.is_file() else 1
        print(f"No trace sessions under {paths.trace_root}.")
        print(f"app_log={paths.app_log} exists={int(paths.app_log.is_file())}")
        return 1
    info = manifest_summary(session)
    records = records_for_session(session)
    actions, outcomes, failures = outcome_counts(records)

    lane_counts: dict[str, int] = {}
    event_counts: dict[str, int] = {}
    for name, _number, record in records:
        lane_counts[name] = lane_counts.get(name, 0) + 1
        name_event = event_name(record)
        if name_event:
            event_counts[name_event] = event_counts.get(name_event, 0) + 1

    top_events = sorted(event_counts.items(), key=lambda item: (-item[1], item[0]))[:12]
    app_log = data_dir / "app.log"
    hid_log = data_dir / "hid-trace.log"

    payload = {
        "session": info,
        "data_dir": str(data_dir),
        "actions": actions,
        "outcomes": outcomes,
        "failures": failures,
        "lane_counts": dict(sorted(lane_counts.items())),
        "top_events": dict(top_events),
        "app_log": file_info(app_log),
        "hid_trace": file_info(hid_log),
    }
    if args.json:
        print(json.dumps(payload, indent=2))
        return 0

    print(f"session={session} data={data_dir}")
    print(
        f"profile={info.get('profile') or '?'} "
        f"level={info.get('level') or '?'} "
        f"version={info.get('version') or '?'} "
        f"commit={info.get('commit') or '?'}"
    )
    print(f"started={info.get('started_iso') or '?'}")
    print(f"actions={actions} outcomes={outcomes} failures={failures}")
    if lane_counts:
        print(
            "lanes: "
            + " ".join(
                f"{name}={count}" for name, count in sorted(lane_counts.items())
            )
        )
    if top_events:
        print(
            "top: "
            + " ".join(f"{name}={count}" for name, count in top_events)
        )
    log_info = file_info(app_log)
    print(
        f"app_log={app_log} exists={int(log_info.get('exists', False))} "
        f"bytes={human_bytes(log_info.get('bytes'))}"
    )
    if hid_log.is_file():
        print(f"hid_trace={hid_log} bytes={human_bytes(file_info(hid_log).get('bytes'))}")
    return 0


def print_timeline(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    session = select_session(paths.trace_root, args.session)
    if session is None:
        print(f"No trace sessions under {paths.trace_root}.")
        return 1

    actions_path = session / "actions.jsonl"
    records: list[dict] = []
    for file in reversed(rotated_files(actions_path)):
        for _number, _line, record in read_jsonl(file):
            if record is not None:
                records.append(record)
    records.sort(
        key=lambda record: (
            int(record.get("seq") or 0),
            int(record.get("ts") or 0),
        )
    )
    if not records:
        print(f"No actions in {session}.")
        return 1

    actions_by_id = {
        record.get("action_id"): record
        for record in records
        if record.get("kind") == "action" and isinstance(record.get("action_id"), int)
    }
    filtered = []
    for record in records:
        kind = record.get("kind")
        if kind not in {"action", "outcome"}:
            continue
        action_id = record.get("action_id")
        action_record = actions_by_id.get(action_id, record)
        app = action_record.get("app")
        if args.app and app != args.app:
            continue
        if args.failures:
            if kind != "outcome" or not is_failure(record.get("outcome")):
                continue
        filtered.append(record)

    if args.json:
        print(json.dumps(filtered, indent=2))
        return 0 if filtered else 1

    for record in filtered:
        action_id = record.get("action_id")
        action_record = actions_by_id.get(action_id, record)
        app = action_record.get("app")
        prefix = f"{app}:" if app else ""
        if record.get("kind") == "action":
            print(
                f"{stamp(record)} flow={record.get('flow', 0)} begin "
                f"{prefix}{record.get('action', '?')} {compact(record.get('params'))}".rstrip()
            )
        else:
            duration = record.get("duration_ms", 0)
            print(
                f"{stamp(record)} flow={record.get('flow', 0)}   -> "
                f"{record.get('outcome', '?')} "
                f"{record.get('action', '?')} {duration}ms "
                f"{compact(record.get('checks'))} "
                f"{compact(record.get('resolution'))}".rstrip()
            )
    if not filtered:
        print("No matching actions.")
        return 1
    return 0


def print_flow(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    session = select_session(paths.trace_root, args.session)
    if session is None:
        print(f"No trace sessions under {paths.trace_root}.")
        return 1

    matches = [
        entry
        for entry in records_for_session(session)
        if entry[2].get("flow") == args.flow or entry[2].get("parent") == args.flow
    ]
    matches.sort(key=record_sort_key)
    if not matches:
        print(f"No records for flow {args.flow} in {session}.")
        return 1

    if args.json:
        print(json.dumps([record for _name, _number, record in matches], indent=2))
        return 0

    for name, number, record in matches:
        print(f"{name}:{number}: {format_record(record)}")
    return 0


def tail_lines(path: Path, lines: int, include_rotated: bool) -> list[str]:
    files = rotated_files(path) if include_rotated else ([path] if path.is_file() else [])
    # rotated_files() is newest-first; read oldest-first so the final tail is
    # the current file, not a stale rotation.
    output: list[str] = []
    for file in reversed(files):
        for _number, line in read_lines(file):
            output.append(line)
    return output[-lines:] if lines > 0 else output


def print_tail(args: argparse.Namespace) -> int:
    paths = resolve_paths(data_dir=args.data_dir)
    if args.target == "app":
        path = paths.app_log
        if args.session:
            session = select_session(paths.trace_root, args.session)
            if session is not None:
                path = session_data_dir(session) / "app.log"
            else:
                qa = qa_session_data_dir(args.session)
                if qa is not None:
                    path = qa / "app.log"
        lines = tail_lines(path, args.lines, args.include_rotated)
        if not lines:
            print(f"No lines in {path}.")
            return 1
        if args.json:
            print(json.dumps({"path": str(path), "lines": lines}, indent=2))
        else:
            print(f"# {path}")
            for line in lines:
                print(line)
        return 0

    if args.target == "hid":
        path = paths.hid_trace
        if args.session:
            session = select_session(paths.trace_root, args.session)
            if session is not None:
                path = session_data_dir(session) / "hid-trace.log"
            else:
                qa = qa_session_data_dir(args.session)
                if qa is not None:
                    path = qa / "hid-trace.log"
        lines = tail_lines(path, args.lines, args.include_rotated)
        if not lines:
            print(f"No lines in {path}.")
            return 1
        if args.json:
            print(json.dumps({"path": str(path), "lines": lines}, indent=2))
        else:
            print(f"# {path}")
            for line in lines:
                print(line)
        return 0

    session = select_session(paths.trace_root, args.session)
    if session is None:
        print(f"No trace sessions under {paths.trace_root}.")
        return 1

    if args.lane:
        lane_path = session / args.lane
        if not lane_path.is_file():
            lane_path = session / f"{args.lane}.jsonl"
        files = (
            list(reversed(rotated_files(lane_path)))
            if args.include_rotated
            else [lane_path]
        )
        records = [
            (number, record)
            for file in files
            for number, _line, record in read_jsonl(file)
            if record is not None
        ]
        selected = records[-args.lines :] if args.lines > 0 else records
        if not selected:
            print(f"No records in {lane_path}.")
            return 1
        if args.json:
            print(json.dumps([record for _number, record in selected], indent=2))
        else:
            for _number, record in selected:
                print(format_record(record))
        return 0

    records = sorted(records_for_session(session), key=record_sort_key)
    selected = records[-args.lines :] if args.lines > 0 else records
    if not selected:
        print(f"No records in {session}.")
        return 1
    if args.json:
        print(json.dumps([record for _name, _number, record in selected], indent=2))
    else:
        for name, number, record in selected:
            print(f"{name}:{number}: {format_record(record)}")
    return 0


def compile_pattern(pattern: str, *, regex: bool, case_sensitive: bool) -> re.Pattern[str]:
    flags = 0 if case_sensitive else re.IGNORECASE
    return re.compile(pattern if regex else re.escape(pattern), flags)


def print_find(args: argparse.Namespace) -> int:
    if not args.pattern and not args.event:
        print("error: give a search pattern or --event", file=sys.stderr)
        return 2

    paths = resolve_paths(data_dir=args.data_dir)
    session = select_session(paths.trace_root, args.session)
    if session is not None:
        data_dir = session_data_dir(session)
    else:
        qa = qa_session_data_dir(args.session)
        data_dir = qa if qa is not None else paths.data_dir
    app_log = data_dir / "app.log"
    hid_log = data_dir / "hid-trace.log"

    try:
        pattern = (
            compile_pattern(
                args.pattern,
                regex=args.regex,
                case_sensitive=args.case_sensitive,
            )
            if args.pattern
            else None
        )
    except re.error as error:
        print(f"error: invalid regex: {error}", file=sys.stderr)
        return 2
    if not args.pattern:
        if args.source in {"all", "trace"}:
            sources = ["trace"]
        else:
            print(
                "error: --event searches trace lanes; give a pattern for app/hid logs",
                file=sys.stderr,
            )
            return 2
    else:
        sources = ["app", "hid", "trace"] if args.source == "all" else [args.source]

    matches: list[dict] = []
    searched: list[dict] = []
    limit_hit = False

    def add_match(item: dict) -> bool:
        nonlocal limit_hit
        if len(matches) >= args.limit:
            limit_hit = True
            return False
        matches.append(item)
        return True

    for source in sources:
        if source in {"app", "hid"}:
            path = app_log if source == "app" else hid_log
            files = rotated_files(path)
            source_lines = 0
            source_matches = 0
            for file in files:
                lines = list(read_lines(file))
                source_lines += len(lines)
                for index, (number, line) in enumerate(lines):
                    if pattern is not None and not pattern.search(line):
                        continue
                    if not add_match(
                        {
                            "source": source,
                            "path": str(file),
                            "line": number,
                            "text": line,
                        }
                    ):
                        break
                    source_matches += 1
                    if args.context > 0:
                        start = max(0, index - args.context)
                        end = min(len(lines), index + args.context + 1)
                        for context_index in range(start, end):
                            if context_index == index:
                                continue
                            context_number, context_line = lines[context_index]
                            if not add_match(
                                {
                                    "source": source,
                                    "path": str(file),
                                    "line": context_number,
                                    "text": context_line,
                                    "context": True,
                                }
                            ):
                                break
                if limit_hit:
                    break
            searched.append(
                {
                    "source": source,
                    "path": str(path),
                    "files": len(files),
                    "lines": source_lines,
                    "matches": source_matches,
                }
            )
            if limit_hit:
                break
            continue

        if source == "trace":
            if session is None:
                searched.append(
                    {
                        "source": "trace",
                        "path": str(paths.trace_root),
                        "sessions": 0,
                        "matches": 0,
                    }
                )
                continue
            source_matches = 0
            files = lane_files(session)
            for file in files:
                lane_name = file.name
                for number, line, record in read_jsonl(file):
                    if record is None:
                        continue
                    lane = str(record.get("lane") or "")
                    event = record_name(record)
                    if args.lane and not fnmatch.fnmatchcase(
                        lane_name, args.lane
                    ) and not fnmatch.fnmatchcase(lane, args.lane):
                        continue
                    if args.event and not fnmatch.fnmatchcase(event, args.event):
                        continue
                    if pattern is not None and not pattern.search(line):
                        continue
                    if not add_match(
                        {
                            "source": "trace",
                            "path": str(file),
                            "line": number,
                            "lane": lane,
                            "event": event,
                            "record": record,
                        }
                    ):
                        break
                    source_matches += 1
                if limit_hit:
                    break
            searched.append(
                {
                    "source": "trace",
                    "path": str(session),
                    "files": len(files),
                    "matches": source_matches,
                }
            )
            if limit_hit:
                break

    payload = {
        "pattern": args.pattern,
        "session": str(session) if session else None,
        "searched": searched,
        "matches": matches,
        "limit_hit": limit_hit,
    }
    if args.json:
        print(json.dumps(payload, indent=2))
        return 0 if matches else 1

    for item in matches:
        prefix = "  " if item.get("context") else ""
        location = f"{item['path']}:{item['line']}"
        if item["source"] == "trace":
            print(f"{prefix}{location}: {format_record(item['record'])}")
        else:
            print(f"{prefix}{location}: {item['text']}")
    if not matches:
        wanted = args.pattern or args.event
        print(f"No matches for {wanted!r}.")
        for item in searched:
            print(
                f"  searched {item['source']}: {item['path']} "
                f"files={item.get('files', '?')} lines={item.get('lines', '?')} "
                f"matches={item.get('matches', 0)}"
            )
        if session is None:
            print("  no trace session; run a debug build or set SDSC_TRACE=full")
        return 1
    if limit_hit:
        print(f"  (limit {args.limit} reached; raise --limit to see more)")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Read SDSC Utils logs/traces without rg, grep, jq, or shell pipelines.",
        epilog=(
            "Start with: python scripts/logs.py paths\n"
            "Symptom map: notes/reference/logs.md"
        ),
    )
    sub = parser.add_subparsers(dest="command", required=True)

    paths = sub.add_parser("paths", help="print resolved log/trace/shot paths")
    paths.add_argument("--data-dir", type=Path)
    paths.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    paths.add_argument("--json", action="store_true")
    paths.set_defaults(func=print_paths)

    listing = sub.add_parser("list", help="list trace sessions")
    listing.add_argument("--data-dir", type=Path)
    listing.add_argument(
        "--include-temp",
        action="store_true",
        help="also show the newest session from recent QA/replay sandboxes",
    )
    listing.add_argument("--json", action="store_true")
    listing.set_defaults(func=print_list)

    summary = sub.add_parser("summary", help="show a compact session digest")
    summary.add_argument("--data-dir", type=Path)
    summary.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    summary.add_argument("--json", action="store_true")
    summary.set_defaults(func=print_summary)

    timeline = sub.add_parser("timeline", help="show the semantic action timeline")
    timeline.add_argument("--data-dir", type=Path)
    timeline.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    timeline.add_argument("--app")
    timeline.add_argument("--failures", action="store_true")
    timeline.add_argument("--json", action="store_true")
    timeline.set_defaults(func=print_timeline)

    flow = sub.add_parser("flow", help="show all lane records for a flow")
    flow.add_argument("flow", type=int)
    flow.add_argument("--data-dir", type=Path)
    flow.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    flow.add_argument("--json", action="store_true")
    flow.set_defaults(func=print_flow)

    tail = sub.add_parser("tail", help="tail app.log, hid-trace.log, or a trace lane")
    tail.add_argument("target", choices=["app", "hid", "trace"])
    tail.add_argument("--data-dir", type=Path)
    tail.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    tail.add_argument("--lane", help="trace lane file name, e.g. browser or browser.jsonl")
    tail.add_argument("--lines", type=int, default=40)
    tail.add_argument("--include-rotated", action="store_true")
    tail.add_argument("--json", action="store_true")
    tail.set_defaults(func=print_tail)

    find = sub.add_parser("find", help="search app.log, hid-trace.log, and trace lanes")
    find.add_argument("pattern", nargs="?", default="")
    find.add_argument("--data-dir", type=Path)
    find.add_argument("--session", help="trace session id/path, or QA launch session id from install_qa_web.py")
    find.add_argument("--source", choices=["all", "app", "hid", "trace"], default="all")
    find.add_argument("--lane", help="trace lane file/lane name filter (glob)")
    find.add_argument("--event", help="trace event/action filter (glob)")
    find.add_argument("--context", type=int, default=0, help="app/hid context lines")
    find.add_argument("--limit", type=int, default=50)
    find.add_argument("--regex", action="store_true")
    find.add_argument("--case-sensitive", action="store_true")
    find.add_argument("--json", action="store_true")
    find.set_defaults(func=print_find)

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        except (AttributeError, OSError):
            pass

    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except KeyboardInterrupt:
        return 2
    except OSError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
