//! Comprehensive unit and integration test suite for `slabvolt-cpu-xtensa`.

use crate::sreg::SpecialReg;
use crate::{
    AccessKind, B4CONST, B4CONSTU, Bus, BusError, ExceptionCause, FlatBus, HaltReason, HartConfig, Instr, Ps, RunExit,
    StepOutcome, XtensaHart, asm, decode,
};

const BASE: u32 = 0x4008_0000;
const VECBASE: u32 = 0x4008_0000;

fn run_program(code: &[u8], max_cycles: u64) -> (XtensaHart, FlatBus, RunExit) {
    let mut bus = FlatBus::new(BASE, 16 * 1024);
    let entry = BASE + 0x1000;
    bus.load_bytes(entry, code).expect("load code");
    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    let exit = hart.run(&mut bus, max_cycles);
    (hart, bus, exit)
}

#[test]
fn alu_arithmetic_and_bitwise() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 10));
    code.extend_from_slice(&asm::movi(3, 3));
    code.extend_from_slice(&asm::add(4, 2, 3)); // 13
    code.extend_from_slice(&asm::addx2(5, 2, 3)); // 23
    code.extend_from_slice(&asm::addx4(6, 2, 3)); // 43
    code.extend_from_slice(&asm::addx8(7, 2, 3)); // 83
    code.extend_from_slice(&asm::sub(8, 2, 3)); // 7
    code.extend_from_slice(&asm::subx2(9, 2, 3)); // 17
    code.extend_from_slice(&asm::subx4(10, 2, 3)); // 37
    code.extend_from_slice(&asm::subx8(11, 2, 3)); // 77
    code.extend_from_slice(&asm::addi(12, 2, -15)); // -5
    code.extend_from_slice(&asm::addmi(13, 2, 2)); // 10 + 512 = 522
    code.extend_from_slice(&asm::neg(14, 12)); // 5
    code.extend_from_slice(&asm::abs(15, 12)); // 5
    code.extend_from_slice(&asm::break_inst(0, 0));

    let (hart, _, exit) = run_program(&code, 100);
    assert_eq!(
        exit,
        RunExit::Halted {
            reason: HaltReason::Break { s: 0, t: 0 },
            cycles: 14
        }
    );
    let s = hart.state();
    assert_eq!(s.read_a(4), 13);
    assert_eq!(s.read_a(5), 23);
    assert_eq!(s.read_a(6), 43);
    assert_eq!(s.read_a(7), 83);
    assert_eq!(s.read_a(8), 7);
    assert_eq!(s.read_a(9), 17);
    assert_eq!(s.read_a(10), 37);
    assert_eq!(s.read_a(11), 77);
    assert_eq!(s.read_a(12) as i32, -5);
    assert_eq!(s.read_a(13), 522);
    assert_eq!(s.read_a(14), 5);
    assert_eq!(s.read_a(15), 5);
}

#[test]
fn alu_bitwise_minmax_condmov_ext_nsa() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 0x0F0));
    code.extend_from_slice(&asm::movi(3, 0x03C));
    code.extend_from_slice(&asm::and(4, 2, 3)); // 0x030
    code.extend_from_slice(&asm::or(5, 2, 3)); // 0x0FC
    code.extend_from_slice(&asm::xor(6, 2, 3)); // 0x0CC
    code.extend_from_slice(&asm::movi(7, -10));
    code.extend_from_slice(&asm::movi(8, 5));
    code.extend_from_slice(&asm::min(9, 7, 8)); // -10
    code.extend_from_slice(&asm::max(10, 7, 8)); // 5
    code.extend_from_slice(&asm::minu(11, 7, 8)); // 5
    code.extend_from_slice(&asm::maxu(12, 7, 8)); // -10u
    code.extend_from_slice(&asm::movi(13, 0x80));
    code.extend_from_slice(&asm::sext(13, 13, 7)); // -128
    code.extend_from_slice(&asm::extui(14, 5, 4, 4)); // 0xF
    code.extend_from_slice(&asm::nsau(15, 2)); // 24
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, exit) = run_program(&code, 100);
    assert!(matches!(exit, RunExit::Halted { .. }));
    let s = hart.state();
    assert_eq!(s.read_a(4), 0x030);
    assert_eq!(s.read_a(5), 0x0FC);
    assert_eq!(s.read_a(6), 0x0CC);
    assert_eq!(s.read_a(9) as i32, -10);
    assert_eq!(s.read_a(10), 5);
    assert_eq!(s.read_a(11), 5);
    assert_eq!(s.read_a(12), (-10i32) as u32);
    assert_eq!(s.read_a(13) as i32, -128);
    assert_eq!(s.read_a(14), 0xF);
    assert_eq!(s.read_a(15), 24);
}

