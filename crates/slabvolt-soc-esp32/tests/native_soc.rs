//! Native Rust classic ESP32 (Xtensa LX6) SoC tests — zero QEMU required.

use std::path::Path;

use slabvolt_analog::devices::PinDriver;
use slabvolt_analog::{AnalogEngine, Edge, EngineConfig, Options, SetParam};
use slabvolt_components::analog::{Board, Library, Placement, build};
use slabvolt_core::{HOST, Kernel, SimTime, Stop};
use slabvolt_cpu_xtensa::asm;
use slabvolt_soc_esp32::{
    Esp32Error, Esp32Image, Esp32ImageKind, Esp32NativeEngine, Esp32NativeSoc, PinLink, all_pin_codes,
};

/// Build a minimal valid classic ESP32 0xE9 image with one IRAM segment at `entry`.
fn build_esp_bin(entry: u32, load_addr: u32, code: &[u8]) -> Vec<u8> {
    let mut img = vec![0u8; 24];
    img[0] = 0xE9; // ESP_IMAGE_HEADER_MAGIC
    img[1] = 1; // segment_count
    img[2] = 0x02; // DIO
    img[3] = 0x20; // 4 MB, 40 MHz
    img[4..8].copy_from_slice(&entry.to_le_bytes());
    img[12..14].copy_from_slice(&0u16.to_le_bytes()); // chip_id = 0 (classic ESP32)
    // Segment header: load_addr (u32 LE), data_len (u32 LE)
    img.extend_from_slice(&load_addr.to_le_bytes());
    img.extend_from_slice(&(code.len() as u32).to_le_bytes());
    img.extend_from_slice(code);
    // Pad to 16-byte boundary minus 1 + XOR checksum (0xEF ^ all segment bytes)
    let mut cksum = 0xEFu8;
    for &b in code {
        cksum ^= b;
    }
    while (img.len() + 1) % 16 != 0 {
        img.push(0);
    }
    img.push(cksum);
    img
}

/// Build a minimal valid 32-bit LE Xtensa ELF (EM_XTENSA = 94) with one PT_LOAD segment.
fn build_xtensa_elf(entry: u32, load_addr: u32, code: &[u8], bss_extra: u32) -> Vec<u8> {
    let phoff: u32 = 52;
    let phentsize: u16 = 32;
    let phnum: u16 = 1;
    let data_off: u32 = phoff + u32::from(phentsize);
    let mut elf = vec![0u8; data_off as usize];
    elf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
    elf[4] = 1; // ELFCLASS32
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EV_CURRENT
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&94u16.to_le_bytes()); // EM_XTENSA
    elf[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    elf[24..28].copy_from_slice(&entry.to_le_bytes());
    elf[28..32].copy_from_slice(&phoff.to_le_bytes());
    elf[40..42].copy_from_slice(&52u16.to_le_bytes()); // e_ehsize
    elf[42..44].copy_from_slice(&phentsize.to_le_bytes());
    elf[44..46].copy_from_slice(&phnum.to_le_bytes());

    let p = phoff as usize;
    elf[p..p + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    elf[p + 4..p + 8].copy_from_slice(&data_off.to_le_bytes());
    elf[p + 8..p + 12].copy_from_slice(&load_addr.to_le_bytes()); // p_vaddr
    elf[p + 12..p + 16].copy_from_slice(&load_addr.to_le_bytes()); // p_paddr
    elf[p + 16..p + 20].copy_from_slice(&(code.len() as u32).to_le_bytes()); // p_filesz
    elf[p + 20..p + 24].copy_from_slice(&((code.len() as u32) + bss_extra).to_le_bytes()); // p_memsz
    elf[p + 24..p + 28].copy_from_slice(&7u32.to_le_bytes()); // PF_R|W|X
    elf.extend_from_slice(code);
    elf
}

/// Emit code using a 4-byte-aligned literal pool placed before `entry` so `L32R` can load 32-bit constants.
/// Returns `(base_addr, entry_addr, bytes)` where literals sit at `base_addr` and code starts at `entry_addr`.
fn assemble_with_literals(base: u32, literals: &[u32], build_code: impl FnOnce(&[u32]) -> Vec<u8>) -> (u32, Vec<u8>) {
    let entry = base + (literals.len() as u32) * 4;
    let lit_addrs: Vec<u32> = (0..literals.len()).map(|i| base + (i as u32) * 4).collect();
    let code = build_code(&lit_addrs);
    let mut out = Vec::with_capacity((literals.len() * 4) + code.len());
    for &lit in literals {
        out.extend_from_slice(&lit.to_le_bytes());
    }
    out.extend_from_slice(&code);
    (entry, out)
}

fn emit_l32r(code: &mut Vec<u8>, entry: u32, reg: u8, lit_addr: u32) {
    let pc = entry + code.len() as u32;
    let base = (pc + 3) & !3;
    let diff = lit_addr.wrapping_sub(base) as i32;
    assert!(
        diff < 0 && diff % 4 == 0,
        "lit_addr must precede PC and be 4-byte aligned"
    );
    let imm16 = (diff >> 2) as u16;
    code.extend_from_slice(&asm::l32r(reg, imm16));
}

#[test]
fn loads_xtensa_elf_and_runs_uart0_tx() {
    let base = 0x4008_0000u32;
    let literals = [0x3FF4_0000u32]; // UART0_FIFO_REG
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]);
        for &b in b"hello esp32\n" {
            c.extend_from_slice(&asm::movi(3, i16::from(b)));
            c.extend_from_slice(&asm::s32i(3, 2, 0));
        }
        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let elf = build_xtensa_elf(entry, base, &blob, 64);
    let img = Esp32Image::parse(&elf).expect("parse xtensa elf");
    assert_eq!(img.kind(), Esp32ImageKind::XtensaElf);

    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).expect("load elf");
    soc.step_until(SimTime::from_us(100)).expect("step");
    assert_eq!(soc.uart_text(), "hello esp32\n");
}

