//! Integration tests for the ESP32-C3 RMT peripheral and minimal GDMA controller.

use slabvolt_component_api::Health;
use slabvolt_components::Resistor;
use slabvolt_components::psu::{BenchPsu, SupplySettings};
use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};
use slabvolt_engine::{EngineBuilder, SessionConfig};
use slabvolt_soc_esp32c3::component::{BootImage, Esp32c3Component};
use slabvolt_soc_esp32c3::gdma::{bits as dma_bits, int_bits as dma_int, peri as dma_peri, reg as dma_reg};
use slabvolt_soc_esp32c3::gpio::{self, FSPICLK_OUT, FSPICS0_OUT, FSPID_OUT, FSPIQ_IN, RMT_SIG_IN0, RMT_SIG_OUT0};
use slabvolt_soc_esp32c3::intmatrix::{reg as int_reg, source as int_src};
use slabvolt_soc_esp32c3::rmt::{
    int_bits as rmt_int, pack_word, reg as rmt_reg, rx_conf0, rx_conf1, sys_conf, tx_conf, unpack_word,
};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, map, spi};

const WFI: u32 = 0x1050_0073;
const J_SELF: u32 = 0x0000_006f;

fn write_w(soc: &mut Esp32c3, addr: u32, val: u32) {
    soc.bus
        .write(addr, Size::Word, val, AccessKind::Store)
        .expect("bus write");
}

fn read_w(soc: &mut Esp32c3, addr: u32) -> u32 {
    soc.bus.read(addr, Size::Word, AccessKind::Load).expect("bus read")
}

