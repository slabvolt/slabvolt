//! Integration tests for pin-level UART0/UART1 (TX, RX, CTS, RTS, RS-485 DE)
//! and GPIO matrix routing for UART1 and GPSPI2 signals.

use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_instruments::{LogicAnalyser, Signal, UartConfig, UartDecoder, UartEvent};
use slabvolt_soc_esp32c3::Esp32c3;
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component};
use slabvolt_soc_esp32c3::gpio::{
    self, FSPICLK_OUT, FSPICS0_OUT, FSPICS1_OUT, FSPICS2_OUT, FSPID_OUT, FSPIQ_OUT, U0RTS_OUT, U1CTS_IN, U1RTS_OUT,
    U1RXD_IN, U1TXD_OUT,
};
use slabvolt_soc_esp32c3::map;
use slabvolt_soc_esp32c3::uart;

/// Encode RV32I `wfi` instruction.
const WFI: u32 = 0x1050_0073;
/// Encode RV32I `j 0` (infinite loop on itself).
const J_SELF: u32 = 0x0000_006f;

fn write_w(soc: &mut Esp32c3, addr: u32, val: u32) {
    soc.bus
        .write(addr, Size::Word, val, AccessKind::Store)
        .expect("peripheral write");
}

fn config_uart1_115200(soc: &mut Esp32c3) {
    // 40 MHz XTAL / 1, divider 347 + 3/16 = 115 211 baud.
    write_w(soc, map::UART1_BASE + uart::reg::CLK_CONF, 0x0370_0000);
    write_w(soc, map::UART1_BASE + uart::reg::CLKDIV, (3 << 20) | 347);
}

fn make_idle_soc() -> Esp32c3 {
    let mut soc = Esp32c3::new();
    let entry = 0x4038_0000u32;
    let mut code = Vec::new();
    for insn in [WFI, J_SELF] {
        code.extend_from_slice(&insn.to_le_bytes());
    }
    soc.bus.load(entry, &code).unwrap();
    soc.hart.set_pc(entry);
    soc
}

#[test]
fn gpio_matrix_routes_uart1_and_gpspi2_signals() {
    let mut g = gpio::Gpio::new();
    for (pin, sig) in [
        (2usize, U0RTS_OUT),
        (3, U1TXD_OUT),
        (4, U1RTS_OUT),
        (5, FSPICLK_OUT),
        (6, FSPIQ_OUT),
        (7, FSPID_OUT),
        (8, FSPICS0_OUT),
        (9, FSPICS1_OUT),
        (10, FSPICS2_OUT),
    ] {
        g.write(gpio::reg::FUNC_OUT_SEL + 4 * pin as u32, sig as u32).unwrap();
        g.set_output_signal(sig, true);
        assert_eq!(
            g.pin_out(pin).level,
            Some(true),
            "pin GPIO{pin} should drive high for signal {sig}"
        );
        g.set_output_signal(sig, false);
        assert_eq!(
            g.pin_out(pin).level,
            Some(false),
            "pin GPIO{pin} should drive low for signal {sig}"
        );
    }
}

#[test]
fn uart1_tx_over_analog_pin_decodes_with_uart_decoder() {
    let mut soc = make_idle_soc();
    config_uart1_115200(&mut soc);
    // Route U1TXD_OUT (9) to GPIO4.
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 4,
        U1TXD_OUT as u32,
    );
    // Write "Hi!" to UART1 FIFO.
    for &b in b"Hi!" {
        write_w(&mut soc, map::UART1_BASE + uart::reg::FIFO, u32::from(b));
    }

    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("uart1_tx");
    let psu = BenchPsu::new(
        "V1",
        SupplySettings {
            volts: 3.3,
            series_r: 1e-4,
            ..SupplySettings::default()
        },
    );
    eb.add(Box::new(psu), &[("+", "3v3"), ("-", "gnd")], &[], 0).unwrap();
    let chip = Esp32c3Component::with_boot("U1", BootImage::Booted(Box::new(soc)), &["3V3", "GND", "GPIO4"]).unwrap();
    eb.add(
        Box::new(chip),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO4", "uart1_tx")],
        &[],
        0,
    )
    .unwrap();
    // Pull-up resistor so uart1_tx is not a single-pin net.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let lib = std::sync::Arc::new(slabvolt_components::analog::Library::load_dir(&dir).unwrap());
    let mut r_params = std::collections::BTreeMap::new();
    r_params.insert("resistance".to_owned(), 100_000.0);
    let r1 = slabvolt_components::LibraryComponent::new(
        "R1",
        "generic.resistor",
        lib,
        r_params,
        slabvolt_components::Corner::Typical,
        slabvolt_components::analog::Env::default(),
    )
    .unwrap();
    eb.add(
        Box::new(r1),
        &[("1", "uart1_tx"), ("2", "3v3")],
        &[("resistance", 100_000.0)],
        0,
    )
    .unwrap();

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(2),
            ..SessionConfig::default()
        })
        .unwrap();

    let mut la = LogicAnalyser::ideal(vec![Signal::Digital {
        refdes: "U1".into(),
        pin: "GPIO4".into(),
    }])
    .unwrap();
    // Capture initial idle-high state at t = 0 before TX starts.
    la.capture(&mut session).unwrap();
    for step in 1..=400 {
        session.run_until(SimTime::from_us(step)).unwrap();
        la.capture(&mut session).unwrap();
    }

    let decoded = UartDecoder::decode_channel(UartConfig::n81(115_200.0), &la.channels[0]);
    let bytes: Vec<u8> = decoded
        .iter()
        .filter_map(|e| match e {
            UartEvent::Byte(_, byte) => Some(*byte),
            _ => None,
        })
        .collect();
    assert_eq!(bytes, b"Hi!", "decoded UART1 TX bytes from real GPIO4 analog waveform");
}