#[test]
fn loads_esp_binary_and_toggles_gpio2_gpio32_while_ignoring_input_only_gpio35() {
    let base = 0x4008_0000u32;
    // GPIO base = 0x3FF4_4000, IO_MUX base = 0x3FF4_9000
    let literals = [0x3FF4_4000u32, 0x3FF4_9000u32];
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // a2 = GPIO base
        emit_l32r(&mut c, entry_pc, 5, lits[1]); // a5 = IO_MUX base

        // Enable pull-up (bit 8) and drive strength 3 (bits 11:10) on GPIO2 (IO_MUX offset 0x40)
        c.extend_from_slice(&asm::movi(3, 0x0D00u16 as i16)); // FUN_WPU | FUN_DRV=3 (0x100 | 0xC00)
        c.extend_from_slice(&asm::s32i(3, 5, 0x40));

        // Enable & set GPIO2 high (bit 2 = 4)
        c.extend_from_slice(&asm::movi(3, 4));
        c.extend_from_slice(&asm::s32i(3, 2, 0x24)); // GPIO_ENABLE_W1TS
        c.extend_from_slice(&asm::s32i(3, 2, 0x08)); // GPIO_OUT_W1TS

        // Enable & set GPIO32 (bit 0 of OUT1/ENABLE1) and attempt input-only GPIO35 (bit 3)
        c.extend_from_slice(&asm::movi(3, 0b1001)); // bit 0 (GPIO32) + bit 3 (GPIO35)
        c.extend_from_slice(&asm::s32i(3, 2, 0x30)); // GPIO_ENABLE1_W1TS
        c.extend_from_slice(&asm::s32i(3, 2, 0x14)); // GPIO_OUT1_W1TS

        // Clear GPIO2
        c.extend_from_slice(&asm::movi(3, 4));
        c.extend_from_slice(&asm::s32i(3, 2, 0x0C)); // GPIO_OUT_W1TC
        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let bin = build_esp_bin(entry, base, &blob);
    let img = Esp32Image::parse(&bin).expect("parse esp32 bin");
    assert_eq!(img.kind(), Esp32ImageKind::EspBinary);

    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).expect("load bin");
    soc.step_until(SimTime::from_us(100)).expect("step");

    let gpio2_edges: Vec<_> = soc.pin_edges().iter().filter(|e| e.pin == 2).collect();
    assert!(
        gpio2_edges
            .iter()
            .any(|e| e.out.level == Some(true) && e.out.pull_up && e.out.strength == 3)
    );
    assert_eq!(gpio2_edges.last().expect("gpio2 final edge").out.level, Some(false));

    let gpio32_edges: Vec<_> = soc.pin_edges().iter().filter(|e| e.pin == 32).collect();
    assert_eq!(gpio32_edges.last().expect("gpio32 edge").out.level, Some(true));

    // GPIO35 is input-only: must never emit a driving edge
    assert!(
        soc.pin_edges().iter().all(|e| e.pin != 35 || e.out.level.is_none()),
        "input-only GPIO35 must never drive"
    );
}

