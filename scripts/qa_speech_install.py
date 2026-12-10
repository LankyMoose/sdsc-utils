#!/usr/bin/env python3
"""Two-phase speech DLC test: fresh install, then OOB update (no OS input).

Phase A drives a real Dictation install through Home with synthetic replay
input: screen.home → move to the Dictation tile → install menu → Confirm.
Phase B bumps the loopback runtime version and rebuilds the payload, then the
plan's second half (held on a duration floor past the bump) dismisses and
re-opens Home — the open chain re-checks manifests, the tile offers Update,
and Confirm applies it.

(Loopback manifests skip the download-consent gate, which only applies to
builtin defaults; consent copy is exercised manually against the real feed.)

The loopback server (`install_qa_web` DLC machinery) serves the sherpa
runtime tarball and the per-file model set from local fixtures:

  SDSC_SHERPA_QA_RUNTIME_DIR  (needs sherpa-onnx-c-api.dll + onnxruntime.dll)
  SDSC_SHERPA_QA_MODEL_DIR    (needs encoder*.onnx + decoder*.onnx +
                               joiner*.onnx + tokens.txt)

Asserts the versioned install dirs plus current-pointer files land under the
private APPDATA, mirroring the app's own resolvers — first runtime qa-1 with
model qa-model, then runtime qa-2 after the Update flow.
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


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="debug sdsc-utils executable")
    parser.add_argument("--keep", action="store_true", help="keep the app running")
    return parser.parse_args()


def write_plan(session: Path) -> None:
    actions = [
        {"app": "browser", "action": "screen.home", "params": {}},
        # Launcher -> Browser -> Keyboard -> Dictation.
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        # Triangle menu on Dictation, Confirm starts the full two-step flow
        # (loopback manifests carry no consent gate; builtins ask first).
        {"app": "launcher", "action": "home.action_menu", "params": {}},
        {"app": "launcher", "action": "home.menu_confirm", "params": {}},
        # (The replay driver auto-opens the Browser for browser-app steps, so
        # waits stay on the launcher app to keep Home visible throughout.)
        {"app": "launcher", "action": "wait", "params": {}},
        # Sync floor: the harness bumps the loopback runtime version past
        # this point. Later steps must not dispatch before the bump lands.
        {"app": "launcher", "action": "wait", "params": {"duration_ms": 150000}},
        # Dismiss Home, then re-open: the open chain re-checks manifests and
        # the Dictation tile offers Update for the bumped runtime.
        {"app": "browser", "action": "screen.ps", "params": {}},
        {"app": "browser", "action": "screen.ps", "params": {}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.move_x", "params": {"delta": 1}},
        {"app": "launcher", "action": "home.action_menu", "params": {}},
        {"app": "launcher", "action": "home.menu_confirm", "params": {}},
        {"app": "launcher", "action": "wait", "params": {}},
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


def runtime_version_present(sandbox: Path, version: str) -> bool:
    """A versioned runtime dir with both DLLs (mirrors the app resolver)."""
    path = sandbox / "lib" / "sherpa" / "runtimes" / f"runtime-{version}"
    return (
        path.is_dir()
        and (path / "sherpa-onnx-c-api.dll").is_file()
        and (path / "onnxruntime.dll").is_file()
    )


def find_sandbox(replay_root: Path, before: set, session: Path):
    if not replay_root.is_dir():
        return None
    candidates = set(replay_root.glob(f"{session.name}-*")) - before
    if not candidates:
        return None
    return max(candidates, key=lambda p: p.stat().st_mtime_ns)


def wait_for(proc, deadline, ready, replay_root, before, session) -> bool:
    sandbox = find_sandbox(replay_root, before, session)
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        if sandbox is None:
            sandbox = find_sandbox(replay_root, before, session)
        if sandbox is not None and ready(sandbox):
            return True
        time.sleep(0.5)
    return False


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
    session = Path(tempfile.gettempdir()) / "sdsc-speech-install-qa" / stamp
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

    install_qa_web.Handler.console = console
    server = ThreadingHTTPServer(("127.0.0.1", port), install_qa_web.Handler)
    server_thread = threading.Thread(target=server.serve_forever, daemon=True)
    server_thread.start()

    env = os.environ.copy()
    # Replay sandboxes its own data dir (SDSC_DATA_DIR); APPDATA is unused.
    # Fixture dirs would bypass the install flow entirely; the loopback
    # manifests must be the only source.
    env.pop("SDSC_SHERPA_QA_RUNTIME_DIR", None)
    env.pop("SDSC_SHERPA_QA_MODEL_DIR", None)
    env["SDSC_SHERPA_RUNTIME_MANIFEST_URL"] = console.speech_runtime_manifest_url()
    env["SDSC_SHERPA_MODEL_MANIFEST_URL"] = console.speech_model_manifest_url()
    qa_offscreen.apply_env(env)
    print(f"session={session}")
    replay_root = Path(tempfile.gettempdir()) / "sdsc-replay"
    before = (
        set(replay_root.glob(f"{session.name}-*")) if replay_root.is_dir() else set()
    )
    proc = subprocess.Popen(
        [str(exe), "--trace-replay", str(session), "--flow", "1"],
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    offscreen = qa_offscreen.watch(proc.pid)
    sandbox = None
    try:
        # The install worker downloads/verifies/installs both steps in the
        # background; the replay plan only drives the menu. Poll the replay
        # sandbox data dir the same way the app resolvers do.
        deadline = time.time() + 420
        if not wait_for(
            proc,
            deadline,
            lambda sb: runtime_version_present(sb, "qa-1")
            and install_qa_web.speech_appdata_present_for_data_dir(sb)["model"],
            replay_root,
            before,
            session,
        ):
            print("error: fresh two-step speech install did not finish", file=sys.stderr)
            return 1
        print("speech installed: runtime=qa-1 model=qa-model")
        # Phase B: bump the loopback runtime and rebuild the payload. The
        # plan holds on its duration floor past this point; the Home re-open
        # after it re-checks manifests and the Dictation tile offers Update.
        console.speech_runtime_version = "qa-2"
        try:
            console.ensure_speech()
        except RuntimeError as err:
            print(f"error: {err}", file=sys.stderr)
            return 1
        sandbox = find_sandbox(replay_root, before, session)
        if sandbox is None or not wait_for(
            proc,
            deadline,
            lambda sb: runtime_version_present(sb, "qa-2"),
            replay_root,
            before,
            session,
        ):
            print("error: speech runtime update to qa-2 did not finish", file=sys.stderr)
            return 1
        print("speech updated: runtime=qa-2 model=qa-model")
        if not offscreen.report():
            return 1
        print("speech install passed")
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
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
