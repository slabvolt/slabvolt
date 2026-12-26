#!/usr/bin/env bash
# Capture the running Slabvolt desktop app and write a 1280x640 PNG, the size
# of the GitHub social preview and the README banner (assets/social-preview.png).
# The picture comes from the live window, so a preview made this way matches
# the app as it is now.
#
# On Linux without a display (SSH, CI) the app runs under xvfb-run. When
# DISPLAY is set, the app opens on that display instead.
#
# Needs: cargo, ffmpeg (x11grab), xdotool and xwininfo; xvfb-run when headless.
# Usage: scripts/capture-social-preview.sh [output.png]
#   output.png defaults to target/social-preview-capture.png
# Environment:
#   SLABVOLT_CAPTURE_WAIT   seconds to let the demo run before the capture (default 8)
#   SLABVOLT_CAPTURE_BUILD  set to 0 to reuse target/release/slabvolt-app instead of building
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT/target/social-preview-capture.png}"
WAIT="${SLABVOLT_CAPTURE_WAIT:-8}"
WIDTH=1280
HEIGHT=640

if [[ "$OUT" == -h || "$OUT" == --help ]]; then
  sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
  exit 0
fi

need() {
  if ! command -v "$1" >/dev/null; then
    echo "$1 not found on PATH; install it to capture the preview" >&2
    exit 1
  fi
}

need ffmpeg
need xdotool
need xwininfo

BIN="$ROOT/target/release/slabvolt-app"
if [[ "${SLABVOLT_CAPTURE_BUILD:-1}" != 0 ]]; then
  need cargo
  cargo build --release -p slabvolt-app --features gui --manifest-path "$ROOT/Cargo.toml"
fi
if [[ ! -x "$BIN" ]]; then
  echo "missing $BIN; build it with: cargo build --release -p slabvolt-app --features gui" >&2
  exit 1
fi

TMP="$(mktemp -d)"
APP_PID=""
cleanup() {
  if [[ -n "$APP_PID" ]]; then
    kill "$APP_PID" 2>/dev/null || true
    wait "$APP_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

capture() {
  # Wait for the window, then size it to the preview. There is no window
  # manager under xvfb, so the app's maximised start keeps its inner size.
  local win="" i
  for ((i = 0; i < 100; i++)); do
    win="$(xdotool search --name '^Slabvolt$' 2>/dev/null | head -n 1 || true)"
    [[ -n "$win" ]] && break
    sleep 0.2
  done
  if [[ -z "$win" ]]; then
    echo "the Slabvolt window did not appear; see $TMP/app.log" >&2
    cat "$TMP/app.log" >&2 || true
    exit 1
  fi
  xdotool windowsize "$win" "$WIDTH" "$HEIGHT"
  xdotool windowmove "$win" 0 0
  sleep "$WAIT"
  ffmpeg -y -hide_banner -loglevel error \
    -f x11grab -video_size "${WIDTH}x${HEIGHT}" -i "$DISPLAY+0,0" -frames:v 1 "$TMP/capture.png"
}

# Re-exec under xvfb when there is no display. The screen is larger than the
# window so the resize is never clamped.
if [[ -z "${DISPLAY:-}" && "${SLABVOLT_CAPTURE_XVFB:-}" != 1 ]]; then
  need xvfb-run
  SLABVOLT_CAPTURE_XVFB=1 xvfb-run -a -s "-screen 0 1600x1000x24" "$0" "$OUT"
  exit $?
fi

"$BIN" --no-splash >"$TMP/app.log" 2>&1 &
APP_PID=$!
capture

mkdir -p "$(dirname "$OUT")"
mv "$TMP/capture.png" "$OUT"
echo "wrote $OUT (${WIDTH}x${HEIGHT})"
