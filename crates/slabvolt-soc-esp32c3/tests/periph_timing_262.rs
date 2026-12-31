//! Regression tests for slabvolt/slabvolt#262: remapped UART0 TX timing,
//! `SYSTEM_I2C_EXT0_RST` releasing SCL/SDA, and GPSPI2 pin-level SCK timing
//! from `SPI_CLOCK_REG`.

use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_instruments::{LogicAnalyser, Signal, UartConfig, UartDecoder, UartEvent};
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component};
use slabvolt_soc_esp32c3::gpio::{self, FSPICLK_OUT, U0TXD_OUT};
use slabvolt_soc_esp32c3::i2c::{self, SCL_SIGNAL, SDA_SIGNAL};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, map, spi, uart};

const WFI: u32 = 0x1050_0073;
const J_SELF: u32 = 0x0000_006f;

fn write_w(soc: &mut Esp32c3, addr: u32, val: u32) {
    soc.bus
        .write(addr, Size::Word, val, AccessKind::Store)
        .expect("peripheral write");
}

fn read_w(soc: &mut Esp32c3, addr: u32) -> u32 {
    soc.bus
        .read(addr, Size::Word, AccessKind::Load)
        .expect("peripheral read")
}

fn idle_soc() -> Esp32c3 {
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

fn route_out(soc: &mut Esp32c3, pin: u32, signal: usize) {
    write_w(soc, map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * pin, signal as u32);
}

fn ps(t: SimTime) -> u64 {
    t.0
}

// ---------------------------------------------------------------- UART0

fn config_uart0_115200(soc: &mut Esp32c3) {
    // 40 MHz XTAL / 1, divider 347 + 3/16 = 115 211 baud.
    write_w(soc, map::UART0_BASE + uart::reg::CLK_CONF, 0x0370_0000);
    write_w(soc, map::UART0_BASE + uart::reg::CLKDIV, (3 << 20) | 347);
}

/// Build a session with the ESP32-C3's `pins` wired out, each with a
/// pull-up so no net has a single pin.
fn uart_session(soc: Esp32c3, pins: &[&str]) -> slabvolt_engine::Session {
    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3");
    eb.add(
        Box::new(BenchPsu::new(
            "V1",
            SupplySettings {
                volts: 3.3,
                series_r: 1e-4,
                ..SupplySettings::default()
            },
        )),
        &[("+", "3v3"), ("-", "gnd")],
        &[],
        0,
    )
    .unwrap();
    let mut names = vec!["3V3", "GND"];
    names.extend_from_slice(pins);
    let chip = Esp32c3Component::with_boot("U1", BootImage::Booted(Box::new(soc)), &names).unwrap();
    let pin_nets: Vec<String> = pins.iter().map(|p| p.to_lowercase()).collect();
    for n in &pin_nets {
        eb.net(n);
    }
    let mut nets: Vec<(&str, &str)> = vec![("3V3", "3v3"), ("GND", "gnd")];
    nets.extend(pins.iter().copied().zip(pin_nets.iter().map(String::as_str)));
    eb.add(Box::new(chip), &nets, &[], 0).unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let lib = std::sync::Arc::new(slabvolt_components::analog::Library::load_dir(&dir).unwrap());
    for (i, n) in pin_nets.iter().enumerate() {
        let mut params = std::collections::BTreeMap::new();
        params.insert("resistance".to_owned(), 100_000.0);
        let r = slabvolt_components::LibraryComponent::new(
            &format!("R{}", i + 1),
            "generic.resistor",
            lib.clone(),
            params,
            slabvolt_components::Corner::Typical,
            slabvolt_components::analog::Env::default(),
        )
        .unwrap();
        eb.add(Box::new(r), &[("1", n), ("2", "3v3")], &[("resistance", 100_000.0)], 0)
            .unwrap();
    }
    eb.elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(2),
            ..SessionConfig::default()
        })
        .unwrap()
}

