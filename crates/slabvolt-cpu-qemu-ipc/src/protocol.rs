//! Newline-delimited JSON (NDJSON) wire protocol between Slabvolt and the QEMU sidecar.

use std::collections::BTreeMap;

use crate::error::IpcError;
use crate::json::{JsonValue, hex_decode, hex_encode, parse_json};

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Electrical output state of a GPIO pad reported by the sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PinState {
    /// `Some(false)` = driven low, `Some(true)` = driven high, `None` = high-impedance.
    pub level: Option<bool>,
    /// IO MUX drive strength (0..=3).
    pub strength: u8,
    /// Weak pull-up enabled.
    pub pull_up: bool,
    /// Weak pull-down enabled.
    pub pull_down: bool,
}

impl PinState {
    /// High-impedance pad with no pulls.
    #[must_use]
    pub const fn hi_z() -> Self {
        Self {
            level: None,
            strength: 2,
            pull_up: false,
            pull_down: false,
        }
    }

    /// Driven push-pull pad at `level` with default strength 2 and no pulls.
    #[must_use]
    pub const fn driven(level: bool) -> Self {
        Self {
            level: Some(level),
            strength: 2,
            pull_up: false,
            pull_down: false,
        }
    }
}

/// Handshake metadata returned by the sidecar upon connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeInfo {
    /// Wire protocol version negotiated with the sidecar.
    pub protocol_version: u32,
    /// Target chip identifier (for example `"esp32"`).
    pub chip: String,
    /// Sidecar virtual-clock tick resolution in picoseconds.
    pub tick_ps: u64,
}

/// Message sent from Slabvolt (host) to the out-of-process sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMsg {
    /// Initial handshake establishing protocol version and target chip.
    Hello {
        /// Protocol version spoken by the host.
        protocol_version: u32,
        /// Target chip identifier (e.g. `"esp32"`).
        chip: String,
        /// Optional path to the flash/firmware image to boot.
        flash_image: Option<String>,
    },
    /// Advance the sidecar's virtual clock up to `until_ps` (picoseconds).
    Step {
        /// Target simulated time in picoseconds.
        until_ps: u64,
    },
    /// Deliver an external analog/digital logic level to an input GPIO pad.
    SetPinInput {
        /// GPIO number (0..=39 on classic ESP32).
        pin: u8,
        /// Logic level (`true` = high, `false` = low).
        level: bool,
        /// Exact simulated time in picoseconds.
        at_ps: u64,
    },
    /// Inject received bytes into a UART peripheral.
    UartRx {
        /// UART index (0, 1, or 2 on classic ESP32).
        uart: u8,
        /// Raw bytes delivered to the UART RX FIFO.
        bytes: Vec<u8>,
        /// Exact simulated time in picoseconds.
        at_ps: u64,
    },
    /// Reset the emulated SoC back to power-on state at time zero.
    Reset,
    /// Ask the sidecar to flush and exit cleanly.
    Shutdown,
}

/// A timestamped event emitted by the sidecar during a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarEvent {
    /// A GPIO pad changed its electrical drive state.
    PinOut {
        /// Exact simulated time in picoseconds.
        at_ps: u64,
        /// GPIO number.
        pin: u8,
        /// New electrical pad state.
        state: PinState,
    },
    /// Bytes transmitted by a UART peripheral.
    UartTx {
        /// Exact simulated time in picoseconds.
        at_ps: u64,
        /// UART index (0, 1, or 2).
        uart: u8,
        /// Transmitted bytes.
        bytes: Vec<u8>,
    },
    /// A peripheral register write observed on the SoC bus.
    PeripheralWrite {
        /// Exact simulated time in picoseconds.
        at_ps: u64,
        /// Physical MMIO address.
        addr: u32,
        /// 32-bit value written.
        value: u32,
    },
}

/// Message sent from the out-of-process sidecar back to Slabvolt (host).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarMsg {
    /// Handshake acknowledgement.
    HelloAck {
        /// Protocol version spoken by the sidecar.
        protocol_version: u32,
        /// Target chip identifier.
        chip: String,
        /// Virtual-clock resolution in picoseconds.
        tick_ps: u64,
    },
    /// Result of a [`HostMsg::Step`] command.
    StepResult {
        /// Sidecar virtual clock time reached in picoseconds.
        at_ps: u64,
        /// Chronologically ordered events produced during the step.
        events: Vec<SidecarEvent>,
        /// `true` if the CPU halted or powered down.
        halted: bool,
    },
    /// Generic acknowledgement for `SetPinInput`, `UartRx`, `Reset`, or `Shutdown`.
    Ack,
    /// Error reported by the sidecar.
    Error {
        /// Human-readable diagnostic message.
        message: String,
    },
}

