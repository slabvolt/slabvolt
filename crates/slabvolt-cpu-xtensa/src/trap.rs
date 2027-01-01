//! Exceptions, interrupt vectors, and step/run outcomes for Xtensa LX6.

/// Architectural `EXCCAUSE` values for Xtensa LX6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ExceptionCause {
    /// Undefined or illegal instruction encoding (cause 0).
    IllegalInstruction = 0,
    /// `SYSCALL` instruction (cause 1).
    Syscall = 1,
    /// Instruction fetch bus error (cause 2).
    InstructionFetchError = 2,
    /// Data load/store bus error (cause 3).
    LoadStoreError = 3,
    /// Level-1 interrupt (cause 4).
    Level1Interrupt = 4,
    /// `MOVSP` alloca exception (cause 5).
    Alloca = 5,
    /// Integer division or remainder by zero (cause 6).
    IntegerDivideByZero = 6,
    /// Unaligned load or store address (cause 9).
    LoadStoreAlignment = 9,
    /// Window overflow, 4-register spill (vector offset 0x000).
    WindowOverflow4 = 0x100,
    /// Window underflow, 4-register fill (vector offset 0x040).
    WindowUnderflow4 = 0x101,
    /// Window overflow, 8-register spill (vector offset 0x080).
    WindowOverflow8 = 0x102,
    /// Window underflow, 8-register fill (vector offset 0x0C0).
    WindowUnderflow8 = 0x103,
    /// Window overflow, 12-register spill (vector offset 0x100).
    WindowOverflow12 = 0x104,
    /// Window underflow, 12-register fill (vector offset 0x140).
    WindowUnderflow12 = 0x105,
    /// Debug exception (`BREAK` / `BREAK.N` with `BreakAction::DebugException`, vector offset 0x280).
    Debug = 0x106,
}

impl ExceptionCause {
    /// Raw `EXCCAUSE` register code for general exceptions (`None` for window vectors).
    #[must_use]
    pub const fn exccause_code(self) -> Option<u32> {
        match self {
            Self::IllegalInstruction => Some(0),
            Self::Syscall => Some(1),
            Self::InstructionFetchError => Some(2),
            Self::LoadStoreError => Some(3),
            Self::Level1Interrupt => Some(4),
            Self::Alloca => Some(5),
            Self::IntegerDivideByZero => Some(6),
            Self::LoadStoreAlignment => Some(9),
            Self::WindowOverflow4
            | Self::WindowUnderflow4
            | Self::WindowOverflow8
            | Self::WindowUnderflow8
            | Self::WindowOverflow12
            | Self::WindowUnderflow12
            | Self::Debug => None,
        }
    }

    /// Vector offset from `VECBASE` for window exceptions.
    #[must_use]
    pub const fn window_vector_offset(self) -> Option<u32> {
        match self {
            Self::WindowOverflow4 => Some(0x000),
            Self::WindowUnderflow4 => Some(0x040),
            Self::WindowOverflow8 => Some(0x080),
            Self::WindowUnderflow8 => Some(0x0C0),
            Self::WindowOverflow12 => Some(0x100),
            Self::WindowUnderflow12 => Some(0x140),
            _ => None,
        }
    }
}

/// How `BREAK` / `BREAK.N` behaves when executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BreakAction {
    /// Halt execution and return [`StepOutcome::Halted`].
    #[default]
    Halt,
    /// Raise a debug exception vector (`VECBASE + 0x280`).
    DebugException,
}

/// Why the hart halted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HaltReason {
    /// Executed `BREAK` or `BREAK.N` with [`BreakAction::Halt`].
    Break {
        /// Primary operand `s`.
        s: u8,
        /// Secondary operand `t` (0 for `BREAK.N`).
        t: u8,
    },
}

/// Result of executing a single step on [`crate::XtensaHart`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// Instruction retired cleanly, taking `cycles` clock cycles.
    Retired {
        /// Clock cycles consumed.
        cycles: u32,
    },
    /// Hart is waiting for an enabled interrupt (`WAITI`).
    Waiting {
        /// Idle cycles elapsed.
        cycles: u32,
    },
    /// An exception or interrupt trap was taken.
    Trapped {
        /// Exception cause.
        cause: ExceptionCause,
        /// Clock cycles consumed.
        cycles: u32,
    },
    /// Hart halted (e.g. `BREAK`).
    Halted(HaltReason),
}

/// Result of [`crate::XtensaHart::run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExit {
    /// Reached the caller's cycle budget.
    BudgetExhausted {
        /// Total cycles executed.
        cycles: u64,
    },
    /// Hart halted.
    Halted {
        /// Why it halted.
        reason: HaltReason,
        /// Total cycles executed.
        cycles: u64,
    },
    /// Hart entered `WAITI` with no pending interrupt.
    Waiting {
        /// Total cycles executed.
        cycles: u64,
    },
}