fn make_soc_idle() -> Esp32c3 {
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

fn route_irq(soc: &mut Esp32c3, src: u8, cpu_int: u32) {
    write_w(soc, map::INTERRUPT_BASE + int_reg::MAP + 4 * u32::from(src), cpu_int);
    write_w(soc, map::INTERRUPT_BASE + int_reg::CPU_INT_PRI_0 + 4 * cpu_int, 2);
    let en = read_w(soc, map::INTERRUPT_BASE + int_reg::CPU_INT_ENABLE);
    write_w(soc, map::INTERRUPT_BASE + int_reg::CPU_INT_ENABLE, en | (1 << cpu_int));
}

#[test]
fn rmt_tx_ws2812b_24bit_waveform_through_analog_engine() {
    let mut soc = make_soc_idle();

    // Route RMT_SIG_OUT0 (51) -> GPIO8.
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 8,
        RMT_SIG_OUT0 as u32,
    );
    write_w(&mut soc, map::GPIO_BASE + gpio::reg::ENABLE_W1TS, 1 << 8);

    // Route RMT interrupt (source 28) to CPU interrupt 4.
    route_irq(&mut soc, int_src::RMT, 4);

    // Configure RMT SCLK = APB 80 MHz / (0 + 1) = 80 MHz -> 12.5 ns / tick, direct RAM mode.
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::SYS_CONF,
        sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | sys_conf::APB_FIFO_MASK,
    );

    // Encode 24-bit GRB pixel 0xA5_3C_0F (MSB first):
    //   bit 0: T0H = 400 ns (32 ticks), T0L = 850 ns (68 ticks)
    //   bit 1: T1H = 800 ns (64 ticks), T1L = 450 ns (36 ticks)
    let pixel: u32 = 0xA5_3C_0F;
    for bit_idx in 0..24u32 {
        let is_one = ((pixel >> (23 - bit_idx)) & 1) != 0;
        let word = if is_one {
            pack_word(64, true, 36, false)
        } else {
            pack_word(32, true, 68, false)
        };
        write_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * bit_idx, word);
    }
    // Zero-duration terminator at word 24.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 24, 0);

    // Enable CH0_TX_END interrupt.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ENA, rmt_int::tx_end(0));

    // Configure CH0: DIV_CNT=1 (80 MHz), MEM_SIZE=1, IDLE_OUT_EN=1, IDLE_OUT_LV=0, CARRIER_EN=0,
    // reset read pointer, and start TX.
    let conf0 = (1 << tx_conf::DIV_CNT_SHIFT)
        | (1 << tx_conf::MEM_SIZE_SHIFT)
        | tx_conf::IDLE_OUT_EN
        | tx_conf::MEM_RD_RST
        | tx_conf::CONF_UPDATE
        | tx_conf::TX_START;
    write_w(&mut soc, map::RMT_BASE + rmt_reg::CH0CONF0, conf0);

    // Run inside a full AnalogEngine + Kernel session with a load resistor on GPIO8.
    let mut eb = EngineBuilder::new("gnd");
    eb.net("3v3").net("ws2812_din");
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
    let chip = Esp32c3Component::with_boot("U1", BootImage::Booted(Box::new(soc)), &["3V3", "GND", "GPIO8"]).unwrap();
    eb.add(
        Box::new(chip),
        &[("3V3", "3v3"), ("GND", "gnd"), ("GPIO8", "ws2812_din")],
        &[],
        0,
    )
    .unwrap();
    eb.add(
        Box::new(Resistor::new("R1", 10_000.0)),
        &[("1", "ws2812_din"), ("2", "gnd")],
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
    // 24 bits * 1250 ns = 30 us; run to 40 us so TX completes cleanly.
    session.run_until(SimTime::from_us(40)).unwrap();

    let eng = session.engine_as::<Esp32c3Engine>("U1").unwrap();
    let gpio8_edges: Vec<_> = eng.soc.pin_edges().iter().filter(|e| e.pin == 8).collect();

    // Expect 24 rising + 24 falling edges = 48 edges total.
    assert_eq!(gpio8_edges.len(), 48, "expected 48 edges for 24 WS2812B bits");

    for bit_idx in 0..24usize {
        let rise = gpio8_edges[bit_idx * 2];
        let fall = gpio8_edges[bit_idx * 2 + 1];
        assert_eq!(rise.out.level, Some(true), "bit {bit_idx} rising edge");
        assert_eq!(fall.out.level, Some(false), "bit {bit_idx} falling edge");
        let high_ps = fall.at.0 - rise.at.0;
        let is_one = ((pixel >> (23 - bit_idx)) & 1) != 0;
        let expected_high_ps = if is_one { 800_000 } else { 400_000 };
        assert_eq!(high_ps, expected_high_ps, "bit {bit_idx} high pulse width (ps)");
        if bit_idx + 1 < 24 {
            let next_rise = gpio8_edges[(bit_idx + 1) * 2];
            let low_ps = next_rise.at.0 - fall.at.0;
            let expected_low_ps = if is_one { 450_000 } else { 850_000 };
            assert_eq!(low_ps, expected_low_ps, "bit {bit_idx} low pulse width (ps)");
        }
    }

    // Idle low after transmission, TX_END interrupt raised and routed to CPU line 4.
    assert_eq!(eng.soc.pin(8).level, Some(false));
    assert_ne!(eng.soc.bus.rmt.peek(rmt_reg::INT_RAW).unwrap() & rmt_int::tx_end(0), 0);
    assert_eq!(eng.soc.bus.cpu_lines(), 1 << 4);
    assert!(eng.soc.bus.unmodelled().is_empty());
}

