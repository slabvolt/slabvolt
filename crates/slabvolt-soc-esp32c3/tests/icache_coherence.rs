//! The hart's decode cache must follow flash MMU remaps, cache disable,
//! cache invalidation and newly loaded code, without a `fence.i`.

use slabvolt_cpu_riscv::asm::*;
use slabvolt_cpu_riscv::trap::Exception;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size, StepOutcome, TrapCause};
use slabvolt_firmware::ElfImage;
use slabvolt_soc_esp32c3::Esp32c3;

const IROM: u32 = 0x4200_0000;
const IRAM: u32 = 0x4038_0000;
const PAGE: u32 = 64 << 10;
const MMU_TABLE: u32 = 0x600c_5000;
const ICACHE_CTRL: u32 = 0x600c_4000;
const ICACHE_SYNC_CTRL: u32 = 0x600c_4028;

fn wr(soc: &mut Esp32c3, addr: u32, v: u32) {
    soc.bus.write(addr, Size::Word, v, AccessKind::Store).unwrap();
}

fn step(soc: &mut Esp32c3) -> StepOutcome {
    soc.step_instruction()
}

/// Flash page 0 holds `addi x5, x0, 1`, page 1 holds `addi x5, x0, 2`;
/// both are followed by `jal x0, -4`. MMU entry 0 maps page 0 and the
/// cache is enabled. IRAM holds `jal x0, 0` as a landing pad.
fn soc_with_two_flash_pages() -> Esp32c3 {
    let mut soc = Esp32c3::new();
    for (page, imm) in [(0u32, 1), (1, 2)] {
        let code: Vec<u8> = [addi(5, 0, imm), jal(0, -4)]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        soc.write_flash(page * PAGE, &code);
    }
    soc.bus.cache.map(0, 0);
    soc.bus.cache.enable();
    wr(&mut soc, IRAM, jal(0, 0));
    soc.hart.set_pc(IROM);
    soc
}

/// Execute the flash instruction and the jump back, leaving the PC at the
/// flash instruction with its decode cached.
fn cache_flash_instruction(soc: &mut Esp32c3) {
    assert!(matches!(step(soc), StepOutcome::Retired { pc: IROM, .. }));
    assert_eq!(soc.hart.reg(5), 1);
    step(soc);
    assert_eq!(soc.hart.pc(), IROM);
}

#[test]
fn mmu_remap_and_icache_sync_execute_the_new_page_without_fence_i() {
    let mut soc = soc_with_two_flash_pages();
    cache_flash_instruction(&mut soc);

    // Firmware-style remap: MMU entry 0 now points at flash page 1, then
    // invalidate the cache. No fence.i.
    wr(&mut soc, MMU_TABLE, 1);
    wr(&mut soc, ICACHE_SYNC_CTRL, 1);
    step(&mut soc);
    assert_eq!(soc.hart.reg(5), 2, "stale decoded instruction from the old page");
}

#[test]
fn mmu_remap_alone_executes_the_new_page() {
    let mut soc = soc_with_two_flash_pages();
    cache_flash_instruction(&mut soc);
    wr(&mut soc, MMU_TABLE, 1);
    step(&mut soc);
    assert_eq!(soc.hart.reg(5), 2);
}

#[test]
fn disabling_the_icache_faults_instead_of_executing_from_the_decode_cache() {
    let mut soc = soc_with_two_flash_pages();
    cache_flash_instruction(&mut soc);
    wr(&mut soc, ICACHE_CTRL, 0);
    match step(&mut soc) {
        StepOutcome::Trapped {
            pc: IROM,
            cause: TrapCause::Exception(Exception::InstructionAccessFault, IROM),
            ..
        } => {}
        other => panic!("expected an instruction access fault, got {other:?}"),
    }
    assert_eq!(soc.hart.reg(5), 1);
}

#[test]
fn flash_rewrite_is_seen_after_icache_sync() {
    let mut soc = soc_with_two_flash_pages();
    cache_flash_instruction(&mut soc);
    soc.write_flash(0, &addi(5, 0, 3).to_le_bytes());
    wr(&mut soc, ICACHE_SYNC_CTRL, 1);
    step(&mut soc);
    assert_eq!(soc.hart.reg(5), 3);
}

