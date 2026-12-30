//! Client for the out-of-process, GPL-2.0 QEMU sidecar protocol.
//!
//! This crate never links, vendors, or embeds QEMU. It discovers a user-supplied
//! `qemu-system-xtensa` binary (via `SLABVOLT_QEMU_XTENSA` or `PATH`), launches it as
//! an external child process, and communicates strictly over OS pipes using a
//! newline-delimited JSON (NDJSON) wire protocol.

mod discovery;
mod error;
mod json;
pub mod loopback;
mod protocol;
mod time;
mod transport;

pub use discovery::{DEFAULT_QEMU_BINARY, QEMU_ENV_VAR, QemuLaunchConfig, find_qemu_binary, find_qemu_binary_with};
pub use error::IpcError;
pub use protocol::{
    HandshakeInfo, HostMsg, PROTOCOL_VERSION, PinState, SidecarEvent, SidecarMsg, decode_host_msg, decode_sidecar_msg,
    encode_host_msg, encode_sidecar_msg,
};
pub use time::{NS_TO_PS, VirtualClock, qemu_ns_to_sim_time, sim_time_to_qemu_ns};
pub use transport::{ProcessTransport, SidecarClient, SidecarTransport, StepOutcome};