#[test]
fn conditional_moves_and_nsa_edge_cases() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 111));
    code.extend_from_slice(&asm::movi(3, 222));
    code.extend_from_slice(&asm::movi(4, 0));
    code.extend_from_slice(&asm::movi(5, -1));
    code.extend_from_slice(&asm::movi(6, 7));

    code.extend_from_slice(&asm::movi(7, 0));
    code.extend_from_slice(&asm::moveqz(7, 2, 4));
    code.extend_from_slice(&asm::moveqz(7, 3, 6));

    code.extend_from_slice(&asm::movi(8, 0));
    code.extend_from_slice(&asm::movnez(8, 2, 6));
    code.extend_from_slice(&asm::movnez(8, 3, 4));

    code.extend_from_slice(&asm::movi(9, 0));
    code.extend_from_slice(&asm::movltz(9, 2, 5));
    code.extend_from_slice(&asm::movltz(9, 3, 4));

    code.extend_from_slice(&asm::movi(10, 0));
    code.extend_from_slice(&asm::movgez(10, 2, 4));
    code.extend_from_slice(&asm::movgez(10, 3, 5));

    code.extend_from_slice(&asm::nsa(11, 4)); // 31
    code.extend_from_slice(&asm::nsa(12, 5)); // 31
    code.extend_from_slice(&asm::movi(13, 1));
    code.extend_from_slice(&asm::nsa(13, 13)); // 30
    code.extend_from_slice(&asm::movi(14, -2));
    code.extend_from_slice(&asm::nsa(14, 14)); // 30
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, _) = run_program(&code, 100);
    let s = hart.state();
    assert_eq!(s.read_a(7), 111);
    assert_eq!(s.read_a(8), 111);
    assert_eq!(s.read_a(9), 111);
    assert_eq!(s.read_a(10), 111);
    assert_eq!(s.read_a(11), 31);
    assert_eq!(s.read_a(12), 31);
    assert_eq!(s.read_a(13), 30);
    assert_eq!(s.read_a(14), 30);
}

#[test]
fn multiply_divide_and_div_by_zero_trap() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, -100));
    code.extend_from_slice(&asm::movi(3, 7));
    code.extend_from_slice(&asm::mull(4, 2, 3));
    code.extend_from_slice(&asm::mul16s(5, 2, 3));
    code.extend_from_slice(&asm::mul16u(6, 3, 3));
    code.extend_from_slice(&asm::quos(7, 2, 3));
    code.extend_from_slice(&asm::rems(8, 2, 3));
    code.extend_from_slice(&asm::movi(9, 100));
    code.extend_from_slice(&asm::quou(10, 9, 3));
    code.extend_from_slice(&asm::remu(11, 9, 3));
    code.extend_from_slice(&asm::movi(12, 1));
    code.extend_from_slice(&asm::slli(12, 12, 16));
    code.extend_from_slice(&asm::muluh(13, 12, 12));
    code.extend_from_slice(&asm::movi(14, -1));
    code.extend_from_slice(&asm::movi(15, 1));
    code.extend_from_slice(&asm::mulsh(14, 14, 15));
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, _) = run_program(&code, 100);
    let s = hart.state();
    assert_eq!(s.read_a(4) as i32, -700);
    assert_eq!(s.read_a(5) as i32, -700);
    assert_eq!(s.read_a(6), 49);
    assert_eq!(s.read_a(7) as i32, -14);
    assert_eq!(s.read_a(8) as i32, -2);
    assert_eq!(s.read_a(10), 14);
    assert_eq!(s.read_a(11), 2);
    assert_eq!(s.read_a(13), 1);
    assert_eq!(s.read_a(14) as i32, -1);

    let mut div0 = Vec::new();
    div0.extend_from_slice(&asm::movi(2, 10));
    div0.extend_from_slice(&asm::movi(3, 0));
    div0.extend_from_slice(&asm::quou(4, 2, 3));
    let mut bus = FlatBus::new(BASE, 16 * 1024);
    let entry = BASE + 0x1000;
    bus.load_bytes(entry, &div0).unwrap();
    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    assert!(matches!(hart.step(&mut bus), StepOutcome::Retired { .. }));
    assert!(matches!(hart.step(&mut bus), StepOutcome::Retired { .. }));
    let trap = hart.step(&mut bus);
    assert_eq!(
        trap,
        StepOutcome::Trapped {
            cause: ExceptionCause::IntegerDivideByZero,
            cycles: 1,
        }
    );
    assert_eq!(hart.state().sr.exccause, 6);
    assert_eq!(hart.state().sr.epc[0], entry + 6);
    assert_eq!(hart.state().pc, VECBASE + 0x340);
    assert!(hart.state().ps.excm());
}

