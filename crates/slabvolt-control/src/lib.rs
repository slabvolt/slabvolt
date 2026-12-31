//! Editor integration foundations: JSON-RPC 2.0 control server (I1),
//! virtual serial port with RFC 2217 / raw TCP / Unix PTY and ESP32-C3
//! DTR/RTS auto-reset (I2), and firmware build watcher with hot reload (I4).

pub mod auth;
pub mod protocol;
pub mod rfc2217;
pub mod serial;
pub mod server;
pub mod session;
pub mod watch;

/// Errors returned by control-server, serial, and watcher operations.
#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    /// Attempted to bind a non-loopback address.
    #[error("refusing to bind non-loopback address {0}; only loopback addresses are permitted")]
    NonLoopbackBind(std::net::SocketAddr),
    /// I/O failure.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Random number generator failure.
    #[error("random token generation failed: {0}")]
    Rng(String),
    /// Simulation or circuit error.
    #[error("simulation error: {0}")]
    Sim(String),
    /// Firmware load error.
    #[error("firmware error: {0}")]
    Firmware(String),
}
