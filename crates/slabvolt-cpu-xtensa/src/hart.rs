//! Xtensa LX6 hart execution engine.

use crate::bus::{AccessKind, Bus};
use crate::decode::{Instr, decode, is_narrow};
use crate::sreg::Ps;
use crate::state::XtensaState;
use crate::trap::{BreakAction, ExceptionCause, HaltReason, RunExit, StepOutcome};

/// Configuration for [`XtensaHart`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HartConfig {
    /// Initial program counter after reset.
    pub reset_pc: u32,
    /// Initial `VECBASE` address (1024-byte aligned).
    pub vecbase: u32,
    /// Processor ID (`PRID`, 0 for PRO_CPU, 1 for APP_CPU on ESP32).
    pub prid: u32,
    /// Initial `PS` value (defaults to `WOE=1, UM=1, EXCM=0, INTLEVEL=0`).
    pub initial_ps: Ps,
    /// Behavior when executing `BREAK` or `BREAK.N`.
    pub break_action: BreakAction,
    /// Interrupt bit numbers for `CCOMPARE0..2` (ESP32 defaults: 6, 15, 16).
    pub timer_int_bits: [u8; 3],
}

impl Default for HartConfig {
    fn default() -> Self {
        Self {
            reset_pc: 0x4000_0400,
            vecbase: 0x4000_0000,
            prid: 0,
            initial_ps: Ps(Ps::WOE_BIT | Ps::UM_BIT),
            break_action: BreakAction::Halt,
            timer_int_bits: [6, 15, 16],
        }
    }
}

/// Clean-room Xtensa LX6 CPU core.
#[derive(Debug, Clone)]
pub struct XtensaHart {
    state: XtensaState,
    config: HartConfig,
    waiting: bool,
    halted: Option<HaltReason>,
    total_cycles: u64,
}

impl XtensaHart {
    /// Create a new hart initialized with `config`.
    #[must_use]
    pub fn new(config: HartConfig) -> Self {
        let mut state = XtensaState::new(config.reset_pc);
        state.ps = config.initial_ps;
        state.sr.vecbase = config.vecbase & 0xFFFF_FC00;
        state.sr.prid = config.prid;
        Self {
            state,
            config,
            waiting: false,
            halted: None,
            total_cycles: 0,
        }
    }

    /// Borrow the architectural CPU state.
    #[must_use]
    pub const fn state(&self) -> &XtensaState {
        &self.state
    }

    /// Mutably borrow the architectural CPU state.
    pub fn state_mut(&mut self) -> &mut XtensaState {
        &mut self.state
    }

    /// Total clock cycles executed since creation/reset.
    #[must_use]
    pub const fn total_cycles(&self) -> u64 {
        self.total_cycles
    }

    /// Returns `true` if the hart is currently parked in `WAITI`.
    #[must_use]
    pub const fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// Returns the halt reason if the hart has halted.
    #[must_use]
    pub const fn halted(&self) -> Option<HaltReason> {
        self.halted
    }

    /// Clear a previous halt so execution can resume.
    pub fn clear_halt(&mut self) {
        self.halted = None;
    }

    /// Assert an external interrupt bit (`0..32`) in `INTERRUPT`.
    pub fn raise_interrupt(&mut self, bit: u8) {
        if bit < 32 {
            self.state.sr.interrupt |= 1u32 << bit;
        }
    }

    /// De-assert an external interrupt bit (`0..32`) in `INTERRUPT`.
    pub fn clear_interrupt(&mut self, bit: u8) {
        if bit < 32 {
            self.state.sr.interrupt &= !(1u32 << bit);
        }
    }

    /// Execute one instruction (or take a pending interrupt / idle wait cycle).
    pub fn step<B: Bus>(&mut self, bus: &mut B) -> StepOutcome {
        if let Some(reason) = self.halted {
            return StepOutcome::Halted(reason);
        }

        // Check for pending enabled Level-1 interrupts before fetching.
        if self.has_pending_level1_interrupt() {
            self.waiting = false;
            let pc = self.state.pc;
            self.take_general_exception(ExceptionCause::Level1Interrupt, pc, None);
            self.advance_cycles(1);
            return StepOutcome::Trapped {
                cause: ExceptionCause::Level1Interrupt,
                cycles: 1,
            };
        }

        if self.waiting {
            self.advance_cycles(1);
            return StepOutcome::Waiting { cycles: 1 };
        }

        let pc = self.state.pc;

        // Fetch byte 0 to determine 16-bit vs 24-bit instruction length.
        let b0 = match bus.fetch8(pc) {
            Ok(b) => b,
            Err(err) => {
                self.take_general_exception(ExceptionCause::InstructionFetchError, pc, Some(err.addr));
                self.advance_cycles(1);
                return StepOutcome::Trapped {
                    cause: ExceptionCause::InstructionFetchError,
                    cycles: 1,
                };
            }
        };
        let b1 = match bus.fetch8(pc.wrapping_add(1)) {
            Ok(b) => b,
            Err(err) => {
                self.take_general_exception(ExceptionCause::InstructionFetchError, pc, Some(err.addr));
                self.advance_cycles(1);
                return StepOutcome::Trapped {
                    cause: ExceptionCause::InstructionFetchError,
                    cycles: 1,
                };
            }
        };
        let b2 = if is_narrow(b0) {
            0
        } else {
            match bus.fetch8(pc.wrapping_add(2)) {
                Ok(b) => b,
                Err(err) => {
                    self.take_general_exception(ExceptionCause::InstructionFetchError, pc, Some(err.addr));
                    self.advance_cycles(1);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::InstructionFetchError,
                        cycles: 1,
                    };
                }
            }
        };

