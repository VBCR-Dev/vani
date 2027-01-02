#!/bin/bash
# The Rust tests as CI runs them, on Linux and macOS: against the vani at build/vani and the demo data at
# $RUNNER_TEMP/demo, where a test that did not run is a failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
LOG="${RUNNER_TEMP:?}/app-tests.log"
export VANI_TEST_BINARY="$ROOT/build/vani" VANI_TEST_DEMO="$RUNNER_TEMP/demo"

cargo test --locked --manifest-path "$ROOT/app/Cargo.toml" --workspace --no-fail-fast -- --show-output | tee "$LOG"
# A contract test that finds no vani or no demo says SKIPPED and returns; here both exist, so that is a failure.
if grep -n 'SKIPPED' "$LOG"; then
  echo "a test did not run" >&2
  exit 1
fi
