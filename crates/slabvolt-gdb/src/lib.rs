//! GDB Remote Serial Protocol (RSP) stub for Slabvolt.
//!
//! Exposes an ESP32-C3 RV32IMC hart — either standalone ([`SocBackend`]) or
//! inside a mixed-signal simulation ([`SessionBackend`]) — over TCP
//! (`127.0.0.1:<port>`, `target extended-remote`).
//!
//! While halted in GDB, virtual time and the analog engine stop at the exact
//! virtual instant of the halt or breakpoint and do not advance until the
//! debugger steps or resumes.

mod arch;
mod backend;
mod server;
mod target;

use slabvolt_core::SimTime;
use thiserror::Error;

pub use arch::{CPU_XML, CSR_XML, TARGET_XML, read_csr, write_csr};
pub use backend::{DebugBackend, ResetMode, RunStop, SessionBackend, SocBackend};
pub use server::{DisconnectReason, GdbServer, ServerConfig};
pub use target::SlabvoltGdbTarget;

/// Default TCP port used by the Slabvolt GDB stub (matches OpenOCD).
pub const DEFAULT_PORT: u16 = 3333;

/// Default simulation quantum between GDB interrupt polls (50 us).
pub const DEFAULT_QUANTUM: SimTime = SimTime::from_us(50);

/// Errors returned by the GDB server and backends.
#[derive(Debug, Error)]
pub enum GdbError {
    /// I/O error while binding, accepting, or speaking RSP over TCP.
    #[error("gdb I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The requested MCU component was not found or is not an ESP32-C3 engine.
    #[error("no ESP32-C3 engine found for component '{refdes}'")]
    UnknownMcu {
        /// Component reference designator (for example `U1`).
        refdes: String,
    },
    /// Simulation engine error while stepping or continuing the target.
    #[error("simulation error: {0}")]
    Sim(String),
    /// Fatal GDB protocol error.
    #[error("gdb protocol error: {0}")]
    Protocol(String),
}