fn decode_pin(session: &mut slabvolt_engine::Session, pin: &str, until_us: u64) -> Vec<u8> {
    let mut la = LogicAnalyser::ideal(vec![Signal::Digital {
        refdes: "U1".into(),
        pin: pin.into(),
    }])
    .unwrap();
    la.capture(session).unwrap();
    for step in 1..=until_us {
        session.run_until(SimTime::from_us(step)).unwrap();
        la.capture(session).unwrap();
    }
    UartDecoder::decode_channel(UartConfig::n81(115_200.0), &la.channels[0])
        .iter()
        .filter_map(|e| match e {
            UartEvent::Byte(_, byte) => Some(*byte),
            _ => None,
        })
        .collect()
}

#[test]
fn uart0_tx_remapped_to_gpio4_emits_baud_timed_waveform() {
    let mut soc = idle_soc();
    config_uart0_115200(&mut soc);
    // Route U0TXD_OUT (6) to GPIO4; GPIO21 is not wired at all.
    route_out(&mut soc, 4, U0TXD_OUT);
    for &b in b"Hi!" {
        write_w(&mut soc, map::UART0_BASE + uart::reg::FIFO, u32::from(b));
    }
    let mut session = uart_session(soc, &["GPIO4"]);
    let bytes = decode_pin(&mut session, "GPIO4", 500);
    assert_eq!(bytes, b"Hi!", "decoded UART0 TX bytes from the GPIO4 analog waveform");
}

#[test]
fn uart0_tx_remapped_after_linking_still_times_the_line() {
    let mut soc = idle_soc();
    config_uart0_115200(&mut soc);
    // GPIO4 starts as a plain GPIO; route U0TXD_OUT to it after the circuit
    // is built, then send.
    let mut engine = Esp32c3Engine::new("U1", soc);
    engine.link_pin(slabvolt_soc_esp32c3::engine::PinLink { pin: 4, target: 0 });
    assert!(!engine.soc.bus.uart0.tx_line(), "GPIO4 does not carry U0TXD yet");
    route_out(&mut engine.soc, 4, U0TXD_OUT);
    assert!(
        engine.soc.bus.uart0.tx_line(),
        "routing U0TXD_OUT to watched GPIO4 enables TX timing"
    );
}

#[test]
fn uart0_on_gpio21_keeps_timing_and_unwatched_uart0_stays_untimed() {
    // GPIO21 watched: timed, as before.
    let mut engine = Esp32c3Engine::new("U1", idle_soc());
    engine.link_pin(slabvolt_soc_esp32c3::engine::PinLink { pin: 21, target: 0 });
    assert!(engine.soc.bus.uart0.tx_line());

    // Only GPIO4 watched, and it does not carry U0TXD: untimed.
    let mut engine = Esp32c3Engine::new("U2", idle_soc());
    engine.link_pin(slabvolt_soc_esp32c3::engine::PinLink { pin: 4, target: 0 });
    assert!(!engine.soc.bus.uart0.tx_line());
    for &b in b"log" {
        write_w(&mut engine.soc, map::UART0_BASE + uart::reg::FIFO, u32::from(b));
    }
    engine.soc.run_until(SimTime::from_ms(2));
    assert!(
        engine.soc.pin_edges().iter().all(|e| e.pin != 21),
        "no timed U0TXD edges when nothing watched carries U0TXD"
    );
    let logged: Vec<u8> = engine.soc.uart_bytes().iter().map(|b| b.byte).collect();
    assert_eq!(logged, b"log");
}

#[test]
fn uart0_tx_on_gpio21_still_decodes() {
    let mut soc = idle_soc();
    config_uart0_115200(&mut soc);
    for &b in b"OK" {
        write_w(&mut soc, map::UART0_BASE + uart::reg::FIFO, u32::from(b));
    }
    let mut session = uart_session(soc, &["GPIO21"]);
    let bytes = decode_pin(&mut session, "GPIO21", 400);
    assert_eq!(bytes, b"OK");
}

// ---------------------------------------------------------------- I2C

const SCL_PIN: u32 = 8;
const SDA_PIN: u32 = 9;
const SYSTEM_PERIP_RST_EN0: u32 = map::SYSTEM_BASE + 0x18;
const I2C_EXT0_RST: u32 = 1 << 7;

