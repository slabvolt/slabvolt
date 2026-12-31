//! Acceptance tests for ESP32-C3 signal-flow route derivation (G2) and
//! memory map / MMU / ROM / sampled access heat (G3), issue #74.

use slabvolt_core::SimTime;
use slabvolt_cpu_riscv::{Bus, Size, asm};
use slabvolt_soc_esp32c3::Esp32c3;
use slabvolt_soc_esp32c3::gpio::{self, io_mux, pin_reg};
use slabvolt_soc_esp32c3::intmatrix;
use slabvolt_soc_esp32c3::ledc;
use slabvolt_soc_esp32c3::map;
use slabvolt_soc_esp32c3::saradc;
use slabvolt_soc_esp32c3::signal_flow::{BlockId, MemoryHeatTracker, RouteKind, chip_flow_snapshot, memory_snapshot};

#[test]
fn ledc_ch0_route_lights_ledc_matrix_45_to_gpio8_and_moves_with_out_sel() {
    let mut soc = Esp32c3::new();
    // Configure LEDC timer 0 + channel 0 and route signal 45 to GPIO8.
    soc.bus.ledc.write(ledc::reg::CONF, 1, SimTime::ZERO);
    soc.bus.ledc.write(ledc::reg::TIMER_CONF, 8 | (1 << 14), SimTime::ZERO);
    soc.bus.ledc.write(ledc::reg::CH_CONF0, 1 << 2, SimTime::ZERO);
    soc.bus.ledc.write(ledc::reg::CH_DUTY, 128 << 4, SimTime::ZERO);
    soc.bus.ledc.write(ledc::reg::CH_CONF1, 1 << 31, SimTime::ZERO);

    // GPIO8: IO MUX MCU_SEL = 1 (GPIO matrix), OUT_SEL = 45 (LEDC ch0), enable output.
    soc.bus.gpio.io_mux_write(4 + 8 * 4, 1 << io_mux::MCU_SEL_SHIFT);
    soc.bus.gpio.write(gpio::reg::FUNC_OUT_SEL + 8 * 4, 45);
    soc.bus.gpio.write(gpio::reg::ENABLE_W1TS, 1 << 8);

    let snap = chip_flow_snapshot(&soc);
    let r8 = snap
        .routes
        .iter()
        .find(|r| r.pin == Some(8) && r.kind == RouteKind::DigitalOutput)
        .expect("GPIO8 LEDC output route");
    let blocks: Vec<BlockId> = r8.hops.iter().map(|h| h.block).collect();
    assert_eq!(
        blocks,
        vec![BlockId::Ledc, BlockId::GpioMatrix, BlockId::IoMux, BlockId::Pads],
        "fade route must be LEDC -> GPIO matrix -> IO MUX -> Pads"
    );
    assert!(
        r8.summary.contains("45") && r8.summary.contains("GPIO8"),
        "summary should mention signal 45 and GPIO8: {}",
        r8.summary
    );
    assert!(
        r8.fields.iter().any(|f| f.name == "OUT_SEL" && f.value.contains("45")),
        "decoded fields must include OUT_SEL=45: {:?}",
        r8.fields
    );

    // Now move OUT_SEL=45 from GPIO8 to GPIO5 and restore GPIO8 to GPIO_OUT (128).
    soc.bus.gpio.write(gpio::reg::FUNC_OUT_SEL + 8 * 4, gpio::SIG_GPIO_OUT);
    soc.bus.gpio.io_mux_write(4 + 5 * 4, 1 << io_mux::MCU_SEL_SHIFT);
    soc.bus.gpio.write(gpio::reg::FUNC_OUT_SEL + 5 * 4, 45);
    soc.bus.gpio.write(gpio::reg::ENABLE_W1TS, 1 << 5);

    let snap2 = chip_flow_snapshot(&soc);
    let r5 = snap2
        .routes
        .iter()
        .find(|r| r.pin == Some(5) && r.kind == RouteKind::DigitalOutput)
        .expect("GPIO5 should now carry LEDC ch0");
    assert_eq!(r5.hops[0].block, BlockId::Ledc);

    let r8_after = snap2
        .routes
        .iter()
        .find(|r| r.pin == Some(8) && r.kind == RouteKind::DigitalOutput)
        .expect("GPIO8 should revert to GPIO_OUT");
    assert_eq!(r8_after.hops[0].block, BlockId::Gpio);
}

