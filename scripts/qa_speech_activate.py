#!/usr/bin/env python3
"""Speech activation QA: prove STT starts (or fails exactly as expected).

Installs the loopback sherpa runtime + model through Home (same path as
`qa_speech_install.py` phase A, no update leg), then launches Dictation from
the Dictation tile and holds it open while the backend loads.

Expectation depends on the fixture flavor (auto-detected from the installed
`onnxruntime.dll` in the sandbox — MZ header and >= 1 MB means real):

- real fixtures (`qa_speech_seed_fixtures.py --real`): at least one
  `osk.dictation.started` and zero `osk.dictation.error`. Needs a default
  audio input device on the host; without one the backend reports
  "no default input device found" and the script exits 2 (environment).
- stub fixtures (default): at least one `osk.dictation.error` containing
  "failed to load onnxruntime.dll". This locks in the known loopback
  limitation — stubs are install-shape only — so a *changed* failure (or a
  silent one) fails loudly instead of passing as green.

Usage:
    SDSC_SHERPA_QA_RUNTIME_DIR=... SDSC_SHERPA_QA_MODEL_DIR=... \
        python scripts/qa_speech_activate.py

~4 minutes (install floor + 35 s listening hold).
"""

from __future__ import annotations

import argparse
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path

import qa_offscreen

sys.path.insert(0, str(Path(__file__).resolve().parent))
import install_qa_web

ROOT = Path(__file__).resolve().parent.parent

REAL_DLL_FLOOR_BYTES = 1_000_000
PE_MAGIC = b"MZ"
STUB_ERROR_NEEDLE = "failed to load onnxruntime.dll"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument("--keep", action="store_true", help="keep the app running")
    parser.add_argument(
        "--expect",
        choices=("auto", "started", "stub-error"),
        default="auto",
        help="override the auto-detected expectation",
    )
    return parser.parse_args()