fn setup_i2c_end(soc: &mut Esp32c3) {
    route_out(soc, SCL_PIN, SCL_SIGNAL);
    route_out(soc, SDA_PIN, SDA_SIGNAL);
    let base = map::I2C0_BASE;
    let bus_hz = 100_000u32;
    let half = 40_000_000 / bus_hz / 2;
    let wait_high = half / 4;
    let high = half - wait_high;
    write_w(soc, base + i2c::reg::CLK_CONF, (40_000_000 / (bus_hz * 1024)) | 1 << 21);
    write_w(soc, base + i2c::reg::FILTER_CFG, 7 | 7 << 4 | 0b11 << 8);
    write_w(soc, base + i2c::reg::SCL_LOW_PERIOD, half - 1);
    write_w(soc, base + i2c::reg::SCL_HIGH_PERIOD, high | wait_high << 9);
    write_w(soc, base + i2c::reg::SDA_HOLD, half / 4 - 1);
    write_w(soc, base + i2c::reg::SDA_SAMPLE, half / 2 - 1);
    write_w(soc, base + i2c::reg::SCL_RSTART_SETUP, half - 1);
    write_w(soc, base + i2c::reg::SCL_STOP_SETUP, half - 1);
    write_w(soc, base + i2c::reg::SCL_START_HOLD, half - 1);
    write_w(soc, base + i2c::reg::SCL_STOP_HOLD, half - 1);
    // START, WRITE 1 byte (address 0x50 << 1, no ACK check), END: pause with SCL low.
    write_w(soc, base + i2c::reg::DATA, 0x50 << 1);
    let cmd = |op: u32, n: u32| op << 11 | n;
    write_w(soc, base + i2c::reg::COMD0, cmd(6, 0));
    write_w(soc, base + i2c::reg::COMD0 + 4, cmd(1, 1));
    write_w(soc, base + i2c::reg::COMD0 + 8, cmd(4, 0));
    write_w(
        soc,
        base + i2c::reg::CTR,
        i2c::ctr::MS_MODE | 0b11 | i2c::ctr::TRANS_START,
    );
}

#[test]
fn i2c_ext0_reset_releases_scl_and_sda_held_low() {
    let mut soc = idle_soc();
    setup_i2c_end(&mut soc);
    soc.run_until(SimTime::from_us(300));
    let scl = soc.pin(SCL_PIN as usize).level;
    let sda = soc.pin(SDA_PIN as usize).level;
    assert!(
        scl == Some(false) || sda == Some(false),
        "the paused transfer should hold a line low: SCL {scl:?} SDA {sda:?}"
    );
    let before = soc.pin_edges().len();
    let t_reset = SimTime::from_us(300);
    write_w(&mut soc, SYSTEM_PERIP_RST_EN0, I2C_EXT0_RST);
    // A firmware store requests a sync; step once so the SoC stamps pins.
    soc.step_instruction();
    soc.run_until(SimTime::from_us(301));
    assert_eq!(
        soc.pin(SCL_PIN as usize).level,
        Some(true),
        "SCL released by I2C_EXT0_RST"
    );
    assert_eq!(
        soc.pin(SDA_PIN as usize).level,
        Some(true),
        "SDA released by I2C_EXT0_RST"
    );
    let released: Vec<_> = soc.pin_edges()[before..]
        .iter()
        .filter(|e| (e.pin == SCL_PIN as u8 || e.pin == SDA_PIN as u8) && e.out.level == Some(true))
        .collect();
    assert!(!released.is_empty(), "reset emits the release edges");
    for e in &released {
        assert!(
            e.at >= t_reset && e.at <= SimTime::from_us(301),
            "release at reset time, got {:?}",
            e.at
        );
    }
    // Releasing the reset bit leaves the lines released.
    write_w(&mut soc, SYSTEM_PERIP_RST_EN0, 0);
    soc.run_until(SimTime::from_us(400));
    assert_eq!(soc.pin(SCL_PIN as usize).level, Some(true));
    assert_eq!(soc.pin(SDA_PIN as usize).level, Some(true));
}

// ---------------------------------------------------------------- GPSPI2

fn spi_clock_reg(equ: bool, pre: u32, n: u32, h: u32, l: u32) -> u32 {
    (u32::from(equ) << 31) | (pre << 18) | (n << 12) | (h << 6) | l
}