#[test]
fn rmt_tx_ping_pong_wrap_and_threshold_interrupt() {
    let mut soc = make_soc_idle();
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 6,
        RMT_SIG_OUT0 as u32,
    );
    write_w(&mut soc, map::GPIO_BASE + gpio::reg::ENABLE_W1TS, 1 << 6);

    // 1 MHz channel clock: APB 80 MHz, SCLK_DIV_NUM=0, DIV_CNT=80 -> 1 us / tick.
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::SYS_CONF,
        sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | sys_conf::APB_FIFO_MASK,
    );

    // Fill all 48 words of CH0 block with 1 us high / 1 us low (2 us per word -> 96 us per block).
    for i in 0..48u32 {
        write_w(
            &mut soc,
            map::RMT_BASE + rmt_reg::MEM_START + 4 * i,
            pack_word(1, true, 1, false),
        );
    }

    // Set TX_LIM = 24 words (48 us) and enable TX_THR_EVENT.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::CH0_TX_LIM, 24);
    write_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ENA, rmt_int::tx_thr(0));

    let conf0 = (80 << tx_conf::DIV_CNT_SHIFT)
        | (1 << tx_conf::MEM_SIZE_SHIFT)
        | tx_conf::MEM_TX_WRAP_EN
        | tx_conf::IDLE_OUT_EN
        | tx_conf::MEM_RD_RST
        | tx_conf::TX_START;
    write_w(&mut soc, map::RMT_BASE + rmt_reg::CH0CONF0, conf0);

    // Run to 50 us -> 25 words sent -> first TX_THR_EVENT fired after 24 words.
    soc.run_until(SimTime::from_us(50));
    assert_ne!(
        read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ST) & rmt_int::tx_thr(0),
        0
    );
    // Clear threshold interrupt.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::INT_CLR, rmt_int::tx_thr(0));
    soc.bus.settle(SimTime::from_us(50));
    assert_eq!(
        read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ST) & rmt_int::tx_thr(0),
        0
    );

    // Run past 100 us -> wrapped around word 48 back to 0 and fired second TX_THR_EVENT!
    soc.run_until(SimTime::from_us(100));
    assert_ne!(
        read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ST) & rmt_int::tx_thr(0),
        0
    );

    // Write a zero terminator at word 4 so wrapped TX stops cleanly.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 4, 0);
    soc.run_until(SimTime::from_us(120));
    assert_ne!(
        read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_RAW) & rmt_int::tx_end(0),
        0
    );
}

#[test]
fn rmt_rx_captures_external_pulse_train_and_filters_glitches() {
    let mut soc = make_soc_idle();
    // Route RMT_SIG_IN0 (51) <- GPIO4 (marked external).
    soc.bus.gpio.set_external(4, true);
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * RMT_SIG_IN0 as u32,
        (1 << 6) | 4,
    );
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 4,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );
    route_irq(&mut soc, int_src::RMT, 5);

    // 1 MHz RX clock (1 us / tick).
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::SYS_CONF,
        sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | sys_conf::APB_FIFO_MASK,
    );
    // CH2: DIV_CNT=80 (1 us), IDLE_THRES=500 (500 us), MEM_SIZE=1.
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::CH2CONF0,
        80 | (500 << rx_conf0::IDLE_THRES_SHIFT) | (1 << rx_conf0::MEM_SIZE_SHIFT),
    );
    write_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ENA, rmt_int::rx_end(0));

    // Initial idle low on GPIO4, then arm RX with glitch filter threshold = 5 us.
    soc.set_pin_input_at(4, false, SimTime::ZERO);
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::CH2CONF1,
        rx_conf1::RX_EN
            | rx_conf1::MEM_WR_RST
            | rx_conf1::MEM_OWNER
            | rx_conf1::RX_FILTER_EN
            | (5 << rx_conf1::RX_FILTER_THRES_SHIFT),
    );
    soc.bus.settle(SimTime::from_us(1));
    soc.set_pin_input_at(4, false, SimTime::from_us(1));

    // Feed pulses:
    //   10 us: high (starts frame)
    //   12 us: 2 us glitch low -> ignored by 5 us filter!
    //  110 us: low  (100 us high pulse recorded)
    //  310 us: high (200 us low pulse recorded)
    //  460 us: low  (150 us high pulse recorded)
    //  then stays low for > 500 us -> RX_END at 960 us!
    soc.set_pin_input_at(4, true, SimTime::from_us(10));
    soc.set_pin_input_at(4, false, SimTime::from_us(12));
    soc.set_pin_input_at(4, true, SimTime::from_us(13));
    soc.set_pin_input_at(4, false, SimTime::from_us(110));
    soc.set_pin_input_at(4, true, SimTime::from_us(310));
    soc.set_pin_input_at(4, false, SimTime::from_us(460));

    soc.run_until(SimTime::from_us(1000));

    // Verify RX_END interrupt and CPU interrupt line 5.
    assert_ne!(
        read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_ST) & rmt_int::rx_end(0),
        0
    );
    assert_eq!(soc.bus.cpu_lines(), 1 << 5);

    // CH2 RAM starts at block 2 (word 96 -> offset 0x400 + 96*4 = 0x580).
    let w0 = read_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 96);
    let w1 = read_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 97);
    assert_eq!(unpack_word(w0), ((100, true), (200, false)));
    assert_eq!(unpack_word(w1), ((150, true), (0, false)));
}

