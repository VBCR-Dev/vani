#!/bin/bash
# Runs the desktop app on a private copy of a demo root, drives it, and takes pictures. Linux, under Xvfb: nothing
# shows on the screen, and nothing of yours is read or written.
#
#   app/scripts/shot.sh [--demo DIR] [--out DIR] [--size WxH] [--no-build] < COMMANDS
#
#   --demo DIR   the demo root to copy: config.json, state/ and store/ (default: $VANI_DEMO_ROOT)
#   --out DIR    where relative screenshot paths go (default: a new folder, printed at the end)
#   --size WxH   the window's first size (default: 1180x760)
#   --no-build   use the binary that is there
#
# COMMANDS are the gpui-kit driver's, one per line; it answers each with a line of JSON. `screenshot` is this script's
# own, since GPUI cannot draw to a file on Linux: a picture of the window the display shows on top. The useful ones:
#   screenshot NAME.png | click id:ELEMENT | click label:TEXT | key KEYS | wait MS | resize W H
#   appearance light|dark | find id:ELEMENT | scroll TARGET DX DY | quit
# An answer that is not ok fails the script. Every pane, in dark and small:
#
#   { echo "appearance dark"; echo "resize 820 520"
#     for p in Home Jobs Audit Pipeline Answers Activity Browsers Settings; do
#       echo "click label:$p"; echo "wait 1500"; echo "screenshot $p.png"
#     done; echo quit; } | app/scripts/shot.sh --demo /path/to/demo --out /tmp/shots
#
# The app gets no key: VANI_NO_KEYCHAIN is set, and its home folder is the copy's. VANI_TEST_BINARY names the vani it
# runs (default: build/vani). CARGO_TARGET_DIR moves the build (default: app/target). SHOT_SECONDS bounds the run (300).
set -euo pipefail

die() { echo "shot.sh: $*" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEMO="${VANI_DEMO_ROOT:-}"
OUT=""
SIZE=1180x760
BUILD=1
while [ $# -gt 0 ]; do
  case "$1" in
    --demo) DEMO="${2:?--demo needs a folder}"; shift ;;
    --out) OUT="${2:?--out needs a folder}"; shift ;;
    --size) SIZE="${2:?--size needs WxH}"; shift ;;
    --no-build) BUILD=0 ;;
    -h|--help) sed -n '2,27s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) die "unknown argument $1" ;;
  esac
  shift
done
[ "$(uname -s)" = Linux ] || die "it needs Xvfb; on a Mac run the app with GPUI_KIT_DRIVER=stdin"
for tool in Xvfb xdotool import; do command -v "$tool" >/dev/null || die "$tool is not installed"; done
[ -n "$DEMO" ] || die "name a demo root with --demo or VANI_DEMO_ROOT"
for part in config.json state store; do [ -e "$DEMO/$part" ] || die "$DEMO has no $part"; done
VANI="${VANI_TEST_BINARY:-$ROOT/build/vani}"
[ -x "$VANI" ] || die "no vani at $VANI; build it, or name one with VANI_TEST_BINARY"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/app/target}"
if [ "$BUILD" = 1 ]; then
  cargo build --manifest-path "$ROOT/app/Cargo.toml" -p vani-apply --features driver >&2
fi
APP="$CARGO_TARGET_DIR/debug/vani-apply"
[ -x "$APP" ] || die "no app at $APP"

[ -n "$OUT" ] || OUT="$(mktemp -d "${TMPDIR:-/tmp}/vani-shots.XXXXXX")"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
COPY="$(mktemp -d "${TMPDIR:-/tmp}/vani-shot.XXXXXX")"
XVFB=""
APP_PID=""
cleanup() {
  [ -z "$APP_PID" ] || kill "$APP_PID" 2>/dev/null || true
  [ -z "$XVFB" ] || kill "$XVFB" 2>/dev/null || true
  rm -rf "$COPY"
}
trap cleanup EXIT
chmod 700 "$COPY"
cp -a "$DEMO/." "$COPY/"
# The settings name the config and state they were seeded with, and win over the environment: without this the
# app would write to the original.
SETTINGS="$COPY/store/draft-settings.json"
if [ -f "$SETTINGS" ]; then
  sed -e "s#\\(\"vaniConfig\": *\\)\"[^\"]*\"#\\1\"$COPY/config.json\"#" \
    -e "s#\\(\"vaniStateDir\": *\\)\"[^\"]*\"#\\1\"$COPY/state\"#" "$SETTINGS" >"$SETTINGS.new"
  chmod 600 "$SETTINGS.new"
  mv "$SETTINGS.new" "$SETTINGS"