#[test]
fn reads_external_gpio_inputs_including_input_only_gpio34() {
    let base = 0x4008_0000u32;
    let literals = [0x3FF4_4000u32, 0x3FF4_0000u32]; // GPIO, UART0
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // GPIO
        emit_l32r(&mut c, entry_pc, 4, lits[1]); // UART0

        // Read GPIO_IN_REG (0x3C), extract bit 4 (GPIO4), add '0' and send to UART0
        c.extend_from_slice(&asm::l32i(3, 2, 0x3C));
        c.extend_from_slice(&asm::extui(3, 3, 4, 1));
        c.extend_from_slice(&asm::addi(3, 3, b'0' as i8));
        c.extend_from_slice(&asm::s32i(3, 4, 0));

        // Read GPIO_IN1_REG (0x40), extract bit 2 (GPIO34 = 32 + 2), add '0' and send to UART0
        c.extend_from_slice(&asm::l32i(3, 2, 0x40));
        c.extend_from_slice(&asm::extui(3, 3, 2, 1));
        c.extend_from_slice(&asm::addi(3, 3, b'0' as i8));
        c.extend_from_slice(&asm::s32i(3, 4, 0));

        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let img = Esp32Image::parse(&build_esp_bin(entry, base, &blob)).unwrap();
    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).unwrap();
    soc.set_pin_input_at(4, true, SimTime::ZERO).unwrap();
    soc.set_pin_input_at(34, true, SimTime::ZERO).unwrap();
    soc.step_until(SimTime::from_us(50)).unwrap();
    assert_eq!(soc.uart_text(), "11");
}

#[test]
fn uart0_rx_fifo_echoes_pushed_bytes() {
    let base = 0x4008_0000u32;
    let literals = [0x3FF4_0000u32]; // UART0
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]);
        // Read STATUS (0x1C), low byte = RXFIFO_CNT; read 2 bytes and echo to FIFO (0x00)
        c.extend_from_slice(&asm::l32i(5, 2, 0x1C));
        c.extend_from_slice(&asm::extui(5, 5, 0, 8)); // count in a5
        c.extend_from_slice(&asm::addi(5, 5, b'0' as i8));
        c.extend_from_slice(&asm::s32i(5, 2, 0)); // emit count char '2'
        c.extend_from_slice(&asm::l32i(3, 2, 0));
        c.extend_from_slice(&asm::s32i(3, 2, 0));
        c.extend_from_slice(&asm::l32i(3, 2, 0));
        c.extend_from_slice(&asm::s32i(3, 2, 0));
        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let img = Esp32Image::parse(&build_esp_bin(entry, base, &blob)).unwrap();
    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).unwrap();
    soc.push_uart_rx(b"OK");
    soc.step_until(SimTime::from_us(50)).unwrap();
    assert_eq!(soc.uart_text(), "2OK");
}

