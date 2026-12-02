#!/usr/bin/env bash
# Shared local + GitHub Actions checklist (docs, fmt, clippy, test, build).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v python >/dev/null 2>&1; then
  echo "error: python not found (required for scripts/check_docs.py)" >&2
  exit 1
fi
if ! rustfmt --version >/dev/null 2>&1; then
  echo "error: rustfmt not found. Install with: rustup component add rustfmt" >&2
  exit 1
fi
if ! cargo clippy --version >/dev/null 2>&1; then
  echo "error: clippy not found. Install with: rustup component add clippy" >&2
  exit 1
fi

echo "==> python scripts/check_docs.py"
python scripts/check_docs.py

echo "==> python scripts/test_logs.py"
python scripts/test_logs.py

echo "==> python scripts/test_search.py"
python scripts/test_search.py

echo "==> cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> cargo clippy --all-targets -- -D warnings"
cargo clippy --all-targets -- -D warnings

echo "==> cargo test --all-targets"
cargo test --all-targets

# Test builds don't refresh target/debug/*.exe; build every binary so a green
# run leaves a runnable sdsc-utils that matches the checked source.
echo "==> cargo build"
cargo build

# Debug-only code (developer emulator, HID diagnostics, log levels) is behind
# cfg(debug_assertions), so the release half of that split needs its own gate.
echo "==> cargo clippy --release --all-targets -- -D warnings"
cargo clippy --release --all-targets -- -D warnings

echo "==> cargo build --release"
cargo build --release

echo "CI checks passed."
