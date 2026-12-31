//! End-to-end pin-level SPI integration tests: ESP32-C3 GPSPI2 wired through
//! real analog nets to `SdCard` (`rust:sd_card`) and `St7735` (`rust:st7735`),
//! verified with `SpiDecoder` round-trip on captured waveforms.

use slabvolt_component_api::bus::spi::{CsPolarity, SpiBitOrder, SpiMode};
use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_components::spi::sd_card::SdCard;
use slabvolt_components::spi::st7735::{St7735, cmd as st_cmd};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_instruments::spi::{SpiConfig, decode_spi_channels};
use slabvolt_instruments::{LogicAnalyser, Signal};
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component};
use slabvolt_soc_esp32c3::gpio::{self, FSPICLK_OUT, FSPICS0_OUT, FSPID_OUT, FSPIQ_IN};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, map, spi};

const WFI: u32 = 0x1050_0073;
const J_SELF: u32 = 0x0000_006f;

/// RV32I instruction encoders for tiny bare-metal test firmware.
const fn lui(rd: u32, upper20: u32) -> u32 {
    (upper20 & 0xFFFF_F000) | (rd << 7) | 0x37
}
const fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13
}
const fn lw(rd: u32, rs1: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03
}
const fn sw(rs2: u32, rs1: u32, imm: i32) -> u32 {
    let u = (imm as u32) & 0xFFF;
    ((u >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | ((u & 0x1F) << 7) | 0x23
}
const fn bne(rs1: u32, rs2: u32, offset_bytes: i32) -> u32 {
    let u = offset_bytes as u32;
    let b12 = (u >> 12) & 1;
    let b11 = (u >> 11) & 1;
    let b10_5 = (u >> 5) & 0x3F;
    let b4_1 = (u >> 1) & 0xF;
    (b12 << 31) | (b10_5 << 25) | (rs2 << 20) | (rs1 << 15) | (1 << 12) | (b4_1 << 8) | (b11 << 7) | 0x63
}

fn write_w(soc: &mut Esp32c3, addr: u32, val: u32) {
    soc.bus
        .write(addr, Size::Word, val, AccessKind::Store)
        .expect("peripheral write");
}

fn make_soc_with_code(insns: &[u32]) -> Esp32c3 {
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

fn route_spi2_master(soc: &mut Esp32c3, sck: u32, mosi: u32, miso: u32, cs: u32) {
    write_w(
        soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * sck,
        FSPICLK_OUT as u32,
    );
    write_w(
        soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * mosi,
        FSPID_OUT as u32,
    );
    write_w(
        soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * cs,
        FSPICS0_OUT as u32,
    );
    write_w(
        soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * FSPIQ_IN as u32,
        (1 << 6) | miso,
    );
    write_w(
        soc,
        map::IO_MUX_BASE + 4 + 4 * miso,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
}

fn start_spi2_transfer(soc: &mut Esp32c3, tx: &[u8]) {
    for (i, chunk) in tx.chunks(4).enumerate() {
        let mut word = 0u32;
        for (b, &byte) in chunk.iter().enumerate() {
            word |= u32::from(byte) << (b * 8);
        }
        write_w(soc, map::SPI2_BASE + spi::reg::W0 + 4 * i as u32, word);
    }
    let bitlen = (tx.len() * 8).saturating_sub(1) as u32;
    write_w(soc, map::SPI2_BASE + spi::reg::MS_DLEN, bitlen);
    write_w(
        soc,
        map::SPI2_BASE + spi::reg::USER,
        spi::bits::USER_MOSI | spi::bits::USER_MISO | spi::bits::USER_DOUTDIN,
    );
    // CS0 active (bit 0 clear, bits 1..2 set).
    write_w(soc, map::SPI2_BASE + spi::reg::MISC, 0b110);
    write_w(soc, map::SPI2_BASE + spi::reg::CMD, spi::bits::CMD_USR);
}

#[test]
fn esp32c3_gpspi2_sd_card_cmd0_over_real_pins_and_spi_decoder() {
    let mut soc = make_soc_with_code(&[WFI, J_SELF]);
    // SCK=GPIO6, MOSI=GPIO7, MISO=GPIO2, CS=GPIO10.
    route_spi2_master(&mut soc, 6, 7, 2, 10);
    // SD CMD0 + 3 dummy bytes so the R1 response (0x01) clocks back on MISO.
    let cmd0 = [0x40u8, 0x00, 0x00, 0x00, 0x00, 0x95, 0xFF, 0xFF, 0xFF];
    start_spi2_transfer(&mut soc, &cmd0);
    // 1 MHz SCK (pre-divider 2, N + 1 = 40): the reset default is 20 MHz,
    // whose 25 ns half periods the 200 ns logic-analyser sampling misses.
    let clock = (1 << 18) | (39 << 12) | (19 << 6) | 39;
    write_w(&mut soc, map::SPI2_BASE + spi::reg::CLOCK, clock);

    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("sck").net("mosi").net("miso").net("cs");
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

    let mut chip = Esp32c3Component::with_boot(
        "U1",
        BootImage::Booted(Box::new(soc)),
        &["3V3", "GND", "GPIO6", "GPIO7", "GPIO2", "GPIO10"],
    )
    .unwrap();
    chip.enable_input(2);
    eb.add(
        Box::new(chip),
        &[
            ("3V3", "3v3"),
            ("GND", "gnd"),
            ("GPIO6", "sck"),
            ("GPIO7", "mosi"),
            ("GPIO2", "miso"),
            ("GPIO10", "cs"),
        ],
        &[],
        0,
    )
    .unwrap();

    let sd = SdCard::new("U2");
    eb.add(
        Box::new(sd),
        &[
            ("VCC", "3v3"),
            ("GND", "gnd"),
            ("SCK", "sck"),
            ("MOSI", "mosi"),
            ("MISO", "miso"),
            ("CS", "cs"),
        ],
        &[],
        0,
    )
    .unwrap();

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_ns(200),
            ..SessionConfig::default()
        })
        .unwrap();

    let mut la = LogicAnalyser::ideal(vec![
        Signal::Digital {
            refdes: "U1".into(),
            pin: "GPIO6".into(),
        },
        Signal::Digital {
            refdes: "U1".into(),
            pin: "GPIO7".into(),
        },
        Signal::Digital {
            refdes: "U1".into(),
            pin: "GPIO2".into(),
        },
        Signal::Digital {
            refdes: "U1".into(),
            pin: "GPIO10".into(),
        },
    ])
    .unwrap();
    la.capture(&mut session).unwrap();
    for step in 1..=500 {
        session.run_until(SimTime::from_ns(step * 200)).unwrap();
        la.capture(&mut session).unwrap();
    }

    let esp = session.engine_as::<Esp32c3Engine>("U1").unwrap();
    let int_raw = esp.soc.bus.spi2.read(spi::reg::DMA_INT_RAW).unwrap();
    assert_ne!(int_raw & spi::bits::INT_TRANS_DONE, 0, "GPSPI2 TRANS_DONE should fire");
    let w1 = esp.soc.bus.spi2.read(spi::reg::W0 + 4).unwrap();
    let w2 = esp.soc.bus.spi2.read(spi::reg::W0 + 8).unwrap();
    let rx_tail = [(w1 >> 16) as u8, (w1 >> 24) as u8, (w2 & 0xFF) as u8];
    assert!(
        rx_tail.contains(&0x01),
        "expected SD R1 idle response 0x01 over real MISO pin, got {rx_tail:#04x?}"
    );

    let cfg = SpiConfig {
        mode: SpiMode::Mode0,
        bit_order: SpiBitOrder::MsbFirst,
        cs_polarity: CsPolarity::ActiveLow,
    };
    let events = decode_spi_channels(
        cfg,
        &la.channels[0],
        Some(&la.channels[1]),
        Some(&la.channels[2]),
        Some(&la.channels[3]),
    );
    let mosi_bytes: Vec<u8> = events
        .iter()
        .filter_map(|e| match e.event {
            slabvolt_component_api::bus::spi::SpiEvent::Transfer { mosi: Some(b), .. } => Some(b),
            _ => None,
        })
        .collect();
    let miso_bytes: Vec<u8> = events
        .iter()
        .filter_map(|e| match e.event {
            slabvolt_component_api::bus::spi::SpiEvent::Transfer { miso: Some(b), .. } => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(
        mosi_bytes, cmd0,
        "SpiDecoder should recover exact MOSI bytes from real pins"
    );
    assert!(
        miso_bytes.contains(&0x01),
        "SpiDecoder should recover SD R1 0x01 response from real MISO pin, got {miso_bytes:#04x?}"
    );
}

#[test]
fn esp32c3_gpspi2_st7735_writes_pixel_over_real_pins() {
    // Tiny RV32I firmware:
    //   1. Poll SPI2_CMD until CMD_USR clears (after initial SLPOUT+DISPON+RAMWR transfer).
    //   2. Set DC (GPIO3) high via GPIO_OUT_W1TS.
    //   3. Write RGB565 red pixel (0xF8, 0x00 -> little-endian 0x00F8) to SPI2_W0, MS_DLEN = 15 (2 bytes),
    //      and trigger SPI2_CMD = CMD_USR.
    //   4. Poll until CMD_USR clears, then wfi.
    let insns = [
        lui(10, map::SPI2_BASE), // x10 = SPI2_BASE (0x6002_4000)
        lui(11, map::GPIO_BASE), // x11 = GPIO_BASE (0x6000_4000)
        // poll1: lw x5, 0(x10); bne x5, x0, -4
        lw(5, 10, spi::reg::CMD as i32),
        bne(5, 0, -4),
        // DC (GPIO3) high: sw (1<<3) to GPIO_OUT_W1TS (0x08)
        addi(6, 0, 1 << 3),
        sw(6, 11, gpio::reg::OUT_W1TS as i32),
        // W0 = 0x00F8 (first byte 0xF8, second byte 0x00)
        addi(6, 0, 0x00F8),
        sw(6, 10, spi::reg::W0 as i32),
        // MS_DLEN = 15 (16 bits = 2 bytes)
        addi(6, 0, 15),
        sw(6, 10, spi::reg::MS_DLEN as i32),
        // CMD = CMD_USR (1 << 24)
        lui(6, spi::bits::CMD_USR),
        sw(6, 10, spi::reg::CMD as i32),
        // poll2: lw x5, 0(x10); bne x5, x0, -4
        lw(5, 10, spi::reg::CMD as i32),
        bne(5, 0, -4),
        WFI,
        J_SELF,
    ];
    let mut soc = make_soc_with_code(&insns);
    // SCK=GPIO6, MOSI=GPIO7, MISO=GPIO2 (unused), CS=GPIO10, DC=GPIO3, RST=GPIO4.
    route_spi2_master(&mut soc, 6, 7, 2, 10);
    // Drive RST (GPIO4) high, DC (GPIO3) low for command.
    write_w(&mut soc, map::GPIO_BASE + gpio::reg::OUT_W1TS, 1 << 4);
    write_w(&mut soc, map::GPIO_BASE + gpio::reg::ENABLE_W1TS, (1 << 3) | (1 << 4));
    // Initial command transfer: SLPOUT (0x11) + DISPON (0x29) + RAMWR (0x2C).
    start_spi2_transfer(&mut soc, &[st_cmd::SLPOUT, st_cmd::DISPON, st_cmd::RAMWR]);

    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("sck").net("mosi").net("cs").net("dc").net("rst");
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
    let chip = Esp32c3Component::with_boot(
        "U1",
        BootImage::Booted(Box::new(soc)),
        &["3V3", "GND", "GPIO6", "GPIO7", "GPIO10", "GPIO3", "GPIO4"],
    )
    .unwrap();
    eb.add(
        Box::new(chip),
        &[
            ("3V3", "3v3"),
            ("GND", "gnd"),
            ("GPIO6", "sck"),
            ("GPIO7", "mosi"),
            ("GPIO10", "cs"),
            ("GPIO3", "dc"),
            ("GPIO4", "rst"),
        ],
        &[],
        0,
    )
    .unwrap();

    let tft = St7735::new("U2", 128, 160);
    let tft_dev = tft.device();
    eb.add(
        Box::new(tft),
        &[
            ("VCC", "3v3"),
            ("GND", "gnd"),
            ("SCK", "sck"),
            ("MOSI", "mosi"),
            ("CS", "cs"),
            ("DC", "dc"),
            ("RST", "rst"),
        ],
        &[],
        0,
    )
    .unwrap();

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_ns(200),
            ..SessionConfig::default()
        })
        .unwrap();

    session.run_until(SimTime::from_us(100)).unwrap();
    assert!(
        tft_dev.lock().unwrap().display_on(),
        "ST7735 should turn on after SLPOUT + DISPON over real SPI pins"
    );
    assert_eq!(
        tft_dev.lock().unwrap().pixel_rgb888(0, 0),
        Some([255, 0, 0]),
        "ST7735 pixel (0, 0) should be pure red after RAMWR data over real SPI pins"
    );
}