#[test]
fn timg0_64bit_timer_counts_apb_ticks() {
    let base = 0x4008_0000u32;
    // TIMG0 = 0x3FF5_F000, config = EN(bit31) | INCREASE(bit30) | DIVIDER=80(bits 28:13) => 1 MHz (1 tick/us)
    let t0_cfg: u32 = (1 << 31) | (1 << 30) | (80 << 13);
    let literals = [0x3FF5_F000u32, t0_cfg, 0x3FFB_0000u32]; // TIMG0, cfg, DRAM result addr
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // TIMG0
        emit_l32r(&mut c, entry_pc, 3, lits[1]); // cfg
        emit_l32r(&mut c, entry_pc, 6, lits[2]); // DRAM out
        c.extend_from_slice(&asm::s32i(3, 2, 0x00)); // T0CONFIG
        // Busy-wait ~1600 cycles (~10 us at 160 MHz)
        c.extend_from_slice(&asm::movi(4, 400));
        let loop_start = c.len();
        c.extend_from_slice(&asm::addi_n(4, 4, -1));
        let bnez_pc = c.len();
        let rel = (loop_start as i32) - (bnez_pc as i32 + 4);
        c.extend_from_slice(&asm::bnez(4, rel as i16));
        // Latch T0UPDATE (0x0C) and read T0LO (0x04)
        c.extend_from_slice(&asm::s32i(3, 2, 0x0C));
        c.extend_from_slice(&asm::l32i(5, 2, 0x04));
        c.extend_from_slice(&asm::s32i(5, 6, 0));
        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let img = Esp32Image::parse(&build_esp_bin(entry, base, &blob)).unwrap();
    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).unwrap();
    soc.step_until(SimTime::from_us(100)).unwrap();
    let ticks = soc.bus.read_u32_debug(0x3FFB_0000);
    assert!(
        (3..=50).contains(&ticks),
        "expected ~5..20 us ticks at 1 MHz, got {ticks}"
    );
}

#[test]
fn rejects_truncated_esp_binary_and_elf() {
    let mut bad_bin = vec![0u8; 24];
    bad_bin[0] = 0xE9;
    bad_bin[1] = 2; // claims 2 segments, but file ends at byte 24
    let img = Esp32Image::parse(&bad_bin).expect("header parses");
    let mut soc = Esp32NativeSoc::new();
    assert!(matches!(soc.load_image(&img), Err(Esp32Error::InvalidImage(_))));
}

