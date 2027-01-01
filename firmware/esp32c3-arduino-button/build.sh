#!/usr/bin/env bash
# Build the Arduino-ESP32 button demos with Arduino-ESP32 3.3.12 (esp32:esp32:esp32c3).
#
# Needs arduino-cli on PATH (or ARDUINO_CLI set) with core esp32:esp32@3.3.12.
# Uses SOURCE_DATE_EPOCH and -ffile-prefix-map/-fdebug-prefix-map so rebuilds
# match the committed .bin files byte-for-byte.
#
# The second-stage bootloader is Espressif's (fetched, never committed);
# tests use espflash's pinned bootloader like the esp-hal and ESP-IDF demos.
set -euo pipefail
cd "$(dirname "$0")"

ARDUINO_CLI="${ARDUINO_CLI:-arduino-cli}"
if ! command -v "$ARDUINO_CLI" >/dev/null 2>&1; then
  if [ -x "$HOME/.local/bin/arduino-cli" ]; then
    ARDUINO_CLI="$HOME/.local/bin/arduino-cli"
  else
    echo "error: arduino-cli not found on PATH" >&2
    exit 1
  fi
fi

want_core="3.3.12"
have_core="$("$ARDUINO_CLI" core list | awk '$1 == "esp32:esp32" { print $2 }')"
if [ "$have_core" != "$want_core" ]; then
  echo "error: need esp32:esp32 $want_core, found '${have_core:-none}'" >&2
  exit 1
fi

export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1767225600}"
FQBN="esp32:esp32:esp32c3"
TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

compile_sketch() {
  local sketch_dir="$1"
  local sketch_name="$2"
  local out_bin="$3"
  local abs_sketch
  abs_sketch="$(cd "$sketch_dir" && pwd)"
  local bp="$TMP_ROOT/build-$sketch_name"
  local od="$TMP_ROOT/out-$sketch_name"
  local root="$PWD"
  # GCC uses the last matching mapping, so general directories come first.
  # The script runs from the firmware directory; CI checks the repository out
  # inside HOME, which must not override the firmware and sketch mappings.
  local flags="-ffile-prefix-map=$HOME=/home -fdebug-prefix-map=$HOME=/home -ffile-prefix-map=$root=/project -fdebug-prefix-map=$root=/project -ffile-prefix-map=$bp=/build -fdebug-prefix-map=$bp=/build -ffile-prefix-map=$abs_sketch=/sketch -fdebug-prefix-map=$abs_sketch=/sketch"

  "$ARDUINO_CLI" compile \
    --clean \
    --fqbn "$FQBN" \
    --build-path "$bp" \
    --output-dir "$od" \
    --build-property "build.extra_flags=$flags" \
    --build-property "compiler.c.extra_flags=$flags" \
    --build-property "compiler.cpp.extra_flags=$flags" \
    --build-property "compiler.S.extra_flags=$flags" \
    "$abs_sketch" >/dev/null

  cp "$od/$sketch_name.ino.bin" "$out_bin"
  cp "$od/$sketch_name.ino.partitions.bin" partitions.bin
  rm -rf "$abs_sketch/build"
  chmod 644 "$out_bin" partitions.bin
  echo "wrote $out_bin ($(wc -c < "$out_bin") bytes)"
}

compile_sketch "button_poll" "$(basename "$(cd "button_poll" && pwd)")" "button_poll.bin"
compile_sketch "button_irq" "$(basename "$(cd "button_irq" && pwd)")" "button_irq.bin"
echo "wrote partitions.bin ($(wc -c < partitions.bin) bytes)"
