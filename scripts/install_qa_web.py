#!/usr/bin/env python3
"""Local install-flow QA console for SDSC Utils.

One loopback process serves:

    /                                   control page
    /api/state                          JSON snapshot
    /api/config                         POST manifest + engine choice
    /api/prepare                        POST build, stage, launch (async)
    /api/relaunch                       POST rerun the last install
    /api/stop                           POST stop the launched app
    /api/clear                          POST remove QA installs/appdata
    /repos/LankyMoose/sdsc-utils/releases/latest
                                        fake GitHub release API
    /engine-manifest                    BrowserEngine DLC manifest
    /sherpa-runtime-manifest            sherpa runtime DLC manifest
    /sherpa-model-manifest              sherpa model DLC manifest
    /downloads/<file>                   engine DLC zip
    /downloads/sherpa/<file>            sherpa runtime tarball + model files

The point of the console is to run a standalone install that has **no DLC
yet**. `Build & launch` builds the app, copies only the exe into the QA
install, points `APPDATA` at a private directory, and starts it. Home then
shows Browser and Dictation as not installed; their Install actions download
from this server and attach in-process without restarting the app.

DLCs are handled through one loopback shape: a manifest route plus local
payload files under `/downloads/`. The Browser engine is a single zip; the
sherpa runtime is a tarball; the sherpa model is a per-file set (each file
carries its own SHA-256, mirroring the HF layout).

Check `Preinstall engine in APPDATA` to copy the engine into the private
`%APPDATA%\\sdsc-utils` store, for the already-installed path. The portable zip
still contains only the exe. `Rebuild install` resets the install and its
private appdata, including any engine downloaded during a previous walk-through.

The app reads `SDSC_UPDATE_API_URL` in debug builds or release builds
compiled with `--features qa-feed`; `SDSC_CEF_DLC_URL`/`SHA256` drive the
engine install. `SDSC_CEF_NO_BUILD_FALLBACK=1` stops the app from finding the
build machine's CEF runtime, so a clean install really is clean. The sherpa
side mirrors it: `SDSC_SHERPA_RUNTIME_MANIFEST_URL` and
`SDSC_SHERPA_MODEL_MANIFEST_URL` point at the loopback manifests, or the
`SDSC_SHERPA_RUNTIME_DIR` / `SDSC_SHERPA_MODEL_DIR` overrides skip installs
entirely by using a directory directly.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import traceback
import webbrowser
import zipfile
from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlparse

import qa_offscreen

REPO = Path(__file__).resolve().parent.parent
OUT = REPO / "target" / "install-qa"
DOWNLOADS = OUT / "downloads"
PORTABLE = OUT / "portable"
INSTALLS = OUT / "installs"
APPDATA_ROOT = OUT / "appdata"
STATE_PATH = OUT / "state.json"

CEF_FILES = [
    "libcef.dll",
    "chrome_elf.dll",
    "d3dcompiler_47.dll",
    "dxcompiler.dll",
    "vk_swiftshader.dll",
    "vk_swiftshader_icd.json",
    "vulkan-1.dll",
    "icudtl.dat",
    "resources.pak",
    "chrome_100_percent.pak",
    "chrome_200_percent.pak",
    "v8_context_snapshot.bin",
    "CREDITS.html",
]
CEF_DIRS = ["locales", "swiftshader"]
TAG_RE = re.compile(r"^v?\d+\.\d+\.\d+$")
GITHUB_RELEASE_PREFIX = "https://github.com/"

# Local sherpa fixtures for loopback DLC payloads. When set, the console
# builds installable payloads from these dirs instead of requiring network
# downloads; the app then installs them through the normal Dictation flow.
SHERPA_QA_RUNTIME_DIR = os.environ.get("SDSC_SHERPA_QA_RUNTIME_DIR", "").strip()
SHERPA_QA_MODEL_DIR = os.environ.get("SDSC_SHERPA_QA_MODEL_DIR", "").strip()

# License/source shown in the loopback manifests (QA-only values; the app
# surfaces them in its install-consent text).
SHERPA_QA_LICENSE = "QA loopback fixture (unlicensed)"
SHERPA_QA_SOURCE = "loopback fixture"


def cargo_version() -> str:
    try:
        text = (REPO / "Cargo.toml").read_text(encoding="utf-8")
    except OSError:
        return "?"
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    return match.group(1) if match else "?"


def git_rev() -> tuple[str, bool]:
    try:
        rev = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=str(REPO),
            capture_output=True,
            text=True,
        )
        dirty = subprocess.run(
            ["git", "status", "--porcelain"],
            cwd=str(REPO),
            capture_output=True,
            text=True,
        )
        return (
            rev.stdout.strip() if rev.returncode == 0 else "?",
            bool(dirty.stdout.strip()),
        )
    except OSError:
        return "?", False


def sha256_file(path: Path) -> str:
    hasher = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def find_cef_dir() -> Path | None:
    candidates = []
    env = os.environ.get("CEF_PATH")
    if env:
        raw = Path(env)
        candidates.extend([raw / "cef_windows_x86_64", raw / "cef", raw])
    for profile in ("release", "debug"):
        build = REPO / "target" / profile / "build"
        if build.is_dir():
            candidates.extend(sorted(build.glob("cef-dll-sys-*/out/cef_windows_x86_64")))
    for path in candidates:
        if (path / "libcef.dll").is_file() and (path / "resources.pak").is_file():
            return path
    return None


def normalize_tag(raw: str) -> str | None:
    raw = raw.strip()
    if not TAG_RE.fullmatch(raw):
        return None
    return raw if raw.startswith("v") else f"v{raw}"


def version_key(tag: str) -> tuple[int, int, int]:
    parts = tag.lstrip("v").split(".")
    return int(parts[0]), int(parts[1]), int(parts[2])


def build_env() -> dict:
    """Environment for cargo builds: winget Links carries cmake/ninja on the
    usual Windows dev box, which a console launched outside that shell may not
    have inherited."""
    env = os.environ.copy()
    links = Path(os.environ.get("LOCALAPPDATA", "")) / "Microsoft" / "WinGet" / "Links"
    if links.is_dir():
        env["PATH"] = str(links) + os.pathsep + env.get("PATH", "")
    return env


def exe_for(flavor: str) -> Path:
    name = "sdsc-utils.exe" if os.name == "nt" else "sdsc-utils"
    if flavor == "debug":
        return REPO / "target" / "debug" / name
    return REPO / "target" / "release" / name


def appdata_for(name: str) -> Path:
    return APPDATA_ROOT / name


def make_session_id(flavor: str) -> str:
    stamp = time.strftime("%Y%m%d-%H%M%S")
    safe = "".join(ch if ch.isalnum() or ch in "-._" else "-" for ch in flavor).strip("-") or "run"
    return f"{stamp}-{safe}"


def seed_session_appdata(base: Path, session: Path) -> None:
    """Copy carry-over state into a fresh per-session appdata.

    Keeps prefs/engine pointers so the launched app behaves like the normal QA
    flavor, but leaves logs/traces/shots behind so each session is inspectable.
    """
    src = base / "sdsc-utils"
    dst = session / "sdsc-utils"
    if not src.is_dir():
        dst.mkdir(parents=True, exist_ok=True)
        return
    dst.mkdir(parents=True, exist_ok=True)
    for name in (
        "prefs.json",
        "controllers.json",
        "analytics.json",
        "steam_library.json",
        "cef-engine.current",
    ):
        s = src / name
        if s.is_file():
            try:
                shutil.copy2(s, dst / name)
            except OSError:
                pass
    # Large payloads (speech models/runtime, CEF engine) live under lib/ or are
    # referenced by pointers. Link them into the session so the app sees the
    # same installed add-ons without copying gigabytes.
    for name in ("lib", "cef-engine"):
        s = src / name
        d = dst / name
        if not s.exists() or d.exists():
            continue
        try:
            if os.name == "nt" and s.is_dir():
                subprocess.run(
                    ["cmd", "/c", "mklink", "/J", str(d), str(s)],
                    capture_output=True,
                    check=False,
                )
            else:
                d.symlink_to(s, target_is_directory=s.is_dir())
        except OSError:
            pass


def engine_appdata_present(appdata: Path) -> bool:
    """Mirror the app resolver: pointer target first, legacy `cef-engine`."""
    root = appdata / "sdsc-utils"
    pointer = root / "cef-engine.current"
    if pointer.is_file():
        try:
            raw = pointer.read_text(encoding="utf-8").strip()
        except OSError:
            return False
        if not raw:
            return False
        path = Path(raw)
        if not path.is_absolute():
            path = root / path
        return (path / "libcef.dll").is_file()
    return (root / "cef-engine" / "libcef.dll").is_file()


def speech_payload_stub_note() -> str | None:
    """Detect install-shape stub payloads in the built loopback downloads.

    Stub fixtures (a few text bytes) pass presence checks, install, verify,
    and receipt cleanly, but any real STT activation fails at LoadLibrary
    (0x800700C1). Returns a human-readable caution when the built artifacts
    cannot be genuine, else None. Inspects the built downloads (not the
    fixture dirs) so console restarts report the same note.
    """
    runtime_archive = DOWNLOADS / "sherpa-runtime.tar.bz2"
    if runtime_archive.is_file():
        try:
            with tarfile.open(runtime_archive, "r:bz2") as tf:
                for name in ("onnxruntime.dll", "sherpa-onnx-c-api.dll"):
                    try:
                        member = tf.getmember(name)
                    except KeyError:
                        return f"loopback runtime tarball lacks {name}"
                    if member.size < 1_000_000:
                        return (
                            f"speech fixtures are stubs ({name} is "
                            f"{member.size:,} bytes, not a real build) — installs "
                            "pass but STT activation fails at load (0x800700C1); "
                            "run qa_speech_seed_fixtures.py --real for working STT"
                        )
                    reader = tf.extractfile(member)
                    if reader is None or reader.read(2) != b"MZ":
                        return (
                            f"speech fixtures are stubs ({name} is not a PE DLL) — "
                            "installs pass but STT activation fails at load "
                            "(0x800700C1); run qa_speech_seed_fixtures.py --real "
                            "for working STT"
                        )
        except (tarfile.TarError, OSError) as err:
            return f"loopback runtime tarball unreadable: {err}"
    model_dir = DOWNLOADS / "sherpa"
    if model_dir.is_dir():
        for pattern in ("encoder*.onnx", "decoder*.onnx", "joiner*.onnx"):
            matches = sorted(model_dir.glob(pattern))
            if not matches:
                return f"loopback model set lacks {pattern}"
            if matches[0].stat().st_size < 65_536:
                return (
                    f"speech fixtures are stubs ({matches[0].name} is "
                    f"{matches[0].stat().st_size:,} bytes, not a real model) — "
                    "installs pass but STT activation fails; run "
                    "qa_speech_seed_fixtures.py --real for working STT"
                )
    return None


def _find_prefixed(files: list[Path], prefix: str, suffix: str) -> Path | None:
    """Deterministic pick mirroring `find_one` (lexicographically smallest)."""
    matches = sorted(
        (p for p in files if p.name.startswith(prefix) and p.name.endswith(suffix)),
        key=lambda p: p.name,
    )
    return matches[0] if matches else None


def speech_fixture_model_files(fixture: Path) -> list[Path]:
    """Model file set mirroring the app's `find_model_files` (encoder*,
    decoder*, joiner* `.onnx` + exact `tokens.txt`)."""
    if not fixture.is_dir():
        return []
    entries = [p for p in fixture.iterdir() if p.is_file()]
    picked = [
        _find_prefixed(entries, "encoder", ".onnx"),
        _find_prefixed(entries, "decoder", ".onnx"),
        _find_prefixed(entries, "joiner", ".onnx"),
    ]
    if any(p is None for p in picked):
        return []
    tokens = fixture / "tokens.txt"
    if not tokens.is_file():
        return []
    return [*picked, tokens]


def speech_appdata_present_for_data_dir(data_dir: Path) -> dict:
    """Mirror the app resolvers against a data dir (`resolve_*` read pointers
    under `<data>/lib/sherpa/`)."""
    lib = data_dir / "lib" / "sherpa"
    present = {"runtime": False, "model": False}
    try:
        pointer = (lib / "current-runtime.txt").read_text(encoding="utf-8").strip()
    except OSError:
        pointer = ""
    if pointer:
        path = Path(pointer)
        if not path.is_absolute():
            path = data_dir / path
        present["runtime"] = (
            path.is_dir()
            and (path / "sherpa-onnx-c-api.dll").is_file()
            and (path / "onnxruntime.dll").is_file()
        )
    try:
        pointer = (lib / "current-model.txt").read_text(encoding="utf-8").strip()
    except OSError:
        pointer = ""
    if pointer:
        path = Path(pointer)
        if not path.is_absolute():
            path = data_dir / path
        present["model"] = bool(path.is_dir() and speech_fixture_model_files(path))
    return present


def speech_appdata_present(appdata: Path) -> dict:
    """Presence check for a console-managed install (`appdata` holds the
    `sdsc-utils` data dir)."""
    return speech_appdata_present_for_data_dir(appdata / "sdsc-utils")


class Console:
    def __init__(self, port: int):
        self.port = port
        self.lock = threading.RLock()
        self.proc: subprocess.Popen | None = None
        self.running_flavor: str | None = None
        self.running_pid: int | None = None
        self.building = False
        self.building_since: float | None = None
        self.build_error: str | None = None
        self.preparing = False
        self.prepare_step = ""
        self.prepare_error: str | None = None
        self.engine: dict | None = None
        self.requests = deque(maxlen=80)
        self.installed: dict[str, dict] = {}
        self.server: ThreadingHTTPServer | None = None
        self.last_flavor: str | None = None
        self.last_debug_open: str = ""
        self.last_controller_input = True
        self.last_automated = False
        self.offscreen: qa_offscreen.OffscreenWatch | None = None
        self.last_offscreen_ok: bool | None = None
        self.running_session_id: str | None = None
        self.running_session_data_dir: str | None = None
        self.last_session_id: str | None = None
        self.last_session_data_dir: str | None = None
        (
            self.manifest,
            self.engine_preinstalled,
            self.engine_version,
            self.engine_changelog,
            self.msix_mock,
            self.speech_preinstalled,
            self.speech_runtime_version,
            self.speech_model_id,
            self.speech_model_label,
        ) = self.load_state()
        self.speech: dict | None = None
        OUT.mkdir(parents=True, exist_ok=True)
        DOWNLOADS.mkdir(parents=True, exist_ok=True)
        PORTABLE.mkdir(parents=True, exist_ok=True)
        INSTALLS.mkdir(parents=True, exist_ok=True)
        APPDATA_ROOT.mkdir(parents=True, exist_ok=True)
        self.refresh_installed()
        self.load_engine_state()

    # -- state -----------------------------------------------------------

    def default_manifest(self):
        current = cargo_version()
        parts = current.split(".")
        try:
            major, minor, patch = (int(p) for p in parts[:3])
            tag = f"v{major}.{minor}.{patch + 1}"
        except (ValueError, IndexError):
            tag = "v1.7.4"
        return {
            "tag_name": tag,
            "name": tag,
            "html_url": f"https://github.com/LankyMoose/sdsc-utils/releases/tag/{tag}",
            "body": "",
            "assets": [],
        }

    def load_state(self):
        manifest = self.default_manifest()
        engine_preinstalled = False
        engine_version = "1.0.0"
        engine_changelog = "- Initial Browser engine package."
        msix_mock = False
        speech_preinstalled = False
        speech_runtime_version = "qa-1"
        speech_model_id = "qa-model"
        speech_model_label = "QA loopback model (en-us)"
        try:
            raw = json.loads(STATE_PATH.read_text(encoding="utf-8"))
            saved = raw.get("manifest")
            if isinstance(saved, dict):
                manifest.update(saved)
            engine_preinstalled = bool(
                raw.get("engine_preinstalled", raw.get("engine_bundled", False))
            )
            engine_version = str(raw.get("engine_version", engine_version))
            engine_changelog = str(raw.get("engine_changelog", engine_changelog))
            msix_mock = bool(raw.get("msix_mock", False))
            speech_preinstalled = bool(raw.get("speech_preinstalled", False))
            speech_runtime_version = str(
                raw.get("speech_runtime_version", speech_runtime_version)
            )
            speech_model_id = str(raw.get("speech_model_id", speech_model_id))
            speech_model_label = str(raw.get("speech_model_label", speech_model_label))
        except (OSError, ValueError):
            pass
        tag = normalize_tag(str(manifest.get("tag_name", "")))
        if not tag:
            tag = normalize_tag(str(manifest.get("name", "")))
        if not tag:
            tag = self.default_manifest()["tag_name"]
        manifest["tag_name"] = tag
        if not str(manifest.get("name", "")).strip():
            manifest["name"] = tag
        if not str(manifest.get("body", "")).strip():
            manifest["body"] = ""
        if not isinstance(manifest.get("assets"), list):
            manifest["assets"] = []
        url = str(manifest.get("html_url", "")).strip()
        if not url:
            url = f"https://github.com/LankyMoose/sdsc-utils/releases/tag/{tag}"
        manifest["html_url"] = url
        return (
            manifest,
            engine_preinstalled,
            engine_version,
            engine_changelog,
            msix_mock,
            speech_preinstalled,
            speech_runtime_version,
            speech_model_id,
            speech_model_label,
        )

    def save_state(self):
        with self.lock:
            STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
            STATE_PATH.write_text(
                json.dumps(
                    {
                        "manifest": self.manifest,
                        "engine_preinstalled": self.engine_preinstalled,
                        "engine_version": self.engine_version,
                        "engine_changelog": self.engine_changelog,
                        "msix_mock": self.msix_mock,
                        "speech_preinstalled": self.speech_preinstalled,
                        "speech_runtime_version": self.speech_runtime_version,
                        "speech_model_id": self.speech_model_id,
                        "speech_model_label": self.speech_model_label,
                    },
                    indent=2,
                )
                + "\n",
                encoding="utf-8",
            )

    def refresh_installed(self):
        with self.lock:
            found: dict[str, dict] = {}
            for entry in INSTALLS.iterdir() if INSTALLS.is_dir() else []:
                if not entry.is_dir():
                    continue
                exe = entry / ("sdsc-utils.exe" if os.name == "nt" else "sdsc-utils")
                if not exe.is_file():
                    continue
                marker = entry / ".qa-mode"
                mode = marker.read_text(encoding="utf-8").strip() if marker.is_file() else ""
                appdata = appdata_for(f"portable-{entry.name}")
                found[entry.name] = {
                    "tag": entry.name,
                    "path": str(entry),
                    "exe": str(exe),
                    "sidecar": (entry / "cef" / "libcef.dll").is_file(),
                    "engine_appdata": engine_appdata_present(appdata),
                    "speech_appdata": speech_appdata_present(appdata),
                    "mode": ":".join(mode.split(":")[:2]),
                    "appdata": str(appdata),
                }
            self.installed = found

    def feed_url(self):
        return f"http://127.0.0.1:{self.port}/repos/LankyMoose/sdsc-utils/releases/latest"

    def engine_manifest_url(self):
        return f"http://127.0.0.1:{self.port}/engine-manifest"

    def speech_runtime_manifest_url(self):
        return f"http://127.0.0.1:{self.port}/sherpa-runtime-manifest"

    def speech_model_manifest_url(self):
        return f"http://127.0.0.1:{self.port}/sherpa-model-manifest"

    def engine_manifest(self):
        engine = self.engine or {}
        return {
            "version": self.engine_version,
            "cef_version": "",
            "chromium_version": "",
            "url": engine.get("url", ""),
            "sha256": engine.get("sha256", ""),
            "size": int(engine.get("bytes", 0)),
            "changelog": self.engine_changelog,
        }

    def speech_manifests(self):
        """Loopback manifests mirroring `RuntimeManifest` /
        `SherpaModelManifest` JSON. Empty when no local payload is built."""
        speech = self.speech or {}
        runtime = speech.get("runtime") or {}
        model = speech.get("model") or {}
        return {
            "runtime": {
                "version": self.speech_runtime_version,
                "url": runtime.get("url", ""),
                "sha256": runtime.get("sha256", ""),
                "size": int(runtime.get("bytes", 0)),
            },
            "model": {
                "id": self.speech_model_id,
                "label": self.speech_model_label,
                "language": "en-us",
                "files": model.get("files", []),
                "license": SHERPA_QA_LICENSE,
                "source": SHERPA_QA_SOURCE,
            },
        }

    def api_state(self):
        ended_session = None
        with self.lock:
            self.refresh_installed()
            running = False
            pid = None
            if self.proc is not None:
                if self.proc.poll() is None:
                    running = True
                    pid = self.proc.pid
                else:
                    ended_session = self.running_session_id
                    self.proc = None
                    self.running_flavor = None
                    self.running_pid = None
                    self.running_session_id = None
                    self.running_session_data_dir = None
            rev, dirty = git_rev()
            cef = find_cef_dir()
            return {
                "version": cargo_version(),
                "git": rev,
                "dirty": dirty,
                "feed_url": self.feed_url(),
                "latest": self.manifest.get("tag_name", ""),
                "manifest": self.manifest,
                "engine_preinstalled": self.engine_preinstalled,
                "engine": self.engine,
                "running": running,
                "running_pid": pid,
                "running_flavor": self.running_flavor,
                "last_flavor": self.last_flavor,
                "last_debug_open": self.last_debug_open,
                "last_controller_input": self.last_controller_input,
                "last_automated": self.last_automated,
                "last_offscreen_ok": self.last_offscreen_ok,
                "running_session_id": self.running_session_id,
                "running_session_data_dir": self.running_session_data_dir,
                "last_session_id": self.last_session_id,
                "last_session_data_dir": self.last_session_data_dir,
                "preparing": self.preparing,
                "prepare_step": self.prepare_step,
                "prepare_error": self.prepare_error,
                "building": self.building,
                "building_since": self.building_since,
                "build_error": self.build_error,
                "cef": str(cef) if cef else None,
                "engine": self.engine,
                "engine_version": self.engine_version,
                "engine_changelog": self.engine_changelog,
                "msix_mock": self.msix_mock,
                "speech": self.speech,
                "speech_preinstalled": self.speech_preinstalled,
                "speech_runtime_version": self.speech_runtime_version,
                "speech_model_id": self.speech_model_id,
                "speech_model_label": self.speech_model_label,
                "installed": sorted(self.installed.values(), key=lambda x: version_key(x["tag"])),
                "requests": list(self.requests),
                "downloads": f"http://127.0.0.1:{self.port}/downloads/",
            }

    # -- actions ---------------------------------------------------------

    def load_engine_state(self):
        archive = DOWNLOADS / "cef-engine.zip"
        if archive.is_file():
            self.engine = {
                "path": str(archive),
                "url": f"http://127.0.0.1:{self.port}/downloads/cef-engine.zip",
                "sha256": sha256_file(archive),
                "bytes": archive.stat().st_size,
                "built_at": time.strftime(
                    "%Y-%m-%d %H:%M:%S", time.localtime(archive.stat().st_mtime)
                ),
            }
        self.load_speech_state()

    def ensure_engine(self):
        with self.lock:
            if self.engine and Path(self.engine.get("path", "")).is_file():
                return
        self._engine_worker()
        with self.lock:
            if not self.engine:
                raise RuntimeError("engine DLC zip unavailable (CEF runtime not found)")

    def _engine_worker(self):
        cef = find_cef_dir()
        if not cef:
            raise RuntimeError("CEF runtime not found; build the project or set CEF_PATH")
        archive = DOWNLOADS / "cef-engine.zip"
        tmp = DOWNLOADS / "cef-engine.zip.tmp"
        with zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as zf:
            for name in CEF_FILES:
                src = cef / name
                if src.is_file():
                    zf.write(src, name)
            for name in CEF_DIRS:
                src = cef / name
                if src.is_dir():
                    for path in src.rglob("*"):
                        if path.is_file():
                            zf.write(path, path.relative_to(cef))
        os.replace(tmp, archive)
        with self.lock:
            self.engine = {
                "path": str(archive),
                "url": f"http://127.0.0.1:{self.port}/downloads/cef-engine.zip",
                "sha256": sha256_file(archive),
                "bytes": archive.stat().st_size,
                "built_at": time.strftime("%Y-%m-%d %H:%M:%S"),
            }
        self.log(f"engine: {archive.name} ({archive.stat().st_size:,} bytes)")

    def speech_fixture_dirs(self):
        runtime = Path(SHERPA_QA_RUNTIME_DIR) if SHERPA_QA_RUNTIME_DIR else None
        model = Path(SHERPA_QA_MODEL_DIR) if SHERPA_QA_MODEL_DIR else None
        if runtime is not None and not runtime.is_dir():
            raise RuntimeError(
                f"SDSC_SHERPA_QA_RUNTIME_DIR is not a directory: {runtime}"
            )
        if model is not None and not model.is_dir():
            raise RuntimeError(f"SDSC_SHERPA_QA_MODEL_DIR is not a directory: {model}")
        return runtime, model

    def load_speech_state(self):
        """Rebuild payload descriptors from previously built loopback files."""
        runtime_archive = DOWNLOADS / "sherpa-runtime.tar.bz2"
        model_dir = DOWNLOADS / "sherpa"
        runtime = None
        if runtime_archive.is_file():
            runtime = {
                "path": str(runtime_archive),
                "url": f"http://127.0.0.1:{self.port}/downloads/sherpa-runtime.tar.bz2",
                "sha256": sha256_file(runtime_archive),
                "bytes": runtime_archive.stat().st_size,
                "built_at": time.strftime(
                    "%Y-%m-%d %H:%M:%S",
                    time.localtime(runtime_archive.stat().st_mtime),
                ),
            }
        files = []
        if model_dir.is_dir():
            for path in sorted(model_dir.iterdir(), key=lambda p: p.name):
                if not path.is_file():
                    continue
                files.append(
                    {
                        "name": path.name,
                        "url": f"http://127.0.0.1:{self.port}/downloads/sherpa/{path.name}",
                        "sha256": sha256_file(path),
                        "size": path.stat().st_size,
                    }
                )
        model = None
        if files:
            model = {
                "id": self.speech_model_id,
                "files": files,
                "built_at": time.strftime(
                    "%Y-%m-%d %H:%M:%S", time.localtime(model_dir.stat().st_mtime)
                ),
            }
        if runtime is not None or model is not None:
            self.speech = {"runtime": runtime, "model": model}
            self._note_speech_stub()

    def _note_speech_stub(self) -> None:
        """Flag install-shape stub payloads on the dashboard state.

        Must be called with the console lock held. The stub note is
        dashboard-only (`api_state` passes `self.speech` through verbatim);
        the app-facing manifests in `speech_manifests()` pick explicit keys.
        """
        note = speech_payload_stub_note()
        if self.speech is not None:
            self.speech["stub"] = note is not None
            self.speech["stub_note"] = note or ""
        if note:
            self.log(f"WARNING: {note}")
            print(f"install_qa_web WARNING: {note}")

    def ensure_speech(self):
        """Build loopback sherpa payloads from fixtures (or reuse them).

        Raises only when fixtures are configured but unusable; with no
        fixtures the app simply falls back to its builtin manifests.
        """
        runtime_dir, model_dir = self.speech_fixture_dirs()
        if runtime_dir is None and model_dir is None:
            return
        self._speech_worker(runtime_dir, model_dir)

    def _speech_worker(self, runtime_dir, model_dir):
        speech = {}
        if runtime_dir is not None:
            dlls = [
                runtime_dir / "sherpa-onnx-c-api.dll",
                runtime_dir / "onnxruntime.dll",
            ]
            missing = [p.name for p in dlls if not p.is_file()]
            if missing:
                raise RuntimeError(
                    f"sherpa runtime fixture needs {', '.join(missing)}: {runtime_dir}"
                )
            archive = DOWNLOADS / "sherpa-runtime.tar.bz2"
            tmp = DOWNLOADS / "sherpa-runtime.tar.bz2.tmp"
            with tarfile.open(tmp, "w:bz2") as tf:
                for path in sorted(runtime_dir.rglob("*")):
                    if path.is_file():
                        tf.add(path, path.relative_to(runtime_dir))
            os.replace(tmp, archive)
            speech["runtime"] = {
                "path": str(archive),
                "url": f"http://127.0.0.1:{self.port}/downloads/sherpa-runtime.tar.bz2",
                "sha256": sha256_file(archive),
                "bytes": archive.stat().st_size,
                "built_at": time.strftime("%Y-%m-%d %H:%M:%S"),
            }
            self.log(
                f"speech runtime: {archive.name} ({archive.stat().st_size:,} bytes)"
            )
        if model_dir is not None:
            picked = speech_fixture_model_files(model_dir)
            if not picked:
                raise RuntimeError(
                    f"sherpa model fixture needs encoder*.onnx + decoder*.onnx + "
                    f"joiner*.onnx + tokens.txt: {model_dir}"
                )
            dest = DOWNLOADS / "sherpa"
            if dest.exists():
                shutil.rmtree(dest)
            dest.mkdir(parents=True)
            files = []
            for path in picked:
                shutil.copy2(path, dest / path.name)
                target = dest / path.name
                files.append(
                    {
                        "name": path.name,
                        "url": f"http://127.0.0.1:{self.port}/downloads/sherpa/{path.name}",
                        "sha256": sha256_file(target),
                        "size": target.stat().st_size,
                    }
                )
            speech["model"] = {
                "id": self.speech_model_id,
                "files": files,
                "built_at": time.strftime("%Y-%m-%d %H:%M:%S"),
            }
            total = sum(f["size"] for f in files)
            self.log(
                f"speech model: {len(files)} files ({total:,} bytes) id={self.speech_model_id}"
            )
        with self.lock:
            if speech:
                self.speech = speech
                self._note_speech_stub()

    def _stage_speech_appdata(self, appdata: Path):
        """Preinstall the speech stack: versioned runtime + model dirs with
        current-pointer files, mirroring what the in-app installer writes."""
        runtime_dir, model_dir = self.speech_fixture_dirs()
        if runtime_dir is None and model_dir is None:
            raise RuntimeError(
                "speech preinstall needs SDSC_SHERPA_QA_RUNTIME_DIR and/or "
                "SDSC_SHERPA_QA_MODEL_DIR fixtures"
            )
        root = appdata / "sdsc-utils"
        lib = root / "lib" / "sherpa"
        if runtime_dir is not None:
            target = lib / "runtimes" / f"runtime-{self.speech_runtime_version}"
            if target.exists():
                shutil.rmtree(target)
            shutil.copytree(runtime_dir, target)
            (lib / "current-runtime.txt").write_text(
                str(target.resolve()), encoding="utf-8"
            )
        if model_dir is not None:
            picked = speech_fixture_model_files(model_dir)
            if not picked:
                raise RuntimeError(f"sherpa model fixture incomplete: {model_dir}")
            target = lib / "models" / f"model-{self.speech_model_id}"
            if target.exists():
                shutil.rmtree(target)
            target.mkdir(parents=True)
            for path in picked:
                shutil.copy2(path, target / path.name)
            (lib / "current-model.txt").write_text(str(target.resolve()), encoding="utf-8")

    def build_flavor(self, flavor: str):
        with self.lock:
            self.building = True
            self.building_since = time.time()
            self.build_error = None
        try:
            cmd = ["cargo", "build", "--bin", "sdsc-utils"]
            if flavor == "release":
                cmd.extend(["--release", "--features", "qa-feed"])
            self.log(f"$ {' '.join(cmd)}")
            result = subprocess.run(cmd, cwd=str(REPO), env=build_env())
            if result.returncode != 0:
                raise RuntimeError(f"cargo build failed ({result.returncode})")
            self.log(f"build: {flavor} ready")
        except Exception as err:  # noqa: BLE001 - surfaced in the web UI
            with self.lock:
                self.build_error = str(err)
            raise
        finally:
            with self.lock:
                self.building = False
                self.building_since = None

    def _stage_install_sync(
        self,
        flavor: str,
        engine_preinstalled: bool,
        tag: str,
        marker: str,
        reset_appdata: bool,
        msix_mock: bool = False,
        speech_preinstalled: bool = False,
    ):
        exe = exe_for(flavor)
        if not exe.is_file():
            raise RuntimeError(f"{flavor} exe missing: {exe}")
        label = "preinstalled" if engine_preinstalled else ("mock" if msix_mock else "clean")
        root = PORTABLE / f"{tag}-{flavor}-{label}"
        if root.exists():
            shutil.rmtree(root)
        root.mkdir(parents=True)
        shutil.copy2(exe, root / exe.name)
        # The MSIX mock needs a package-shaped `cef\` next to the exe. A real
        # preinstalled engine goes into the private APPDATA store below.
        if msix_mock:
            self._copy_cef(root / "cef")
        archive = DOWNLOADS / f"sdsc-utils-{tag}-{flavor}-{label}-portable.zip"
        self._zip_dir(root, archive)
        dest = INSTALLS / tag
        if dest.exists():
            shutil.rmtree(dest)
        dest.mkdir(parents=True)
        with zipfile.ZipFile(archive) as zf:
            for info in zf.infolist():
                target = (dest / info.filename).resolve()
                if not str(target).startswith(str(dest.resolve())):
                    raise RuntimeError("archive entry escapes install dir")
                zf.extract(info, dest)
        (dest / ".qa-mode").write_text(marker, encoding="utf-8")
        appdata = appdata_for(f"portable-{tag}")
        if reset_appdata and appdata.is_dir():
            shutil.rmtree(appdata, ignore_errors=True)
        appdata.mkdir(parents=True, exist_ok=True)
        if engine_preinstalled:
            self._stage_engine_appdata(appdata)
        if speech_preinstalled:
            self._stage_speech_appdata(appdata)
        self.refresh_installed()
        self.log(f"install: {tag} ({flavor}, engine={'preinstalled' if engine_preinstalled else 'missing'})")

    @staticmethod
    def _copy_cef(dest: Path):
        cef = find_cef_dir()
        if not cef:
            raise RuntimeError("CEF runtime not found; build the project or set CEF_PATH")
        dest.mkdir(parents=True, exist_ok=True)
        for name in CEF_FILES:
            src = cef / name
            if src.is_file():
                shutil.copy2(src, dest / name)
        for name in CEF_DIRS:
            src = cef / name
            if src.is_dir():
                shutil.copytree(src, dest / name)

    def _stage_engine_appdata(self, appdata: Path):
        root = appdata / "sdsc-utils"
        engine = root / "cef-engine-qa"
        if engine.exists():
            shutil.rmtree(engine)
        self._copy_cef(engine)
        (root / "cef-engine.current").write_text("cef-engine-qa", encoding="utf-8")
        size = sum(path.stat().st_size for path in engine.rglob("*") if path.is_file())
        meta = {
            "version": self.engine_version,
            "cef_version": "",
            "chromium_version": "",
            "installed_at": int(time.time()),
            "size": size,
            "changelog": self.engine_changelog,
        }
        (engine / "engine.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")

    @staticmethod
    def _zip_dir(root: Path, archive: Path):
        if archive.exists():
            archive.unlink()
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as zf:
            for path in root.rglob("*"):
                if path.is_file():
                    zf.write(path, path.relative_to(root))

    def prepare_launch(self, payload):
        with self.lock:
            if self.preparing:
                return self.api_state()
        config = {
            key: payload[key]
            for key in (
                "manifest",
                "version",
                "html_url",
                "engine_preinstalled",
                "engine_version",
                "engine_changelog",
                "msix_mock",
                "speech_preinstalled",
                "speech_runtime_version",
                "speech_model_id",
                "speech_model_label",
            )
            if key in payload
        }
        if config:
            self.set_config(config)
        with self.lock:
            if self.preparing:
                return self.api_state()
            self.preparing = True
            self.prepare_step = "starting"
            self.prepare_error = None
        threading.Thread(
            target=self._prepare_worker, args=(dict(payload),), daemon=True
        ).start()
        return self.api_state()

    def _prepare_worker(self, payload):
        try:
            flavor = str(payload.get("flavor", "debug"))
            if flavor not in ("debug", "release"):
                raise RuntimeError(f"unknown flavor {flavor!r}")
            preinstalled = bool(
                payload.get("engine_preinstalled", self.engine_preinstalled)
            )
            msix_mock = bool(payload.get("msix_mock", self.msix_mock))
            speech_preinstalled = bool(
                payload.get("speech_preinstalled", self.speech_preinstalled)
            )
            speech_preinstalled = bool(
                payload.get("speech_preinstalled", self.speech_preinstalled)
            )
            open_home = bool(payload.get("open_home", True))
            restage = bool(payload.get("restage", False))
            controller_input = bool(payload.get("controller_input", True))
            automated = bool(payload.get("automated", not controller_input))
            if automated:
                controller_input = False
            self.log(
                f"prepare: {flavor}, engine={'preinstalled' if preinstalled else ('msix-mock' if msix_mock else 'missing')}"
                + (", speech preinstalled" if speech_preinstalled else ", speech missing")
                + (", reset" if restage else "")
                + (", real input on" if controller_input else ", real input off")
            )
            self.stop()

            self._set_prepare_step("building")
            self.build_flavor(flavor)
            if not preinstalled:
                self._set_prepare_step("packaging engine")
                self.ensure_engine()
            if not speech_preinstalled:
                self._set_prepare_step("packaging speech")
                try:
                    self.ensure_speech()
                except RuntimeError as err:
                    # No fixtures configured: the app falls back to its
                    # builtin manifests (network) instead of failing prepare.
                    self.log(f"speech payloads skipped: {err}")

            tag = normalize_tag(str(self.manifest.get("tag_name", "")))
            if not tag:
                raise RuntimeError("version must look like v1.2.3")
            source = exe_for(flavor)
            if not source.is_file():
                raise RuntimeError(f"{flavor} exe missing: {source}")
            label = "preinstalled" if preinstalled else ("mock" if msix_mock else "clean")
            if speech_preinstalled:
                label += "+speech"
            want = f"{flavor}:{label}"
            marker_path = INSTALLS / tag / ".qa-mode"
            old_marker = (
                marker_path.read_text(encoding="utf-8").strip()
                if marker_path.is_file()
                else ""
            )
            old_mode = ":".join(old_marker.split(":")[:2])
            stamp = f"{want}:{source.stat().st_mtime_ns}:{source.stat().st_size}"
            if restage or old_marker != stamp:
                self._set_prepare_step("installing")
                self._stage_install_sync(
                    flavor,
                    preinstalled,
                    tag,
                    stamp,
                    reset_appdata=restage or old_mode != want,
                    msix_mock=msix_mock,
                    speech_preinstalled=speech_preinstalled,
                )

            self._set_prepare_step("launching")
            self.launch(
                f"installed:{tag}",
                "home" if open_home and flavor == "debug" else "",
                controller_input,
                automated,
            )
        except Exception as err:  # noqa: BLE001 - surfaced in the web UI
            with self.lock:
                self.prepare_error = str(err)
            self.log(f"prepare error: {err}")
        finally:
            with self.lock:
                self.preparing = False
                self.prepare_step = ""

    def _set_prepare_step(self, step: str):
        with self.lock:
            self.prepare_step = step

    def relaunch(self):
        if not self.last_flavor:
            raise RuntimeError("nothing has been launched yet")
        return self.launch(
            self.last_flavor,
            self.last_debug_open,
            self.last_controller_input,
            self.last_automated,
        )

    def set_config(self, payload):
        with self.lock:
            if isinstance(payload.get("manifest"), dict):
                manifest = dict(payload["manifest"])
                tag = normalize_tag(str(manifest.get("tag_name", "")))
                if not tag:
                    raise RuntimeError("manifest tag_name must look like v1.2.3")
                manifest["tag_name"] = tag
                if not str(manifest.get("name", "")).strip():
                    manifest["name"] = tag
                if not str(manifest.get("body", "")).strip():
                    manifest["body"] = ""
                if not isinstance(manifest.get("assets"), list):
                    manifest["assets"] = []
                self.manifest = manifest
            if "version" in payload:
                tag = normalize_tag(str(payload["version"]))
                if not tag:
                    raise RuntimeError("version must look like v1.2.3")
                before = str(self.manifest.get("tag_name", ""))
                if str(self.manifest.get("name", "")) in ("", before):
                    self.manifest["name"] = tag
                url = str(self.manifest.get("html_url", ""))
                if not url or "/releases/tag/" in url:
                    self.manifest["html_url"] = (
                        f"https://github.com/LankyMoose/sdsc-utils/releases/tag/{tag}"
                    )
                self.manifest["tag_name"] = tag
            if "html_url" in payload:
                url = str(payload["html_url"]).strip()
                if url and not url.startswith(GITHUB_RELEASE_PREFIX):
                    raise RuntimeError(
                        f"release URL must start with {GITHUB_RELEASE_PREFIX}"
                    )
                if url:
                    self.manifest["html_url"] = url
            if "engine_preinstalled" in payload:
                self.engine_preinstalled = bool(payload["engine_preinstalled"])
            if "engine_version" in payload:
                version = str(payload["engine_version"]).strip().lstrip("vV")
                if not re.fullmatch(r"\d+(?:\.\d+)*", version):
                    raise RuntimeError("engine version must look like 1.0.0")
                self.engine_version = version
            if "engine_changelog" in payload:
                self.engine_changelog = str(payload["engine_changelog"])
            if "msix_mock" in payload:
                self.msix_mock = bool(payload["msix_mock"])
            if "speech_preinstalled" in payload:
                self.speech_preinstalled = bool(payload["speech_preinstalled"])
            if "speech_runtime_version" in payload:
                version = str(payload["speech_runtime_version"]).strip()
                if not version:
                    raise RuntimeError("speech runtime version must not be empty")
                self.speech_runtime_version = version
            if "speech_model_id" in payload:
                model_id = str(payload["speech_model_id"]).strip()
                if not model_id:
                    raise RuntimeError("speech model id must not be empty")
                self.speech_model_id = model_id
            if "speech_model_label" in payload:
                self.speech_model_label = str(payload["speech_model_label"])
            self.save_state()
        return self.api_state()

    def stop(self):
        with self.lock:
            proc = self.proc
            self.proc = None
            self.running_flavor = None
            self.running_pid = None
            self.running_session_id = None
            self.running_session_data_dir = None
            watcher = self.offscreen
            self.offscreen = None
        if watcher is not None:
            clean = watcher.report()
            self.last_offscreen_ok = clean
            if not clean:
                self.log("launch: OFFSCREEN QA FAILED (a window was on a monitor)")
        if proc is not None and proc.poll() is None:
            if os.name == "nt":
                subprocess.run(
                    ["taskkill", "/PID", str(proc.pid), "/T", "/F"],
                    capture_output=True,
                )
            else:
                proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
            sid = self.last_session_id or "?"
            self.log(f"session ended: {sid} (stopped)")
        return self.api_state()

    def launch(
        self,
        flavor: str,
        debug_open: str = "",
        controller_input: bool = True,
        automated: bool = False,
    ):
        # Automated sessions never accept real input. Synthetic replay steps
        # drive the app instead. Quiet/offscreen placement is compiled out of
        # release builds, so refuse to pretend a release run is hidden.
        if automated:
            controller_input = False
            if flavor == "release":
                raise RuntimeError(
                    "Automated offscreen placement needs the Debug build "
                    "(release builds do not honor quiet/offscreen)"
                )
        self.stop()
        if flavor.startswith("installed:"):
            tag = normalize_tag(flavor.split(":", 1)[1]) or flavor.split(":", 1)[1]
            entry = self.installed.get(tag)
            if not entry:
                raise RuntimeError(f"{tag} is not installed")
            if automated and str(entry.get("mode", "")).split(":", 1)[0] == "release":
                raise RuntimeError(
                    "Automated offscreen placement needs a Debug install "
                    "(release builds do not honor quiet/offscreen)"
                )
            exe = Path(entry["exe"])
            cwd = Path(entry["path"])
            base_appdata = Path(entry["appdata"])
        else:
            exe = exe_for(flavor)
            cwd = REPO
            base_appdata = appdata_for(flavor)
            if not exe.is_file():
                raise RuntimeError(f"{flavor} exe missing: {exe}")
        session_id = make_session_id(flavor)
        appdata = APPDATA_ROOT / "sessions" / session_id
        seed_session_appdata(base_appdata, appdata)
        appdata.mkdir(parents=True, exist_ok=True)
        env = os.environ.copy()
        env["APPDATA"] = str(appdata)
        env["SDSC_UPDATE_API_URL"] = self.feed_url()
        env["SDSC_CEF_NO_BUILD_FALLBACK"] = "1"
        # Manual launches open on the primary monitor with focus; automated
        # launches are placed fully offscreen and never steal focus. Real pad,
        # keyboard, and mouse input stays live for manual testing and is
        # locked out for automation (synthetic replay drives tests instead).
        env["SDSC_DEBUG_QUIET"] = "1" if automated else "0"
        env["SDSC_DEBUG_INPUT"] = "1" if controller_input else "0"
        env["SDSC_DEBUG_OFFSCREEN"] = "1" if automated else "0"
        if self.engine:
            env["SDSC_CEF_DLC_URL"] = self.engine["url"]
            env["SDSC_CEF_DLC_SHA256"] = self.engine["sha256"]
            env["SDSC_CEF_DLC_MANIFEST_URL"] = self.engine_manifest_url()
        if self.speech and (self.speech.get("runtime") or self.speech.get("model")):
            env["SDSC_SHERPA_RUNTIME_MANIFEST_URL"] = self.speech_runtime_manifest_url()
            env["SDSC_SHERPA_MODEL_MANIFEST_URL"] = self.speech_model_manifest_url()
        if self.msix_mock:
            mock = cwd / "cef"
            if mock.is_dir():
                env["SDSC_MSIX_ENGINE_DIR"] = str(mock)
        if debug_open:
            env["SDSC_DEBUG_OPEN"] = debug_open
        flags = subprocess.CREATE_NEW_PROCESS_GROUP if os.name == "nt" else 0
        with self.lock:
            self.proc = subprocess.Popen(
                [str(exe)],
                cwd=str(cwd),
                env=env,
                creationflags=flags,
            )
            self.running_flavor = flavor
            self.running_pid = self.proc.pid
            self.last_flavor = flavor
            self.last_debug_open = debug_open
            self.last_controller_input = controller_input
            self.last_automated = automated
            self.last_offscreen_ok = None
            self.running_session_id = session_id
            self.running_session_data_dir = str(appdata / "sdsc-utils")
            self.last_session_id = session_id
            self.last_session_data_dir = str(appdata / "sdsc-utils")
            self.offscreen = (
                qa_offscreen.watch(self.proc.pid) if automated else None
            )
        self.log(f"session started: {session_id} (flavor={flavor} pid={self.proc.pid})")
        self.log(f"session data: {appdata / 'sdsc-utils'}")
        self.log(
            f"launch: {flavor} pid={self.proc.pid} session={session_id} "
            f"input={'on' if controller_input else 'off'} "
            f"display={'offscreen' if automated else 'primary'}"
        )
        return self.api_state()

    def clear(self):
        self.stop()
        with self.lock:
            for path in (INSTALLS, APPDATA_ROOT, PORTABLE):
                if path.is_dir():
                    shutil.rmtree(path, ignore_errors=True)
                path.mkdir(parents=True, exist_ok=True)
            self.installed = {}
        self.log("clear: QA installs/appdata removed")
        return self.api_state()

    def log(self, line: str):
        with self.lock:
            self.requests.append({"at": time.strftime("%H:%M:%S"), "line": line})


class Handler(BaseHTTPRequestHandler):
    console: Console
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # quieter default access log
        pass

    def _json(self, payload, status=200):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _html(self, html: str):
        body = html.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _body(self):
        length = int(self.headers.get("Content-Length", "0") or 0)
        if length <= 0:
            return {}
        try:
            return json.loads(self.rfile.read(length).decode("utf-8"))
        except ValueError:
            return {}

    def _download(self, name: str):
        path = DOWNLOADS / name
        if not path.is_file():
            self._json({"error": "not found"}, 404)
            return
        ctype = (
            "application/zip"
            if path.suffix == ".zip"
            else "application/octet-stream"
        )
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(path.stat().st_size))
        self.send_header("Content-Disposition", f'attachment; filename="{path.name}"')
        self.end_headers()
        with path.open("rb") as handle:
            shutil.copyfileobj(handle, self.wfile, 1 << 20)

    def _download_sherpa(self, name: str):
        # Model files live directly under downloads/sherpa/ (no subdirs).
        # The runtime tarball is served from /downloads/ like the engine zip.
        cleaned = unquote(name)
        if "/" in cleaned or "\\" in cleaned or cleaned.startswith("."):
            self._json({"error": "not found"}, 404)
            return
        self._download(str(Path("sherpa") / cleaned))

    def do_GET(self):
        path = urlparse(self.path).path
        try:
            if path in ("/", "/index.html"):
                self._html(PAGE)
            elif path == "/api/state":
                self._json(self.console.api_state())
            elif path == "/engine-manifest":
                self._json(self.console.engine_manifest())
            elif path == "/sherpa-runtime-manifest":
                self._json(self.console.speech_manifests()["runtime"])
            elif path == "/sherpa-model-manifest":
                self._json(self.console.speech_manifests()["model"])
            elif path == "/repos/LankyMoose/sdsc-utils/releases/latest":
                manifest = dict(self.console.manifest)
                manifest.setdefault("name", manifest.get("tag_name", ""))
                manifest.setdefault("assets", [])
                self.console.log(f"feed: {manifest.get('tag_name', '?')}")
                self._json(manifest)
            elif path.startswith("/downloads/sherpa/"):
                self._download_sherpa(path[len("/downloads/sherpa/"):])
            elif path.startswith("/downloads/"):
                self._download(unquote(path[len("/downloads/"):]))
            else:
                self._json({"error": "not found"}, 404)
        except Exception as err:  # noqa: BLE001
            self.console.log(f"GET error: {err}")
            self._json({"error": str(err)}, 500)

    def do_POST(self):
        path = urlparse(self.path).path
        payload = self._body()
        try:
            if path == "/api/config":
                self._json(self.console.set_config(payload))
            elif path == "/api/prepare":
                self._json(self.console.prepare_launch(payload))
            elif path == "/api/relaunch":
                self._json(self.console.relaunch())
            elif path == "/api/stop":
                self._json(self.console.stop())
            elif path == "/api/clear":
                self._json(self.console.clear())
            else:
                self._json({"error": "not found"}, 404)
        except Exception as err:  # noqa: BLE001 - show the real error in the UI
            self.console.log(f"POST {path} error: {err}")
            self._json({"error": str(err)}, 500)


PAGE = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SDSC Utils — app lab</title>
<style>
  :root { color-scheme: dark; --bg:#0d0f14; --panel:#161a22; --line:#2a3040;
          --ink:#e8eaf0; --muted:#8b93a7; --accent:#3d7dff; --ok:#38c172; --warn:#e0a030; --bad:#ff6b6b; }
  * { box-sizing: border-box; }
  body { margin:0; font:14px/1.45 system-ui, Segoe UI, sans-serif; background:var(--bg); color:var(--ink); }
  .topbar { position: sticky; top: 0; z-index: 10; display: flex; align-items: center; gap: 12px;
            padding: 10px 22px; background: #10141c; border-bottom: 1px solid var(--line); }
  .brand { font-size: 16px; font-weight: 650; white-space: nowrap; }
  .brand span { color: var(--muted); font-weight: 400; }
  .pill-status { margin-left: auto; font-size: 12px; padding: 4px 12px; border-radius: 999px;
                 border: 1px solid var(--line); color: var(--muted); background: #0b1320; white-space: nowrap; }
  .pill-status.running { color: var(--ok); border-color: var(--ok); }
  .pill-status.working { color: var(--warn); border-color: var(--warn); }
  .pill-status.fail { color: var(--bad); border-color: var(--bad); }
  main.dash { max-width: 1180px; margin: 0 auto; padding: 20px 22px 60px;
              display: grid; gap: 14px; grid-template-columns: 7fr 5fr; align-items: start; }
  @media (max-width: 920px) { main.dash { grid-template-columns: 1fr; } }
  .span-all { grid-column: 1 / -1; }
  h2 { font-size: 12px; text-transform: uppercase; letter-spacing: .08em; color: var(--muted); margin: 0 0 12px; }
  .card { background: var(--panel); border:1px solid var(--line); border-radius: 14px; padding: 16px; margin-bottom: 14px; }
  .row { display:flex; gap:8px; align-items:center; flex-wrap:wrap; }
  .row + .row { margin-top: 10px; }
  label { color: var(--muted); display:flex; gap:6px; align-items:center; }
  input, select, textarea { background:#0f131b; color:var(--ink); border:1px solid var(--line); border-radius:9px;
                  padding: 7px 9px; font: inherit; min-width: 0; }
  input[type=text] { flex:1 1 150px; }
  textarea { width:100%; min-height: 190px; font-family: ui-monospace, Consolas, monospace; font-size: 12px; resize: vertical; }
  button { background:#222939; color:var(--ink); border:1px solid var(--line); border-radius: 9px;
           padding: 8px 12px; font: inherit; cursor: pointer; }
  button:hover { border-color:#3a445c; background:#293247; }
  button.primary { background: var(--accent); border-color: transparent; color:#fff; }
  button.ghost { background: transparent; color: var(--muted); }
  button:disabled { opacity: .5; cursor: default; }
  .mono { font-family: ui-monospace, Consolas, monospace; font-size: 12px; word-break:break-all; }
  .muted { color: var(--muted); }
  .hint { color: var(--muted); font-size: 12px; }
  .error { color: var(--bad); }
  details { margin-top: 10px; }
  summary { cursor:pointer; color: var(--muted); }
  pre { margin:0; max-height: 220px; overflow:auto; color: var(--muted); font-size:12px; }
  #info { white-space: pre-wrap; }
  ul.dlc { list-style:none; margin:0 0 12px; padding:0; }
  ul.dlc > li { border:1px solid var(--line); border-radius:12px; padding:12px 12px 2px;
                 margin-bottom:10px; background:#121724; }
  .dlc-head { display:flex; gap:10px; align-items:center; margin-bottom:10px; }
  .dlc-head strong { font-size:15px; }
  .pill { font-size:12px; color:var(--muted); background:#0b1320; border:1px solid var(--line);
          border-radius:999px; padding:2px 10px; white-space:nowrap; }
  .pre { margin-left:auto; }
  label.grow { flex:1 1 220px; }
  label.grow input { flex:1; }
  textarea.compact { min-height:0; }
  #envline { margin-bottom: 10px; }
  ul.installs { list-style: none; margin: 0; padding: 0; }
  ul.installs li { display: flex; gap: 8px; align-items: center; flex-wrap: wrap;
                   border: 1px solid var(--line); border-radius: 10px; padding: 8px 10px;
                   margin-bottom: 8px; background: #121724; font-size: 13px; }
  .tag { font-weight: 600; }
  .badge { font-size: 11px; padding: 2px 9px; border-radius: 999px;
           border: 1px solid var(--line); color: var(--muted); white-space: nowrap; }
  .badge.ok { color: var(--ok); border-color: var(--ok); }
  .badge.warn { color: var(--warn); border-color: var(--warn); }
</style>
</head>
<body>
<header class="topbar">
  <div class="brand">SDSC Utils <span>app lab</span></div>
  <div class="pill-status" id="status">loading…</div>
</header>
<main class="dash">

  <section class="card span-all">
    <h2>DLC</h2>
    <ul class="dlc">
      <li>
        <div class="dlc-head"><strong>Browser engine</strong><span class="pill" id="engine-status">…</span>
          <label class="pre"><input id="engine" type="checkbox"> Preinstall in appdata</label></div>
        <div class="row">
          <label>Version <input id="engine-version" type="text" placeholder="1.0.0"></label>
          <button onclick="publishEngine()">Publish update</button>
          <button onclick="saveEngine()">Save</button>
          <span class="muted" id="engine-note"></span>
        </div>
        <div class="row"><textarea id="engine-changelog" class="compact" rows="2" placeholder="Changelog (shown in the app Info popup)…"></textarea></div>
        <div class="row"><label><input id="msix-mock" type="checkbox"> Mock MSIX package (store-managed)</label></div>
      </li>
      <li>
        <div class="dlc-head"><strong>Speech dictation</strong><span class="pill" id="speech-status">…</span>
          <label class="pre"><input id="speech-preinstalled" type="checkbox"> Preinstall in appdata</label></div>
        <div class="row">
          <label>Runtime version <input id="speech-runtime-version" type="text" placeholder="qa-1"></label>
          <button onclick="publishSpeech()">Publish update</button>
          <button onclick="saveSpeech()">Save</button>
          <span class="muted" id="speech-note"></span>
        </div>
        <div class="row">
          <label>Model <input id="speech-model-id" type="text" placeholder="qa-model"></label>
          <label class="grow">Label <input id="speech-model-label" type="text" placeholder="QA loopback model (en-us)"></label>
        </div>
      </li>
    </ul>
    <div class="row hint">Loopback payloads only. Publish update bumps the served version so the next Home open offers Update. Speech builds from SDSC_SHERPA_QA_RUNTIME_DIR / SDSC_SHERPA_QA_MODEL_DIR; without them the app uses its builtin manifests.</div>
  </section>

  <section class="card">
    <h2>App &amp; launch</h2>
    <div class="row">
      <label>App version <input id="version" type="text" placeholder="v1.7.4"></label>
      <button onclick="saveManifest()">Save</button>
      <span class="muted" id="manifest-note"></span>
    </div>
    <details>
      <summary>Release manifest</summary>
      <div class="row"><label class="grow">Release URL <input id="html-url" type="text"></label></div>
      <div class="row"><textarea id="manifest" class="compact" rows="6"></textarea></div>
      <div class="row hint">The release URL must stay on https://github.com/ (app validator).</div>
    </details>

    <!-- per-DLC cards merged into the DLC list above; build controls join App & launch -->
    <div class="row">
      <label>Build <select id="flavor">
        <option value="debug">Debug</option>
        <option value="release">Release (qa-feed)</option>
      </select></label>
      <label><input id="open-home" type="checkbox" checked> Open Home</label>
      <label><input id="controller-input" type="checkbox" checked> Real input</label>
      <label><input id="automated" type="checkbox"> Automated</label>
      <label><input id="restage" type="checkbox"> Rebuild</label>
    </div>
    <div class="row">
      <button class="primary" id="go" onclick="prepare()">Build &amp; launch</button>
      <button id="relaunch" onclick="relaunch()" disabled>Relaunch</button>
      <button onclick="stop()">Stop</button>
    </div>
    <div class="row error" id="error" style="display:none"></div>
    <div class="row muted" id="run">—</div>
    <div class="row hint">Clean launch stages only the exe: Home offers Install for each missing DLC. Automated runs the Debug build hidden with no real input.</div>
  </section>

  <section class="card">
    <h2>Installs</h2>
    <div id="envline" class="mono muted">—</div>
    <ul id="install-list" class="installs"></ul>
  </section>

  <details class="card span-all"><summary>Log</summary><pre id="log">—</pre></details>
</main>
<script>
let S = null;
let initialized = false;
const $ = (id) => document.getElementById(id);
async function getState(){
  try { S = await (await fetch('/api/state')).json(); render(); }
  catch (e) { $('status').textContent = 'server unavailable: ' + e; }
}
function render(){
  if (!S) return;
  const feed = (S.manifest && S.manifest.tag_name) || S.latest || '?';
  let status = `app ${S.version} · feed ${feed} · `;
  if (S.preparing) status += `working: ${S.prepare_step || 'starting'}`;
  else if (S.running) status += `running ${S.running_flavor}`;
  else status += 'not running';
  const sid = S.running_session_id || S.last_session_id || '';
  if (sid) status += ` · session ${sid}`;
  if (S.last_offscreen_ok === true) status += ' · offscreen OK';
  else if (S.last_offscreen_ok === false) status += ' · OFFSCREEN FAIL';
  $('status').textContent = status;
  let pill = 'pill-status';
  if (S.preparing) pill += ' working';
  else if (S.running) pill += ' running';
  if (S.last_offscreen_ok === false) pill += ' fail';
  $('status').className = pill;
  if (!initialized) {
    $('version').value = feed;
    $('html-url').value = (S.manifest && S.manifest.html_url) || '';
    $('manifest').value = JSON.stringify(S.manifest || {}, null, 2);
    $('engine').checked = !!S.engine_preinstalled;
    $('engine-version').value = S.engine_version || '1.0.0';
    $('engine-changelog').value = S.engine_changelog || '';
    $('msix-mock').checked = !!S.msix_mock;
    $('speech-preinstalled').checked = !!S.speech_preinstalled;
    $('speech-runtime-version').value = S.speech_runtime_version || 'qa-1';
    $('speech-model-id').value = S.speech_model_id || 'qa-model';
    $('speech-model-label').value = S.speech_model_label || '';
    $('controller-input').checked = S.last_controller_input !== false;
    $('automated').checked = !!S.last_automated;
    initialized = true;
  }
  $('go').disabled = !!S.preparing;
  $('go').textContent = S.preparing ? 'Working…' : 'Build & launch';
  $('relaunch').disabled = !!S.preparing || !S.last_flavor;
  $('run').textContent = S.running
    ? `running ${S.running_flavor} pid ${S.running_pid}${sid ? ` · session ${sid}` : ''}`
    : (S.last_flavor ? `last: ${S.last_flavor}${sid ? ` · session ${sid}` : ''}` : 'not launched yet');
  const err = S.prepare_error || S.build_error || '';
  $('error').textContent = err ? `error: ${err}` : '';
  $('error').style.display = err ? '' : 'none';
  $('engine-status').textContent = S.engine ? `${Math.round(S.engine.bytes / 1048576)} MB built` : 'not built';
  const rt = S.speech && S.speech.runtime;
  const md = S.speech && S.speech.model;
  $('speech-status').textContent = (rt || md)
    ? `${rt ? Math.round(rt.bytes / 1048576) + ' MB runtime' : 'no runtime'} · ${md ? md.files.length + ' model files' : 'no model'}${S.speech && S.speech.stub ? ' · STUB (activation fails)' : ''}`
    : 'not built';
  $('envline').textContent =
    `app ${S.version} · engine ${S.engine_version || '?'} · CEF ${S.cef ? 'found' : 'missing'}${S.msix_mock ? ' · MSIX mock' : ''}`;
  const installs = $('install-list');
  installs.innerHTML = '';
  const staged = S.installed || [];
  if (!staged.length) {
    const li = document.createElement('li');
    li.className = 'muted';
    li.textContent = 'no installs staged';
    installs.appendChild(li);
  }
  staged.forEach((i) => {
    const li = document.createElement('li');
    const tag = document.createElement('span');
    tag.className = 'tag mono';
    tag.textContent = i.tag;
    li.appendChild(tag);
    const engine = document.createElement('span');
    engine.className = 'badge ' + (i.engine_appdata ? 'ok' : (i.sidecar ? 'warn' : ''));
    engine.textContent = i.engine_appdata ? 'engine in appdata' : (i.sidecar ? 'msix mock' : 'engine missing');
    li.appendChild(engine);
    const sd = i.speech_appdata || {};
    if (sd.runtime || sd.model) {
      const sp = document.createElement('span');
      sp.className = 'badge ok';
      sp.textContent = 'speech' + (sd.runtime ? ' rt' : '') + (sd.model ? ' md' : '');
      li.appendChild(sp);
    }
    installs.appendChild(li);
  });
  $('log').textContent = (S.requests || []).map((r) => `${r.at}  ${r.line}`).join('\\n') || '—';
}
function manifestValue(){
  let m = {};
  try { m = JSON.parse($('manifest').value || '{}'); } catch (e) { m = {}; }
  m.tag_name = $('version').value.trim();
  m.html_url = $('html-url').value.trim();
  if (!m.name) m.name = m.tag_name;
  if (!m.body) m.body = '';
  if (!Array.isArray(m.assets)) m.assets = [];
  return m;
}
async function post(path, body){
  const response = await fetch(path, {method:'POST', headers:{'Content-Type':'application/json'}, body: JSON.stringify(body || {})});
  const data = await response.json();
  if (data.error) throw new Error(data.error);
  return data;
}
async function saveManifest(){
  try {
    await post('/api/config', {manifest: manifestValue(), engine_preinstalled: $('engine').checked});
    $('manifest-note').textContent = 'saved';
    await getState();
  } catch (e) { $('manifest-note').textContent = String(e); }
}
function bumpVersion(value){
  const parts = String(value || '1.0.0').trim().split('.').map((p) => parseInt(p, 10) || 0);
  if (!parts.length) parts.push(0);
  parts[parts.length - 1] += 1;
  return parts.join('.');
}
async function saveEngine(){
  try {
    await post('/api/config', {
      engine_version: $('engine-version').value,
      engine_changelog: $('engine-changelog').value,
      msix_mock: $('msix-mock').checked
    });
    $('engine-note').textContent = 'saved';
    await getState();
  } catch (e) { $('engine-note').textContent = String(e); }
}
async function publishEngine(){
  $('engine-version').value = bumpVersion($('engine-version').value);
  $('engine-note').textContent = 'published';
  await saveEngine();
}
function bumpTrailing(value, fallback){
  const base = String(value || '').trim() || fallback;
  const m = base.match(/^(.*?)(\\d+)$/);
  return m ? m[1] + String(parseInt(m[2], 10) + 1) : base + '-2';
}
async function publishSpeech(){
  $('speech-runtime-version').value = bumpTrailing($('speech-runtime-version').value, 'qa-1');
  $('speech-note').textContent = 'published';
  await saveSpeech();
}
async function saveSpeech(){
  try {
    await post('/api/config', {
      speech_preinstalled: $('speech-preinstalled').checked,
      speech_runtime_version: $('speech-runtime-version').value,
      speech_model_id: $('speech-model-id').value,
      speech_model_label: $('speech-model-label').value
    });
    $('speech-note').textContent = 'saved';
    await getState();
  } catch (e) { $('speech-note').textContent = String(e); }
}
async function prepare(){
  try {
    await post('/api/prepare', {
      manifest: manifestValue(),
      flavor: $('flavor').value,
      engine_preinstalled: $('engine').checked,
      engine_version: $('engine-version').value,
      engine_changelog: $('engine-changelog').value,
      msix_mock: $('msix-mock').checked,
      open_home: $('open-home').checked,
      controller_input: $('controller-input').checked,
      automated: $('automated').checked,
      restage: $('restage').checked,
      speech_preinstalled: $('speech-preinstalled').checked,
      speech_runtime_version: $('speech-runtime-version').value,
      speech_model_id: $('speech-model-id').value,
      speech_model_label: $('speech-model-label').value
    });
    await getState();
  } catch (e) {
    alert(String(e));
  }
}
async function relaunch(){
  try { await post('/api/relaunch', {}); await getState(); }
  catch (e) { alert(String(e)); }
}
async function stop(){
  try { await post('/api/stop', {}); await getState(); }
  catch (e) { alert(String(e)); }
}
setInterval(getState, 1000);
getState();
</script>
</body></html>"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8765)
    parser.add_argument("--open", action="store_true", dest="open_browser")
    args = parser.parse_args()
    console = Console(args.port)
    Handler.console = console
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    console.server = server
    console.log(f"console: http://127.0.0.1:{args.port}/")
    print(f"install QA console: http://127.0.0.1:{args.port}/")
    if args.open_browser:
        threading.Timer(
            0.4, lambda: webbrowser.open(f"http://127.0.0.1:{args.port}/")
        ).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        console.stop()
        server.server_close()


if __name__ == "__main__":
    try:
        main()
    except Exception:  # pragma: no cover - CLI surface
        traceback.print_exc()
        sys.exit(1)
