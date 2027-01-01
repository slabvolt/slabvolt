#!/usr/bin/env bash
# Build esp32c3-idf-adc-pwm and its flash images with ESP-IDF v5.3.2.
#
# Needs ESP-IDF v5.3.2 with the ESP32-C3 target installed (`idf.py` on PATH
# after `. $IDF_PATH/export.sh`), or Docker with the pinned image:
#   docker run --rm -v "$PWD/../..:/project" -w /project/firmware/esp32c3-idf-adc-pwm \
#     -e SOURCE_DATE_EPOCH=1767225600 espressif/idf:v5.3.2 ./build.sh
#
# The second-stage bootloader is Espressif's (fetched, never committed);
# tests use espflash's pinned bootloader like the esp-hal demos.
set -euo pipefail
cd "$(dirname "$0")"

want_idf="v5.3.2"
if [ -z "${IDF_PATH:-}" ]; then
  echo "error: IDF_PATH is unset; source ESP-IDF $want_idf export.sh first" >&2
  exit 1
fi
have_idf="${IDF_VER:-unknown}"
case "$have_idf" in
  "$want_idf"|"$want_idf"*) ;;
  *)
    reported="$(idf.py --version 2>/dev/null || true)"
    case "$reported" in
      *"$want_idf"*) ;;
      *)
        echo "error: need ESP-IDF $want_idf, found IDF_VER=$have_idf idf.py=$reported" >&2
        exit 1
        ;;
    esac
    ;;
esac

export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1767225600}"

build_mode() {
  local mode="$1"
  local out_bin="$2"
  rm -rf build sdkconfig
  idf.py -DAPP_MODE="$mode" set-target esp32c3
  idf.py -DAPP_MODE="$mode" build
  cp build/partition_table/partition-table.bin partitions.bin
  cp "build/esp32c3-idf-adc-pwm.bin" "$out_bin"
  chmod 644 partitions.bin "$out_bin"
  echo "wrote $out_bin ($(wc -c < "$out_bin") bytes)"
}

build_mode "dimmer" "pot_dimmer.bin"
build_mode "fade" "led_fade.bin"
rm -rf build sdkconfig
echo "wrote partitions.bin ($(wc -c < partitions.bin) bytes)"
