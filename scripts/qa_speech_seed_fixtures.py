#!/usr/bin/env python3
"""Seed loopback speech fixtures for the install-QA console/server.

The loopback console (`install_qa_web.py`) and `qa_speech_install.py` serve
the sherpa runtime tarball + model files from local fixture dirs:

  SDSC_SHERPA_QA_RUNTIME_DIR  (needs sherpa-onnx-c-api.dll + onnxruntime.dll)
  SDSC_SHERPA_QA_MODEL_DIR    (needs encoder*.onnx + decoder*.onnx +
                               joiner*.onnx + tokens.txt)

Two fixture flavors:

- ``--stub`` (default): tiny text placeholders. Install, verify, receipt,
  and update flows all pass, but any real STT activation fails at
  ``LoadLibrary`` (``Dictation error: failed to load onnxruntime.dll ...
  (0x800700C1)``). Use for fast install-flow QA only.
- ``--real``: copies the genuine runtime DLLs + model files from the local
  install (defaults to ``%APPDATA%\\sdsc-utils\\lib\\sherpa``) so a console
  session serves a working runtime and STT activation reaches Started.
  ~25 MB runtime + ~75 MB model; loopback is localhost so installs stay fast.

Usage:
    python scripts/qa_speech_seed_fixtures.py --stub
    python scripts/qa_speech_seed_fixtures.py --real
    python scripts/qa_speech_seed_fixtures.py --real --runtime-src <dir> --model-src <dir>

Defaults write to %TEMP%/opencode/qa-rt and %TEMP%/opencode/qa-md (what the
QA matrix passes as SDSC_SHERPA_QA_RUNTIME_DIR / SDSC_SHERPA_QA_MODEL_DIR).
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile
from pathlib import Path

STUB_RUNTIME = {
    "sherpa-onnx-c-api.dll": b"fake-dll",
    "onnxruntime.dll": b"fake-ort",
}
STUB_MODEL = {
    "encoder-test.onnx": b"fake-enc",
    "decoder-test.onnx": b"fake-dec",
    "joiner-test.onnx": b"fake-join",
    "tokens.txt": b"fake-tokens",
}

# A real DLL starts with the MZ header; stubs are a few text bytes.
PE_MAGIC = b"MZ"
# Below this size a fixture DLL cannot be a genuine ONNX runtime build.
REAL_DLL_FLOOR_BYTES = 1_000_000


def default_store() -> Path:
    appdata = os.environ.get("APPDATA") or str(Path.home() / "AppData" / "Roaming")
    return Path(appdata) / "sdsc-utils" / "lib" / "sherpa"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mode",
        choices=("stub", "real"),
        default="stub",
        help="fixture flavor (default: stub)",
    )
    parser.add_argument("--real", action="store_true", help="shorthand for --mode real")
    parser.add_argument(
        "--runtime-dir",
        type=Path,
        default=Path(tempfile.gettempdir()) / "opencode" / "qa-rt",
        help="fixture runtime dir to write",
    )
    parser.add_argument(
        "--model-dir",
        type=Path,
        default=Path(tempfile.gettempdir()) / "opencode" / "qa-md",
        help="fixture model dir to write",
    )
    parser.add_argument(
        "--runtime-src",
        type=Path,
        default=None,
        help="real runtime source dir (default: newest runtime-* in the local store)",
    )
    parser.add_argument(
        "--model-src",
        type=Path,
        default=None,
        help="real model source dir (default: newest model dir in the local store)",
    )
    parser.add_argument(
        "--store",
        type=Path,
        default=default_store(),
        help="local sherpa store to copy real fixtures from",
    )
    return parser.parse_args()


def newest_matching(parent: Path, prefix: str) -> Path | None:
    if not parent.is_dir():
        return None
    candidates = sorted(
        (p for p in parent.iterdir() if p.is_dir() and p.name.startswith(prefix)),
        key=lambda p: p.stat().st_mtime_ns,
    )
    return candidates[-1] if candidates else None


def looks_real_dll(path: Path) -> bool:
    try:
        if path.stat().st_size < REAL_DLL_FLOOR_BYTES:
            return False
        with path.open("rb") as handle:
            return handle.read(2) == PE_MAGIC
    except OSError:
        return False


def write_stubs(runtime_dir: Path, model_dir: Path) -> None:
    runtime_dir.mkdir(parents=True, exist_ok=True)
    model_dir.mkdir(parents=True, exist_ok=True)
    for name, content in STUB_RUNTIME.items():
        (runtime_dir / name).write_bytes(content)
    for name, content in STUB_MODEL.items():
        (model_dir / name).write_bytes(content)
    print(f"stub runtime fixtures -> {runtime_dir} ({len(STUB_RUNTIME)} files)")
    print(f"stub model fixtures    -> {model_dir} ({len(STUB_MODEL)} files)")
    print(
        "NOTE: stubs are install-shape only; STT activation in a session "
        "served from these fixtures fails at LoadLibrary (0x800700C1). "
        "Use --real for working STT."
    )


def copy_real(runtime_dir: Path, model_dir: Path, args: argparse.Namespace) -> int:
    runtimes = args.store / "runtimes"
    models = args.store / "models"
    runtime_src = args.runtime_src or newest_matching(runtimes, "runtime-")
    if runtime_src is None or not runtime_src.is_dir():
        print(
            f"error: no runtime source found under {runtimes} "
            "(pass --runtime-src)",
            file=sys.stderr,
        )
        return 1
    model_src = args.model_src
    if model_src is None:
        # Prefer the model the current pointers select, else the newest dir.
        model_src = newest_matching(models, "")
    if model_src is None or not model_src.is_dir():
        print(
            f"error: no model source found under {models} (pass --model-src)",
            file=sys.stderr,
        )
        return 1

    dlls = ["sherpa-onnx-c-api.dll", "onnxruntime.dll"]
    missing = [name for name in dlls if not (runtime_src / name).is_file()]
    if missing:
        print(f"error: runtime source lacks {', '.join(missing)}: {runtime_src}", file=sys.stderr)
        return 1
    for name in dlls:
        if not looks_real_dll(runtime_src / name):
            print(
                f"error: {name} in {runtime_src} is not a genuine DLL "
                "(not PE or suspiciously small); refusing to seed real fixtures",
                file=sys.stderr,
            )
            return 1
    model_files = sorted(model_src.glob("encoder*.onnx")) + sorted(
        model_src.glob("decoder*.onnx")
    ) + sorted(model_src.glob("joiner*.onnx"))
    tokens = model_src / "tokens.txt"
    if not model_files or not tokens.is_file():
        print(f"error: model source lacks encoder/decoder/joiner onnx + tokens.txt: {model_src}", file=sys.stderr)
        return 1

    runtime_dir.mkdir(parents=True, exist_ok=True)
    model_dir.mkdir(parents=True, exist_ok=True)
    total = 0
    for name in dlls:
        shutil.copy2(runtime_src / name, runtime_dir / name)
        total += (runtime_dir / name).stat().st_size
    for path in model_files:
        shutil.copy2(path, model_dir / path.name)
        total += (model_dir / path.name).stat().st_size
    shutil.copy2(tokens, model_dir / "tokens.txt")
    total += (model_dir / "tokens.txt").stat().st_size
    print(f"real runtime fixtures -> {runtime_dir} (from {runtime_src})")
    print(f"real model fixtures    -> {model_dir} (from {model_src})")
    print(f"total {total:,} bytes; console sessions served from these fixtures get working STT")
    return 0


def main() -> int:
    args = parse_args()
    mode = "real" if args.real else args.mode
    if mode == "stub":
        write_stubs(args.runtime_dir, args.model_dir)
        return 0
    return copy_real(args.runtime_dir, args.model_dir, args)


if __name__ == "__main__":
    raise SystemExit(main())
