//! Architectural CPU state for Xtensa LX6 (64-register windowed file, loop & special regs).

use crate::sreg::{Ps, SpecialReg, SpecialRegs};
use crate::trap::ExceptionCause;

/// Number of physical address registers in the ESP32 Xtensa LX6 core.
pub const NUM_PHYSICAL_REGS: usize = 64;

/// Number of 4-register window panes (`64 / 4 = 16`).
pub const NUM_WINDOW_PANES: u32 = 16;

/// Complete architectural state of an Xtensa LX6 hart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XtensaState {
    /// Physical address register file (`AR[0..64]`).
    pub ar: [u32; NUM_PHYSICAL_REGS],
    /// Current window base pane (`0..16`, 4-register increments).
    pub window_base: u32,
    /// 16-bit bitmask of active window start panes.
    pub window_start: u32,
    /// Processor state register (`PS`).
    pub ps: Ps,
    /// Program counter (`PC`).
    pub pc: u32,
    /// Shift amount register (`SAR`, 6 bits).
    pub sar: u32,
    /// Zero-overhead loop begin address (`LBEG`).
    pub lbeg: u32,
    /// Zero-overhead loop end address (`LEND`).
    pub lend: u32,
    /// Zero-overhead loop remaining count (`LCOUNT`).
    pub lcount: u32,
    /// Core special registers.
    pub sr: SpecialRegs,
}

impl Default for XtensaState {
    fn default() -> Self {
        Self::new(0x4000_0400)
    }
}

impl XtensaState {
    /// Create a new Xtensa LX6 state starting at `reset_pc`.
    #[must_use]
    pub fn new(reset_pc: u32) -> Self {
        Self {
            ar: [0; NUM_PHYSICAL_REGS],
            window_base: 0,
            window_start: 1,
            ps: Ps(Ps::WOE_BIT | Ps::UM_BIT),
            pc: reset_pc,
            sar: 0,
            lbeg: 0,
            lend: 0,
            lcount: 0,
            sr: SpecialRegs::default(),
        }
    }

    /// Physical register index for logical windowed register `a_idx` (`0..16`).
    #[must_use]
    pub const fn phys_index(&self, a_idx: u8) -> usize {
        (((self.window_base & 0xF) * 4 + (a_idx as u32 & 0xF)) & 63) as usize
    }

    /// Read logical windowed register `a0..a15`.
    #[must_use]
    pub const fn read_a(&self, idx: u8) -> u32 {
        self.ar[self.phys_index(idx)]
    }

    /// Write logical windowed register `a0..a15`.
    pub fn write_a(&mut self, idx: u8, val: u32) {
        let p = self.phys_index(idx);
        self.ar[p] = val;
    }