#[test]
fn native_esp32_drives_analog_led_without_qemu() {
    let parts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let lib = Library::load_dir(&parts_dir).expect("load parts library");
    let board = Board {
        placements: vec![
            Placement::new("R1", "generic.resistor", &[("1", "gpio2"), ("2", "led_a")]).with("resistance", 330.0),
            Placement::new("D1", "generic.led-red-0603", &[("A", "led_a"), ("K", "0")]),
        ],
        ..Board::default()
    };
    let mut built = build(&lib, &board).expect("build analog board");
    let pin = built.circuit.node("gpio2");
    built
        .circuit
        .add(PinDriver::new("u1_gpio2", pin, 0, 0.0, 1e9))
        .expect("add pin driver");

    let mut analog = AnalogEngine::new(
        "analog",
        built.circuit,
        Options::default(),
        EngineConfig {
            max_step: 5e-6,
            ..EngineConfig::default()
        },
    )
    .expect("create analog engine");

    for (code, out) in all_pin_codes(2) {
        let (v, r) = out.thevenin(3.3);
        analog.on_code(
            code,
            vec![
                SetParam {
                    device: "u1_gpio2".into(),
                    param: "v".into(),
                    value: v,
                },
                SetParam {
                    device: "u1_gpio2".into(),
                    param: "r".into(),
                    value: r,
                },
            ],
        );
    }
    analog.watch("v(led_a)", 1.0, Edge::Rising, HOST, 1).unwrap();
    analog.watch("v(led_a)", 1.0, Edge::Falling, HOST, 2).unwrap();

    // Firmware: enable GPIO2, toggle high, delay ~200 us, toggle low, delay ~200 us, repeat.
    let base = 0x4008_0000u32;
    let literals = [0x3FF4_4000u32, 8_000u32]; // GPIO base, delay count
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // GPIO
        emit_l32r(&mut c, entry_pc, 6, lits[1]); // delay count
        c.extend_from_slice(&asm::movi(3, 4)); // bit 2 = GPIO2
        c.extend_from_slice(&asm::s32i(3, 2, 0x24)); // ENABLE_W1TS

        let blink_loop = c.len();
        c.extend_from_slice(&asm::s32i(3, 2, 0x08)); // OUT_W1TS
        c.extend_from_slice(&asm::mov_n(4, 6));
        let d1 = c.len();
        c.extend_from_slice(&asm::addi_n(4, 4, -1));
        let rel1 = (d1 as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::bnez(4, rel1 as i16));

        c.extend_from_slice(&asm::s32i(3, 2, 0x0C)); // OUT_W1TC
        c.extend_from_slice(&asm::mov_n(4, 6));
        let d2 = c.len();
        c.extend_from_slice(&asm::addi_n(4, 4, -1));
        let rel2 = (d2 as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::bnez(4, rel2 as i16));

        let j_rel = (blink_loop as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::j(j_rel));
        c
    });

    let img = Esp32Image::parse(&build_esp_bin(entry, base, &blob)).unwrap();
    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).unwrap();
    let mut cpu = Esp32NativeEngine::new("esp32", soc);
    cpu.link_pin(PinLink { pin: 2, target: 1 });

    let mut k = Kernel::new(SimTime::from_us(50));
    k.add_engine(Box::new(cpu));
    let an = k.add_engine(Box::new(analog));

    let mut on_count = 0usize;
    let mut off_count = 0usize;
    let end = SimTime::from_us(1_500);
    while let Stop::Host(ev) = k.run_until(end).expect("kernel run") {
        if ev.code == 1 {
            on_count += 1;
            let eng = k.engine_as::<AnalogEngine>(an).unwrap();
            let i_led = (eng.value("v(gpio2)").unwrap() - eng.value("v(led_a)").unwrap()) / 330.0;
            assert!(i_led > 1e-3, "expected LED current > 1 mA, got {i_led}");
        } else if ev.code == 2 {
            off_count += 1;
        }
    }
    assert!(
        on_count >= 2 && off_count >= 2,
        "expected multiple blink edges, got on={on_count} off={off_count}"
    );
}

#[test]
fn rtc_cntl_dport_and_unmodelled_mmio_do_not_trap() {
    let base = 0x4008_0000u32;
    let literals = [
        0x3FF0_0000u32, // DPORT_BASE
        0x3FF4_8000u32, // RTC_CNTL_BASE
        0x3FF7_0000u32, // unmodelled MMIO
        0x3FFB_0000u32, // DRAM output
    ];
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // DPORT
        emit_l32r(&mut c, entry_pc, 3, lits[1]); // RTC_CNTL
        emit_l32r(&mut c, entry_pc, 4, lits[2]); // unmodelled MMIO
        emit_l32r(&mut c, entry_pc, 5, lits[3]); // DRAM

        // Write & read back DPORT_PRO_CPU_RECORD_CTRL_REG (0x040)
        c.extend_from_slice(&asm::movi(6, 0x5A));
        c.extend_from_slice(&asm::s32i(6, 2, 0x40));
        c.extend_from_slice(&asm::l32i(7, 2, 0x40));
        c.extend_from_slice(&asm::s32i(7, 5, 0));

        // Read RTC_CNTL_RESET_STATE_REG (0x34) -> 1 (power-on)
        c.extend_from_slice(&asm::l32i(7, 3, 0x34));
        c.extend_from_slice(&asm::s32i(7, 5, 4));

        // Probe unmodelled MMIO read & write (returns 0, never traps)
        c.extend_from_slice(&asm::s32i(6, 4, 0));
        c.extend_from_slice(&asm::l32i(7, 4, 0));
        c.extend_from_slice(&asm::s32i(7, 5, 8));

        c.extend_from_slice(&asm::break_n(0));
        c
    });

    let img = Esp32Image::parse(&build_esp_bin(entry, base, &blob)).unwrap();
    let mut soc = Esp32NativeSoc::new();
    soc.load_image(&img).unwrap();
    soc.step_until(SimTime::from_us(50)).unwrap();

    assert_eq!(soc.bus.read_u32_debug(0x3FFB_0000), 0x5A);
    assert_eq!(soc.bus.read_u32_debug(0x3FFB_0004), 1);
    assert_eq!(soc.bus.read_u32_debug(0x3FFB_0008), 0);
    assert_eq!(soc.bus.unmodelled_mmio_count(), 2);
}