#[test]
fn shifts_sar_and_funnel_shift() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 0x123));
    code.extend_from_slice(&asm::slli(3, 2, 4));
    code.extend_from_slice(&asm::srli(4, 3, 4));
    code.extend_from_slice(&asm::movi(5, -64));
    code.extend_from_slice(&asm::srai(6, 5, 2));
    code.extend_from_slice(&asm::movi(7, 0));
    code.extend_from_slice(&asm::ssl(7));
    code.extend_from_slice(&asm::sll(8, 2));
    code.extend_from_slice(&asm::movi(7, 8));
    code.extend_from_slice(&asm::ssl(7));
    code.extend_from_slice(&asm::sll(9, 2));
    code.extend_from_slice(&asm::movi(7, 4));
    code.extend_from_slice(&asm::ssr(7));
    code.extend_from_slice(&asm::srl(10, 9));
    code.extend_from_slice(&asm::ssai(3));
    code.extend_from_slice(&asm::sra(11, 5));
    code.extend_from_slice(&asm::movi(7, 1));
    code.extend_from_slice(&asm::ssa8l(7));
    code.extend_from_slice(&asm::src(12, 2, 3));
    code.extend_from_slice(&asm::ssa8b(7));
    code.extend_from_slice(&asm::rsr(13, SpecialReg::Sar as u8));
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, _) = run_program(&code, 100);
    let s = hart.state();
    assert_eq!(s.read_a(3), 0x1230);
    assert_eq!(s.read_a(4), 0x123);
    assert_eq!(s.read_a(6) as i32, -16);
    assert_eq!(s.read_a(8), 0x123);
    assert_eq!(s.read_a(9), 0x12300);
    assert_eq!(s.read_a(10), 0x1230);
    assert_eq!(s.read_a(11) as i32, -8);
    assert_eq!(s.read_a(12), (((0x123u64 << 32) | 0x1230u64) >> 8) as u32);
    assert_eq!(s.read_a(13), 24);
}

#[test]
fn loads_stores_l32r_and_s32c1i() {
    let mut bus = FlatBus::new(BASE, 16 * 1024);
    let lit_addr = BASE + 0x0FF8;
    let data_addr = BASE + 0x2000;
    let entry = BASE + 0x1000;

    bus.store_u32(lit_addr, data_addr).unwrap();
    bus.store_u32(lit_addr + 4, 0xCAFE_BABE).unwrap();

    let litbase_page = BASE + 0x3000;
    bus.store_u32(litbase_page - 4, 0xDEAD_BEEF).unwrap();

    let mut code = Vec::new();
    code.extend_from_slice(&asm::l32r_pc(2, entry, lit_addr));
    code.extend_from_slice(&asm::l32r_pc(3, entry + 3, lit_addr + 4));
    code.extend_from_slice(&asm::s32i(3, 2, 0));
    code.extend_from_slice(&asm::l32i(4, 2, 0));
    code.extend_from_slice(&asm::l16ui(5, 2, 0));
    code.extend_from_slice(&asm::l16si(6, 2, 0));
    code.extend_from_slice(&asm::l8ui(7, 2, 1));
    code.extend_from_slice(&asm::movi(8, 0x55));
    code.extend_from_slice(&asm::s8i(8, 2, 4));
    code.extend_from_slice(&asm::l8ui(9, 2, 4));
    code.extend_from_slice(&asm::movi(8, 0x123));
    code.extend_from_slice(&asm::s16i(8, 2, 6));
    code.extend_from_slice(&asm::l16ui(10, 2, 6));

    // S32C1I match
    code.extend_from_slice(&asm::wsr(3, SpecialReg::Scompare1 as u8));
    code.extend_from_slice(&asm::mov_n(11, 8));
    code.extend_from_slice(&asm::s32c1i(11, 2, 0));
    code.extend_from_slice(&asm::l32i(12, 2, 0));

    // S32C1I mismatch
    code.extend_from_slice(&asm::movi(13, 0x777));
    code.extend_from_slice(&asm::s32c1i(13, 2, 0));
    code.extend_from_slice(&asm::l32i(14, 2, 0));

    // LITBASE-relative L32R
    code.extend_from_slice(&asm::addmi(15, 2, 0x10));
    code.extend_from_slice(&asm::addi(15, 15, 1));
    code.extend_from_slice(&asm::wsr(15, SpecialReg::Litbase as u8));
    code.extend_from_slice(&asm::l32r(15, 0xFFFF));
    code.extend_from_slice(&asm::break_n(0));

    bus.load_bytes(entry, &code).unwrap();
    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    let exit = hart.run(&mut bus, 200);
    assert!(matches!(exit, RunExit::Halted { .. }));
    let s = hart.state();
    assert_eq!(s.read_a(4), 0xCAFE_BABE);
    assert_eq!(s.read_a(5), 0xBABE);
    assert_eq!(s.read_a(6), 0xFFFF_BABE);
    assert_eq!(s.read_a(7), 0xBA);
    assert_eq!(s.read_a(9), 0x55);
    assert_eq!(s.read_a(10), 0x123);
    assert_eq!(s.read_a(11), 0xCAFE_BABE);
    assert_eq!(s.read_a(12), 0x123);
    assert_eq!(s.read_a(13), 0x123);
    assert_eq!(s.read_a(14), 0x123);
    assert_eq!(s.read_a(15), 0xDEAD_BEEF);
}