#[test]
fn rmt_tx_to_rx_loopback_on_shared_pin() {
    let mut soc = make_soc_idle();
    // Share GPIO5 between RMT_SIG_OUT0 (TX CH0) and RMT_SIG_IN0 (RX CH2).
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 5,
        RMT_SIG_OUT0 as u32,
    );
    write_w(&mut soc, map::GPIO_BASE + gpio::reg::ENABLE_W1TS, 1 << 5);
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * RMT_SIG_IN0 as u32,
        (1 << 6) | 5,
    );
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 5,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );

    // 1 MHz clock (1 us / tick).
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::SYS_CONF,
        sys_conf::SCLK_ACTIVE | (1 << sys_conf::SCLK_SEL_SHIFT) | sys_conf::APB_FIFO_MASK,
    );

    // Arm RX CH2 with IDLE_THRES = 1200 us (longer than the 900 us leader pulse).
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::CH2CONF0,
        80 | (1200 << rx_conf0::IDLE_THRES_SHIFT) | (1 << rx_conf0::MEM_SIZE_SHIFT),
    );
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::CH2CONF1,
        rx_conf1::RX_EN | rx_conf1::MEM_WR_RST | rx_conf1::MEM_OWNER,
    );
    soc.run_until(SimTime::from_us(5));

    // Load IR-style waveform into TX CH0: 900 us H, 450 us L, 56 us H, 169 us L, end.
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::MEM_START,
        pack_word(900, true, 450, false),
    );
    write_w(
        &mut soc,
        map::RMT_BASE + rmt_reg::MEM_START + 4,
        pack_word(56, true, 169, false),
    );
    write_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 8, 0);

    let conf0 = (80 << tx_conf::DIV_CNT_SHIFT)
        | (1 << tx_conf::MEM_SIZE_SHIFT)
        | tx_conf::IDLE_OUT_EN
        | tx_conf::MEM_RD_RST
        | tx_conf::TX_START;
    write_w(&mut soc, map::RMT_BASE + rmt_reg::CH0CONF0, conf0);
    soc.bus.settle(SimTime::from_us(5));

    // Total TX ~1575 us + 1200 us idle timeout -> run to 3000 us.
    soc.run_until(SimTime::from_us(3000));

    let raw = read_w(&mut soc, map::RMT_BASE + rmt_reg::INT_RAW);
    assert_ne!(raw & rmt_int::tx_end(0), 0, "TX_END");
    assert_ne!(raw & rmt_int::rx_end(0), 0, "RX_END");

    let rx_w0 = read_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 96);
    let rx_w1 = read_w(&mut soc, map::RMT_BASE + rmt_reg::MEM_START + 4 * 97);
    assert_eq!(unpack_word(rx_w0), ((900, true), (450, false)));
    assert_eq!(unpack_word(rx_w1), ((56, true), (0, false)));
}

fn write_desc(soc: &mut Esp32c3, addr: u32, size: u16, len: u16, suc_eof: bool, owner: bool, buf: u32, next: u32) {
    let dw0 = u32::from(size & 0xfff)
        | (u32::from(len & 0xfff) << 12)
        | if suc_eof { dma_bits::DESC_SUC_EOF } else { 0 }
        | if owner { dma_bits::DESC_OWNER } else { 0 };
    write_w(soc, addr, dw0);
    write_w(soc, addr + 4, buf);
    write_w(soc, addr + 8, next);
}