/// Run a 2-byte pin-level SPI2 transfer with `clock` and return the SCK
/// edges (time in ps, level) on GPIO6.
fn sck_edges(clock: u32) -> Vec<(u64, bool)> {
    let mut soc = idle_soc();
    route_out(&mut soc, 6, FSPICLK_OUT);
    write_w(&mut soc, map::SPI2_BASE + spi::reg::CLOCK, clock);
    write_w(&mut soc, map::SPI2_BASE + spi::reg::W0, 0xA55A);
    write_w(&mut soc, map::SPI2_BASE + spi::reg::MS_DLEN, 15);
    write_w(
        &mut soc,
        map::SPI2_BASE + spi::reg::USER,
        spi::bits::USER_MOSI | spi::bits::USER_DOUTDIN,
    );
    write_w(&mut soc, map::SPI2_BASE + spi::reg::MISC, 0b110);
    write_w(&mut soc, map::SPI2_BASE + spi::reg::CMD, spi::bits::CMD_USR);
    soc.run_until(SimTime::from_ms(2));
    assert_ne!(
        read_w(&mut soc, map::SPI2_BASE + spi::reg::DMA_INT_RAW) & spi::bits::INT_TRANS_DONE,
        0,
        "transfer finished"
    );
    soc.pin_edges()
        .iter()
        .filter(|e| e.pin == 6)
        .filter_map(|e| e.out.level.map(|l| (ps(e.at), l)))
        .collect()
}

/// Check the SCK waveform: 16 rising and 16 falling edges, high time
/// `high_ps`, low time `low_ps`, period `high_ps + low_ps`.
fn check_sck(clock: u32, high_ps: u64, low_ps: u64) {
    let mut edges = sck_edges(clock);
    // Drop the initial idle-low drive recorded when CS asserts.
    let first_rise = edges.iter().position(|e| e.1).expect("SCK rises");
    edges.drain(..first_rise);
    let rises: Vec<u64> = edges.iter().filter(|e| e.1).map(|e| e.0).collect();
    let falls: Vec<u64> = edges.iter().filter(|e| !e.1).map(|e| e.0).collect();
    assert_eq!(rises.len(), 16, "16 bits, rising edges: {edges:?}");
    assert_eq!(falls.len(), 16, "16 bits, falling edges: {edges:?}");
    for w in rises.windows(2) {
        assert_eq!(w[1] - w[0], high_ps + low_ps, "SCK period for clock {clock:#x}");
    }
    for (r, f) in rises.iter().zip(&falls) {
        assert_eq!(f - r, high_ps, "SCK high time for clock {clock:#x}");
    }
}

#[test]
fn gpspi2_pin_master_honours_spi_clock_reg() {
    // 400 kHz: pre = 3 (divide by 4), N = 49 (divide by 50), H = 24, L = 49.
    check_sck(spi_clock_reg(false, 3, 49, 24, 49), 1_250_000, 1_250_000);
    // 4 MHz: pre = 0, N = 19, H = 9.
    check_sck(spi_clock_reg(false, 0, 19, 9, 19), 125_000, 125_000);
    // 8 MHz: pre = 0, N = 9, H = 4.
    check_sck(spi_clock_reg(false, 0, 9, 4, 9), 62_500, 62_500);
    // Asymmetric duty: N = 2 (3 ticks), H = 0 (1 tick high, 2 ticks low).
    check_sck(spi_clock_reg(false, 0, 2, 0, 2), 12_500, 25_000);
}

#[test]
fn gpspi2_reset_default_and_equ_sysclk_are_safe() {
    // Reset value 0x3043: N = 3, H = 1, L = 3 -> 20 MHz, 25 ns high/low.
    check_sck(0x0000_3043, 25_000, 25_000);
    // CLK_EQU_SYSCLK: 80 MHz.
    check_sck(spi_clock_reg(true, 0, 3, 1, 3), 6_250, 6_250);
    // Degenerate divider (N = 0, H = 0): still finishes, no zero-length spin.
    let edges = sck_edges(spi_clock_reg(false, 0, 0, 0, 0));
    assert!(edges.len() >= 16, "degenerate clock still clocks out: {edges:?}");
    for w in edges.windows(2) {
        assert!(w[1].0 > w[0].0, "SCK edges strictly advance");
    }
}
