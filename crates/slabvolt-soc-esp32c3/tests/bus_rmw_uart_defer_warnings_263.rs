//! Regression tests for #263: sub-word peripheral write RMW, pin-driven
//! UART RX loads deferred past the input horizon (and settled to the load
//! time), and one-time `Health::Warning`s for unmodelled peripheral blocks.

use slabvolt_component_api::Health;
use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, gpio, map, uart};

const WFI: u32 = 0x1050_0073;
const J_SELF: u32 = 0x0000_006f;

fn lui(rd: u32, imm20: u32) -> u32 {
    (imm20 << 12) | (rd << 7) | 0x37
}
fn addi(rd: u32, rs1: u32, imm12: i32) -> u32 {
    (((imm12 as u32) & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}
fn sw(rs2: u32, rs1: u32, offset: i32) -> u32 {
    let imm = (offset as u32) & 0xfff;
    ((imm >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (0b010 << 12) | ((imm & 0x1f) << 7) | 0x23
}
fn sb(rs2: u32, rs1: u32, offset: i32) -> u32 {
    let imm = (offset as u32) & 0xfff;
    ((imm >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | ((imm & 0x1f) << 7) | 0x23
}
fn load_imm32(insns: &mut Vec<u32>, rd: u32, val: u32) {
    let lo = (val & 0xfff) as i32;
    let lo_signed = if lo >= 0x800 { lo - 0x1000 } else { lo };
    let hi = ((val as i64 - lo_signed as i64) as u32) >> 12;
    insns.push(lui(rd, hi));
    if lo_signed != 0 {
        insns.push(addi(rd, rd, lo_signed));
    }
}

fn soc_with(insns: &[u32]) -> Esp32c3 {
    let mut soc = Esp32c3::new();
    let entry = 0x4038_0000u32;
    let code: Vec<u8> = insns.iter().flat_map(|w| w.to_le_bytes()).collect();
    soc.bus.load(entry, &code).unwrap();
    soc.hart.set_pc(entry);
    soc
}

fn w(bus: &mut slabvolt_soc_esp32c3::SocBus, addr: u32, size: Size, v: u32) {
    bus.write(addr, size, v, AccessKind::Store).unwrap();
}
fn r(bus: &mut slabvolt_soc_esp32c3::SocBus, addr: u32) -> u32 {
    bus.read(addr, Size::Word, AccessKind::Load).unwrap()
}

#[test]
fn subword_peripheral_writes_keep_neighbouring_bytes() {
    let mut b = soc_with(&[WFI, J_SELF]).bus;
    let out = map::GPIO_BASE + gpio::reg::OUT;
    w(&mut b, out, Size::Word, 0x0012_3456);
    // sb to byte 1.
    w(&mut b, out + 1, Size::Byte, 0xab);
    assert_eq!(r(&mut b, out), 0x0012_ab56, "sb keeps bytes 0, 2 and 3");
    // sh to the lower half.
    w(&mut b, out, Size::Half, 0x0102);
    assert_eq!(r(&mut b, out), 0x0012_0102, "sh keeps the upper half");
    // sb to byte 2.
    w(&mut b, out + 2, Size::Byte, 0x00);
    assert_eq!(r(&mut b, out), 0x0000_0102);

    // Unmodelled register that reads back what was written.
    let opts = 0x6000_8000;
    w(&mut b, opts, Size::Word, 0xaabb_ccdd);
    w(&mut b, opts + 2, Size::Byte, 0x11);
    assert_eq!(r(&mut b, opts), 0xaa11_ccdd);
    assert_eq!(b.unmodelled().get(&opts), Some(&3), "the RMW read is not counted");
}

#[test]
fn subword_writes_to_fifos_and_w1t_registers_have_no_side_effects() {
    let mut soc = soc_with(&[WFI, J_SELF]);
    soc.bus.uart0.push_rx(b"Z");
    let fifo = map::UART0_BASE + uart::reg::FIFO;
    // A byte write to the TX FIFO sends that byte and does not pop RX.
    w(&mut soc.bus, fifo, Size::Byte, u32::from(b'Q'));
    assert_eq!(soc.bus.take_uart_tx(), b"Q");
    assert_eq!(r(&mut soc.bus, fifo) & 0xff, u32::from(b'Z'), "RX byte still queued");

    // GPIO_OUT_W1TS byte write to byte 1 sets only those bits.
    let out = map::GPIO_BASE + gpio::reg::OUT;
    w(&mut soc.bus, out, Size::Word, 0);
    w(&mut soc.bus, map::GPIO_BASE + gpio::reg::OUT_W1TS + 1, Size::Byte, 0x02);
    assert_eq!(r(&mut soc.bus, out) & 0x003f_ffff, 0x0200);
    // GPIO_OUT_W1TC byte write clears only those bits.
    w(&mut soc.bus, out, Size::Word, 0x0003_0300);
    w(&mut soc.bus, map::GPIO_BASE + gpio::reg::OUT_W1TC + 1, Size::Byte, 0x01);
    assert_eq!(r(&mut soc.bus, out) & 0x003f_ffff, 0x0003_0200);
}

#[test]
fn firmware_byte_store_to_gpio_out_keeps_other_pins() {
    let mut insns = Vec::new();
    load_imm32(&mut insns, 1, map::GPIO_BASE);
    load_imm32(&mut insns, 2, 0x0012_3456);
    insns.push(sw(2, 1, gpio::reg::OUT as i32));
    insns.push(addi(3, 0, 0xab));
    insns.push(sb(3, 1, gpio::reg::OUT as i32 + 1));
    insns.push(WFI);
    insns.push(J_SELF);
    let mut soc = soc_with(&insns);
    soc.run_until(SimTime::from_us(10));
    let out = soc.bus.gpio.read(gpio::reg::OUT).unwrap();
    assert_eq!(out & 0x003f_ffff, 0x0012_ab56 & 0x003f_ffff);
}

fn uart1_rx_on_gpio5(soc: &mut Esp32c3) {
    // 115 200 baud from the 40 MHz XTAL.
    w(
        &mut soc.bus,
        map::UART1_BASE + uart::reg::CLK_CONF,
        Size::Word,
        0x0370_0000,
    );
    w(
        &mut soc.bus,
        map::UART1_BASE + uart::reg::CLKDIV,
        Size::Word,
        (3 << 20) | 347,
    );
    w(
        &mut soc.bus,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * gpio::U1RXD_IN as u32,
        Size::Word,
        (1 << 6) | 5,
    );
    soc.bus.gpio.set_external(5, true);
    w(
        &mut soc.bus,
        map::IO_MUX_BASE + 4 + 4 * 5,
        Size::Word,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
}

/// Send one 8N1 frame on GPIO5 starting at `start_ns`.
fn send_byte(soc: &mut Esp32c3, start_ns: u64, byte: u8) {
    let bit_ns = (1e9_f64 / 115_200.0).round() as u64;
    let mut t = start_ns;
    soc.set_pin_input_at(5, false, SimTime::from_ns(t));
    t += bit_ns;
    for i in 0..8 {
        soc.set_pin_input_at(5, (byte >> i) & 1 != 0, SimTime::from_ns(t));
        t += bit_ns;
    }
    soc.set_pin_input_at(5, true, SimTime::from_ns(t));
}

#[test]
fn pin_driven_uart_rx_loads_defer_past_the_input_horizon() {
    let mut soc = soc_with(&[WFI, J_SELF]);
    uart1_rx_on_gpio5(&mut soc);
    let status = map::UART1_BASE + uart::reg::STATUS;
    let fifo = map::UART1_BASE + uart::reg::FIFO;
    soc.bus.set_input_horizon(Some(SimTime::from_us(10)));
    for addr in [
        status,
        fifo,
        map::UART1_BASE + uart::reg::INT_RAW,
        map::UART1_BASE + uart::reg::INT_ST,
    ] {
        assert!(
            soc.bus.defer_load(addr, SimTime::from_us(11)),
            "{addr:#x} ahead of the horizon defers"
        );
        assert!(
            !soc.bus.defer_load(addr, SimTime::from_us(10)),
            "{addr:#x} at the horizon runs"
        );
    }
    // Other UART registers and unlinked UARTs do not defer.
    assert!(
        !soc.bus
            .defer_load(map::UART1_BASE + uart::reg::CONF0, SimTime::from_us(11))
    );
    assert!(
        !soc.bus
            .defer_load(map::UART0_BASE + uart::reg::STATUS, SimTime::from_us(11))
    );
    soc.bus.set_input_horizon(None);
    assert!(!soc.bus.defer_load(status, SimTime::from_us(11)));
}

#[test]
fn uart_rx_load_sees_a_finished_pin_frame_without_a_prior_settle() {
    let mut soc = soc_with(&[WFI, J_SELF]);
    uart1_rx_on_gpio5(&mut soc);
    soc.set_pin_input_at(5, true, SimTime::ZERO);
    send_byte(&mut soc, 10_000, 0x5a);
    let status = map::UART1_BASE + uart::reg::STATUS;
    // No settle since the frame: the load itself must see the byte.
    let later = SimTime::from_ns(200_000);
    assert!(!soc.bus.defer_load(status, later));
    assert_eq!(r(&mut soc.bus, status) & 0x3ff, 1, "finished frame is in the RX FIFO");
}

fn session_with(soc: Esp32c3) -> slabvolt_engine::Session {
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
    let chip = Esp32c3Component::with_boot("U1", BootImage::Booted(Box::new(soc)), &["3V3", "GND"]).unwrap();
    eb.add(Box::new(chip), &[("3V3", "3v3"), ("GND", "gnd")], &[], 0)
        .unwrap();
    eb.elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(5),
            ..SessionConfig::default()
        })
        .unwrap()
}

fn warnings(s: &mut slabvolt_engine::Session) -> Vec<String> {
    s.commit()
        .unwrap()
        .into_iter()
        .filter_map(|(_, h)| match h {
            Health::Warning(w) => Some(w),
            _ => None,
        })
        .collect()
}

/// Firmware that stores a word to each address, then sleeps.
fn store_firmware(addrs: &[u32]) -> Esp32c3 {
    let mut insns = Vec::new();
    load_imm32(&mut insns, 2, 1);
    for &a in addrs {
        load_imm32(&mut insns, 1, a);
        insns.push(sw(2, 1, 0));
    }
    insns.push(WFI);
    insns.push(J_SELF);
    soc_with(&insns)
}

#[test]
fn unmodelled_peripheral_blocks_warn_once_in_commit() {
    const RMT: u32 = 0x6001_6000;
    const TWAI: u32 = 0x6002_b000;
    let mut s = session_with(store_firmware(&[RMT + 0x10, RMT + 0x14, TWAI]));
    s.run_until(SimTime::from_us(50)).unwrap();
    let first = warnings(&mut s);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].contains("RMT") && first[0].contains("TWAI"), "{first:?}");
    assert!(first[0].starts_with("U1:"), "{first:?}");
    s.run_until(SimTime::from_us(100)).unwrap();
    let again = warnings(&mut s);
    assert!(again.is_empty(), "reported once, not every commit: {again:?}");
    let eng = s.engine_as::<Esp32c3Engine>("U1").unwrap();
    assert!(eng.soc.bus.unmodelled().contains_key(&(RMT + 0x10)));
}

#[test]
fn modelled_gpio_uart_timer_firmware_emits_no_unmodelled_warning() {
    let mut s = session_with(store_firmware(&[
        map::GPIO_BASE + gpio::reg::OUT,
        map::UART0_BASE + uart::reg::FIFO,
        map::SYSTIMER_BASE,
        map::TIMG0_BASE,
    ]));
    s.run_until(SimTime::from_us(50)).unwrap();
    let w = warnings(&mut s);
    assert!(w.is_empty(), "{w:?}");
}
