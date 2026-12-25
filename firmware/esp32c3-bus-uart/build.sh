#!/usr/bin/env bash
# Rebuild bus_uart.elf. Needs zig (`pip install ziglang`), which bundles
# clang and lld for riscv32.
set -euo pipefail
cd "$(dirname "$0")"
ZIGCC=${ZIGCC:-python3 -m ziglang cc}
$ZIGCC -target riscv32-freestanding-none -mcpu=generic_rv32+m+c \
    -Os -ffreestanding -nostdlib -static -g0 \
    -Wl,-T,link.ld -Wl,--build-id=none -Wl,-z,norelro -Wl,-z,max-page-size=16 \
    -o bus_uart.elf main.c
chmod 644 bus_uart.elf
echo "built $(wc -c < bus_uart.elf) bytes"