#[test]
fn adc_on_gpio4_uses_fixed_analog_pad_without_matrix_hop() {
    let mut soc = Esp32c3::new();
    soc.set_adc_input(4, 1.65);
    // Start a one-time ADC1 channel 4 conversion (atten 3).
    let sample_reg = saradc::onetime::ADC1
        | saradc::onetime::START
        | (4 << saradc::onetime::CHANNEL_SHIFT)
        | (3 << saradc::onetime::ATTEN_SHIFT);
    soc.bus
        .saradc
        .write(saradc::reg::ONETIME_SAMPLE, sample_reg, SimTime::ZERO);

    let snap = chip_flow_snapshot(&soc);
    let r4 = snap
        .routes
        .iter()
        .find(|r| r.pin == Some(4) && r.kind == RouteKind::AnalogInput)
        .expect("GPIO4 ADC1 ch4 analog route");
    let blocks: Vec<BlockId> = r4.hops.iter().map(|h| h.block).collect();
    assert_eq!(
        blocks,
        vec![BlockId::Pads, BlockId::SarAdc, BlockId::ApbBus, BlockId::Cpu],
        "ADC route must go Pad -> SAR ADC -> APB -> CPU without a GPIO matrix hop"
    );
    assert!(
        !blocks.contains(&BlockId::GpioMatrix),
        "ADC must never invent a GPIO matrix hop"
    );
    assert!(
        r4.summary.contains("ADC1") && r4.summary.contains("ch4"),
        "summary should mention ADC1 ch4: {}",
        r4.summary
    );
}

#[test]
fn button_edge_lights_gpio9_interrupt_to_mapped_cpu_line() {
    let mut soc = Esp32c3::new();
    // Enable GPIO9 input + falling-edge interrupt (type=2) routed to CPU interrupt (bit 0).
    soc.bus.gpio.io_mux_write(
        4 + 9 * 4,
        (1 << io_mux::MCU_SEL_SHIFT) | io_mux::FUN_IE | io_mux::FUN_WPU,
    );
    soc.bus.gpio.write(
        gpio::reg::PIN + 9 * 4,
        (2 << pin_reg::INT_TYPE_SHIFT) | (1 << pin_reg::INT_ENA_SHIFT),
    );
    // Map GPIO interrupt source 16 to CPU line 5, enable line 5 with priority 1.
    soc.bus.intmatrix.write(u32::from(intmatrix::source::GPIO) * 4, 5);
    soc.bus.intmatrix.write(intmatrix::reg::CPU_INT_ENABLE, 1 << 5);
    soc.bus.intmatrix.write(intmatrix::reg::CPU_INT_PRI_0 + 5 * 4, 1);

    // Mark GPIO9 as driven externally, start high, then press button (falling edge).
    soc.bus.gpio.set_external(9, true);
    soc.set_pin_input(9, true);
    soc.set_pin_input(9, false);
    let _ = soc.bus.settle(SimTime::from_ms(1));

    let snap = chip_flow_snapshot(&soc);
    let irq_route = snap
        .routes
        .iter()
        .find(|r| r.pin == Some(9) && r.kind == RouteKind::Interrupt)
        .expect("GPIO9 interrupt route");
    let blocks: Vec<BlockId> = irq_route.hops.iter().map(|h| h.block).collect();
    assert_eq!(
        blocks,
        vec![BlockId::Pads, BlockId::Gpio, BlockId::IntMatrix, BlockId::Cpu]
    );
    assert!(
        snap.interrupts
            .iter()
            .any(|i| i.source == intmatrix::source::GPIO && i.cpu_line == 5 && i.pending),
        "GPIO interrupt source 16 on CPU line 5 should be pending: {:?}",
        snap.interrupts
    );
}