fi
mkdir -p -m 700 "$COPY/home" "$COPY/run"
# The demo's own settings name its config and state by their full path, and win over VANI_CONFIG: without this the app
# would read and write the original.
if [ -f "$COPY/store/draft-settings.json" ]; then
  python3 - "$COPY/store/draft-settings.json" "$(cd "$DEMO" && pwd)" "$COPY" <<'PY'
import json, sys
path, demo, copy = sys.argv[1:]
with open(path) as f:
    settings = json.load(f)
for key, value in settings.items():
    if isinstance(value, str) and (value == demo or value.startswith(demo + "/")):
        settings[key] = copy + value[len(demo):]
with open(path, "w") as f:
    json.dump(settings, f)
PY
fi

# Xvfb picks a free display and writes its number once it takes connections.
mkfifo "$COPY/display"
Xvfb -displayfd 3 -screen 0 1600x1000x24 -nolisten tcp 3>"$COPY/display" 2>"$COPY/xvfb.log" &
XVFB=$!
read -r -t 20 DISPLAY_NUMBER <"$COPY/display" || die "Xvfb did not start: $(tail -n 3 "$COPY/xvfb.log")"

mkfifo "$COPY/commands" "$COPY/answers"
env -u WAYLAND_DISPLAY -u XDG_DATA_HOME -u XDG_CONFIG_HOME \
  DISPLAY=":$DISPLAY_NUMBER" HOME="$COPY/home" XDG_RUNTIME_DIR="$COPY/run" \
  VANI_CONFIG="$COPY/config.json" VANI_STATE_DIR="$COPY/state" VANI_APPLY_STORE_DIR="$COPY/store" \
  VANI_TEST_BINARY="$VANI" VANI_NO_KEYCHAIN=1 GPUI_KIT_DRIVER=stdin GPUI_KIT_DRIVER_SIZE="$SIZE" \
  timeout --kill-after=5 "${SHOT_SECONDS:-300}" "$APP" <"$COPY/commands" >"$COPY/answers" &
APP_PID=$!
exec 4>"$COPY/commands" 5<"$COPY/answers"

FAILED=0
# Sends one command and waits for its answer.
drive() {
  local answer
  { echo "$1" >&4; } 2>/dev/null || die "the app is gone"
  read -r answer <&5 || die "the app ended without an answer to: $1"
  echo "$1 -> $answer"
  case "$answer" in *'"ok":false'*) FAILED=1 ;; esac
}
shoot() {
  local window
  drive "frame 2" >/dev/null
  # There is no window manager, so the newest window is the one on top.
  window=$(DISPLAY=":$DISPLAY_NUMBER" xdotool search --onlyvisible --name '' | tail -n 1)
  [ -n "$window" ] || die "the app shows no window"
  DISPLAY=":$DISPLAY_NUMBER" import -window "$window" "$1"
  echo "screenshot $1"
}

cd "$OUT"
QUIT=0
while read -r line; do
  case "$line" in
    ''|'#'*) ;;
    'screenshot '*) shoot "${line#screenshot }" ;;
    quit) QUIT=1; break ;;
    *) drive "$line" ;;
  esac
done
[ "$QUIT" = 1 ] || echo "shot.sh: the commands do not end with quit; quitting" >&2
echo quit >&4
exec 4>&-
STATUS=0
wait "$APP_PID" || STATUS=$?
APP_PID=""
[ "$FAILED" = 0 ] || die "a command failed; see its answer above"
[ "$STATUS" = 0 ] || die "the app ended with $STATUS"
echo "shot.sh: pictures in $OUT" >&2
