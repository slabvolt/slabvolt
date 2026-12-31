//! Integration tests for multi-ESP32-C3 circuits, non-zero engine IDs,
//! namespaced AnalogEngine event codes, and lifted-ground terminal currents.

use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component, QUIESCENT_A};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, efuse, gpio, map, saradc};

/// RV32I `wfi` instruction.
const WFI: u32 = 0x1050_0073;
/// RV32I `j 0` (infinite loop on itself).
const J_SELF: u32 = 0x0000_006f;

/// Encode RV32I `lui rd, imm20` (where `imm20` is the upper 20 bits of the 32-bit value).
fn lui(rd: u32, imm20: u32) -> u32 {
    (imm20 << 12) | (rd << 7) | 0x37
}

/// Encode RV32I `addi rd, rs1, imm12`.
fn addi(rd: u32, rs1: u32, imm12: i32) -> u32 {
    (((imm12 as u32) & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}

/// Encode RV32I `sw rs2, offset(rs1)`.
fn sw(rs2: u32, rs1: u32, offset: i32) -> u32 {
    let imm = (offset as u32) & 0xfff;
    let imm_hi = (imm >> 5) & 0x7f;
    let imm_lo = imm & 0x1f;
    (imm_hi << 25) | (rs2 << 20) | (rs1 << 15) | (0b010 << 12) | (imm_lo << 7) | 0x23
}

/// Encode RV32I `lw rd, offset(rs1)`.
fn lw(rd: u32, rs1: u32, offset: i32) -> u32 {
    (((offset as u32) & 0xfff) << 20) | (rs1 << 15) | (0b010 << 12) | (rd << 7) | 0x03
}

/// Encode RV32I `bge rs1, rs2, offset` (byte offset, signed 13-bit, bit 0 = 0).
fn bge(rs1: u32, rs2: u32, offset: i32) -> u32 {
    let imm = offset as u32;
    let b12 = (imm >> 12) & 1;
    let b10_5 = (imm >> 5) & 0x3f;
    let b4_1 = (imm >> 1) & 0xf;
    let b11 = (imm >> 11) & 1;
    (b12 << 31) | (b10_5 << 25) | (rs2 << 20) | (rs1 << 15) | (0b101 << 12) | (b4_1 << 8) | (b11 << 7) | 0x63
}

/// Emit `lui + addi` to materialize any 32-bit constant into `rd`.
fn load_imm32(insns: &mut Vec<u32>, rd: u32, val: u32) {
    let lo = (val & 0xfff) as i32;
    let lo_signed = if lo >= 0x800 { lo - 0x1000 } else { lo };
    let hi = ((val as i64 - lo_signed as i64) as u32) >> 12;
    insns.push(lui(rd, hi));
    if lo_signed != 0 {
        insns.push(addi(rd, rd, lo_signed));
    }
}

fn soc_with_insns(insns: &[u32]) -> Esp32c3 {
    let mut soc = Esp32c3::new();
    let entry = 0x4038_0000u32;
    let mut code = Vec::with_capacity(insns.len() * 4);
    for &insn in insns {
        code.extend_from_slice(&insn.to_le_bytes());
    }
    soc.bus.load(entry, &code).unwrap();
    soc.hart.set_pc(entry);
    soc
}

/// Build an SoC whose firmware drives `GPIO{pin}` to `drive_high` after
/// enabling output, then sleeps in `wfi`.
fn make_gpio_driver_soc(pin: u8, drive_high: bool) -> Esp32c3 {
    let mut insns = Vec::new();
    let mask = 1u32 << pin;
    // x1 = GPIO_BASE
    load_imm32(&mut insns, 1, map::GPIO_BASE);
    // x2 = 1 << pin
    load_imm32(&mut insns, 2, mask);
    // Set output level first: OUT_W1TS (0x08) or OUT_W1TC (0x0c)
    let out_off = if drive_high {
        gpio::reg::OUT_W1TS as i32
    } else {
        gpio::reg::OUT_W1TC as i32
    };
    insns.push(sw(2, 1, out_off));
    // Enable output: ENABLE_W1TS (0x24)
    insns.push(sw(2, 1, gpio::reg::ENABLE_W1TS as i32));
    insns.push(WFI);
    insns.push(J_SELF);
    soc_with_insns(&insns)
}

/// SRAM scratch address where the ADC test firmware stores its 12-bit result.
const RESULT_ADDR: u32 = 0x3fc8_0100;

/// Build an SoC whose firmware triggers a one-shot SAR ADC1 conversion on
/// `channel` (GPIO0..=4) with 11 dB attenuation (atten = 3), waits for
/// `ADC1_DONE_INT_RAW`, stores the raw 12-bit code at `RESULT_ADDR`, and sleeps.
fn make_adc1_reader_soc(channel: u32) -> Esp32c3 {
    let mut insns = Vec::new();
    // x1 = APB_SARADC_BASE
    load_imm32(&mut insns, 1, map::APB_SARADC_BASE);
    // x2 = ADC1 | START | (channel << CHANNEL_SHIFT) | (3 << ATTEN_SHIFT)
    let sample_cmd = saradc::onetime::ADC1
        | saradc::onetime::START
        | (channel << saradc::onetime::CHANNEL_SHIFT)
        | (3 << saradc::onetime::ATTEN_SHIFT);
    load_imm32(&mut insns, 2, sample_cmd);
    // Start conversion
    insns.push(sw(2, 1, saradc::reg::ONETIME_SAMPLE as i32));
    // Poll INT_RAW until bit 31 (ADC1_DONE) is set (i.e. signed value < 0).
    // If x3 >= 0 (bge x3, x0, -4), loop back to lw.
    insns.push(lw(3, 1, saradc::reg::INT_RAW as i32));
    insns.push(bge(3, 0, -4));
    // Read SAR1DATA_STATUS into x4
    insns.push(lw(4, 1, saradc::reg::SAR1DATA_STATUS as i32));
    // Store raw result word to RESULT_ADDR
    load_imm32(&mut insns, 5, RESULT_ADDR);
    insns.push(sw(4, 5, 0));
    insns.push(WFI);
    insns.push(J_SELF);
    soc_with_insns(&insns)
}

fn add_resistor(
    eb: &mut EngineBuilder,
    lib: &std::sync::Arc<slabvolt_components::analog::Library>,
    refdes: &str,
    n1: &str,
    n2: &str,
    ohms: f64,
) {
    let mut params = std::collections::BTreeMap::new();
    params.insert("resistance".to_owned(), ohms);
    let r = slabvolt_components::LibraryComponent::new(
        refdes,
        "generic.resistor",
        lib.clone(),
        params,
        slabvolt_components::Corner::Typical,
        slabvolt_components::analog::Env::default(),
    )
    .unwrap();
    eb.add(Box::new(r), &[("1", n1), ("2", n2)], &[("resistance", ohms)], 0)
        .unwrap();
}

#[test]
fn two_esp32c3s_drive_same_gpio_number_independently() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let lib = std::sync::Arc::new(slabvolt_components::analog::Library::load_dir(&dir).unwrap());

    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("u1_out").net("u2_out");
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

    // Both chips use GPIO4: U1 drives HIGH, U2 drives LOW.
    let u1 = Esp32c3Component::with_boot(
        "U1",
        BootImage::Booted(Box::new(make_gpio_driver_soc(4, true))),
        &["3V3", "GND", "GPIO4"],
    )
    .unwrap();
    let u2 = Esp32c3Component::with_boot(
        "U2",
        BootImage::Booted(Box::new(make_gpio_driver_soc(4, false))),
        &["3V3", "GND", "GPIO4"],
    )
    .unwrap();
    eb.add(
        Box::new(u1),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO4", "u1_out")],
        &[],
        0,
    )
    .unwrap();
    eb.add(
        Box::new(u2),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO4", "u2_out")],
        &[],
        0,
    )
    .unwrap();

    // Weak pull-down on U1's net and weak pull-up on U2's net so each chip
    // must actively drive its own pad to reach the expected level.
    add_resistor(&mut eb, &lib, "R1", "u1_out", "gnd", 100_000.0);
    add_resistor(&mut eb, &lib, "R2", "u2_out", "3v3", 100_000.0);

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(5),
            ..SessionConfig::default()
        })
        .unwrap();

    let id1 = session.engine_id("U1").expect("U1 engine id");
    let id2 = session.engine_id("U2").expect("U2 engine id");
    assert_ne!(id1, id2);

    session.run_until(SimTime::from_us(50)).unwrap();

    let v1 = session.value("v(u1_out)").expect("v(u1_out)");
    let v2 = session.value("v(u2_out)").expect("v(u2_out)");
    assert!(
        v1 > 3.1,
        "U1 GPIO4 should drive HIGH independently of U2, got {v1:.3} V"
    );
    assert!(v2 < 0.2, "U2 GPIO4 should drive LOW independently of U1, got {v2:.3} V");
}