#[test]
fn gdma_m2m_single_and_scatter_gather_and_dscr_err() {
    let mut soc = make_soc_idle();
    route_irq(&mut soc, int_src::DMA_CH0, 6);

    let dram = map::DRAM.0 + 0x1000;
    let src0 = dram;
    let src1 = dram + 0x40;
    let dst0 = dram + 0x100;
    let dst1 = dram + 0x140;
    let dst2 = dram + 0x180;
    let tx_d0 = dram + 0x200;
    let tx_d1 = dram + 0x210;
    let rx_d0 = dram + 0x240;
    let rx_d1 = dram + 0x250;
    let rx_d2 = dram + 0x260;

    // 1. Single-descriptor M2M copy (16 bytes).
    let payload: Vec<u8> = (0u8..16).map(|i| 0xA0 + i).collect();
    soc.bus.load(src0, &payload).unwrap();
    write_desc(&mut soc, tx_d0, 16, 16, true, true, src0, 0);
    write_desc(&mut soc, rx_d0, 32, 0, false, true, dst0, 0);

    let ch0 = map::GDMA_BASE + dma_reg::CH_BASE;
    write_w(
        &mut soc,
        map::GDMA_BASE + dma_reg::INT_ENA_CH0,
        dma_int::IN_SUC_EOF | dma_int::OUT_TOTAL_EOF,
    );
    write_w(&mut soc, ch0 + dma_reg::IN_CONF0, dma_bits::MEM_TRANS_EN);
    write_w(
        &mut soc,
        ch0 + dma_reg::IN_LINK,
        (rx_d0 & 0x000f_ffff) | dma_bits::INLINK_START,
    );
    write_w(
        &mut soc,
        ch0 + dma_reg::OUT_LINK,
        (tx_d0 & 0x000f_ffff) | dma_bits::OUTLINK_START,
    );
    soc.bus.settle(SimTime::from_us(1));

    assert_eq!(soc.bus.peek(dst0, 16).unwrap(), payload.as_slice());
    let rx_dw0 = read_w(&mut soc, rx_d0);
    assert_eq!((rx_dw0 >> 12) & 0xfff, 16, "RX descriptor length writeback");
    assert_ne!(rx_dw0 & dma_bits::DESC_SUC_EOF, 0, "RX descriptor suc_eof");
    assert_eq!(rx_dw0 & dma_bits::DESC_OWNER, 0, "RX descriptor owner cleared");
    assert_eq!(read_w(&mut soc, ch0 + dma_reg::IN_SUC_EOF_DES_ADDR), rx_d0);
    assert_eq!(read_w(&mut soc, ch0 + dma_reg::OUT_EOF_DES_ADDR), tx_d0);
    assert_eq!(
        read_w(&mut soc, map::GDMA_BASE + dma_reg::INT_ST_CH0),
        dma_int::IN_SUC_EOF | dma_int::OUT_TOTAL_EOF
    );
    assert_eq!(soc.bus.cpu_lines(), 1 << 6);

    // Clear interrupts.
    write_w(&mut soc, map::GDMA_BASE + dma_reg::INT_CLR_CH0, 0x1fff);
    soc.bus.settle(SimTime::from_us(2));
    assert_eq!(soc.bus.cpu_lines(), 0);

    // 2. Multi-descriptor scatter/gather: TX 10 + 14 = 24 bytes -> RX 8 + 8 + 16 bytes.
    let part_a: Vec<u8> = (0u8..10).map(|i| 0x10 + i).collect();
    let part_b: Vec<u8> = (0u8..14).map(|i| 0x50 + i).collect();
    soc.bus.load(src0, &part_a).unwrap();
    soc.bus.load(src1, &part_b).unwrap();
    write_desc(&mut soc, tx_d0, 10, 10, false, true, src0, tx_d1);
    write_desc(&mut soc, tx_d1, 14, 14, true, true, src1, 0);
    write_desc(&mut soc, rx_d0, 8, 0, false, true, dst0, rx_d1);
    write_desc(&mut soc, rx_d1, 8, 0, false, true, dst1, rx_d2);
    write_desc(&mut soc, rx_d2, 16, 0, false, true, dst2, 0);

    write_w(
        &mut soc,
        ch0 + dma_reg::IN_LINK,
        (rx_d0 & 0x000f_ffff) | dma_bits::INLINK_START,
    );
    write_w(
        &mut soc,
        ch0 + dma_reg::OUT_LINK,
        (tx_d0 & 0x000f_ffff) | dma_bits::OUTLINK_START,
    );
    soc.bus.settle(SimTime::from_us(3));

    let mut expected = part_a;
    expected.extend_from_slice(&part_b);
    assert_eq!(soc.bus.peek(dst0, 8).unwrap(), &expected[0..8]);
    assert_eq!(soc.bus.peek(dst1, 8).unwrap(), &expected[8..16]);
    assert_eq!(soc.bus.peek(dst2, 8).unwrap(), &expected[16..24]);
    assert_eq!((read_w(&mut soc, rx_d0) >> 12) & 0xfff, 8);
    assert_eq!(read_w(&mut soc, rx_d0) & dma_bits::DESC_SUC_EOF, 0);
    assert_eq!((read_w(&mut soc, rx_d1) >> 12) & 0xfff, 8);
    assert_eq!(read_w(&mut soc, rx_d1) & dma_bits::DESC_SUC_EOF, 0);
    assert_eq!((read_w(&mut soc, rx_d2) >> 12) & 0xfff, 8);
    assert_ne!(read_w(&mut soc, rx_d2) & dma_bits::DESC_SUC_EOF, 0);
    assert_eq!(read_w(&mut soc, rx_d2) & dma_bits::DESC_OWNER, 0);

    // 3. DSCR_ERR when owner = 0.
    write_w(&mut soc, map::GDMA_BASE + dma_reg::INT_CLR_CH0, 0x1fff);
    write_desc(&mut soc, tx_d0, 8, 8, true, false, src0, 0); // owner = 0!
    write_desc(&mut soc, rx_d0, 8, 0, false, true, dst0, 0);
    write_w(
        &mut soc,
        ch0 + dma_reg::IN_LINK,
        (rx_d0 & 0x000f_ffff) | dma_bits::INLINK_START,
    );
    write_w(
        &mut soc,
        ch0 + dma_reg::OUT_LINK,
        (tx_d0 & 0x000f_ffff) | dma_bits::OUTLINK_START,
    );
    soc.bus.settle(SimTime::from_us(4));
    assert_ne!(
        read_w(&mut soc, map::GDMA_BASE + dma_reg::INT_RAW_CH0) & dma_int::OUT_DSCR_ERR,
        0,
        "owner=0 must raise OUT_DSCR_ERR"
    );
}