    /// Check whether accessing logical register `max_reg` (`0..16`) triggers a window overflow.
    ///
    /// Window overflow detection is active only when `PS.WOE == 1` and `PS.EXCM == 0`.
    #[must_use]
    pub const fn check_window_overflow(&self, max_reg: u8) -> Option<ExceptionCause> {
        if !self.ps.woe() || self.ps.excm() || max_reg < 4 {
            return None;
        }
        let wb = self.window_base & 0xF;
        let ws = self.window_start & 0xFFFF;
        if (ws & (1 << ((wb + 1) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow4);
        }
        if max_reg >= 8 && (ws & (1 << ((wb + 2) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow8);
        }
        if max_reg >= 12 && (ws & (1 << ((wb + 3) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow12);
        }
        None
    }

    /// Check whether `ENTRY` rotating by `callinc` (`1..=3`) triggers a window overflow.
    #[must_use]
    pub const fn check_entry_overflow(&self, callinc: u32) -> Option<ExceptionCause> {
        if !self.ps.woe() || self.ps.excm() {
            return None;
        }
        let wb = self.window_base & 0xF;
        let ws = self.window_start & 0xFFFF;
        if callinc >= 1 && (ws & (1 << ((wb + 1) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow4);
        }
        if callinc >= 2 && (ws & (1 << ((wb + 2) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow8);
        }
        if callinc >= 3 && (ws & (1 << ((wb + 3) & 15))) != 0 {
            return Some(ExceptionCause::WindowOverflow12);
        }
        None
    }

    /// Read a special register by its 8-bit architectural number.
    #[must_use]
    pub const fn read_sr(&self, num: u8) -> Option<u32> {
        match num {
            x if x == SpecialReg::Lbeg as u8 => Some(self.lbeg),
            x if x == SpecialReg::Lend as u8 => Some(self.lend),
            x if x == SpecialReg::Lcount as u8 => Some(self.lcount),
            x if x == SpecialReg::Sar as u8 => Some(self.sar & 0x3F),
            x if x == SpecialReg::Litbase as u8 => Some(self.sr.litbase),
            x if x == SpecialReg::Scompare1 as u8 => Some(self.sr.scompare1),
            x if x == SpecialReg::WindowBase as u8 => Some(self.window_base & 0xF),
            x if x == SpecialReg::WindowStart as u8 => Some(self.window_start & 0xFFFF),
            177..=183 => Some(self.sr.epc[(num - 177) as usize]),
            x if x == SpecialReg::Depc as u8 => Some(self.sr.depc),
            194..=199 => Some(self.sr.eps[(num - 194) as usize]),
            209..=215 => Some(self.sr.excsave[(num - 209) as usize]),
            x if x == SpecialReg::Interrupt as u8 => Some(self.sr.interrupt),
            x if x == SpecialReg::Intclear as u8 => Some(0),
            x if x == SpecialReg::Intenable as u8 => Some(self.sr.intenable),
            x if x == SpecialReg::Ps as u8 => Some(self.ps.0),
            x if x == SpecialReg::Vecbase as u8 => Some(self.sr.vecbase),
            x if x == SpecialReg::Exccause as u8 => Some(self.sr.exccause),
            x if x == SpecialReg::Ccount as u8 => Some(self.sr.ccount),
            x if x == SpecialReg::Prid as u8 => Some(self.sr.prid),
            x if x == SpecialReg::Excvaddr as u8 => Some(self.sr.excvaddr),
            240..=242 => Some(self.sr.ccompare[(num - 240) as usize]),
            244..=247 => Some(self.sr.misc[(num - 244) as usize]),
            _ => None,
        }
    }

    /// Write a special register by its 8-bit architectural number.
    ///
    /// Writing `CCOMPARE0..2` clears the corresponding timer bit in `INTERRUPT`
    /// using `timer_int_bits`.
    pub fn write_sr(&mut self, num: u8, val: u32, timer_int_bits: [u8; 3]) -> bool {
        match num {
            x if x == SpecialReg::Lbeg as u8 => self.lbeg = val,
            x if x == SpecialReg::Lend as u8 => self.lend = val,
            x if x == SpecialReg::Lcount as u8 => self.lcount = val,
            x if x == SpecialReg::Sar as u8 => self.sar = val & 0x3F,
            x if x == SpecialReg::Litbase as u8 => self.sr.litbase = val & 0xFFFF_F001,
            x if x == SpecialReg::Scompare1 as u8 => self.sr.scompare1 = val,
            x if x == SpecialReg::WindowBase as u8 => self.window_base = val & 0xF,
            x if x == SpecialReg::WindowStart as u8 => self.window_start = val & 0xFFFF,
            177..=183 => self.sr.epc[(num - 177) as usize] = val,
            x if x == SpecialReg::Depc as u8 => self.sr.depc = val,
            194..=199 => self.sr.eps[(num - 194) as usize] = val,
            209..=215 => self.sr.excsave[(num - 209) as usize] = val,
            // INTSET sets bits in INTERRUPT
            x if x == SpecialReg::Interrupt as u8 => self.sr.interrupt |= val,
            // INTCLEAR clears bits in INTERRUPT
            x if x == SpecialReg::Intclear as u8 => self.sr.interrupt &= !val,
            x if x == SpecialReg::Intenable as u8 => self.sr.intenable = val,
            x if x == SpecialReg::Ps as u8 => self.ps = Ps(val & 0x0007_0FFF),
            x if x == SpecialReg::Vecbase as u8 => self.sr.vecbase = val & 0xFFFF_FC00,
            x if x == SpecialReg::Exccause as u8 => self.sr.exccause = val,
            x if x == SpecialReg::Ccount as u8 => self.sr.ccount = val,
            x if x == SpecialReg::Prid as u8 => {} // PRID is read-only
            x if x == SpecialReg::Excvaddr as u8 => self.sr.excvaddr = val,
            240..=242 => {
                let idx = (num - 240) as usize;
                self.sr.ccompare[idx] = val;
                let bit = timer_int_bits[idx];
                if bit < 32 {
                    self.sr.interrupt &= !(1u32 << bit);
                }
            }
            244..=247 => self.sr.misc[(num - 244) as usize] = val,
            _ => return false,
        }
        true
    }
}
