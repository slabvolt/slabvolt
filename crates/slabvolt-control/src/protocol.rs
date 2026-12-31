//! JSON-RPC 2.0 protocol types for Slabvolt editor integration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Current control protocol version.
pub const PROTOCOL_VERSION: &str = "0.1";

/// JSON-RPC 2.0 error codes.
pub mod error_code {
    /// Invalid JSON was received.
    pub const PARSE_ERROR: i32 = -32700;
    /// The JSON sent is not a valid Request object.
    pub const INVALID_REQUEST: i32 = -32600;
    /// The method does not exist.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// Invalid method parameter(s).
    pub const INVALID_PARAMS: i32 = -32602;
    /// Internal JSON-RPC error.
    pub const INTERNAL_ERROR: i32 = -32603;
    /// Missing or invalid session token.
    pub const UNAUTHORIZED: i32 = -32001;
    /// Simulation error.
    pub const SIM_ERROR: i32 = -32003;
    /// Firmware error.
    pub const FIRMWARE_ERROR: i32 = -32004;
}

/// Incoming JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcRequest {
    /// Must be `"2.0"`.
    pub jsonrpc: String,
    /// Optional request id (echoed in response).
    #[serde(default)]
    pub id: Value,
    /// Method name (for example `"session.info"` or `"sim.step"`).
    pub method: String,
    /// Per-session bearer token (required on every request).
    #[serde(default)]
    pub token: Option<String>,
    /// Method parameters.
    #[serde(default)]
    pub params: Value,
}

/// Outgoing JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcResponse {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Echoed request id.
    pub id: Value,
    /// Result payload on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error payload on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcError {
    /// Numeric JSON-RPC / Slabvolt error code.
    pub code: i32,
    /// Short human-readable error message.
    pub message: String,
}

impl RpcResponse {
    /// Build a success response.
    #[must_use]
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Build an error response.
    #[must_use]
    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

/// Active virtual serial endpoints reported by `session.info` and `serial.ports`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct SerialEndpoints {
    /// RFC 2217 loopback address (`rfc2217://127.0.0.1:<port>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rfc2217_url: Option<String>,
    /// Raw TCP loopback address (`127.0.0.1:<port>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_tcp_addr: Option<String>,
    /// Unix PTY slave device path (for example `/dev/pts/4`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pty_path: Option<String>,
}

/// Reset mode for `sim.reset`.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResetMode {
    /// EN-pin reset (preserves RTC fast memory, normal SPI boot strapping).
    #[default]
    En,
    /// Full power-on reset (normal SPI boot strapping).
    PowerOn,
    /// Reset into ROM serial download mode (`GPIO9=0`, `STRAP_DOWNLOAD`).
    Download,
}

/// Snapshot of the running circuit and MCU returned by `circuit.status` / `sim.state`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CircuitStatus {
    /// Whether the background simulation loop is currently playing.
    pub running: bool,
    /// Current virtual simulation time in picoseconds.
    pub sim_time_ps: u64,
    /// Current virtual simulation time in seconds.
    pub sim_time_s: f64,
    /// Simulation speed multiplier.
    pub speed: f64,
    /// Reference designator of the active MCU (if any).
    pub mcu_refdes: Option<String>,
    /// Current `GPIO_STRAP_REG` value (for example `0x0c` SPI boot, `0x04` download).
    pub strapping: Option<u32>,
    /// Current EN pin level from the auto-reset circuit.
    pub en_high: bool,
    /// Current GPIO9 pin level from the auto-reset circuit.
    pub gpio9_high: bool,
    /// Number of chip resets performed.
    pub reset_count: u64,
    /// Number of firmware reloads performed (manual or via watcher).
    pub firmware_reloads: u64,
    /// Total UART0 TX bytes captured so far.
    pub uart_tx_bytes: usize,
    /// Current net voltages (V), sorted by net name.
    pub nodes: BTreeMap<String, f64>,
}

/// Encode bytes as standard base64 (RFC 4648) with padding.
#[must_use]
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode standard base64 (RFC 4648), ignoring ASCII whitespace.
///
/// # Errors
/// Returns `Err` if the input contains invalid characters or an invalid length.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("base64 length must be a multiple of 4".into());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                if i < 2 {
                    return Err("invalid base64 padding".into());
                }
                pad += 1;
                vals[i] = 0;
            } else {
                if pad > 0 {
                    return Err("non-padding byte after base64 padding".into());
                }
                vals[i] = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err(format!("invalid base64 byte: 0x{c:02x}")),
                };
            }
        }
        let n =
            (u32::from(vals[0]) << 18) | (u32::from(vals[1]) << 12) | (u32::from(vals[2]) << 6) | u32::from(vals[3]);
        out.push(((n >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if pad < 1 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}