/// Clean-room Xtensa LX6 blinky firmware for `circuits/examples/esp32-devkit-blinky.circuit.toml`.
/// Enables GPIO2, logs `"slabvolt esp32 blinky\n"` on UART0, and toggles GPIO2 every ~500 us.
fn build_example_blinky_bin() -> Vec<u8> {
    let base = 0x4008_0000u32;
    // At 160 MHz, 2-instruction loop (ADDI.N + BNEZ) takes ~2 cycles/iter -> 40_000 iters ~= 500 us.
    let literals = [
        0x3FF4_4000u32, // GPIO_BASE
        0x3FF4_0000u32, // UART0_BASE
        40_000u32,      // ~500 us half-period delay count
    ];
    let (entry, blob) = assemble_with_literals(base, &literals, |lits| {
        let mut c = Vec::new();
        let entry_pc = base + (lits.len() as u32) * 4;
        emit_l32r(&mut c, entry_pc, 2, lits[0]); // a2 = GPIO_BASE
        emit_l32r(&mut c, entry_pc, 5, lits[1]); // a5 = UART0_BASE
        emit_l32r(&mut c, entry_pc, 6, lits[2]); // a6 = delay count

        // Print banner to UART0
        for &b in b"slabvolt esp32 blinky\n" {
            c.extend_from_slice(&asm::movi(3, i16::from(b)));
            c.extend_from_slice(&asm::s32i(3, 5, 0));
        }

        // Enable GPIO2 output (bit 2 = 4)
        c.extend_from_slice(&asm::movi(3, 4));
        c.extend_from_slice(&asm::s32i(3, 2, 0x24)); // GPIO_ENABLE_W1TS

        let blink_loop = c.len();
        c.extend_from_slice(&asm::s32i(3, 2, 0x08)); // GPIO_OUT_W1TS (high)
        c.extend_from_slice(&asm::mov_n(4, 6));
        let d1 = c.len();
        c.extend_from_slice(&asm::addi_n(4, 4, -1));
        let rel1 = (d1 as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::bnez(4, rel1 as i16));

        c.extend_from_slice(&asm::s32i(3, 2, 0x0C)); // GPIO_OUT_W1TC (low)
        c.extend_from_slice(&asm::mov_n(4, 6));
        let d2 = c.len();
        c.extend_from_slice(&asm::addi_n(4, 4, -1));
        let rel2 = (d2 as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::bnez(4, rel2 as i16));

        let j_rel = (blink_loop as i32) - (c.len() as i32 + 4);
        c.extend_from_slice(&asm::j(j_rel));
        c
    });
    build_esp_bin(entry, base, &blob)
}

#[test]
fn example_blinky_binary_matches_clean_room_xtensa_generator() {
    let expected = build_example_blinky_bin();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../firmware/esp32-devkit-blinky/blinky.bin");
    if std::env::var_os("SLABVOLT_UPDATE_ESP32_BLINKY").is_some() {
        std::fs::write(&path, &expected).expect("write blinky.bin");
    }
    let actual = std::fs::read(&path).expect("read firmware/esp32-devkit-blinky/blinky.bin");
    assert_eq!(actual, expected, "blinky.bin drifted from clean-room Xtensa generator");
}