#[test]
fn branches_and_b4const_tables() {
    for idx in 0..16u8 {
        assert_eq!(
            decode(asm::beqi(2, idx, 4)).instr,
            Instr::Beqi {
                s: 2,
                imm: B4CONST[usize::from(idx)],
                offset: 4,
            }
        );
        assert_eq!(
            decode(asm::bltui(2, idx, 4)).instr,
            Instr::Bltui {
                s: 2,
                imm: B4CONSTU[usize::from(idx)],
                offset: 4,
            }
        );
    }

    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, -1));
    code.extend_from_slice(&asm::movi(3, 0));
    code.extend_from_slice(&asm::beqi(2, 0, 2));
    code.extend_from_slice(&asm::movi(3, 99));
    code.extend_from_slice(&asm::bltui(3, 0, 2));
    code.extend_from_slice(&asm::movi(3, 88));
    code.extend_from_slice(&asm::movi(4, 1));
    code.extend_from_slice(&asm::slli(4, 4, 17));
    code.extend_from_slice(&asm::bbsi(4, 17, 2));
    code.extend_from_slice(&asm::movi(3, 77));
    code.extend_from_slice(&asm::bbci(4, 16, 2));
    code.extend_from_slice(&asm::movi(3, 66));
    code.extend_from_slice(&asm::movi(5, 0x0F));
    code.extend_from_slice(&asm::movi(6, 0x05));
    code.extend_from_slice(&asm::ball(5, 6, 2));
    code.extend_from_slice(&asm::movi(3, 55));
    code.extend_from_slice(&asm::movi(7, 0xF0));
    code.extend_from_slice(&asm::bnone(5, 7, 2));
    code.extend_from_slice(&asm::movi(3, 44));
    code.extend_from_slice(&asm::movi(3, 42));
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, _) = run_program(&code, 100);
    assert_eq!(hart.state().read_a(3), 42);
}

#[test]
fn code_density_narrow_instructions() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi_n(2, -32));
    code.extend_from_slice(&asm::movi_n(3, -1));
    code.extend_from_slice(&asm::movi_n(4, 0));
    code.extend_from_slice(&asm::movi_n(5, 95));
    code.extend_from_slice(&asm::add_n(6, 2, 5));
    code.extend_from_slice(&asm::addi_n(7, 6, -1));
    code.extend_from_slice(&asm::addi_n(8, 7, 15));
    code.extend_from_slice(&asm::mov_n(9, 8));
    code.extend_from_slice(&asm::nop_n());
    code.extend_from_slice(&asm::beqz_n(4, 0));
    code.extend_from_slice(&asm::movi_n(9, 1));
    code.extend_from_slice(&asm::bnez_n(9, 0));
    code.extend_from_slice(&asm::movi_n(9, 2));
    code.extend_from_slice(&asm::break_n(3));

    let (hart, _, exit) = run_program(&code, 100);
    assert_eq!(
        exit,
        RunExit::Halted {
            reason: HaltReason::Break { s: 3, t: 0 },
            cycles: 11
        }
    );
    let s = hart.state();
    assert_eq!(s.read_a(2) as i32, -32);
    assert_eq!(s.read_a(3) as i32, -1);
    assert_eq!(s.read_a(4), 0);
    assert_eq!(s.read_a(5), 95);
    assert_eq!(s.read_a(6), 63);
    assert_eq!(s.read_a(7), 62);
    assert_eq!(s.read_a(8), 77);
    assert_eq!(s.read_a(9), 77);
}

#[test]
fn zero_overhead_loops_mixed_16_and_24_bit() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 10));
    code.extend_from_slice(&asm::movi(3, 0));
    code.extend_from_slice(&asm::movi(4, 1));
    code.extend_from_slice(&asm::loop_inst(2, 4));
    code.extend_from_slice(&asm::add(3, 3, 4));
    code.extend_from_slice(&asm::addi_n(4, 4, 1));
    code.extend_from_slice(&asm::movi(5, 0));
    code.extend_from_slice(&asm::loopnez(5, 2));
    code.extend_from_slice(&asm::addi(3, 3, 100));
    code.extend_from_slice(&asm::movi(6, -3));
    code.extend_from_slice(&asm::loopgtz(6, 2));
    code.extend_from_slice(&asm::addi(3, 3, 100));
    code.extend_from_slice(&asm::break_n(0));

    let (hart, _, exit) = run_program(&code, 200);
    assert!(matches!(exit, RunExit::Halted { .. }));
    assert_eq!(hart.state().read_a(3), 55);
    assert_eq!(hart.state().read_a(4), 11);
}

