//! Special registers and `PS` processor state bitfields for Xtensa LX6.

/// Processor State (`PS`) bitfield helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ps(pub u32);

impl Ps {
    /// Mask for `INTLEVEL` (bits 3..=0).
    pub const INTLEVEL_MASK: u32 = 0x0000_000F;
    /// Exception mode bit (`EXCM`, bit 4).
    pub const EXCM_BIT: u32 = 1 << 4;
    /// User vector mode bit (`UM`, bit 5).
    pub const UM_BIT: u32 = 1 << 5;
    /// Privilege ring mask (`RING`, bits 7..=6).
    pub const RING_MASK: u32 = 0x0000_00C0;
    /// Old window base mask (`OWB`, bits 11..=8).
    pub const OWB_MASK: u32 = 0x0000_0F00;
    /// Call increment mask (`CALLINC`, bits 17..=16).
    pub const CALLINC_MASK: u32 = 0x0003_0000;
    /// Window overflow detection enable (`WOE`, bit 18).
    pub const WOE_BIT: u32 = 1 << 18;

    /// Interrupt priority level (`0..=15`).
    #[must_use]
    pub const fn intlevel(self) -> u32 {
        self.0 & Self::INTLEVEL_MASK
    }

    /// Set `INTLEVEL` (`0..=15`).
    pub fn set_intlevel(&mut self, level: u32) {
        self.0 = (self.0 & !Self::INTLEVEL_MASK) | (level & Self::INTLEVEL_MASK);
    }

    /// Exception mode flag (`EXCM`).
    #[must_use]
    pub const fn excm(self) -> bool {
        (self.0 & Self::EXCM_BIT) != 0
    }

    /// Set or clear `EXCM`.
    pub fn set_excm(&mut self, excm: bool) {
        if excm {
            self.0 |= Self::EXCM_BIT;
        } else {
            self.0 &= !Self::EXCM_BIT;
        }
    }

    /// User vector mode flag (`UM`).
    #[must_use]
    pub const fn um(self) -> bool {
        (self.0 & Self::UM_BIT) != 0
    }

    /// Set or clear `UM`.
    pub fn set_um(&mut self, um: bool) {
        if um {
            self.0 |= Self::UM_BIT;
        } else {
            self.0 &= !Self::UM_BIT;
        }
    }

    /// Old window base (`OWB`, 4 bits).
    #[must_use]
    pub const fn owb(self) -> u32 {
        (self.0 & Self::OWB_MASK) >> 8
    }

    /// Set `OWB` (`0..=15`).
    pub fn set_owb(&mut self, owb: u32) {
        self.0 = (self.0 & !Self::OWB_MASK) | ((owb & 0xF) << 8);
    }

    /// Call increment (`CALLINC`, 2 bits: 0..=3).
    #[must_use]
    pub const fn callinc(self) -> u32 {
        (self.0 & Self::CALLINC_MASK) >> 16
    }

    /// Set `CALLINC` (`0..=3`).
    pub fn set_callinc(&mut self, inc: u32) {
        self.0 = (self.0 & !Self::CALLINC_MASK) | ((inc & 0x3) << 16);
    }

    /// Window overflow detection enable (`WOE`).
    #[must_use]
    pub const fn woe(self) -> bool {
        (self.0 & Self::WOE_BIT) != 0
    }

    /// Set or clear `WOE`.
    pub fn set_woe(&mut self, woe: bool) {
        if woe {
            self.0 |= Self::WOE_BIT;
        } else {
            self.0 &= !Self::WOE_BIT;
        }
    }
}

