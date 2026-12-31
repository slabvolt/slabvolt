# Z80 Breadboard Firmware

`stage5_hello.asm` exercises the board in sequence:

1. **Stack & SRAM test (stage 3):** sets `SP = 0xFFFF`, writes `0xA5` and `0x5A` to `0x8000..0x8001`, reads them back, and checks `0xA5 ^ 0x5A == 0xFF`.
2. **LED latch (stage 4):** writes `0x55` to I/O port `0x00` (`U7` 74HC574), then `0xAA` after the banner completes.
3. **6850 ACIA serial hello & echo (stage 5):** resets `U6` (`0x03` -> `0x80`), configures 8N1 `/16` (`0x15` -> `0x80`, 57600 baud at 921.6 kHz), sends `"Z80 Ready\r\n"`, and echoes any received byte while mirroring it to the LED latch.

## Rebuilding

```sh
z80asm -o stage5_hello.bin stage5_hello.asm
```

- Size: 91 bytes
- SHA-256: `b76e9c603bb128ab3d36dc12310b6c0e6094f228521f04c69885051a354ad20c`