/// Minimal ELF with one executable PT_LOAD segment at `entry`.
fn elf(entry: u32, words: &[u32]) -> Vec<u8> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut e = Vec::new();
    e.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    e.extend_from_slice(&2u16.to_le_bytes());
    e.extend_from_slice(&243u16.to_le_bytes());
    e.extend_from_slice(&1u32.to_le_bytes());
    e.extend_from_slice(&entry.to_le_bytes());
    e.extend_from_slice(&52u32.to_le_bytes());
    e.extend_from_slice(&0u32.to_le_bytes());
    e.extend_from_slice(&0u32.to_le_bytes());
    e.extend_from_slice(&52u16.to_le_bytes());
    e.extend_from_slice(&32u16.to_le_bytes());
    e.extend_from_slice(&1u16.to_le_bytes());
    e.extend_from_slice(&[0; 6]);
    e.extend_from_slice(&1u32.to_le_bytes());
    e.extend_from_slice(&84u32.to_le_bytes());
    e.extend_from_slice(&entry.to_le_bytes());
    e.extend_from_slice(&entry.to_le_bytes());
    e.extend_from_slice(&(code.len() as u32).to_le_bytes());
    e.extend_from_slice(&(code.len() as u32).to_le_bytes());
    e.extend_from_slice(&5u32.to_le_bytes());
    e.extend_from_slice(&4u32.to_le_bytes());
    e.extend_from_slice(&code);
    e
}

#[test]
fn boot_from_invalidates_the_decode_cache() {
    let mut soc = Esp32c3::new();
    wr(&mut soc, IRAM, addi(6, 0, 1));
    wr(&mut soc, IRAM + 4, jal(0, -4));
    soc.hart.set_pc(IRAM);
    step(&mut soc);
    step(&mut soc);
    assert_eq!(soc.hart.reg(6), 1);
    assert_eq!(soc.hart.pc(), IRAM);

    let img = ElfImage::parse(&elf(IRAM, &[addi(6, 0, 9), jal(0, -4)])).unwrap();
    soc.load_elf(&img).unwrap();
    step(&mut soc);
    assert_eq!(soc.hart.reg(6), 9, "boot_from left the old code decoded");
}

#[test]
fn debug_reads_do_not_pop_fifos_advance_rng_or_request_sync() {
    let mut soc = Esp32c3::new();
    soc.bus.uart0.push_rx(b"xy");
    let rng_addr = 0x6002_6000 + 0xb0;
    let fifo = 0x6000_0000;

    assert!(!soc.bus.take_sync_request(), "fresh bus has no sync request");
    for _ in 0..3 {
        assert_eq!(soc.bus.debug_read(fifo, Size::Word).unwrap() & 0xff, u32::from(b'x'));
        assert_eq!(soc.bus.debug_read(fifo, Size::Byte).unwrap(), u32::from(b'x'));
    }
    let peeked = soc.bus.debug_read(rng_addr, Size::Word).unwrap();
    assert_eq!(soc.bus.debug_read(rng_addr, Size::Word).unwrap(), peeked);
    let _ = soc.bus.debug_read(0x6000_8000, Size::Word);
    assert!(!soc.bus.take_sync_request(), "debug reads requested a sync");
    assert!(soc.bus.unmodelled().is_empty());

    // The hart still sees both bytes, and the RNG returns the peeked value first.
    assert_eq!(
        soc.bus.read(fifo, Size::Word, AccessKind::Load).unwrap() & 0xff,
        u32::from(b'x')
    );
    assert_eq!(
        soc.bus.read(fifo, Size::Word, AccessKind::Load).unwrap() & 0xff,
        u32::from(b'y')
    );
    assert_eq!(soc.bus.read(rng_addr, Size::Word, AccessKind::Load).unwrap(), peeked);
    assert_ne!(soc.bus.read(rng_addr, Size::Word, AccessKind::Load).unwrap(), peeked);
}
