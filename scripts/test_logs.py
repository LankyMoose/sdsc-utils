#!/usr/bin/env python3
"""Tests for scripts/logs.py. Standard library only; run with `python scripts/test_logs.py`."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import logs


def run_cli(*args: str) -> tuple[int, str, str]:
    out = StringIO()
    err = StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = logs.main(list(args))
    return code, out.getvalue(), err.getvalue()


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def write_jsonl(path: Path, records: list[dict]) -> None:
    write(path, "".join(json.dumps(record) + "\n" for record in records))


def fixture(root: Path) -> Path:
    session = root / "trace" / "session-100"
    write(
        session / "manifest.json",
        json.dumps(
            {
                "v": 1,
                "session": 100,
                "started_ts": 1_700_000_000_000,
                "level": "full",
                "app": {
                    "profile": "debug",
                    "version": "1.7.3",
                    "commit": "abc1234",
                },
            }
        ),
    )
    write_jsonl(
        session / "actions.jsonl",
        [
            {
                "v": 1,
                "kind": "action",
                "action_id": 1,
                "flow": 7,
                "lane": "browser",
                "action": "browser.navigate",
                "app": "browser",
                "seq": 1,
                "ts": 1_700_000_000_100,
                "up_ms": 100,
                "params": {"url": "https://example.com/"},
            },
            {
                "v": 1,
                "kind": "outcome",
                "action_id": 1,
                "flow": 7,
                "lane": "browser",
                "action": "browser.navigate",
                "outcome": "settled",
                "duration_ms": 4,
                "seq": 2,
                "ts": 1_700_000_000_104,
                "up_ms": 104,
            },
        ],
    )
    write_jsonl(
        session / "browser.jsonl",
        [
            {
                "v": 1,
                "kind": "event",
                "event": "cursor.jump",
                "lane": "browser",
                "flow": 7,
                "seq": 3,
                "ts": 1_700_000_000_200,
                "up_ms": 200,
                "dir": "Down",
            },
            {
                "v": 1,
                "kind": "event",
                "event": "history.canonical",
                "lane": "browser",
                "flow": 8,
                "seq": 4,
                "ts": 1_700_000_000_300,
                "up_ms": 300,
            },
        ],
    )
    write(
        root / "app.log",
        "[1700000000] INFO: cursor dock free -> #1 Button\n"
        "[1700000001] INFO: unrelated\n",
    )
    write(root / "app.log.1", "[1699999999] INFO: cursor dock old -> free\n")
    return session


class PathTests(unittest.TestCase):
    def test_windows_paths(self) -> None:
        paths = logs.resolve_paths(
            platform="win32",
            env={"APPDATA": "C:/Users/a/AppData/Roaming"},
            home=Path("C:/Users/a"),
        )
        base = Path("C:/Users/a/AppData/Roaming") / logs.PKG_NAME
        self.assertEqual(paths.data_dir, base)
        self.assertEqual(paths.log_dir, base)
        self.assertEqual(paths.app_log, base / "app.log")
        self.assertEqual(paths.trace_root, base / "trace")
        self.assertEqual(paths.shots_dir, base / "shots")

    def test_macos_splits_config_and_state(self) -> None:
        home = Path("/Users/a")
        paths = logs.resolve_paths(
            platform="darwin",
            env={"XDG_STATE_HOME": "/Users/a/state"},
            home=home,
        )
        self.assertEqual(
            paths.data_dir, home / "Library" / "Application Support" / logs.PKG_NAME
        )
        self.assertEqual(paths.log_dir, Path("/Users/a/state") / logs.PKG_NAME)
        self.assertNotEqual(paths.data_dir, paths.log_dir)

    def test_linux_splits_config_and_state(self) -> None:
        home = Path("/home/a")
        paths = logs.resolve_paths(
            platform="linux",
            env={"XDG_CONFIG_HOME": "/cfg", "XDG_STATE_HOME": "/state"},
            home=home,
        )
        self.assertEqual(paths.data_dir, Path("/cfg") / logs.PKG_NAME)
        self.assertEqual(paths.log_dir, Path("/state") / logs.PKG_NAME)

    def test_data_override_wins_everywhere(self) -> None:
        paths = logs.resolve_paths(
            platform="darwin",
            env={"SDSC_DATA_DIR": "/sandbox", "XDG_STATE_HOME": "/state"},
            home=Path("/Users/a"),
        )
        self.assertEqual(paths.data_dir, Path("/sandbox"))
        self.assertEqual(paths.log_dir, Path("/sandbox"))
        self.assertEqual(paths.app_log, Path("/sandbox") / "app.log")
        self.assertEqual(paths.trace_root, Path("/sandbox") / "trace")


class OutcomeTests(unittest.TestCase):
    def test_common_success_outcomes_are_not_failures(self) -> None:
        for outcome in ("handled", "load_finished", "launched", "installed"):
            self.assertFalse(logs.is_failure(outcome), outcome)
        for outcome in ("noop", "timeout", "stalled", "unfinished"):
            self.assertTrue(logs.is_failure(outcome), outcome)


class SessionTests(unittest.TestCase):
    def test_latest_and_prefix_selection(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            first = fixture(root)
            second = root / "trace" / "session-200"
            second.mkdir()
            self.assertEqual(logs.select_session(root / "trace", "latest"), second)
            self.assertEqual(logs.select_session(root / "trace", "100"), first)
            self.assertEqual(
                logs.select_session(root / "trace", "session-100"), first
            )
            self.assertEqual(logs.select_session(root / "trace", str(first)), first)
            self.assertEqual(logs.select_session(root / "trace", str(root)), second)
            self.assertEqual(logs.select_session(root / "trace", str(root / "trace")), second)

    def test_manifest_started_is_milliseconds(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            session = fixture(root)
            info = logs.manifest_summary(session)
            self.assertEqual(info["started_iso"], "2023-11-14T22:13:20Z")


class CliTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.session = fixture(self.root)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_paths_json(self) -> None:
        code, out, _err = run_cli(
            "paths", "--data-dir", str(self.root), "--json"
        )
        self.assertEqual(code, 0)
        payload = json.loads(out)
        self.assertEqual(Path(payload["data_dir"]), self.root)
        self.assertEqual(Path(payload["app_log"]), self.root / "app.log")
        self.assertTrue(payload["latest_session"]["started_iso"])

    def test_list_shows_started_time(self) -> None:
        code, out, _err = run_cli("list", "--data-dir", str(self.root))
        self.assertEqual(code, 0)
        self.assertIn("session-100", out)
        self.assertIn("started=2023-11-14T22:13:20Z", out)
        self.assertNotIn("started=?", out)

    def test_summary(self) -> None:
        code, out, _err = run_cli("summary", "--data-dir", str(self.root))
        self.assertEqual(code, 0)
        self.assertIn("actions=1 outcomes=1 failures=0", out)
        self.assertIn("browser.jsonl=2", out)
        self.assertIn("cursor.jump=1", out)

    def test_timeline_reads_actions_lane(self) -> None:
        code, out, _err = run_cli(
            "timeline", "--app", "browser", "--data-dir", str(self.root)
        )
        self.assertEqual(code, 0)
        self.assertIn("begin browser:browser.navigate", out)
        self.assertIn("-> settled browser.navigate", out)
        self.assertNotIn("cursor.jump", out)

    def test_find_app_and_rotation(self) -> None:
        code, out, _err = run_cli(
            "find", "cursor dock", "--source", "app", "--data-dir", str(self.root)
        )
        self.assertEqual(code, 0)
        self.assertIn("app.log:1:", out)
        self.assertIn("app.log.1:1:", out)

    def test_find_trace_event_only(self) -> None:
        code, out, _err = run_cli(
            "find",
            "--source",
            "trace",
            "--event",
            "cursor.*",
            "--data-dir",
            str(self.root),
        )
        self.assertEqual(code, 0)
        self.assertIn("cursor.jump", out)
        self.assertNotIn("history.canonical", out)

    def test_find_no_match_explains_search(self) -> None:
        code, out, _err = run_cli(
            "find", "does-not-exist", "--data-dir", str(self.root)
        )
        self.assertEqual(code, 1)
        self.assertIn("No matches", out)
        self.assertIn("searched app:", out)
        self.assertIn("searched trace:", out)

    def test_flow_filters_parent_flow(self) -> None:
        code, out, _err = run_cli("flow", "7", "--data-dir", str(self.root))
        self.assertEqual(code, 0)
        self.assertIn("browser.navigate", out)
        self.assertIn("cursor.jump", out)
        self.assertNotIn("history.canonical", out)

    def test_tail_app_and_trace(self) -> None:
        code, out, _err = run_cli(
            "tail", "app", "--lines", "1", "--data-dir", str(self.root)
        )
        self.assertEqual(code, 0)
        self.assertIn("unrelated", out)
        self.assertNotIn("cursor dock", out)

        code, out, _err = run_cli(
            "tail",
            "trace",
            "--lane",
            "browser",
            "--lines",
            "1",
            "--data-dir",
            str(self.root),
        )
        self.assertEqual(code, 0)
        self.assertIn("history.canonical", out)


if __name__ == "__main__":
    unittest.main()