/// Encode a [`HostMsg`] as a single-line JSON frame (without trailing newline).
#[must_use]
pub fn encode_host_msg(msg: &HostMsg) -> String {
    let mut map = BTreeMap::new();
    match msg {
        HostMsg::Hello {
            protocol_version,
            chip,
            flash_image,
        } => {
            map.insert("type".into(), JsonValue::Str("hello".into()));
            map.insert("protocol_version".into(), JsonValue::Uint(u64::from(*protocol_version)));
            map.insert("chip".into(), JsonValue::Str(chip.clone()));
            if let Some(img) = flash_image {
                map.insert("flash_image".into(), JsonValue::Str(img.clone()));
            }
        }
        HostMsg::Step { until_ps } => {
            map.insert("type".into(), JsonValue::Str("step".into()));
            map.insert("until_ps".into(), JsonValue::Uint(*until_ps));
        }
        HostMsg::SetPinInput { pin, level, at_ps } => {
            map.insert("type".into(), JsonValue::Str("set_pin_input".into()));
            map.insert("pin".into(), JsonValue::Uint(u64::from(*pin)));
            map.insert("level".into(), JsonValue::Bool(*level));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
        }
        HostMsg::UartRx { uart, bytes, at_ps } => {
            map.insert("type".into(), JsonValue::Str("uart_rx".into()));
            map.insert("uart".into(), JsonValue::Uint(u64::from(*uart)));
            map.insert("bytes_hex".into(), JsonValue::Str(hex_encode(bytes)));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
        }
        HostMsg::Reset => {
            map.insert("type".into(), JsonValue::Str("reset".into()));
        }
        HostMsg::Shutdown => {
            map.insert("type".into(), JsonValue::Str("shutdown".into()));
        }
    }
    JsonValue::Object(map).encode()
}

/// Decode a single-line JSON frame into a [`HostMsg`].
///
/// # Errors
///
/// Returns [`IpcError::Protocol`] if the line is not valid JSON or is missing required fields.
pub fn decode_host_msg(line: &str) -> Result<HostMsg, IpcError> {
    let val = parse_json(line)?;
    let obj = val.as_object()?;
    let kind = req_str(obj, "type")?;
    match kind {
        "hello" => Ok(HostMsg::Hello {
            protocol_version: req_u32(obj, "protocol_version")?,
            chip: req_str(obj, "chip")?.to_owned(),
            flash_image: match obj.get("flash_image") {
                Some(JsonValue::Null) | None => None,
                Some(v) => Some(v.as_str()?.to_owned()),
            },
        }),
        "step" => Ok(HostMsg::Step {
            until_ps: req_u64(obj, "until_ps")?,
        }),
        "set_pin_input" => Ok(HostMsg::SetPinInput {
            pin: req_u8(obj, "pin")?,
            level: req_bool(obj, "level")?,
            at_ps: req_u64(obj, "at_ps")?,
        }),
        "uart_rx" => Ok(HostMsg::UartRx {
            uart: req_u8(obj, "uart")?,
            bytes: hex_decode(req_str(obj, "bytes_hex")?)?,
            at_ps: req_u64(obj, "at_ps")?,
        }),
        "reset" => Ok(HostMsg::Reset),
        "shutdown" => Ok(HostMsg::Shutdown),
        other => Err(IpcError::Protocol(format!("unknown host message type `{other}`"))),
    }
}

/// Encode a [`SidecarMsg`] as a single-line JSON frame (without trailing newline).
#[must_use]
pub fn encode_sidecar_msg(msg: &SidecarMsg) -> String {
    let mut map = BTreeMap::new();
    match msg {
        SidecarMsg::HelloAck {
            protocol_version,
            chip,
            tick_ps,
        } => {
            map.insert("type".into(), JsonValue::Str("hello_ack".into()));
            map.insert("protocol_version".into(), JsonValue::Uint(u64::from(*protocol_version)));
            map.insert("chip".into(), JsonValue::Str(chip.clone()));
            map.insert("tick_ps".into(), JsonValue::Uint(*tick_ps));
        }
        SidecarMsg::StepResult { at_ps, events, halted } => {
            map.insert("type".into(), JsonValue::Str("step_result".into()));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
            map.insert(
                "events".into(),
                JsonValue::Array(events.iter().map(encode_event).collect()),
            );
            map.insert("halted".into(), JsonValue::Bool(*halted));
        }
        SidecarMsg::Ack => {
            map.insert("type".into(), JsonValue::Str("ack".into()));
        }
        SidecarMsg::Error { message } => {
            map.insert("type".into(), JsonValue::Str("error".into()));
            map.insert("message".into(), JsonValue::Str(message.clone()));
        }
    }
    JsonValue::Object(map).encode()
}

