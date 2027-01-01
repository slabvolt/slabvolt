//! Clean-room native Rust Xtensa LX6 CPU core for the classic ESP32.
//!
//! Implements the Xtensa LX6 integer ISA (core 24-bit instructions, 16-bit
//! Code Density `.N` instructions, 64-register windowed ABI with overflow and
//! underflow traps, zero-overhead loops, conditional store `S32C1I`, special
//! registers, `CCOUNT`/`CCOMPARE` timers, and vectored exception/interrupt
//! dispatch via `VECBASE`).
//!
//! The core is a self-contained, `wasm32`-clean state machine with no external
//! dependencies: [`XtensaHart::step`] executes one instruction against any
//! [`Bus`], allowing a SoC crate to provide the memory map and peripherals.
//!
//! ```
//! # fn main() -> Result<(), slabvolt_cpu_xtensa::BusError> {
//! use slabvolt_cpu_xtensa::{FlatBus, HartConfig, RunExit, XtensaHart, asm};
//!
//! let base = 0x4008_0000;
//! let mut bus = FlatBus::new(base, 4096);
//! let mut code = Vec::new();
//! code.extend_from_slice(&asm::movi(2, 40));
//! code.extend_from_slice(&asm::addi_n(2, 2, 2));
//! code.extend_from_slice(&asm::break_n(0));
//! bus.load_bytes(base, &code)?;
//!
//! let mut hart = XtensaHart::new(HartConfig {
//!     reset_pc: base,
//!     ..HartConfig::default()
//! });
//! assert!(matches!(hart.run(&mut bus, 100), RunExit::Halted { .. }));
//! assert_eq!(hart.state().read_a(2), 42);
//! # Ok(())
//! # }
//! ```

pub mod asm;
pub mod bus;
pub mod decode;
pub mod hart;
pub mod sreg;
pub mod state;
pub mod trap;

#[cfg(test)]
mod tests;

pub use bus::{AccessKind, Bus, BusError, FlatBus};
pub use decode::{B4CONST, B4CONSTU, DecodedInstr, Instr, decode};
pub use hart::{HartConfig, XtensaHart};
pub use sreg::{Ps, SpecialReg, SpecialRegs};
pub use state::XtensaState;
pub use trap::{BreakAction, ExceptionCause, HaltReason, RunExit, StepOutcome};