#[test]
fn two_esp32c3s_sample_same_adc_pad_independently_at_nonzero_engine_ids() {
    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("adc1_in").net("adc2_in");

    for (refdes, net, volts) in [("V1", "3v3", 3.3), ("V2", "adc1_in", 0.6), ("V3", "adc2_in", 2.4)] {
        eb.add(
            Box::new(BenchPsu::new(
                refdes,
                SupplySettings {
                    volts,
                    series_r: 1e-4,
                    ..SupplySettings::default()
                },
            )),
            &[("+", net), ("-", "gnd")],
            &[],
            0,
        )
        .unwrap();
    }

    // Both chips sample GPIO2 (ADC1 channel 2) at different voltages.
    let u1 = Esp32c3Component::with_boot(
        "U1",
        BootImage::Booted(Box::new(make_adc1_reader_soc(2))),
        &["3V3", "GND", "GPIO2"],
    )
    .unwrap();
    let u2 = Esp32c3Component::with_boot(
        "U2",
        BootImage::Booted(Box::new(make_adc1_reader_soc(2))),
        &["3V3", "GND", "GPIO2"],
    )
    .unwrap();

    eb.add(
        Box::new(u1),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO2", "adc1_in")],
        &[],
        0,
    )
    .unwrap();
    eb.add(
        Box::new(u2),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO2", "adc2_in")],
        &[],
        0,
    )
    .unwrap();

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(5),
            ..SessionConfig::default()
        })
        .unwrap();

    let id1 = session.engine_id("U1").expect("U1 engine id");
    let id2 = session.engine_id("U2").expect("U2 engine id");
    assert_ne!(id1, id2);
    assert!(id2.0 > 0, "U2 must have a non-zero engine ID (got {:?})", id2);

    session.run_until(SimTime::from_us(100)).unwrap();

    let raw1 = session
        .engine_as::<Esp32c3Engine>("U1")
        .expect("U1 engine")
        .soc
        .bus
        .read(RESULT_ADDR, Size::Word, AccessKind::Load)
        .unwrap()
        & 0xfff;
    let raw2 = session
        .engine_as::<Esp32c3Engine>("U2")
        .expect("U2 engine")
        .soc
        .bus
        .read(RESULT_ADDR, Size::Word, AccessKind::Load)
        .unwrap()
        & 0xfff;

    let cal = efuse::adc1_cal_code(3);
    let mv1 = i32::from(saradc::calibrated_mv(raw1 as u16, 3, cal));
    let mv2 = i32::from(saradc::calibrated_mv(raw2 as u16, 3, cal));
    assert!(
        (mv1 - 600).abs() < 60,
        "U1 (engine {:?}) expected ~600 mV on GPIO2, got raw={raw1} ({mv1} mV)",
        id1
    );
    assert!(
        (mv2 - 2400).abs() < 60,
        "U2 (engine {:?}) expected ~2400 mV on GPIO2, got raw={raw2} ({mv2} mV)",
        id2
    );
}