/// Architectural special register numbers (`RSR` / `WSR` / `XSR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SpecialReg {
    /// Loop begin address (SR 0).
    Lbeg = 0,
    /// Loop end address (SR 1).
    Lend = 1,
    /// Loop count (SR 2).
    Lcount = 2,
    /// Shift amount register (SR 3).
    Sar = 3,
    /// Extended `L32R` literal base (SR 5).
    Litbase = 5,
    /// `S32C1I` compare value (SR 12).
    Scompare1 = 12,
    /// Window base (SR 72).
    WindowBase = 72,
    /// Window start bitmask (SR 73).
    WindowStart = 73,
    /// Exception PC level 1 (SR 177).
    Epc1 = 177,
    /// Exception PC level 2 (SR 178).
    Epc2 = 178,
    /// Exception PC level 3 (SR 179).
    Epc3 = 179,
    /// Exception PC level 4 (SR 180).
    Epc4 = 180,
    /// Exception PC level 5 (SR 181).
    Epc5 = 181,
    /// Exception PC level 6 (SR 182).
    Epc6 = 182,
    /// Exception PC level 7 (SR 183).
    Epc7 = 183,
    /// Double exception PC (SR 192).
    Depc = 192,
    /// Exception PS level 2 (SR 194).
    Eps2 = 194,
    /// Exception PS level 3 (SR 195).
    Eps3 = 195,
    /// Exception PS level 4 (SR 196).
    Eps4 = 196,
    /// Exception PS level 5 (SR 197).
    Eps5 = 197,
    /// Exception PS level 6 (SR 198).
    Eps6 = 198,
    /// Exception PS level 7 (SR 199).
    Eps7 = 199,
    /// Exception save level 1 (SR 209).
    Excsave1 = 209,
    /// Exception save level 2 (SR 210).
    Excsave2 = 210,
    /// Exception save level 3 (SR 211).
    Excsave3 = 211,
    /// Exception save level 4 (SR 212).
    Excsave4 = 212,
    /// Exception save level 5 (SR 213).
    Excsave5 = 213,
    /// Exception save level 6 (SR 214).
    Excsave6 = 214,
    /// Exception save level 7 (SR 215).
    Excsave7 = 215,
    /// Pending interrupts on read, `INTSET` on write (SR 226).
    Interrupt = 226,
    /// Interrupt clear on write (SR 227).
    Intclear = 227,
    /// Interrupt enable mask (SR 228).
    Intenable = 228,
    /// Processor state (SR 230).
    Ps = 230,
    /// Exception vector base address (SR 231).
    Vecbase = 231,
    /// Exception cause (SR 232).
    Exccause = 232,
    /// Cycle counter (SR 234).
    Ccount = 234,
    /// Processor ID (SR 235).
    Prid = 235,
    /// Exception virtual address (SR 238).
    Excvaddr = 238,
    /// Timer compare 0 (SR 240).
    Ccompare0 = 240,
    /// Timer compare 1 (SR 241).
    Ccompare1 = 241,
    /// Timer compare 2 (SR 242).
    Ccompare2 = 242,
    /// Miscellaneous register 0 (SR 244).
    Misc0 = 244,
    /// Miscellaneous register 1 (SR 245).
    Misc1 = 245,
    /// Miscellaneous register 2 (SR 246).
    Misc2 = 246,
    /// Miscellaneous register 3 (SR 247).
    Misc3 = 247,
}

/// Collection of Xtensa LX6 special registers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpecialRegs {
    /// `LITBASE` (SR 5).
    pub litbase: u32,
    /// `VECBASE` (SR 231).
    pub vecbase: u32,
    /// `EPC1`..`EPC7` (indices 0..7).
    pub epc: [u32; 7],
    /// `EPS2`..`EPS7` (indices 0..6).
    pub eps: [u32; 6],
    /// `EXCSAVE1`..`EXCSAVE7` (indices 0..7).
    pub excsave: [u32; 7],
    /// `EXCCAUSE` (SR 232).
    pub exccause: u32,
    /// `EXCVADDR` (SR 238).
    pub excvaddr: u32,
    /// `DEPC` (SR 192).
    pub depc: u32,
    /// `INTENABLE` (SR 228).
    pub intenable: u32,
    /// `INTERRUPT` (SR 226).
    pub interrupt: u32,
    /// `CCOUNT` (SR 234).
    pub ccount: u32,
    /// `CCOMPARE0`..`CCOMPARE2`.
    pub ccompare: [u32; 3],
    /// `MISC0`..`MISC3`.
    pub misc: [u32; 4],
    /// `PRID` (SR 235).
    pub prid: u32,
    /// `SCOMPARE1` (SR 12).
    pub scompare1: u32,
}