#[test]
fn gdma_spi2_loopback_transfer() {
    let mut soc = make_soc_idle();
    // Route SPI2 master signals with MOSI looped back to MISO on GPIO7.
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 6,
        FSPICLK_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 7,
        FSPID_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_OUT_SEL + 4 * 10,
        FSPICS0_OUT as u32,
    );
    write_w(
        &mut soc,
        map::GPIO_BASE + gpio::reg::FUNC_IN_SEL + 4 * FSPIQ_IN as u32,
        (1 << 6) | 7,
    );
    write_w(
        &mut soc,
        map::IO_MUX_BASE + 4 + 4 * 7,
        (1 << gpio::io_mux::MCU_SEL_SHIFT) | gpio::io_mux::FUN_IE,
    );

    let dram = map::DRAM.0 + 0x2000;
    let tx_buf = dram;
    let rx_buf = dram + 0x40;
    let tx_desc = dram + 0x100;
    let rx_desc = dram + 0x120;
    let tx_bytes = [0xDEu8, 0xAD, 0xBE, 0xEF, 0x55, 0xAA];
    soc.bus.load(tx_buf, &tx_bytes).unwrap();
    write_desc(&mut soc, tx_desc, 6, 6, true, true, tx_buf, 0);
    write_desc(&mut soc, rx_desc, 16, 0, false, true, rx_buf, 0);

    // Arm GDMA CH1 for SPI2 (PERI_SEL = 0).
    let ch1 = map::GDMA_BASE + dma_reg::CH_BASE + dma_reg::CH_STRIDE;
    write_w(&mut soc, ch1 + dma_reg::IN_PERI_SEL, u32::from(dma_peri::SPI2));
    write_w(&mut soc, ch1 + dma_reg::OUT_PERI_SEL, u32::from(dma_peri::SPI2));
    write_w(
        &mut soc,
        ch1 + dma_reg::IN_LINK,
        (rx_desc & 0x000f_ffff) | dma_bits::INLINK_START,
    );
    write_w(
        &mut soc,
        ch1 + dma_reg::OUT_LINK,
        (tx_desc & 0x000f_ffff) | dma_bits::OUTLINK_START,
    );

    // Trigger GPSPI2 DMA transfer (6 bytes = 48 bits -> MS_DLEN = 47).
    write_w(
        &mut soc,
        map::SPI2_BASE + spi::reg::DMA_CONF,
        spi::bits::DMA_TX_ENA | spi::bits::DMA_RX_ENA,
    );
    write_w(&mut soc, map::SPI2_BASE + spi::reg::MS_DLEN, 47);
    write_w(
        &mut soc,
        map::SPI2_BASE + spi::reg::USER,
        spi::bits::USER_MOSI | spi::bits::USER_MISO | spi::bits::USER_DOUTDIN,
    );
    write_w(&mut soc, map::SPI2_BASE + spi::reg::MISC, 0b110);
    write_w(&mut soc, map::SPI2_BASE + spi::reg::CMD, spi::bits::CMD_USR);

    soc.run_until(SimTime::from_us(50));

    assert_eq!(soc.bus.peek(rx_buf, 6).unwrap(), &tx_bytes);
    let int_raw_ch1 = read_w(&mut soc, map::GDMA_BASE + dma_reg::INT_STRIDE + dma_reg::INT_RAW_CH0);
    assert_ne!(int_raw_ch1 & dma_int::OUT_TOTAL_EOF, 0, "GDMA TX EOF");
    assert_ne!(int_raw_ch1 & dma_int::IN_SUC_EOF, 0, "GDMA RX EOF");
    assert_ne!(
        read_w(&mut soc, map::SPI2_BASE + spi::reg::DMA_INT_RAW) & spi::bits::INT_TRANS_DONE,
        0
    );
}