/// Decode a single-line JSON frame into a [`SidecarMsg`].
///
/// # Errors
///
/// Returns [`IpcError::Protocol`] if the line is malformed or contains unknown fields/types.
pub fn decode_sidecar_msg(line: &str) -> Result<SidecarMsg, IpcError> {
    let val = parse_json(line)?;
    let obj = val.as_object()?;
    let kind = req_str(obj, "type")?;
    match kind {
        "hello_ack" => Ok(SidecarMsg::HelloAck {
            protocol_version: req_u32(obj, "protocol_version")?,
            chip: req_str(obj, "chip")?.to_owned(),
            tick_ps: req_u64(obj, "tick_ps")?,
        }),
        "step_result" => {
            let raw_events = obj
                .get("events")
                .ok_or_else(|| IpcError::Protocol("missing `events`".into()))?
                .as_array()?;
            let mut events = Vec::with_capacity(raw_events.len());
            for item in raw_events {
                events.push(decode_event(item)?);
            }
            Ok(SidecarMsg::StepResult {
                at_ps: req_u64(obj, "at_ps")?,
                events,
                halted: req_bool(obj, "halted")?,
            })
        }
        "ack" => Ok(SidecarMsg::Ack),
        "error" => Ok(SidecarMsg::Error {
            message: req_str(obj, "message")?.to_owned(),
        }),
        other => Err(IpcError::Protocol(format!("unknown sidecar message type `{other}`"))),
    }
}

fn encode_event(ev: &SidecarEvent) -> JsonValue {
    let mut map = BTreeMap::new();
    match ev {
        SidecarEvent::PinOut { at_ps, pin, state } => {
            map.insert("kind".into(), JsonValue::Str("pin_out".into()));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
            map.insert("pin".into(), JsonValue::Uint(u64::from(*pin)));
            map.insert(
                "level".into(),
                match state.level {
                    Some(b) => JsonValue::Bool(b),
                    None => JsonValue::Null,
                },
            );
            map.insert("strength".into(), JsonValue::Uint(u64::from(state.strength)));
            map.insert("pull_up".into(), JsonValue::Bool(state.pull_up));
            map.insert("pull_down".into(), JsonValue::Bool(state.pull_down));
        }
        SidecarEvent::UartTx { at_ps, uart, bytes } => {
            map.insert("kind".into(), JsonValue::Str("uart_tx".into()));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
            map.insert("uart".into(), JsonValue::Uint(u64::from(*uart)));
            map.insert("bytes_hex".into(), JsonValue::Str(hex_encode(bytes)));
        }
        SidecarEvent::PeripheralWrite { at_ps, addr, value } => {
            map.insert("kind".into(), JsonValue::Str("peripheral_write".into()));
            map.insert("at_ps".into(), JsonValue::Uint(*at_ps));
            map.insert("addr".into(), JsonValue::Uint(u64::from(*addr)));
            map.insert("value".into(), JsonValue::Uint(u64::from(*value)));
        }
    }
    JsonValue::Object(map)
}

fn decode_event(val: &JsonValue) -> Result<SidecarEvent, IpcError> {
    let obj = val.as_object()?;
    let kind = req_str(obj, "kind")?;
    match kind {
        "pin_out" => {
            let level = match obj.get("level") {
                Some(JsonValue::Null) => None,
                Some(v) => Some(v.as_bool()?),
                None => return Err(IpcError::Protocol("missing `level` in pin_out".into())),
            };
            Ok(SidecarEvent::PinOut {
                at_ps: req_u64(obj, "at_ps")?,
                pin: req_u8(obj, "pin")?,
                state: PinState {
                    level,
                    strength: req_u8(obj, "strength")?,
                    pull_up: req_bool(obj, "pull_up")?,
                    pull_down: req_bool(obj, "pull_down")?,
                },
            })
        }
        "uart_tx" => Ok(SidecarEvent::UartTx {
            at_ps: req_u64(obj, "at_ps")?,
            uart: req_u8(obj, "uart")?,
            bytes: hex_decode(req_str(obj, "bytes_hex")?)?,
        }),
        "peripheral_write" => Ok(SidecarEvent::PeripheralWrite {
            at_ps: req_u64(obj, "at_ps")?,
            addr: req_u32(obj, "addr")?,
            value: req_u32(obj, "value")?,
        }),
        other => Err(IpcError::Protocol(format!("unknown event kind `{other}`"))),
    }
}

fn req_str<'a>(obj: &'a BTreeMap<String, JsonValue>, key: &str) -> Result<&'a str, IpcError> {
    obj.get(key)
        .ok_or_else(|| IpcError::Protocol(format!("missing field `{key}`")))?
        .as_str()
}

fn req_u64(obj: &BTreeMap<String, JsonValue>, key: &str) -> Result<u64, IpcError> {
    obj.get(key)
        .ok_or_else(|| IpcError::Protocol(format!("missing field `{key}`")))?
        .as_u64()
}

fn req_u32(obj: &BTreeMap<String, JsonValue>, key: &str) -> Result<u32, IpcError> {
    let v = req_u64(obj, key)?;
    u32::try_from(v).map_err(|_| IpcError::Protocol(format!("field `{key}` out of u32 range: {v}")))
}

fn req_u8(obj: &BTreeMap<String, JsonValue>, key: &str) -> Result<u8, IpcError> {
    let v = req_u64(obj, key)?;
    u8::try_from(v).map_err(|_| IpcError::Protocol(format!("field `{key}` out of u8 range: {v}")))
}

fn req_bool(obj: &BTreeMap<String, JsonValue>, key: &str) -> Result<bool, IpcError> {
    obj.get(key)
        .ok_or_else(|| IpcError::Protocol(format!("missing field `{key}`")))?
        .as_bool()
}
