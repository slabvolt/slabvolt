//! End-to-end digital simulation tests for the Grant Searle Z80 breadboard (#148).

use slabvolt_core::SimTime;
use slabvolt_cpu_z80::{PowerUpState, Z80Breadboard, Z80BreadboardConfig};

/// Assembled `examples/z80-breadboard/firmware/stage5_hello.asm` ROM image.
const STAGE5_HELLO_ROM: &[u8] = &[
    0x31, 0xFF, 0xFF, 0x21, 0x00, 0x80, 0x3E, 0xA5, 0x77, 0x23, 0x3E, 0x5A, 0x77, 0x2B, 0x7E, 0x23, 0xAE, 0xFE, 0xFF,
    0x28, 0x03, 0xD3, 0x00, 0x76, 0x3E, 0x55, 0xD3, 0x00, 0x3E, 0x03, 0xD3, 0x80, 0x3E, 0x15, 0xD3, 0x80, 0x21, 0x4F,
    0x00, 0x7E, 0xB7, 0x28, 0x06, 0xCD, 0x44, 0x00, 0x23, 0x18, 0xF6, 0x3E, 0xAA, 0xD3, 0x00, 0xDB, 0x80, 0xCB, 0x47,
    0x28, 0xFA, 0xDB, 0x81, 0xD3, 0x00, 0xCD, 0x44, 0x00, 0x18, 0xF1, 0xF5, 0xDB, 0x80, 0xCB, 0x4F, 0x28, 0xFA, 0xF1,
    0xD3, 0x81, 0xC9, 0x5A, 0x38, 0x30, 0x20, 0x52, 0x65, 0x61, 0x64, 0x79, 0x0D, 0x0A, 0x00,
];

#[test]
fn z80_breadboard_boots_ram_tests_latches_leds_and_communicates_over_acia() {
    let mut board = Z80Breadboard::new(
        STAGE5_HELLO_ROM.to_vec(),
        Z80BreadboardConfig {
            cpu_clock_hz: 3_686_400.0,
            acia_clock_hz: 921_600.0,
            sram_power_up: PowerUpState::Seeded(0xDEAD_BEEF),
            latch_power_up: PowerUpState::Unknown,
            rxd_pull_up: true,
        },
    );

    // Run 4 ms of simulated time: reset release + RAM test + LED latch + "Z80 Ready\r\n" at 57600 baud.
    board.run_until(SimTime::from_ms(4));

    assert_eq!(board.uart().received_text(), "Z80 Ready\r\n");
    assert_eq!(board.led_latch_byte(), Some(0xAA));

    // Compliant 921.6 kHz ACIA clock (<= 1.5 MHz) and RXD pull-up produce no clock/floating warnings.
    let warnings = board.warnings();
    assert!(
        !warnings.iter().any(|w| w.message.contains("1.5 MHz")),
        "unexpected ACIA clock warning: {warnings:?}"
    );
    assert!(
        !warnings.iter().any(|w| w.message.contains("RXDATA is floating")),
        "unexpected floating RXD warning: {warnings:?}"
    );
    // Real propagation delays expose the documented Grant Searle R/W-to-E t_AH hold quirk.
    assert!(
        warnings.iter().any(|w| w.message.contains("t_AH")),
        "expected R/W hold timing observation on Grant Searle decode, got {warnings:?}"
    );

    // Send a byte from the host terminal into J1.RXD and verify Z80 echoes it back and latches it.
    board.uart().queue_rx_byte(b'!');
    board.run_until(SimTime::from_ms(6));
    assert_eq!(board.uart().received_text(), "Z80 Ready\r\n!");
    assert_eq!(board.led_latch_byte(), Some(b'!'));
}