def write_plan(session: Path) -> None:
    actions = [
        {"app": "browser", "action": "screen.home", "params": {}},
        # Launcher -> Browser -> Keyboard -> Dictation.
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        # Triangle menu on Dictation, Confirm starts the two-step install
        # (loopback manifests carry no consent gate).
        {"app": "launcher", "action": "home.action_menu", "params": {}},
        {"app": "launcher", "action": "home.menu_confirm", "params": {}},
        {"app": "launcher", "action": "wait", "params": {}},
        # Install floor: loopback payload (real fixtures ~100 MB) must land
        # before activation. Later steps must not dispatch before it ends.
        {"app": "launcher", "action": "wait", "params": {"duration_ms": 180000}},
        # Dismiss Home, re-focus the Dictation tile, launch it.
        {"app": "browser", "action": "screen.ps", "params": {}},
        {"app": "browser", "action": "screen.ps", "params": {}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.activate", "params": {}},
        # Hold the dictation open through load + capture start.
        {"app": "launcher", "action": "wait", "params": {"duration_ms": 35000}},
        {"app": "launcher", "action": "pad.tap", "params": {"button": "circle"}},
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


def read_jsonl(path: Path) -> list[dict]:
    rows = []
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return rows
    for line in text.splitlines():
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return rows


def installed_dll(sandbox: Path) -> Path | None:
    base = sandbox / "lib" / "sherpa" / "runtimes"
    if not base.is_dir():
        return None
    for runtime in sorted(base.iterdir()):
        dll = runtime / "onnxruntime.dll"
        if dll.is_file():
            return dll
    return None


def dll_is_real(dll: Path) -> bool:
    try:
        if dll.stat().st_size < REAL_DLL_FLOOR_BYTES:
            return False
        with dll.open("rb") as handle:
            return handle.read(2) == PE_MAGIC
    except OSError:
        return False


def install_present(sandbox: Path) -> bool:
    dll = installed_dll(sandbox)
    if dll is None:
        return False
    present = install_qa_web.speech_appdata_present_for_data_dir(sandbox)
    return bool(present["model"])


def find_sandbox(replay_root: Path, before: set, session: Path):
    if not replay_root.is_dir():
        return None
    candidates = set(replay_root.glob(f"{session.name}-*")) - before
    if not candidates:
        return None
    return max(candidates, key=lambda p: p.stat().st_mtime_ns)


def main() -> int:
    args = parse_args()
    exe = args.exe or ROOT / "target" / "debug" / ("sdsc-utils.exe" if os.name == "nt" else "sdsc-utils")
    if not exe.is_file():
        print(f"error: executable not found: {exe}", file=sys.stderr)
        return 2
    if not os.environ.get("SDSC_SHERPA_QA_RUNTIME_DIR"):
        print("error: set SDSC_SHERPA_QA_RUNTIME_DIR to a fixture dir", file=sys.stderr)
        return 2
    if not os.environ.get("SDSC_SHERPA_QA_MODEL_DIR"):
        print("error: set SDSC_SHERPA_QA_MODEL_DIR to a fixture dir", file=sys.stderr)
        return 2

    stamp = time.strftime("%Y%m%d-%H%M%S")
    session = Path(tempfile.gettempdir()) / "sdsc-speech-activate-qa" / stamp
    session.mkdir(parents=True, exist_ok=True)
    write_plan(session)

    port = free_port()
    console = install_qa_web.Console(port)
    console.speech_runtime_version = os.environ.get("SDSC_SHERPA_QA_VERSION", "qa-1")
    console.speech_model_id = os.environ.get("SDSC_SHERPA_QA_MODEL_ID", "qa-model")
    console.speech_model_label = os.environ.get("SDSC_SHERPA_QA_MODEL_LABEL", "QA loopback model")
    try:
        console.ensure_speech()
    except RuntimeError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2
    if not console.speech or not console.speech.get("runtime") or not console.speech.get("model"):
        print("error: loopback speech payloads did not build", file=sys.stderr)
        return 2
    if console.speech.get("stub"):
        print(f"note: {console.speech.get('stub_note', 'stub fixtures')}")

    install_qa_web.Handler.console = console
    server = ThreadingHTTPServer(("127.0.0.1", port), install_qa_web.Handler)
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()

    env = os.environ.copy()
    env.pop("SDSC_SHERPA_QA_RUNTIME_DIR", None)
    env.pop("SDSC_SHERPA_QA_MODEL_DIR", None)
    env["SDSC_SHERPA_RUNTIME_MANIFEST_URL"] = console.speech_runtime_manifest_url()
    env["SDSC_SHERPA_MODEL_MANIFEST_URL"] = console.speech_model_manifest_url()
    qa_offscreen.apply_env(env)
    print(f"session={session}")
    replay_root = Path(tempfile.gettempdir()) / "sdsc-replay"
    before = set(replay_root.glob(f"{session.name}-*")) if replay_root.is_dir() else set()
    proc = subprocess.Popen(
        [str(exe), "--trace-replay", str(session), "--flow", "1"],
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    offscreen = qa_offscreen.watch(proc.pid)
    try:
        deadline = time.time() + 420
        sandbox = None
        while time.time() < deadline and proc.poll() is None:
            sandbox = find_sandbox(replay_root, before, session)
            if sandbox is not None and install_present(sandbox):
                break
            time.sleep(0.5)
        else:
            sandbox = find_sandbox(replay_root, before, session)
        if sandbox is None or not install_present(sandbox):
            print("error: loopback speech install did not finish", file=sys.stderr)
            return 1
        print("speech installed; waiting for activation to resolve")
        # The plan holds dictation open 35 s, then cancels; wait for the
        # process to go idle past the plan before reading the trace.
        deadline = time.time() + 240
        while time.time() < deadline and proc.poll() is None:
            manifests = list(sandbox.glob("trace/session-*/manifest.jsonl"))
            if manifests and '"replay.done"' in manifests[0].read_text(
                encoding="utf-8", errors="replace"
            ):
                break
            time.sleep(0.5)

        dll = installed_dll(sandbox)
        real = dll is not None and dll_is_real(dll)
        expect = args.expect
        if expect == "auto":
            expect = "started" if real else "stub-error"
        print(f"fixtures: {'real' if real else 'stub'} (dll={dll}); expecting {expect}")

        platform: list[dict] = []
        for lane in sorted((sandbox / "trace").glob("session-*/platform.jsonl")):
            platform.extend(read_jsonl(lane))
        starts = [r for r in platform if r.get("event") == "osk.dictation.start"]
        started = [r for r in platform if r.get("event") == "osk.dictation.started"]
        errors = [r for r in platform if r.get("event") == "osk.dictation.error"]
        print(f"start={len(starts)} started={len(started)} errors={len(errors)}")
        for row in errors:
            print(f"  error: {row.get('error')}")

        if not starts:
            print("error: dictation never started (pad path did not reach STT)", file=sys.stderr)
            return 1
        if expect == "started":
            if errors:
                print("error: unexpected dictation error with real fixtures", file=sys.stderr)
                return 1
            if not started:
                print("error: no osk.dictation.started with real fixtures", file=sys.stderr)
                print("hint: host needs a default audio input device", file=sys.stderr)
                return 1
        else:
            if not any(STUB_ERROR_NEEDLE in str(r.get("error", "")) for r in errors):
                print(
                    f"error: expected stub LoadLibrary failure ({STUB_ERROR_NEEDLE!r}); "
                    "activation failed differently — investigate",
                    file=sys.stderr,
                )
                return 1
        if not offscreen.report():
            return 1
        print("speech activate passed")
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
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
