//! Error types for the out-of-process QEMU sidecar IPC client.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Failure communicating with or supervising the external QEMU sidecar process.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum IpcError {
    /// No `qemu-system-xtensa` binary was found in the explicit path,
    /// `SLABVOLT_QEMU_XTENSA`, or `PATH`.
    #[error(
        "could not find `qemu-system-xtensa` (searched: {searched}); \
         install Espressif's QEMU fork and set SLABVOLT_QEMU_XTENSA or add it to PATH"
    )]
    BinaryNotFound {
        /// Human-readable list of locations checked.
        searched: String,
    },

    /// Spawning the sidecar child process failed.
    #[error("failed to spawn sidecar process `{}`: {source}", program.display())]
    SpawnFailed {
        /// Program path that could not be spawned.
        program: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },

    /// Pipe or socket I/O error.
    #[error("sidecar I/O error: {0}")]
    Io(#[from] io::Error),

    /// Malformed frame, invalid JSON, or violated protocol invariant.
    #[error("sidecar protocol error: {0}")]
    Protocol(String),

    /// The sidecar speaks an incompatible protocol version.
    #[error("sidecar protocol version mismatch: expected {expected}, got {actual}")]
    VersionMismatch {
        /// Version supported by this client.
        expected: u32,
        /// Version reported by the sidecar.
        actual: u32,
    },

    /// The sidecar explicitly reported a runtime fault.
    #[error("sidecar reported error: {0}")]
    SidecarFault(String),

    /// The sidecar exited unexpectedly before completing the request.
    #[error("sidecar process exited unexpectedly (status: {status:?})")]
    ProcessExited {
        /// Exit code when available.
        status: Option<i32>,
    },
}