#[test]
fn windowed_abi_calls_and_overflow_underflow_traps() {
    // Full WindowOverflow8 (VECBASE+0x080) and WindowUnderflow8 (VECBASE+0x0C0)
    // handler pair with recursive sum_to(10) recursing > 8 CALL8 panes deep.
    let mut bus = FlatBus::new(BASE, 16 * 1024);

    // WindowOverflow8: spill a0..a7 to [a9 - 32 .. a9 - 4], then rfwo.
    let mut ovf8 = Vec::new();
    ovf8.extend_from_slice(&asm::addi(9, 9, -32));
    for reg in 0..8u8 {
        ovf8.extend_from_slice(&asm::s32i(reg, 9, u16::from(reg) * 4));
    }
    ovf8.extend_from_slice(&asm::addi(9, 9, 32));
    ovf8.extend_from_slice(&asm::rfwo());
    bus.load_bytes(VECBASE + 0x080, &ovf8).unwrap();

    // WindowUnderflow8: fill a0..a7 from [a9 - 32 .. a9 - 4], then rfwu.
    let mut und8 = Vec::new();
    und8.extend_from_slice(&asm::addi(9, 9, -32));
    for reg in 0..8u8 {
        und8.extend_from_slice(&asm::l32i(reg, 9, u16::from(reg) * 4));
    }
    und8.extend_from_slice(&asm::addi(9, 9, 32));
    und8.extend_from_slice(&asm::rfwu());
    bus.load_bytes(VECBASE + 0x0C0, &und8).unwrap();

    let fn_addr = BASE + 0x1100;
    let mut func = Vec::new();
    func.extend_from_slice(&asm::entry(1, 48));
    func.extend_from_slice(&asm::beqz(2, 8));
    func.extend_from_slice(&asm::addi(10, 2, -1));
    func.extend_from_slice(&asm::call8(-3));
    func.extend_from_slice(&asm::add(2, 2, 10));
    func.extend_from_slice(&asm::retw_n());
    bus.load_bytes(fn_addr, &func).unwrap();

    let main_addr = BASE + 0x1000;
    let mut main = Vec::new();
    main.extend_from_slice(&asm::movi(10, 10));
    main.extend_from_slice(&asm::call8(63));
    main.extend_from_slice(&asm::break_n(0));
    bus.load_bytes(main_addr, &main).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: main_addr,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    hart.state_mut().write_a(1, BASE + 15 * 1024);

    let mut ovf_count = 0u32;
    let mut und_count = 0u32;
    for _ in 0..5000 {
        match hart.step(&mut bus) {
            StepOutcome::Trapped {
                cause: ExceptionCause::WindowOverflow8,
                ..
            } => ovf_count += 1,
            StepOutcome::Trapped {
                cause: ExceptionCause::WindowUnderflow8,
                ..
            } => und_count += 1,
            StepOutcome::Halted(_) => break,
            StepOutcome::Retired { .. } => {}
            other => panic!("unexpected step outcome: {other:?}"),
        }
    }
    assert!(hart.halted().is_some(), "program should have halted");
    assert_eq!(hart.state().read_a(10), 55, "sum_to(10) == 55");
    assert!(ovf_count >= 3, "expected WindowOverflow8 spills, got {ovf_count}");
    assert!(und_count >= 3, "expected WindowUnderflow8 fills, got {und_count}");
}

#[test]
fn special_regs_rsil_syscall_and_timer_interrupt_waiti() {
    let mut bus = FlatBus::new(BASE, 16 * 1024);
    let entry = BASE + 0x1000;

    let mut handler = Vec::new();
    handler.extend_from_slice(&asm::rsr(6, SpecialReg::Exccause as u8));
    handler.extend_from_slice(&asm::bnei(6, 1, 14));
    handler.extend_from_slice(&asm::rsr(7, SpecialReg::Epc1 as u8));
    handler.extend_from_slice(&asm::addi(7, 7, 3));
    handler.extend_from_slice(&asm::wsr(7, SpecialReg::Epc1 as u8));
    handler.extend_from_slice(&asm::movi(7, 0xAA));
    handler.extend_from_slice(&asm::rfe());
    // Timer interrupt path
    handler.extend_from_slice(&asm::movi(8, 0));
    handler.extend_from_slice(&asm::wsr(8, SpecialReg::Ccompare0 as u8));
    handler.extend_from_slice(&asm::movi(8, 0xBB));
    handler.extend_from_slice(&asm::rfe());
    bus.load_bytes(VECBASE + 0x340, &handler).unwrap();

    let mut main = Vec::new();
    main.extend_from_slice(&asm::movi(2, 0x123));
    main.extend_from_slice(&asm::wsr(2, SpecialReg::Misc0 as u8));
    main.extend_from_slice(&asm::movi(3, 0x456));
    main.extend_from_slice(&asm::xsr(3, SpecialReg::Misc0 as u8));
    main.extend_from_slice(&asm::rsr(4, SpecialReg::Misc0 as u8));
    main.extend_from_slice(&asm::rsil(5, 3));
    main.extend_from_slice(&asm::syscall());
    main.extend_from_slice(&asm::rsr(9, SpecialReg::Ccount as u8));
    main.extend_from_slice(&asm::addi(9, 9, 10));
    main.extend_from_slice(&asm::wsr(9, SpecialReg::Ccompare0 as u8));
    main.extend_from_slice(&asm::movi(9, 1 << 6));
    main.extend_from_slice(&asm::wsr(9, SpecialReg::Intenable as u8));
    main.extend_from_slice(&asm::waiti(0));
    main.extend_from_slice(&asm::break_n(0));
    bus.load_bytes(entry, &main).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });

    let mut woke = false;
    for _ in 0..200 {
        match hart.step(&mut bus) {
            StepOutcome::Waiting { .. } => woke = true,
            StepOutcome::Halted(_) => break,
            _ => {}
        }
    }
    assert!(woke, "hart should have entered WAITI before timer fired");
    assert!(
        hart.halted().is_some(),
        "hart should have resumed after timer ISR and halted"
    );
    let s = hart.state();
    assert_eq!(s.read_a(3), 0x123);
    assert_eq!(s.read_a(4), 0x456);
    assert_eq!(Ps(s.read_a(5)).intlevel(), 0);
    assert_eq!(s.read_a(7), 0xAA, "SYSCALL handler ran");
    assert_eq!(s.read_a(8), 0xBB, "Timer0 ISR ran");
}