#[test]
fn uart0_default_route_uses_io_mux_func0_without_matrix() {
    let soc = Esp32c3::new();
    let snap = chip_flow_snapshot(&soc);
    let tx = snap
        .routes
        .iter()
        .find(|r| r.pin == Some(21) && r.kind == RouteKind::DigitalOutput)
        .expect("UART0 default TX on GPIO21");
    let blocks: Vec<BlockId> = tx.hops.iter().map(|h| h.block).collect();
    assert_eq!(
        blocks,
        vec![BlockId::Uart0, BlockId::IoMux, BlockId::Pads],
        "default UART0 TX uses IO MUX func 0 directly, no GPIO matrix"
    );
}

#[test]
fn memory_snapshot_checks_irom_mmu_translation_rom_absent_and_follow_pc() {
    let mut soc = Esp32c3::new();
    // Place two instructions in IROM via place_in_flash (maps MMU page 0 -> flash page 0).
    let code_addr = map::IROM_FLASH.0 + 0x100;
    let insn0 = asm::addi(10, 0, 42).to_le_bytes();
    let insn1 = asm::addi(11, 10, 1).to_le_bytes();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&insn0);
    bytes.extend_from_slice(&insn1);
    soc.bus.place_in_flash(code_addr, &bytes).expect("place in flash");
    soc.hart.set_pc(code_addr);

    let mut heat = MemoryHeatTracker::new();
    let snap = memory_snapshot(&soc, code_addr, 32, &mut heat);

    assert!(!snap.rom_loaded, "ROM was not fetched");
    let rom_region = snap
        .regions
        .iter()
        .find(|r| r.base == map::IROM_INTERNAL.0)
        .expect("ROM region listed");
    assert!(!rom_region.available, "ROM region must be unavailable when not fetched");

    // IROM bytes must match SpiFlash bytes at the MMU-translated offset.
    let flash_off = soc.bus.mmu_lookup(code_addr).expect("MMU entry mapped");
    assert_eq!(
        &snap.window_bytes[..bytes.len()],
        &soc.bus.flash.bytes()[flash_off as usize..flash_off as usize + bytes.len()],
        "IROM dump must match SpiFlash bytes through MMU"
    );
    assert!(
        snap.pc_disasm.as_deref().unwrap_or("").contains("addi"),
        "PC disassembly should decode addi: {:?}",
        snap.pc_disasm
    );
}

#[test]
fn sampled_access_heat_detects_sram_and_flash_writes_without_bus_hook() {
    let mut soc = Esp32c3::new();
    let mut heat = MemoryHeatTracker::new();

    // Baseline snapshot on the visible page.
    let sram_target = map::DRAM.0 + 0x2000; // page 2 (4 KiB pages)
    let _ = memory_snapshot(&soc, sram_target, 64, &mut heat);

    // Tight SRAM write loop directly through Bus::write (normal hart path).
    for i in 0..64u32 {
        soc.bus
            .write(
                sram_target + (i & 0xf) * 4,
                Size::Word,
                i + 1,
                slabvolt_cpu_riscv::AccessKind::Store,
            )
            .expect("sram write");
    }
    // Also write a flash page (page 1 = 0x1_0000).
    soc.write_flash(0x1_0020, &[0xde, 0xad, 0xbe, 0xef]);

    let snap = memory_snapshot(&soc, sram_target, 64, &mut heat);
    assert!(
        snap.sram_page_heat.get(2).copied().unwrap_or(0.0) > 0.5,
        "written SRAM page 2 must show heat"
    );
    assert_eq!(
        snap.sram_page_heat.first().copied().unwrap_or(0.0),
        0.0,
        "untouched SRAM page 0 must stay cold"
    );
    assert!(
        snap.flash_page_heat.get(1).copied().unwrap_or(0.0) > 0.5,
        "written flash page 1 must show heat"
    );
    assert!(
        snap.window_byte_heat.iter().any(|&h| h > 0.5),
        "visible window bytes that changed must show byte-level heat"
    );
}