#[test]
fn terminal_currents_respects_nonzero_gnd_offset() {
    let mut eb = EngineBuilder::new("gnd");
    eb.net("vdd_lifted").net("gnd_lifted");

    // Lift GND to 1.0 V and 3V3 to 4.3 V so V(3V3) - V(GND) == 3.3 V.
    for (refdes, net, volts) in [("V_GND", "gnd_lifted", 1.0), ("V_VDD", "vdd_lifted", 4.3)] {
        eb.add(
            Box::new(BenchPsu::new(
                refdes,
                SupplySettings {
                    volts,
                    series_r: 1e-4,
                    ..SupplySettings::default()
                },
            )),
            &[("+", net), ("-", "gnd")],
            &[],
            0,
        )
        .unwrap();
    }

    let u1 = Esp32c3Component::with_boot(
        "U1",
        BootImage::Booted(Box::new(soc_with_insns(&[WFI, J_SELF]))),
        &["3V3", "GND"],
    )
    .unwrap();
    eb.add(Box::new(u1), &[("3V3", "vdd_lifted"), ("GND", "gnd_lifted")], &[], 0)
        .unwrap();

    let mut session = eb.elaborate().unwrap().into_session(SessionConfig::default()).unwrap();

    let currents = session.terminal_currents("U1").expect("U1 terminal currents");
    assert_eq!(currents.len(), 2);
    // Pin 0 = 3V3 (into chip), Pin 1 = GND (out of chip, negative).
    let expected = QUIESCENT_A;
    assert!(
        (currents[0] - expected).abs() < expected * 0.01,
        "I(3V3) with V(3V3)=4.3 V, V(GND)=1.0 V should be ~{expected:.4} A, got {:.4} A",
        currents[0]
    );
    assert!(
        (currents[1] + expected).abs() < expected * 0.01,
        "I(GND) with V(3V3)=4.3 V, V(GND)=1.0 V should be ~-{expected:.4} A, got {:.4} A",
        currents[1]
    );
}
