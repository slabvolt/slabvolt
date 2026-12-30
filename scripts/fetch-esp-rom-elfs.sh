#!/usr/bin/env bash
# Download Espressif's ROM ELFs (esp-rom-elfs, Apache-2.0) for the ESP32-C3
# ROM boot tests. The ROM code is Espressif's and not open source, so it is
# never committed: this fetches a pinned release, checks its SHA-256 and
# unpacks it outside target/ (build caches restore target/).
# It also fetches the ESP-IDF second-stage bootloader that espflash ships for
# the ESP32-C3 (Espressif's code, Apache-2.0, built from ESP-IDF; pinned to an
# espflash release and checked by SHA-256), which tests/esp_hal_blinky.rs
# writes at flash offset 0 as espflash does.
#
# Output: $OF_ESP_ROM_DIR, else ${RUNNER_TEMP:-<repo>/.cache}/esp-rom-elfs/<release>
# The tests look in the same places (crates/slabvolt-soc-esp32c3/tests/common/mod.rs).
# Needs curl (or wget), tar and sha256sum (or shasum).
# Usage: scripts/fetch-esp-rom-elfs.sh
set -euo pipefail

# Keep in step with slabvolt_soc_esp32c3::rom::{ROM_ELFS_RELEASE, ROM_ELFS_TARBALL_SHA256}.
RELEASE=20260528
SHA256=caa463d3cbef2430a5a35847c1d9f2f152403b17a802050927ff60c8da54fe46
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${SLABVOLT_ESP_ROM_DIR:-${OF_ESP_ROM_DIR:-${RUNNER_TEMP:-$ROOT/.cache}/esp-rom-elfs/$RELEASE}}}"
TARBALL="esp-rom-elfs-$RELEASE.tar.gz"
URL="https://github.com/espressif/esp-rom-elfs/releases/download/$RELEASE/$TARBALL"
# Keep in step with slabvolt_soc_esp32c3::bootloader::{ESPFLASH_RELEASE, C3_BOOTLOADER_FILE, C3_BOOTLOADER_SHA256}.
ESPFLASH=v4.7.0
BL_FILE="espflash-$ESPFLASH-esp32c3-bootloader.bin"
BL_SHA256=7c04141e1fd8da5a391e8004ffe3d8ee8e20eeb5baf9bd3abc05c03a17b1ed09
BL_URL="https://raw.githubusercontent.com/esp-rs/espflash/$ESPFLASH/espflash/resources/bootloaders/esp32c3-bootloader.bin"

# curl --retry alone does not retry non-standard codes such as HTTP 618.
# --retry-all-errors plus --fail-with-body does; a short outer loop also
# covers wget, which has no equivalent retries.
download() { # url file
  local url="$1" dest="$2" attempt=0 max=3
  while [ "$attempt" -lt "$max" ]; do
    attempt=$((attempt + 1))
    if command -v curl >/dev/null; then
      if curl -sSL --fail-with-body --retry 5 --retry-all-errors \
          --retry-delay 2 --retry-max-time 120 -o "$dest" "$url"; then
        return 0
      fi
    elif command -v wget >/dev/null; then
      if wget -q -O "$dest" "$url"; then
        return 0
      fi
    else
      echo "error: need curl or wget to download $url" >&2
      exit 1
    fi
    echo "warning: download attempt $attempt/$max failed for $url" >&2
    if [ "$attempt" -lt "$max" ]; then
      sleep $((2 * attempt))
    fi
  done
  echo "error: failed to download $url after $max attempts" >&2
  exit 1
}

digest() { # file -> sha256 on stdout
  if command -v sha256sum >/dev/null; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

check() { # file sha256 (fatal)
  local got
  got="$(digest "$1")"
  if [ "$got" != "$2" ]; then
    echo "error: $(basename "$1") has SHA-256 $got, expected $2" >&2
    exit 1
  fi
}

check_ok() { # file sha256 -> 0 if it matches
  [ -f "$1" ] && [ "$(digest "$1")" = "$2" ]
}

# Reuse a cached file only after SHA-256 matches; otherwise delete and fetch again.
ensure() { # url file sha256
  if check_ok "$2" "$3"; then
    echo "$(basename "$2") already in $OUT (SHA-256 ok)"
    return 0
  fi
  if [ -f "$2" ]; then
    echo "warning: $(basename "$2") failed SHA-256 check; re-downloading" >&2
    rm -f "$2"
  fi
  download "$1" "$2"
  check "$2" "$3"
}

mkdir -p "$OUT"
if ! { check_ok "$OUT/$TARBALL" "$SHA256" && [ -f "$OUT/esp32c3_rev3_rom.elf" ]; }; then
  ensure "$URL" "$OUT/$TARBALL" "$SHA256"
  tar -xzf "$OUT/$TARBALL" -C "$OUT"
  echo "unpacked esp-rom-elfs $RELEASE into $OUT"
else
  echo "esp-rom-elfs $RELEASE already in $OUT (SHA-256 ok)"
fi
if check_ok "$OUT/$BL_FILE" "$BL_SHA256"; then
  echo "$BL_FILE already in $OUT (SHA-256 ok)"
else
  ensure "$BL_URL" "$OUT/$BL_FILE" "$BL_SHA256"
  echo "fetched $BL_FILE into $OUT"
fi
echo "run: cargo test -p slabvolt-soc-esp32c3 --test rom_boot --test esp_hal_blinky"