#[test]
fn uart1_rx_pin_transitions_deliver_bytes_and_raise_errors() {
    let mut soc = make_idle_soc();
    config_uart1_115200(&mut soc);
    // Route U1RXD_IN (9) to GPIO5: SIG_IN_SEL (bit 7) | pin 5.
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * U1RXD_IN as u32,
        (1 << 6) | 5,
    );
    soc.bus.gpio.set_external(5, true);
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 5,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
    // Configure UART1 to 8E1 (parity_en = bit 1, even = bit 0 clear, 8 data bits = 3 << 2, 1 stop bit = 1 << 4).
    let conf0 = (1 << 1) | (3 << 2) | (1 << 4);
    write_w(&mut soc, map::UART1_BASE + uart::reg::CONF0, conf0);
    write_w(
        &mut soc,
        map::UART1_BASE + uart::reg::INT_ENA,
        uart::PARITY_ERR | uart::FRM_ERR | uart::BRK_DET,
    );

    // Idle high at t = 0.
    soc.set_pin_input_at(5, true, SimTime::ZERO);

    let bit_ns = (1e9_f64 / 115_200.0).round() as u64;
    let mut t_ns = 10_000u64;
    let send_frame = |soc: &mut Esp32c3, t_ns: &mut u64, byte: u8, parity_bit: bool, stop_bit: bool| {
        // Start bit (low)
        soc.set_pin_input_at(5, false, SimTime::from_ns(*t_ns));
        *t_ns += bit_ns;
        for i in 0..8 {
            soc.set_pin_input_at(5, (byte >> i) & 1 != 0, SimTime::from_ns(*t_ns));
            *t_ns += bit_ns;
        }
        soc.set_pin_input_at(5, parity_bit, SimTime::from_ns(*t_ns));
        *t_ns += bit_ns;
        soc.set_pin_input_at(5, stop_bit, SimTime::from_ns(*t_ns));
        *t_ns += bit_ns * 2;
        if !stop_bit {
            soc.set_pin_input_at(5, true, SimTime::from_ns(*t_ns));
            *t_ns += bit_ns * 2;
        }
    };

    // 0x5A has 4 ones (even) -> even parity bit is false (0).
    send_frame(&mut soc, &mut t_ns, 0x5A, false, true);
    soc.run_until(SimTime::from_ns(t_ns + bit_ns * 2));
    assert_eq!(soc.bus.uart1.pop_rx(), 0x5A, "valid 8E1 byte received via GPIO5 pad");

    // Bad parity bit (true instead of false for 0x5A) -> PARITY_ERR.
    send_frame(&mut soc, &mut t_ns, 0x5A, true, true);
    soc.run_until(SimTime::from_ns(t_ns + bit_ns * 2));
    let raw = soc.bus.uart1.read(uart::reg::INT_RAW).unwrap();
    assert_ne!(raw & uart::PARITY_ERR, 0, "PARITY_ERR should fire on bad parity");

    // Bad stop bit (false) -> FRM_ERR.
    send_frame(&mut soc, &mut t_ns, 0x33, false, false);
    soc.run_until(SimTime::from_ns(t_ns + bit_ns * 2));
    let raw = soc.bus.uart1.read(uart::reg::INT_RAW).unwrap();
    assert_ne!(raw & uart::FRM_ERR, 0, "FRM_ERR should fire on low stop bit");

    // Break condition: hold low for 12 bit times then return high -> BRK_DET.
    soc.set_pin_input_at(5, false, SimTime::from_ns(t_ns));
    t_ns += bit_ns * 12;
    soc.set_pin_input_at(5, true, SimTime::from_ns(t_ns));
    soc.run_until(SimTime::from_ns(t_ns + bit_ns * 2));
    let raw = soc.bus.uart1.read(uart::reg::INT_RAW).unwrap();
    assert_ne!(raw & uart::BRK_DET, 0, "BRK_DET should fire on sustained low break");
}