#[test]
fn rmt_and_gdma_emit_no_unmodelled_warnings_while_twai_still_warns() {
    let mut soc = make_soc_idle();
    // Touch modelled RMT and GDMA registers.
    write_w(&mut soc, map::RMT_BASE + rmt_reg::SYS_CONF, sys_conf::SCLK_ACTIVE);
    let _ = read_w(&mut soc, map::RMT_BASE + rmt_reg::DATE);
    write_w(&mut soc, map::GDMA_BASE + dma_reg::MISC_CONF, 0);
    let _ = read_w(&mut soc, map::GDMA_BASE + dma_reg::DATE);
    assert!(soc.bus.unmodelled().is_empty());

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

    let mut session = eb
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(5),
            ..SessionConfig::default()
        })
        .unwrap();
    session.run_until(SimTime::from_us(10)).unwrap();

    let warnings: Vec<_> = session
        .commit()
        .unwrap()
        .into_iter()
        .filter_map(|(_, h)| match h {
            Health::Warning(w) => Some(w),
            _ => None,
        })
        .collect();
    assert!(warnings.is_empty(), "RMT/GDMA must not warn: {warnings:?}");
    assert_eq!(slabvolt_soc_esp32c3::bus::unmodelled_block_name(map::RMT_BASE), None);
    assert_eq!(slabvolt_soc_esp32c3::bus::unmodelled_block_name(map::GDMA_BASE), None);
    assert_eq!(
        slabvolt_soc_esp32c3::bus::unmodelled_block_name(0x6002_b000),
        Some("TWAI")
    );
}
