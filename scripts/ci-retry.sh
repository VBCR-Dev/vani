#!/bin/bash
# Runs a test command, and once more if it fails. For the macOS job of .github/workflows/ci.yml only: a Mac runner can
# take hours to come, so one flaky timing test must not cost a second wait for one.
#
#   scripts/ci-retry.sh <name> <command> [args...]
#
# A pass on the second try is never silent: it is a warning on the run and a line in its summary, because it is either
# a flaky test or a real race. Two failures fail, with the second try's exit status.
set -uo pipefail

[ $# -ge 2 ] || { echo "usage: ci-retry.sh <name> <command> [args...]" >&2; exit 2; }
name=$1
shift

"$@"
first=$?
[ "$first" -eq 0 ] && exit 0
echo "ci-retry: $name failed (exit $first); trying once more" >&2
"$@"
second=$?
[ "$second" -eq 0 ] || { echo "ci-retry: $name failed twice (exit $first, then $second)" >&2; exit "$second"; }
echo "::warning title=Flaky: $name::failed once (exit $first), then passed on the same commit"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "- **Flaky:** $name failed once (exit $first), then passed on the same commit." >> "$GITHUB_STEP_SUMMARY"
fi
# For the steps that keep the first try's logs.
if [ -n "${GITHUB_OUTPUT:-}" ]; then echo "flaky=true" >> "$GITHUB_OUTPUT"; fi
exit 0
