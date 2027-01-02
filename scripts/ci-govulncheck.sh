#!/bin/bash
# govulncheck over the root, decide and rkb modules, all three even when one has a finding. Needs the siblings
# (scripts/bootstrap.sh). Called by .github/workflows/ci.yml and security.yml.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
go install golang.org/x/vuln/cmd/govulncheck@v1.11.0 || exit 1
scan="$(go env GOPATH)/bin/govulncheck"

status=0
echo "=== Scanning root module ==="
"$scan" ./... || status=$?
for module in decide rkb; do
  echo "=== Scanning $module module ==="
  GOWORK=off "$scan" -C "$module" ./... || status=$?
done
exit "$status"
