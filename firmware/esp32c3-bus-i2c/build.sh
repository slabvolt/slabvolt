#!/usr/bin/env bash
# Rebuild bus_i2c.elf. Needs zig (`pip install ziglang`), which bundles
# clang and lld for riscv32.
set -euo pipefail
cd "$(dirname "$0")"
ZIGCC=${ZIGCC:-python3 -m ziglang cc}
$ZIGCC -target riscv32-freestanding-none -mcpu=generic_rv32+m+c \
    -Os -ffreestanding -nostdlib -static -g0 \
    -Wl,-T,link.ld -Wl,--build-id=none -Wl,-z,norelro -Wl,-z,max-page-size=16 \
    -o bus_i2c.elf main.c
chmod 644 bus_i2c.elf
echo "built $(wc -c < bus_i2c.elf) bytes"