struct GpioBus {
    ram: FlatBus,
    gpio_out_addr: u32,
    gpio_out: u32,
    writes: Vec<u32>,
}

impl Bus for GpioBus {
    fn read8(&mut self, addr: u32, kind: AccessKind) -> Result<u8, BusError> {
        if addr >= self.gpio_out_addr && addr < self.gpio_out_addr + 4 {
            let shift = (addr - self.gpio_out_addr) * 8;
            return Ok(((self.gpio_out >> shift) & 0xFF) as u8);
        }
        self.ram.read8(addr, kind)
    }

    fn write8(&mut self, addr: u32, value: u8, kind: AccessKind) -> Result<(), BusError> {
        self.ram.write8(addr, value, kind)
    }

    fn read32(&mut self, addr: u32, kind: AccessKind) -> Result<u32, BusError> {
        if addr == self.gpio_out_addr {
            return Ok(self.gpio_out);
        }
        self.ram.read32(addr, kind)
    }

    fn write32(&mut self, addr: u32, value: u32, kind: AccessKind) -> Result<(), BusError> {
        if addr == self.gpio_out_addr {
            self.gpio_out = value;
            self.writes.push(value);
            return Ok(());
        }
        self.ram.write32(addr, value, kind)
    }
}

#[test]
fn end_to_end_gpio_toggle_with_l32r_and_zero_overhead_loop() {
    let gpio_addr = 0x3FF4_4004;
    let mut bus = GpioBus {
        ram: FlatBus::new(BASE, 8192),
        gpio_out_addr: gpio_addr,
        gpio_out: 0,
        writes: Vec::new(),
    };

    let lit_addr = BASE + 0x0100;
    let entry = BASE + 0x0200;
    bus.ram.store_u32(lit_addr, gpio_addr).unwrap();
    bus.ram.store_u32(lit_addr + 4, 1 << 2).unwrap();

    let mut code = Vec::new();
    code.extend_from_slice(&asm::l32r_pc(2, entry, lit_addr));
    code.extend_from_slice(&asm::l32r_pc(3, entry + 3, lit_addr + 4));
    code.extend_from_slice(&asm::movi_n(4, 0));
    code.extend_from_slice(&asm::movi_n(5, 6));
    code.extend_from_slice(&asm::loopnez(5, 4));
    code.extend_from_slice(&asm::xor(4, 4, 3));
    code.extend_from_slice(&asm::s32i_n(4, 2, 0));
    code.extend_from_slice(&asm::break_n(0));
    bus.ram.load_bytes(entry, &code).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    let exit = hart.run(&mut bus, 200);
    assert!(matches!(exit, RunExit::Halted { .. }));
    assert_eq!(bus.writes, vec![4, 0, 4, 0, 4, 0]);
}

#[test]
fn alignment_fault_and_rotw() {
    let mut code = Vec::new();
    code.extend_from_slice(&asm::movi(2, 1));
    code.extend_from_slice(&asm::l32i(3, 2, 0));
    let mut bus = FlatBus::new(BASE, 8192);
    let entry = BASE + 0x1000;
    bus.load_bytes(entry, &code).unwrap();
    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    assert!(matches!(hart.step(&mut bus), StepOutcome::Retired { .. }));
    let trap = hart.step(&mut bus);
    assert_eq!(
        trap,
        StepOutcome::Trapped {
            cause: ExceptionCause::LoadStoreAlignment,
            cycles: 1,
        }
    );
    assert_eq!(hart.state().sr.exccause, 9);
    assert_eq!(hart.state().sr.excvaddr, 1);

    let mut rot_code = Vec::new();
    rot_code.extend_from_slice(&asm::rotw(3));
    rot_code.extend_from_slice(&asm::rotw(-5));
    rot_code.extend_from_slice(&asm::break_n(0));
    let (rot_hart, _, _) = run_program(&rot_code, 50);
    assert_eq!(rot_hart.state().window_base, 14);
}

