; Z80 breadboard stage-5 serial hello & echo firmware (Grant Searle 32K-RAM map).
; Assemble with GNU z80asm: z80asm -o stage5_hello.bin stage5_hello.asm
;
; Memory map:
;   0x0000..0x7FFF  U2 W27C512 ROM (A15 tied low)
;   0x8000..0xFFFF  U3 HM62256 32 KB SRAM
; I/O map:
;   0x00..0x7F (W)  U7 74HC574 8-bit LED latch
;   0x80 (R/W)      U6 HD63B50P ACIA status / control
;   0x81 (R/W)      U6 HD63B50P ACIA RX / TX data

        org 0x0000

start:
        ld sp, 0xFFFF           ; stack at top of 32 KB SRAM
        ld hl, 0x8000           ; stage 3: RAM write/readback test
        ld a, 0xA5
        ld (hl), a
        inc hl
        ld a, 0x5A
        ld (hl), a
        dec hl
        ld a, (hl)
        inc hl
        xor (hl)                ; 0xA5 ^ 0x5A == 0xFF
        cp 0xFF
        jr z, ram_ok
        out (0x00), a           ; show error byte on LEDs
        halt

ram_ok:
        ld a, 0x55              ; stage 4: LED latch pattern
        out (0x00), a

        ld a, 0x03              ; stage 5: ACIA master reset
        out (0x80), a
        ld a, 0x15              ; 8N1, /16 clock divider (57600 baud at 921.6 kHz)
        out (0x80), a

        ld hl, msg
tx_loop:
        ld a, (hl)
        or a
        jr z, banner_done
        call send_char
        inc hl
        jr tx_loop

banner_done:
        ld a, 0xAA              ; banner complete indicator on LEDs
        out (0x00), a

echo_loop:
        in a, (0x80)            ; poll ACIA status
        bit 0, a                ; RDRF set?
        jr z, echo_loop
        in a, (0x81)            ; read received byte
        out (0x00), a           ; display byte on LED latch
        call send_char          ; echo back over TXD
        jr echo_loop

send_char:
        push af
send_wait:
        in a, (0x80)
        bit 1, a                ; TDRE set?
        jr z, send_wait
        pop af
        out (0x81), a
        ret

msg:
        defm "Z80 Ready", 13, 10, 0