        let decoded = decode([b0, b1, b2]);

        // Pre-execution window overflow check for any register >= a4.
        let max_reg = max_reg_accessed(decoded.instr);
        if let Some(cause) = self.state.check_window_overflow(max_reg) {
            self.take_window_overflow(cause, pc);
            self.advance_cycles(1);
            return StepOutcome::Trapped { cause, cycles: 1 };
        }

        let outcome = self.execute(bus, decoded.instr, pc, u32::from(decoded.len));
        match outcome {
            StepOutcome::Retired { cycles } | StepOutcome::Waiting { cycles } | StepOutcome::Trapped { cycles, .. } => {
                self.advance_cycles(cycles);
            }
            StepOutcome::Halted(_) => {}
        }
        outcome
    }

    /// Run until `max_cycles` are consumed, the hart halts, or enters `WAITI` with no pending interrupt.
    pub fn run<B: Bus>(&mut self, bus: &mut B, max_cycles: u64) -> RunExit {
        let mut ran = 0u64;
        while ran < max_cycles {
            match self.step(bus) {
                StepOutcome::Retired { cycles } | StepOutcome::Trapped { cycles, .. } => {
                    ran = ran.saturating_add(u64::from(cycles));
                }
                StepOutcome::Waiting { cycles } => {
                    ran = ran.saturating_add(u64::from(cycles));
                    if !self.has_pending_level1_interrupt() {
                        return RunExit::Waiting { cycles: ran };
                    }
                }
                StepOutcome::Halted(reason) => {
                    return RunExit::Halted { reason, cycles: ran };
                }
            }
        }
        RunExit::BudgetExhausted { cycles: ran }
    }

    fn has_pending_level1_interrupt(&self) -> bool {
        !self.state.ps.excm()
            && self.state.ps.intlevel() == 0
            && (self.state.sr.interrupt & self.state.sr.intenable) != 0
    }

    fn advance_cycles(&mut self, cycles: u32) {
        if cycles == 0 {
            return;
        }
        self.total_cycles = self.total_cycles.saturating_add(u64::from(cycles));
        let new_ccount = self.state.sr.ccount.wrapping_add(cycles);
        self.state.sr.ccount = new_ccount;

        for (i, &bit) in self.config.timer_int_bits.iter().enumerate() {
            if bit < 32 {
                let cmp = self.state.sr.ccompare[i];
                if new_ccount.wrapping_sub(cmp) < cycles {
                    self.state.sr.interrupt |= 1u32 << bit;
                }
            }
        }
    }

    fn advance_pc_sequential(&mut self, pc: u32, len: u32) {
        let next = pc.wrapping_add(len);
        if next == self.state.lend && self.state.lcount != 0 {
            self.state.lcount = self.state.lcount.wrapping_sub(1);
            self.state.pc = self.state.lbeg;
        } else {
            self.state.pc = next;
        }
    }

    fn take_general_exception(&mut self, cause: ExceptionCause, pc: u32, excvaddr: Option<u32>) {
        if let Some(code) = cause.exccause_code() {
            self.state.sr.exccause = code;
        }
        if let Some(va) = excvaddr {
            self.state.sr.excvaddr = va;
        }
        if self.state.ps.excm() {
            self.state.sr.depc = pc;
            self.state.pc = self.state.sr.vecbase.wrapping_add(0x3C0);
        } else {
            self.state.sr.epc[0] = pc;
            let vec_off = if self.state.ps.um() { 0x340 } else { 0x300 };
            self.state.ps.set_excm(true);
            self.state.pc = self.state.sr.vecbase.wrapping_add(vec_off);
        }
    }

    fn take_window_overflow(&mut self, cause: ExceptionCause, pc: u32) {
        let rot = match cause {
            ExceptionCause::WindowOverflow4 => 1,
            ExceptionCause::WindowOverflow8 => 2,
            ExceptionCause::WindowOverflow12 => 3,
            _ => return,
        };
        let wb = self.state.window_base & 0xF;
        self.state.ps.set_owb(wb);
        self.state.ps.set_excm(true);
        self.state.sr.epc[0] = pc;
        self.state.window_base = (wb + rot) & 0xF;
        if let Some(off) = cause.window_vector_offset() {
            self.state.pc = self.state.sr.vecbase.wrapping_add(off);
        }
    }

    fn take_window_underflow(&mut self, cause: ExceptionCause, pc: u32, prev_wb: u32) {
        let wb = self.state.window_base & 0xF;
        self.state.ps.set_owb(wb);
        self.state.ps.set_excm(true);
        self.state.sr.epc[0] = pc;
        self.state.window_base = prev_wb & 0xF;
        if let Some(off) = cause.window_vector_offset() {
            self.state.pc = self.state.sr.vecbase.wrapping_add(off);
        }
    }

    fn execute<B: Bus>(&mut self, bus: &mut B, instr: Instr, pc: u32, len: u32) -> StepOutcome {
        let mut pc_written = false;

        match instr {
            // --- ALU & bitwise ---
            Instr::Add { r, s, t } => {
                let v = self.state.read_a(s).wrapping_add(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Addx2 { r, s, t } => {
                let v = (self.state.read_a(s) << 1).wrapping_add(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Addx4 { r, s, t } => {
                let v = (self.state.read_a(s) << 2).wrapping_add(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Addx8 { r, s, t } => {
                let v = (self.state.read_a(s) << 3).wrapping_add(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Sub { r, s, t } => {
                let v = self.state.read_a(s).wrapping_sub(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Subx2 { r, s, t } => {
                let v = (self.state.read_a(s) << 1).wrapping_sub(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Subx4 { r, s, t } => {
                let v = (self.state.read_a(s) << 2).wrapping_sub(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Subx8 { r, s, t } => {
                let v = (self.state.read_a(s) << 3).wrapping_sub(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::Addi { t, s, imm } => {
                let v = self.state.read_a(s).wrapping_add(i32::from(imm) as u32);
                self.state.write_a(t, v);
            }
            Instr::Addmi { t, s, imm } => {
                let v = self.state.read_a(s).wrapping_add((i32::from(imm) << 8) as u32);
                self.state.write_a(t, v);
            }
            Instr::And { r, s, t } => {
                self.state.write_a(r, self.state.read_a(s) & self.state.read_a(t));
            }
            Instr::Or { r, s, t } => {
                self.state.write_a(r, self.state.read_a(s) | self.state.read_a(t));
            }
            Instr::Xor { r, s, t } => {
                self.state.write_a(r, self.state.read_a(s) ^ self.state.read_a(t));
            }
            Instr::Neg { r, t } => {
                self.state.write_a(r, self.state.read_a(t).wrapping_neg());
            }
            Instr::Abs { r, t } => {
                let v = (self.state.read_a(t) as i32).wrapping_abs() as u32;
                self.state.write_a(r, v);
            }
            Instr::Min { r, s, t } => {
                let v = (self.state.read_a(s) as i32).min(self.state.read_a(t) as i32) as u32;
                self.state.write_a(r, v);
            }
            Instr::Max { r, s, t } => {
                let v = (self.state.read_a(s) as i32).max(self.state.read_a(t) as i32) as u32;
                self.state.write_a(r, v);
            }
            Instr::Minu { r, s, t } => {
                self.state.write_a(r, self.state.read_a(s).min(self.state.read_a(t)));
            }
            Instr::Maxu { r, s, t } => {
                self.state.write_a(r, self.state.read_a(s).max(self.state.read_a(t)));
            }
            Instr::Movi { t, imm } => {
                self.state.write_a(t, i32::from(imm) as u32);
            }
            Instr::Moveqz { r, s, t } => {
                if self.state.read_a(t) == 0 {
                    self.state.write_a(r, self.state.read_a(s));
                }
            }
            Instr::Movnez { r, s, t } => {
                if self.state.read_a(t) != 0 {
                    self.state.write_a(r, self.state.read_a(s));
                }
            }
            Instr::Movltz { r, s, t } => {
                if (self.state.read_a(t) as i32) < 0 {
                    self.state.write_a(r, self.state.read_a(s));
                }
            }
            Instr::Movgez { r, s, t } => {
                if (self.state.read_a(t) as i32) >= 0 {
                    self.state.write_a(r, self.state.read_a(s));
                }
            }
            Instr::Clamps { r, s, bit } => {
                let val = self.state.read_a(s) as i32;
                let bound = 1i32 << u32::from(bit);
                self.state.write_a(r, val.clamp(-bound, bound - 1) as u32);
            }
            Instr::Sext { r, s, bit } => {
                let shift = 31 - u32::from(bit);
                let v = (((self.state.read_a(s) << shift) as i32) >> shift) as u32;
                self.state.write_a(r, v);
            }
            Instr::Extui { r, t, shift, mask_bits } => {
                let mask = (1u32 << u32::from(mask_bits)).wrapping_sub(1);
                let v = (self.state.read_a(t) >> u32::from(shift)) & mask;
                self.state.write_a(r, v);
            }
            Instr::Nsau { t, s } => {
                self.state.write_a(t, self.state.read_a(s).leading_zeros());
            }
            Instr::Nsa { t, s } => {
                let val = self.state.read_a(s);
                let res = if val == 0 || val == u32::MAX {
                    31
                } else if (val as i32) >= 0 {
                    val.leading_zeros() - 1
                } else {
                    (!val).leading_zeros() - 1
                };
                self.state.write_a(t, res);
            }
            Instr::Mull { r, s, t } => {
                self.state
                    .write_a(r, self.state.read_a(s).wrapping_mul(self.state.read_a(t)));
            }
            Instr::Muluh { r, s, t } => {
                let prod = u64::from(self.state.read_a(s)) * u64::from(self.state.read_a(t));
                self.state.write_a(r, (prod >> 32) as u32);
            }
            Instr::Mulsh { r, s, t } => {
                let prod = i64::from(self.state.read_a(s) as i32) * i64::from(self.state.read_a(t) as i32);
                self.state.write_a(r, (prod >> 32) as u32);
            }
            Instr::Mul16u { r, s, t } => {
                let a = self.state.read_a(s) & 0xFFFF;
                let b = self.state.read_a(t) & 0xFFFF;
                self.state.write_a(r, a * b);
            }
            Instr::Mul16s { r, s, t } => {
                let a = i32::from(self.state.read_a(s) as i16);
                let b = i32::from(self.state.read_a(t) as i16);
                self.state.write_a(r, a.wrapping_mul(b) as u32);
            }
            Instr::Quou { r, s, t } => {
                let d = self.state.read_a(t);
                if d == 0 {
                    self.take_general_exception(ExceptionCause::IntegerDivideByZero, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IntegerDivideByZero,
                        cycles: 1,
                    };
                }
                self.state.write_a(r, self.state.read_a(s) / d);
            }
            Instr::Quos { r, s, t } => {
                let d = self.state.read_a(t) as i32;
                if d == 0 {
                    self.take_general_exception(ExceptionCause::IntegerDivideByZero, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IntegerDivideByZero,
                        cycles: 1,
                    };
                }
                let v = (self.state.read_a(s) as i32).wrapping_div(d) as u32;
                self.state.write_a(r, v);
            }
            Instr::Remu { r, s, t } => {
                let d = self.state.read_a(t);
                if d == 0 {
                    self.take_general_exception(ExceptionCause::IntegerDivideByZero, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IntegerDivideByZero,
                        cycles: 1,
                    };
                }
                self.state.write_a(r, self.state.read_a(s) % d);
            }
            Instr::Rems { r, s, t } => {
                let d = self.state.read_a(t) as i32;
                if d == 0 {
                    self.take_general_exception(ExceptionCause::IntegerDivideByZero, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IntegerDivideByZero,
                        cycles: 1,
                    };
                }
                let v = (self.state.read_a(s) as i32).wrapping_rem(d) as u32;
                self.state.write_a(r, v);
            }

            // --- Shifts ---
            Instr::Ssr { s } => {
                self.state.sar = self.state.read_a(s) & 0x1F;
            }
            Instr::Ssl { s } => {
                self.state.sar = 32 - (self.state.read_a(s) & 0x1F);
            }
            Instr::Ssa8l { s } => {
                self.state.sar = (self.state.read_a(s) & 0x3) << 3;
            }
            Instr::Ssa8b { s } => {
                self.state.sar = 32 - ((self.state.read_a(s) & 0x3) << 3);
            }
            Instr::Ssai { imm } => {
                self.state.sar = u32::from(imm & 0x1F);
            }
            Instr::Sll { r, s } => {
                let sar = self.state.sar & 0x3F;
                let v = if sar >= 64 {
                    0
                } else {
                    ((u64::from(self.state.read_a(s)) << 32) >> sar) as u32
                };
                self.state.write_a(r, v);
            }
            Instr::Srl { r, t } => {
                let sar = self.state.sar & 0x3F;
                let v = if sar >= 32 { 0 } else { self.state.read_a(t) >> sar };
                self.state.write_a(r, v);
            }
            Instr::Sra { r, t } => {
                let sar = self.state.sar & 0x3F;
                let val = self.state.read_a(t) as i32;
                let v = if sar >= 32 { val >> 31 } else { val >> sar } as u32;
                self.state.write_a(r, v);
            }
            Instr::Src { r, s, t } => {
                let sar = self.state.sar & 0x3F;
                let combined = (u64::from(self.state.read_a(s)) << 32) | u64::from(self.state.read_a(t));
                self.state.write_a(r, (combined >> sar) as u32);
            }
            Instr::Slli { r, s, sa } => {
                self.state.write_a(r, self.state.read_a(s) << u32::from(sa));
            }
            Instr::Srli { r, t, sa } => {
                self.state.write_a(r, self.state.read_a(t) >> u32::from(sa));
            }
            Instr::Srai { r, t, sa } => {
                let v = ((self.state.read_a(t) as i32) >> u32::from(sa)) as u32;
                self.state.write_a(r, v);
            }

            // --- Load / Store ---
            Instr::L8ui { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                match bus.read8(addr, AccessKind::Load) {
                    Ok(v) => self.state.write_a(t, u32::from(v)),
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                }
            }
            Instr::L16ui { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 1) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                match bus.read16(addr, AccessKind::Load) {
                    Ok(v) => self.state.write_a(t, u32::from(v)),
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                }
            }
            Instr::L16si { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 1) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                match bus.read16(addr, AccessKind::Load) {
                    Ok(v) => self.state.write_a(t, i32::from(v as i16) as u32),
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                }
            }
            Instr::L32i { t, s, offset } | Instr::L32iN { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 3) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                match bus.read32(addr, AccessKind::Load) {
                    Ok(v) => self.state.write_a(t, v),
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                }
            }
            Instr::L32r { t, imm16 } => {
                let offset = (0xFFFF_0000u32 | u32::from(imm16)).wrapping_shl(2);
                let base = if (self.state.sr.litbase & 1) != 0 {
                    self.state.sr.litbase & 0xFFFF_F000
                } else {
                    pc.wrapping_add(3) & !3
                };
                let addr = base.wrapping_add(offset);
                match bus.read32(addr, AccessKind::Load) {
                    Ok(v) => self.state.write_a(t, v),
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                }
            }
            Instr::S8i { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if let Err(e) = bus.write8(addr, self.state.read_a(t) as u8, AccessKind::Store) {
                    self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreError,
                        cycles: 1,
                    };
                }
            }
            Instr::S16i { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 1) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                if let Err(e) = bus.write16(addr, self.state.read_a(t) as u16, AccessKind::Store) {
                    self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreError,
                        cycles: 1,
                    };
                }
            }
            Instr::S32i { t, s, offset } | Instr::S32iN { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 3) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                if let Err(e) = bus.write32(addr, self.state.read_a(t), AccessKind::Store) {
                    self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreError,
                        cycles: 1,
                    };
                }
            }
            Instr::S32c1i { t, s, offset } => {
                let addr = self.state.read_a(s).wrapping_add(offset);
                if (addr & 3) != 0 {
                    self.take_general_exception(ExceptionCause::LoadStoreAlignment, pc, Some(addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreAlignment,
                        cycles: 1,
                    };
                }
                let old = match bus.read32(addr, AccessKind::Atomic) {
                    Ok(v) => v,
                    Err(e) => {
                        self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::LoadStoreError,
                            cycles: 1,
                        };
                    }
                };
                if old == self.state.sr.scompare1
                    && let Err(e) = bus.write32(addr, self.state.read_a(t), AccessKind::Atomic)
                {
                    self.take_general_exception(ExceptionCause::LoadStoreError, pc, Some(e.addr));
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::LoadStoreError,
                        cycles: 1,
                    };
                }
                self.state.write_a(t, old);
            }

            // --- Control flow & Branches ---
            Instr::J { offset } => {
                self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                pc_written = true;
            }
            Instr::Jx { s } => {
                self.state.pc = self.state.read_a(s);
                pc_written = true;
            }
            Instr::Call0 { offset } => {
                let target = (pc & !3).wrapping_add((offset << 2) as u32).wrapping_add(4);
                self.state.write_a(0, pc.wrapping_add(3));
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Call4 { offset } => {
                let target = (pc & !3).wrapping_add((offset << 2) as u32).wrapping_add(4);
                self.state.write_a(4, (1 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(1);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Call8 { offset } => {
                let target = (pc & !3).wrapping_add((offset << 2) as u32).wrapping_add(4);
                self.state.write_a(8, (2 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(2);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Call12 { offset } => {
                let target = (pc & !3).wrapping_add((offset << 2) as u32).wrapping_add(4);
                self.state.write_a(12, (3 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(3);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Callx0 { s } => {
                let target = self.state.read_a(s);
                self.state.write_a(0, pc.wrapping_add(3));
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Callx4 { s } => {
                let target = self.state.read_a(s);
                self.state.write_a(4, (1 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(1);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Callx8 { s } => {
                let target = self.state.read_a(s);
                self.state.write_a(8, (2 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(2);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Callx12 { s } => {
                let target = self.state.read_a(s);
                self.state.write_a(12, (3 << 30) | (pc.wrapping_add(3) & 0x3FFF_FFFF));
                self.state.ps.set_callinc(3);
                self.state.pc = target;
                pc_written = true;
            }
            Instr::Entry { s, frame_size } => {
                let callinc = self.state.ps.callinc();
                if !self.state.ps.woe() || self.state.ps.excm() || callinc == 0 {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                }
                if let Some(cause) = self.state.check_entry_overflow(callinc) {
                    self.take_window_overflow(cause, pc);
                    return StepOutcome::Trapped { cause, cycles: 1 };
                }
                let new_sp = self.state.read_a(s).wrapping_sub(frame_size);
                let new_wb = (self.state.window_base + callinc) & 0xF;
                self.state.window_base = new_wb;
                self.state.window_start |= 1 << new_wb;
                self.state.write_a(s, new_sp);
            }
            Instr::Ret | Instr::RetN => {
                self.state.pc = self.state.read_a(0);
                pc_written = true;
            }
            Instr::Retw | Instr::RetwN => {
                let a0 = self.state.read_a(0);
                let n = (a0 >> 30) & 3;
                if n == 0 {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                }
                let wb = self.state.window_base & 0xF;
                let ws = self.state.window_start & 0xFFFF;
                // Intermediate panes between prev_wb and wb must be 0.
                for k in 1..n {
                    if (ws & (1 << (wb.wrapping_sub(k) & 15))) != 0 {
                        self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                        return StepOutcome::Trapped {
                            cause: ExceptionCause::IllegalInstruction,
                            cycles: 1,
                        };
                    }
                }
                let prev_wb = wb.wrapping_sub(n) & 15;
                if self.state.ps.woe() && !self.state.ps.excm() && (ws & (1 << prev_wb)) == 0 {
                    let cause = match n {
                        1 => ExceptionCause::WindowUnderflow4,
                        2 => ExceptionCause::WindowUnderflow8,
                        _ => ExceptionCause::WindowUnderflow12,
                    };
                    self.take_window_underflow(cause, pc, prev_wb);
                    return StepOutcome::Trapped { cause, cycles: 1 };
                }
                self.state.window_start &= !(1 << wb);
                self.state.window_base = prev_wb;
                self.state.pc = (pc & 0xC000_0000) | (a0 & 0x3FFF_FFFF);
                pc_written = true;
            }

            // --- Conditional branches ---
            Instr::Beq { s, t, offset } => {
                if self.state.read_a(s) == self.state.read_a(t) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bne { s, t, offset } => {
                if self.state.read_a(s) != self.state.read_a(t) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Blt { s, t, offset } => {
                if (self.state.read_a(s) as i32) < (self.state.read_a(t) as i32) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bge { s, t, offset } => {
                if (self.state.read_a(s) as i32) >= (self.state.read_a(t) as i32) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bltu { s, t, offset } => {
                if self.state.read_a(s) < self.state.read_a(t) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bgeu { s, t, offset } => {
                if self.state.read_a(s) >= self.state.read_a(t) {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Beqi { s, imm, offset } => {
                if (self.state.read_a(s) as i32) == imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bnei { s, imm, offset } => {
                if (self.state.read_a(s) as i32) != imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Blti { s, imm, offset } => {
                if (self.state.read_a(s) as i32) < imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bgei { s, imm, offset } => {
                if (self.state.read_a(s) as i32) >= imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bltui { s, imm, offset } => {
                if self.state.read_a(s) < imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bgeui { s, imm, offset } => {
                if self.state.read_a(s) >= imm {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Beqz { s, offset } => {
                if self.state.read_a(s) == 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bnez { s, offset } => {
                if self.state.read_a(s) != 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bltz { s, offset } => {
                if (self.state.read_a(s) as i32) < 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bgez { s, offset } => {
                if (self.state.read_a(s) as i32) >= 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Ball { s, t, offset } => {
                if (!self.state.read_a(s) & self.state.read_a(t)) == 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bany { s, t, offset } => {
                if (self.state.read_a(s) & self.state.read_a(t)) != 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bnall { s, t, offset } => {
                if (!self.state.read_a(s) & self.state.read_a(t)) != 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bnone { s, t, offset } => {
                if (self.state.read_a(s) & self.state.read_a(t)) == 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bbc { s, t, offset } => {
                let bit = self.state.read_a(t) & 31;
                if (self.state.read_a(s) & (1u32 << bit)) == 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bbs { s, t, offset } => {
                let bit = self.state.read_a(t) & 31;
                if (self.state.read_a(s) & (1u32 << bit)) != 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bbci { s, bit, offset } => {
                if (self.state.read_a(s) & (1u32 << u32::from(bit))) == 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::Bbsi { s, bit, offset } => {
                if (self.state.read_a(s) & (1u32 << u32::from(bit))) != 0 {
                    self.state.pc = pc.wrapping_add(offset as u32).wrapping_add(4);
                    pc_written = true;
                }
            }

            // --- Zero-overhead loops ---
            Instr::Loop { s, offset } => {
                self.state.lcount = self.state.read_a(s).wrapping_sub(1);
                self.state.lbeg = pc.wrapping_add(3);
                self.state.lend = pc.wrapping_add(offset).wrapping_add(4);
            }
            Instr::Loopnez { s, offset } => {
                let count = self.state.read_a(s);
                self.state.lbeg = pc.wrapping_add(3);
                self.state.lend = pc.wrapping_add(offset).wrapping_add(4);
                if count == 0 {
                    self.state.pc = self.state.lend;
                    pc_written = true;
                } else {
                    self.state.lcount = count.wrapping_sub(1);
                }
            }
            Instr::Loopgtz { s, offset } => {
                let count = self.state.read_a(s) as i32;
                self.state.lbeg = pc.wrapping_add(3);
                self.state.lend = pc.wrapping_add(offset).wrapping_add(4);
                if count <= 0 {
                    self.state.pc = self.state.lend;
                    pc_written = true;
                } else {
                    self.state.lcount = (count as u32).wrapping_sub(1);
                }
            }

            // --- 16-bit Code Density (.N) ---
            Instr::AddN { r, s, t } => {
                let v = self.state.read_a(s).wrapping_add(self.state.read_a(t));
                self.state.write_a(r, v);
            }
            Instr::AddiN { r, s, imm } => {
                let v = self.state.read_a(s).wrapping_add(i32::from(imm) as u32);
                self.state.write_a(r, v);
            }
            Instr::MovN { t, s } => {
                self.state.write_a(t, self.state.read_a(s));
            }
            Instr::MoviN { s, imm } => {
                self.state.write_a(s, i32::from(imm) as u32);
            }
            Instr::BeqzN { s, offset } => {
                if self.state.read_a(s) == 0 {
                    self.state.pc = pc.wrapping_add(offset).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::BnezN { s, offset } => {
                if self.state.read_a(s) != 0 {
                    self.state.pc = pc.wrapping_add(offset).wrapping_add(4);
                    pc_written = true;
                }
            }
            Instr::NopN => {}
            Instr::BreakN { s } => match self.config.break_action {
                BreakAction::Halt => {
                    let reason = HaltReason::Break { s, t: 0 };
                    self.halted = Some(reason);
                    return StepOutcome::Halted(reason);
                }
                BreakAction::DebugException => {
                    self.state.sr.epc[5] = pc;
                    self.state.pc = self.state.sr.vecbase.wrapping_add(0x280);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::Debug,
                        cycles: 1,
                    };
                }
            },
            Instr::IllN => {
                self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                return StepOutcome::Trapped {
                    cause: ExceptionCause::IllegalInstruction,
                    cycles: 1,
                };
            }

            // --- Special / System / Sync ---
            Instr::Rsr { t, sr } => {
                let Some(val) = self.state.read_sr(sr) else {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                };
                self.state.write_a(t, val);
            }
            Instr::Wsr { t, sr } => {
                let val = self.state.read_a(t);
                if !self.state.write_sr(sr, val, self.config.timer_int_bits) {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                }
            }
            Instr::Xsr { t, sr } => {
                let Some(old) = self.state.read_sr(sr) else {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                };
                let new_val = self.state.read_a(t);
                if !self.state.write_sr(sr, new_val, self.config.timer_int_bits) {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                }
                self.state.write_a(t, old);
            }
            Instr::Rsil { t, level } => {
                let old_ps = self.state.ps.0;
                self.state.write_a(t, old_ps);
                self.state.ps.set_intlevel(u32::from(level));
            }
            Instr::Rfe => {
                self.state.ps.set_excm(false);
                self.state.pc = self.state.sr.epc[0];
                pc_written = true;
            }
            Instr::Rfi { level } => {
                let lvl = usize::from(level);
                if (2..=7).contains(&lvl) {
                    self.state.pc = self.state.sr.epc[lvl - 1];
                    self.state.ps = Ps(self.state.sr.eps[lvl - 2]);
                    pc_written = true;
                } else if lvl == 1 {
                    self.state.ps.set_excm(false);
                    self.state.pc = self.state.sr.epc[0];
                    pc_written = true;
                } else {
                    self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::IllegalInstruction,
                        cycles: 1,
                    };
                }
            }
            Instr::Rfwo => {
                let wb = self.state.window_base & 0xF;
                self.state.window_start &= !(1 << wb);
                self.state.window_base = self.state.ps.owb();
                self.state.ps.set_excm(false);
                self.state.pc = self.state.sr.epc[0];
                pc_written = true;
            }
            Instr::Rfwu => {
                let wb = self.state.window_base & 0xF;
                self.state.window_start |= 1 << wb;
                self.state.window_base = self.state.ps.owb();
                self.state.ps.set_excm(false);
                self.state.pc = self.state.sr.epc[0];
                pc_written = true;
            }
            Instr::Rotw { imm } => {
                self.state.window_base = self.state.window_base.wrapping_add(i32::from(imm) as u32) & 0xF;
            }
            Instr::Memw
            | Instr::Isync
            | Instr::Dsync
            | Instr::Rsync
            | Instr::Esync
            | Instr::Extw
            | Instr::Excw
            | Instr::Nop => {}
            Instr::Waiti { level } => {
                self.state.ps.set_intlevel(u32::from(level));
                self.advance_pc_sequential(pc, len);
                self.waiting = true;
                return StepOutcome::Waiting { cycles: 1 };
            }
            Instr::Break { s, t } => match self.config.break_action {
                BreakAction::Halt => {
                    let reason = HaltReason::Break { s, t };
                    self.halted = Some(reason);
                    return StepOutcome::Halted(reason);
                }
                BreakAction::DebugException => {
                    self.state.sr.epc[5] = pc;
                    self.state.pc = self.state.sr.vecbase.wrapping_add(0x280);
                    return StepOutcome::Trapped {
                        cause: ExceptionCause::Debug,
                        cycles: 1,
                    };
                }
            },
            Instr::Syscall => {
                self.take_general_exception(ExceptionCause::Syscall, pc, None);
                return StepOutcome::Trapped {
                    cause: ExceptionCause::Syscall,
                    cycles: 1,
                };
            }
            Instr::Ill => {
                self.take_general_exception(ExceptionCause::IllegalInstruction, pc, None);
                return StepOutcome::Trapped {
                    cause: ExceptionCause::IllegalInstruction,
                    cycles: 1,
                };
            }
        }

        if !pc_written {
            self.advance_pc_sequential(pc, len);
        }
        StepOutcome::Retired { cycles: 1 }
    }
}

/// Highest logical address register index (`0..=15`) accessed by `instr`.
const fn max_reg_accessed(instr: Instr) -> u8 {
    const fn max2(a: u8, b: u8) -> u8 {
        if a > b { a } else { b }
    }
    const fn max3(a: u8, b: u8, c: u8) -> u8 {
        max2(max2(a, b), c)
    }

    match instr {
        Instr::Add { r, s, t }
        | Instr::Addx2 { r, s, t }
        | Instr::Addx4 { r, s, t }
        | Instr::Addx8 { r, s, t }
        | Instr::Sub { r, s, t }
        | Instr::Subx2 { r, s, t }
        | Instr::Subx4 { r, s, t }
        | Instr::Subx8 { r, s, t }
        | Instr::And { r, s, t }
        | Instr::Or { r, s, t }
        | Instr::Xor { r, s, t }
        | Instr::Min { r, s, t }
        | Instr::Max { r, s, t }
        | Instr::Minu { r, s, t }
        | Instr::Maxu { r, s, t }
        | Instr::Moveqz { r, s, t }
        | Instr::Movnez { r, s, t }
        | Instr::Movltz { r, s, t }
        | Instr::Movgez { r, s, t }
        | Instr::Mull { r, s, t }
        | Instr::Muluh { r, s, t }
        | Instr::Mulsh { r, s, t }
        | Instr::Mul16u { r, s, t }
        | Instr::Mul16s { r, s, t }
        | Instr::Quou { r, s, t }
        | Instr::Quos { r, s, t }
        | Instr::Remu { r, s, t }
        | Instr::Rems { r, s, t }
        | Instr::Src { r, s, t }
        | Instr::AddN { r, s, t } => max3(r, s, t),

        Instr::Addi { t, s, .. }
        | Instr::Addmi { t, s, .. }
        | Instr::Nsau { t, s }
        | Instr::Nsa { t, s }
        | Instr::L8ui { t, s, .. }
        | Instr::L16si { t, s, .. }
        | Instr::L16ui { t, s, .. }
        | Instr::L32i { t, s, .. }
        | Instr::S8i { t, s, .. }
        | Instr::S16i { t, s, .. }
        | Instr::S32i { t, s, .. }
        | Instr::S32c1i { t, s, .. }
        | Instr::L32iN { t, s, .. }
        | Instr::S32iN { t, s, .. }
        | Instr::MovN { t, s }
        | Instr::Beq { s, t, .. }
        | Instr::Bne { s, t, .. }
        | Instr::Blt { s, t, .. }
        | Instr::Bge { s, t, .. }
        | Instr::Bltu { s, t, .. }
        | Instr::Bgeu { s, t, .. }
        | Instr::Ball { s, t, .. }
        | Instr::Bany { s, t, .. }
        | Instr::Bnall { s, t, .. }
        | Instr::Bnone { s, t, .. }
        | Instr::Bbc { s, t, .. }
        | Instr::Bbs { s, t, .. } => max2(s, t),

        Instr::Neg { r, t }
        | Instr::Abs { r, t }
        | Instr::Extui { r, t, .. }
        | Instr::Srl { r, t }
        | Instr::Sra { r, t }
        | Instr::Srli { r, t, .. }
        | Instr::Srai { r, t, .. } => max2(r, t),

        Instr::Sext { r, s, .. }
        | Instr::Clamps { r, s, .. }
        | Instr::Sll { r, s }
        | Instr::Slli { r, s, .. }
        | Instr::AddiN { r, s, .. } => max2(r, s),

        Instr::Movi { t, .. }
        | Instr::L32r { t, .. }
        | Instr::Rsr { t, .. }
        | Instr::Wsr { t, .. }
        | Instr::Xsr { t, .. }
        | Instr::Rsil { t, .. } => t,

        Instr::Ssr { s }
        | Instr::Ssl { s }
        | Instr::Ssa8l { s }
        | Instr::Ssa8b { s }
        | Instr::Jx { s }
        | Instr::Callx0 { s }
        | Instr::Beqi { s, .. }
        | Instr::Bnei { s, .. }
        | Instr::Blti { s, .. }
        | Instr::Bgei { s, .. }
        | Instr::Bltui { s, .. }
        | Instr::Bgeui { s, .. }
        | Instr::Beqz { s, .. }
        | Instr::Bnez { s, .. }
        | Instr::Bltz { s, .. }
        | Instr::Bgez { s, .. }
        | Instr::Bbci { s, .. }
        | Instr::Bbsi { s, .. }
        | Instr::Loop { s, .. }
        | Instr::Loopnez { s, .. }
        | Instr::Loopgtz { s, .. }
        | Instr::MoviN { s, .. }
        | Instr::BeqzN { s, .. }
        | Instr::BnezN { s, .. } => s,

        Instr::Call4 { .. } => 4,
        Instr::Call8 { .. } => 8,
        Instr::Call12 { .. } => 12,
        Instr::Callx4 { s } => max2(s, 4),
        Instr::Callx8 { s } => max2(s, 8),
        Instr::Callx12 { s } => max2(s, 12),

        // ENTRY checks CALLINC overflow inside execute().
        Instr::Entry { .. }
        | Instr::Ssai { .. }
        | Instr::J { .. }
        | Instr::Call0 { .. }
        | Instr::Ret
        | Instr::Retw
        | Instr::RetN
        | Instr::RetwN
        | Instr::NopN
        | Instr::IllN
        | Instr::BreakN { .. }
        | Instr::Rfe
        | Instr::Rfi { .. }
        | Instr::Rfwo
        | Instr::Rfwu
        | Instr::Rotw { .. }
        | Instr::Memw
        | Instr::Isync
        | Instr::Dsync
        | Instr::Rsync
        | Instr::Esync
        | Instr::Extw
        | Instr::Excw
        | Instr::Nop
        | Instr::Waiti { .. }
        | Instr::Break { .. }
        | Instr::Syscall
        | Instr::Ill => 0,
    }
}