#[test]
fn call0_call4_call12_indirect_calls_and_jumps() {
    let mut bus = FlatBus::new(BASE, 16 * 1024);

    // Helper 1 (CALL0 target at BASE + 0x1100): a2 += 10, RET
    let fn0 = BASE + 0x1100;
    let mut c0 = Vec::new();
    c0.extend_from_slice(&asm::addi(2, 2, 10));
    c0.extend_from_slice(&asm::ret());
    bus.load_bytes(fn0, &c0).unwrap();

    // Helper 2 (CALL4 target at BASE + 0x1120): ENTRY a1, 16; a2 += 20; RETW
    let fn4 = BASE + 0x1120;
    let mut c4 = Vec::new();
    c4.extend_from_slice(&asm::entry(1, 16));
    c4.extend_from_slice(&asm::addi(2, 2, 20));
    c4.extend_from_slice(&asm::retw());
    bus.load_bytes(fn4, &c4).unwrap();

    // Helper 3 (CALL12 target at BASE + 0x1140): ENTRY a1, 16; a2 += 30; RETW.N
    let fn12 = BASE + 0x1140;
    let mut c12 = Vec::new();
    c12.extend_from_slice(&asm::entry(1, 16));
    c12.extend_from_slice(&asm::addi(2, 2, 30));
    c12.extend_from_slice(&asm::retw_n());
    bus.load_bytes(fn12, &c12).unwrap();

    // Main at BASE + 0x1000:
    //   movi a2, 5
    //   call0 fn0         -> a2 = 15
    //   mov.n a6, a2      -> pass 15 as arg to CALL4
    //   call4 fn4         -> a6 = 35
    //   mov.n a14, a6     -> pass 35 as arg to CALL12
    //   call12 fn12       -> a14 = 65
    //   j +2              -> skip next 3-byte movi
    //   movi a14, 0       -> skipped
    //   memw; isync; dsync; rsync; esync; extw; nop
    //   break.n 0
    let main_addr = BASE + 0x1000;
    let mut main = Vec::new();
    main.extend_from_slice(&asm::movi(2, 5)); // +0 (3)
    // +3: call0 fn0 (+0x100): (pc & !3)=0x1000, target=0x1100 -> offset = (0x100 - 4)/4 = 63
    main.extend_from_slice(&asm::call0(63)); // +3 (3)
    main.extend_from_slice(&asm::mov_n(6, 2)); // +6 (2)
    // +8: call4 fn4 (+0x120): (pc & !3)=0x1008, target=0x1120 -> offset = (0x118 - 4)/4 = 69
    main.extend_from_slice(&asm::call4(69)); // +8 (3)
    main.extend_from_slice(&asm::mov_n(14, 6)); // +11 (2)
    // +13: call12 fn12 (+0x140): (pc & !3)=0x100C, target=0x1140 -> offset = (0x134 - 4)/4 = 76
    main.extend_from_slice(&asm::call12(76)); // +13 (3)
    main.extend_from_slice(&asm::j(2)); // +16 (3) -> target = +16 + 2 + 4 = +22
    main.extend_from_slice(&asm::movi(14, 0)); // +19 (3) skipped
    main.extend_from_slice(&asm::memw());
    main.extend_from_slice(&asm::isync());
    main.extend_from_slice(&asm::dsync());
    main.extend_from_slice(&asm::rsync());
    main.extend_from_slice(&asm::esync());
    main.extend_from_slice(&asm::extw());
    main.extend_from_slice(&asm::nop());
    main.extend_from_slice(&asm::break_n(0));
    bus.load_bytes(main_addr, &main).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: main_addr,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    hart.state_mut().write_a(1, BASE + 15 * 1024);
    let exit = hart.run(&mut bus, 200);
    assert!(matches!(exit, RunExit::Halted { .. }));
    assert_eq!(hart.state().read_a(14), 65);
}

#[test]
fn signed_division_min_by_neg_one_wraps_and_ill_traps() {
    let mut bus = FlatBus::new(BASE, 8192);
    let entry = BASE + 0x1000;
    let mut code = Vec::new();
    // a2 = i32::MIN (1 << 31), a3 = -1
    code.extend_from_slice(&asm::movi(2, 1));
    code.extend_from_slice(&asm::slli(2, 2, 31));
    code.extend_from_slice(&asm::movi(3, -1));
    code.extend_from_slice(&asm::quos(4, 2, 3)); // wraps to i32::MIN
    code.extend_from_slice(&asm::rems(5, 2, 3)); // 0
    code.extend_from_slice(&asm::ill()); // traps IllegalInstruction
    bus.load_bytes(entry, &code).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    for _ in 0..5 {
        assert!(matches!(hart.step(&mut bus), StepOutcome::Retired { .. }));
    }
    assert_eq!(hart.state().read_a(4), 0x8000_0000);
    assert_eq!(hart.state().read_a(5), 0);
    let trap = hart.step(&mut bus);
    assert_eq!(
        trap,
        StepOutcome::Trapped {
            cause: ExceptionCause::IllegalInstruction,
            cycles: 1,
        }
    );
    assert_eq!(hart.state().sr.exccause, 0);
}