#[test]
fn uart1_cts_pauses_tx_and_rs485_de_drives_rts_pin() {
    let mut soc = make_idle_soc();
    config_uart1_115200(&mut soc);
    // Route U1TXD_OUT -> GPIO4, U1CTS_IN -> GPIO6, U1RTS_OUT -> GPIO7.
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 4,
        U1TXD_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 7,
        U1RTS_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * U1CTS_IN as u32,
        (1 << 6) | 6,
    );
    soc.bus.gpio.set_external(6, true);
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 6,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
    // Enable TX_FLOW_EN (bit 15 of CONF0) and RS485_EN (bit 0 of RS485_CONF).
    let conf0 = soc.bus.uart1.read(uart::reg::CONF0).unwrap() | (1 << 15);
    write_w(&mut soc, map::UART1_BASE + uart::reg::CONF0, conf0);
    write_w(&mut soc, map::UART1_BASE + uart::reg::RS485_CONF, 1);

    // Hold CTS high (deasserted -> pause TX).
    soc.set_pin_input_at(6, true, SimTime::ZERO);
    write_w(&mut soc, map::UART1_BASE + uart::reg::FIFO, u32::from(b'A'));
    soc.run_until(SimTime::from_us(200));

    let tx_edges_while_paused: Vec<_> = soc.pin_edges().iter().filter(|e| e.pin == 4).collect();
    assert!(
        tx_edges_while_paused.iter().all(|e| e.out.level != Some(false)),
        "UART1 TX must stay idle high while CTS (GPIO6) is high"
    );
    assert_eq!(
        soc.pin(7).level,
        Some(false),
        "RS-485 DE (GPIO7) must stay low while paused"
    );

    // Release CTS low at 200 µs -> TX should transmit and RS-485 DE (GPIO7) should pulse high then low.
    soc.set_pin_input_at(6, false, SimTime::from_us(200));
    soc.run_until(SimTime::from_us(500));

    let tx_low = soc
        .pin_edges()
        .iter()
        .any(|e| e.pin == 4 && e.at >= SimTime::from_us(200) && e.out.level == Some(false));
    assert!(tx_low, "UART1 TX should transmit after CTS goes low");

    let de_went_high = soc
        .pin_edges()
        .iter()
        .any(|e| e.pin == 7 && e.at >= SimTime::from_us(200) && e.out.level == Some(true));
    assert!(
        de_went_high,
        "RS-485 DE (GPIO7) should go high during UART1 transmission"
    );
    assert_eq!(
        soc.pin(7).level,
        Some(false),
        "RS-485 DE (GPIO7) should return low after TX_DONE"
    );
}

#[test]
fn cts_asserted_mid_transfer_with_queued_byte_does_not_stick_tx_done() {
    let mut soc = make_idle_soc();
    config_uart1_115200(&mut soc);
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 4,
        U1TXD_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * U1CTS_IN as u32,
        (1 << 6) | 6,
    );
    soc.bus.gpio.set_external(6, true);
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 6,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
    let conf0 = soc.bus.uart1.read(uart::reg::CONF0).unwrap() | (1 << 15);
    write_w(&mut soc, map::UART1_BASE + uart::reg::CONF0, conf0);
    // CTS low: TX allowed.
    soc.set_pin_input_at(6, false, SimTime::ZERO);
    write_w(&mut soc, map::UART1_BASE + uart::reg::FIFO, u32::from(b'A'));
    soc.run_until(SimTime::from_us(20));
    // Pause before the next byte, then queue it while the first frame is still on the line or just after.
    soc.set_pin_input_at(6, true, SimTime::from_us(20));
    write_w(&mut soc, map::UART1_BASE + uart::reg::FIFO, u32::from(b'B'));
    soc.run_until(SimTime::from_us(400));
    // Release CTS: the queued byte must go out and the run must finish.
    soc.set_pin_input_at(6, false, SimTime::from_us(400));
    soc.run_until(SimTime::from_us(800));
    let lows = soc
        .pin_edges()
        .iter()
        .filter(|e| e.pin == 4 && e.out.level == Some(false))
        .count();
    assert!(lows >= 2, "both bytes should produce start bits, got {lows}");
}

#[test]
fn cts_held_high_before_routing_still_pauses_tx() {
    let mut soc = make_idle_soc();
    config_uart1_115200(&mut soc);
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 4,
        U1TXD_OUT as u32,
    );
    soc.bus.gpio.set_external(6, true);
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 6,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
    // CTS pad is high before the GPIO matrix routes U1CTS_IN, and never changes.
    soc.set_pin_input_at(6, true, SimTime::ZERO);
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * U1CTS_IN as u32,
        (1 << 6) | 6,
    );
    let conf0 = soc.bus.uart1.read(uart::reg::CONF0).unwrap() | (1 << 15);
    write_w(&mut soc, map::UART1_BASE + uart::reg::CONF0, conf0);
    write_w(&mut soc, map::UART1_BASE + uart::reg::FIFO, u32::from(b'A'));
    soc.run_until(SimTime::from_us(300));
    let started = soc.pin_edges().iter().any(|e| e.pin == 4 && e.out.level == Some(false));
    assert!(!started, "UART1 TX must stay idle while CTS is held high");
}
