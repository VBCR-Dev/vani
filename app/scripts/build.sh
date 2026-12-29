#!/bin/bash
# Builds the desktop app: the Rust engine (app/engine, gusset and the window in one archive), then the Go program
# that hosts it, at app/build/vani-app. Run it as `app/build/vani-app app`. macOS and Linux.
#
#   app/scripts/build.sh [--debug] [--test [GO TEST ARGS...]]
#
#   --debug  the engine without optimisation
#   --test   after the build, `go test -tags vaniapp ./cmd/vani` against the same archive (default: -run '^TestAppHost');
#            it takes every argument after it
#
# CARGO_TARGET_DIR moves the engine's build (default: app/target/engine).
set -euo pipefail

die() { echo "build.sh: $*" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
ENGINE="$ROOT/app/engine"
PROFILE=release
TEST=0
while [ $# -gt 0 ]; do
  case "$1" in
    --debug) PROFILE=debug ;;
    --test) TEST=1; shift; break ;;
    -h|--help) sed -n '2,12s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) die "unknown argument $1" ;;
  esac
  shift
done
case "$(uname -s)" in Darwin|Linux) ;; *) die "gusset runs on macOS and Linux only; build crates/vani-apply instead" ;; esac

# Both halves of gusset at one commit: the archive's, and the Go package's that go.work resolves.
PIN=$(awk '$1 == "gusset" { print $3 }' "$ROOT/scripts/deps.lock")
[ -n "$PIN" ] || die "scripts/deps.lock pins no gusset"
grep -q "^gusset_core = .*rev = \"$PIN\"" "$ENGINE/Cargo.toml" || die "app/engine/Cargo.toml does not name the gusset commit scripts/deps.lock pins ($PIN)"
GUSSET=$(go -C "$ROOT" list -m -f '{{.Dir}}' github.com/bharathvbcr/gusset) || die "gusset does not resolve; run scripts/bootstrap.sh"
HAVE=$(git -C "$GUSSET" rev-parse HEAD) || die "cannot read the commit of $GUSSET"
[ "$HAVE" = "$PIN" ] || die "$GUSSET is at $HAVE, not the pinned $PIN"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/app/target/engine}"
mkdir -p "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd)
OUT="$CARGO_TARGET_DIR/$PROFILE"
NATIVE="$CARGO_TARGET_DIR/native-static-libs-$PROFILE.txt"
FLAGS=(--locked --manifest-path "$ENGINE/Cargo.toml" --lib)
[ "$PROFILE" = debug ] || FLAGS+=(--release)
# rustc names the system libraries and frameworks the archive needs, which differ by system.
cargo rustc "${FLAGS[@]}" -- --print "native-static-libs=$NATIVE"
[ -s "$NATIVE" ] || die "rustc wrote no list of system libraries at $NATIVE"

# In the environment and not in a #cgo line: Go refuses a Rust archive in a directory a #cgo line names. The
# archive goes before the libraries it needs. Go does not see the archive change, so its hash is a link flag.
export CGO_ENABLED=1
export CGO_LDFLAGS="'-L$OUT' -lgusset $(cat "$NATIVE")"
SHA=$(git hash-object "$OUT/libgusset.a")
GOFLAGS_APP=(-tags vaniapp -ldflags "-X main.appArchive=$SHA")
go -C "$ROOT" build "${GOFLAGS_APP[@]}" -o "$ROOT/app/build/vani-app" ./cmd/vani
echo "built $ROOT/app/build/vani-app"

if [ "$TEST" = 1 ]; then
  [ $# -gt 0 ] || set -- -run '^TestAppHost'
  VANI_NO_KEYCHAIN=1 go -C "$ROOT" test "${GOFLAGS_APP[@]}" ./cmd/vani -count=1 "$@"
fi