#[test]
fn remaining_branches_and_indirect_calls() {
    let mut bus = FlatBus::new(BASE, 8192);
    let fn_addr = BASE + 0x1100;
    let mut helper = Vec::new();
    helper.extend_from_slice(&asm::entry(1, 16));
    helper.extend_from_slice(&asm::addi_n(2, 2, 1));
    helper.extend_from_slice(&asm::retw_n());
    bus.load_bytes(fn_addr, &helper).unwrap();

    let lit_addr = BASE + 0x0FF8;
    bus.store_u32(lit_addr, fn_addr).unwrap();

    let entry = BASE + 0x1000;
    let mut code = Vec::new();
    code.extend_from_slice(&asm::l32r_pc(5, entry, lit_addr)); // a5 = fn_addr
    code.extend_from_slice(&asm::movi_n(6, 41));
    code.extend_from_slice(&asm::callx4(5)); // a6 = 42
    // Test BNE, BLT, BGE, BLTU, BGEU, BANY, BNALL, BBC, BBS, BNEZ, BLTZ, BGEZ
    code.extend_from_slice(&asm::movi(2, -5));
    code.extend_from_slice(&asm::movi(3, 5));
    code.extend_from_slice(&asm::blt(2, 3, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bge(3, 2, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bltu(3, 2, 2)); // 5u < (-5)u
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bgeu(2, 3, 2)); // (-5)u >= 5u
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bltz(2, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bgez(3, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bnez(3, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::movi(4, 2)); // bit 2 of 5 (0b101) is 1
    code.extend_from_slice(&asm::bbs(3, 4, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::movi(4, 1)); // bit 1 of 5 (0b101) is 0
    code.extend_from_slice(&asm::bbc(3, 4, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::bany(3, 3, 2));
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::movi(4, 0xF));
    code.extend_from_slice(&asm::bnall(3, 4, 2)); // not all bits of 0xF are in 5
    code.extend_from_slice(&asm::movi(6, 0)); // skipped
    code.extend_from_slice(&asm::break_n(0));
    bus.load_bytes(entry, &code).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: entry,
        vecbase: VECBASE,
        ..HartConfig::default()
    });
    hart.state_mut().write_a(1, BASE + 7 * 1024);
    let exit = hart.run(&mut bus, 200);
    assert!(matches!(exit, RunExit::Halted { .. }));
    assert_eq!(hart.state().read_a(6), 42);
}

#[test]
fn clamps_signed_values_to_range() {
    let mut prog = Vec::new();
    // a2 = 500, a3 = -500, a4 = 100
    prog.extend_from_slice(&asm::movi(2, 500));
    prog.extend_from_slice(&asm::movi(3, -500));
    prog.extend_from_slice(&asm::movi(4, 100));
    // CLAMPS bit=8 => [-256, 255]
    prog.extend_from_slice(&asm::clamps(5, 2, 8));
    prog.extend_from_slice(&asm::clamps(6, 3, 8));
    prog.extend_from_slice(&asm::clamps(7, 4, 8));
    prog.extend_from_slice(&asm::break_n(0));
    let (hart, _, _) = run_program(&prog, 100);
    assert_eq!(hart.state().read_a(5) as i32, 255);
    assert_eq!(hart.state().read_a(6) as i32, -256);
    assert_eq!(hart.state().read_a(7) as i32, 100);
}

#[test]
fn excw_executes_as_sync_barrier() {
    let mut prog = Vec::new();
    prog.extend_from_slice(&asm::movi(2, 77));
    prog.extend_from_slice(&asm::excw());
    prog.extend_from_slice(&asm::addi_n(2, 2, 1));
    prog.extend_from_slice(&asm::break_n(0));
    let (hart, _, _) = run_program(&prog, 100);
    assert_eq!(hart.state().read_a(2), 78);
}

#[test]
fn rfi_restores_pc_and_ps_from_high_priority_level() {
    let mut bus = FlatBus::new(BASE, 4096);
    let mut prog = Vec::new();
    // Entry at BASE: RFI 2 -> jumps to EPC2 (BASE + 0x40) and restores PS from EPS2
    prog.extend_from_slice(&asm::rfi(2));
    bus.load_bytes(BASE, &prog).unwrap();

    let mut target = Vec::new();
    target.extend_from_slice(&asm::movi(2, 99));
    target.extend_from_slice(&asm::break_n(0));
    bus.load_bytes(BASE + 0x40, &target).unwrap();

    let mut hart = XtensaHart::new(HartConfig {
        reset_pc: BASE,
        ..HartConfig::default()
    });
    hart.state_mut().sr.epc[1] = BASE + 0x40; // EPC2
    hart.state_mut().sr.eps[0] = Ps::WOE_BIT | Ps::UM_BIT | 1; // EPS2 (intlevel=1)
    hart.state_mut().ps = Ps(Ps::WOE_BIT | Ps::UM_BIT | 2);

    assert!(matches!(hart.run(&mut bus, 100), RunExit::Halted { .. }));
    assert_eq!(hart.state().read_a(2), 99);
    assert_eq!(hart.state().ps.intlevel(), 1);
}

#[test]
fn clear_interrupt_clears_pending_bit() {
    let mut hart = XtensaHart::new(HartConfig::default());
    hart.raise_interrupt(7);
    assert_eq!(hart.state().sr.interrupt & (1 << 7), 1 << 7);
    hart.clear_interrupt(7);
    assert_eq!(hart.state().sr.interrupt & (1 << 7), 0);
}
