//! Deterministic out-of-process loopback sidecar server for CI and integration tests.
//!
//! Speaks the exact same NDJSON stdio wire protocol as a real QEMU sidecar bridge,
//! allowing end-to-end process-spawn, pipe-framing, GPIO/UART event, and analog
//! co-simulation tests on Linux, macOS, and Windows without requiring `qemu-system-xtensa`
//! to be preinstalled.

use std::io::{self, BufRead, Write};

use crate::error::IpcError;
use crate::protocol::{
    HostMsg, PROTOCOL_VERSION, PinState, SidecarEvent, SidecarMsg, decode_host_msg, encode_sidecar_msg,
};
use crate::time::NS_TO_PS;

/// Configuration for the deterministic loopback sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackConfig {
    /// Target chip name reported during handshake.
    pub chip: String,
    /// GPIO pin driven by the blinky program.
    pub blink_pin: u8,
    /// Full blink period in picoseconds (50% duty cycle).
    pub period_ps: u64,
    /// Optional GPIO input pin echoed onto `echo_out_pin`.
    pub echo_in_pin: Option<u8>,
    /// Output GPIO pin driven when `echo_in_pin` changes.
    pub echo_out_pin: Option<u8>,
    /// Banner printed on UART0 at boot (`at_ps = 10_000_000`, i.e. 10 µs).
    pub uart_banner: String,
}

impl Default for LoopbackConfig {
    fn default() -> Self {
        Self {
            chip: "esp32".into(),
            blink_pin: 2,
            period_ps: 500_000_000,
            echo_in_pin: None,
            echo_out_pin: None,
            uart_banner: "slabvolt esp32 blinky\n".into(),
        }
    }
}

/// Serve the sidecar NDJSON protocol over `reader` and `writer` until `Shutdown` or EOF.
///
/// # Errors
///
/// Returns [`IpcError::Io`] or [`IpcError::Protocol`] on transport or framing errors.
pub fn serve_loopback<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    cfg: &LoopbackConfig,
) -> Result<(), IpcError> {
    let mut now_ps: u64 = 0;
    let mut next_edge_idx: u64 = 0;
    let mut banner_sent = false;
    let mut pending_echo: Vec<SidecarEvent> = Vec::new();
    let half_period_ps = (cfg.period_ps / 2).max(1);
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let reply = match decode_host_msg(trimmed) {
            Ok(HostMsg::Hello { protocol_version, .. }) => {
                if protocol_version != PROTOCOL_VERSION {
                    SidecarMsg::Error {
                        message: format!(
                            "unsupported protocol version {protocol_version}, expected {PROTOCOL_VERSION}"
                        ),
                    }
                } else {
                    SidecarMsg::HelloAck {
                        protocol_version: PROTOCOL_VERSION,
                        chip: cfg.chip.clone(),
                        tick_ps: NS_TO_PS,
                    }
                }
            }
            Ok(HostMsg::Step { until_ps }) => {
                let mut events = Vec::new();
                if !pending_echo.is_empty() {
                    events.append(&mut pending_echo);
                }
                if !banner_sent && until_ps >= 10_000_000 {
                    banner_sent = true;
                    if !cfg.uart_banner.is_empty() {
                        events.push(SidecarEvent::UartTx {
                            at_ps: 10_000_000,
                            uart: 0,
                            bytes: cfg.uart_banner.as_bytes().to_vec(),
                        });
                    }
                }
                loop {
                    let edge_time = (next_edge_idx + 1).saturating_mul(half_period_ps);
                    if edge_time > until_ps {
                        break;
                    }
                    let level = next_edge_idx.is_multiple_of(2);
                    events.push(SidecarEvent::PinOut {
                        at_ps: edge_time,
                        pin: cfg.blink_pin,
                        state: PinState::driven(level),
                    });
                    next_edge_idx += 1;
                }
                events.sort_by_key(|ev| match ev {
                    SidecarEvent::PinOut { at_ps, .. }
                    | SidecarEvent::UartTx { at_ps, .. }
                    | SidecarEvent::PeripheralWrite { at_ps, .. } => *at_ps,
                });
                now_ps = now_ps.max(until_ps);
                SidecarMsg::StepResult {
                    at_ps: now_ps,
                    events,
                    halted: false,
                }
            }
            Ok(HostMsg::SetPinInput { pin, level, at_ps }) => {
                if cfg.echo_in_pin == Some(pin)
                    && let Some(out_pin) = cfg.echo_out_pin
                {
                    pending_echo.push(SidecarEvent::PinOut {
                        at_ps: at_ps.max(now_ps),
                        pin: out_pin,
                        state: PinState::driven(level),
                    });
                }
                SidecarMsg::Ack
            }
            Ok(HostMsg::UartRx { .. }) => SidecarMsg::Ack,
            Ok(HostMsg::Reset) => {
                now_ps = 0;
                next_edge_idx = 0;
                banner_sent = false;
                pending_echo.clear();
                SidecarMsg::Ack
            }
            Ok(HostMsg::Shutdown) => {
                let encoded = encode_sidecar_msg(&SidecarMsg::Ack);
                let _ = writeln!(writer, "{encoded}");
                let _ = writer.flush();
                return Ok(());
            }
            Err(e) => SidecarMsg::Error { message: e.to_string() },
        };
        let encoded = encode_sidecar_msg(&reply);
        writeln!(writer, "{encoded}")?;
        writer.flush()?;
    }
}

/// Parse CLI arguments and run [`serve_loopback`] on process stdin/stdout.
///
/// # Errors
///
/// Returns [`IpcError`] if arguments are invalid or stdio I/O fails.
pub fn run_stdio_from_args<I: IntoIterator<Item = String>>(args: I) -> Result<(), IpcError> {
    let mut cfg = LoopbackConfig::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mode" => {
                let _ = iter.next();
            }
            "--pin" => {
                let v = iter
                    .next()
                    .ok_or_else(|| IpcError::Protocol("missing value for --pin".into()))?;
                cfg.blink_pin = v
                    .parse()
                    .map_err(|e| IpcError::Protocol(format!("invalid --pin `{v}`: {e}")))?;
            }
            "--period-us" => {
                let v = iter
                    .next()
                    .ok_or_else(|| IpcError::Protocol("missing value for --period-us".into()))?;
                let us: u64 = v
                    .parse()
                    .map_err(|e| IpcError::Protocol(format!("invalid --period-us `{v}`: {e}")))?;
                cfg.period_ps = us.saturating_mul(1_000_000);
            }
            "--echo-in" => {
                let v = iter
                    .next()
                    .ok_or_else(|| IpcError::Protocol("missing value for --echo-in".into()))?;
                cfg.echo_in_pin = Some(
                    v.parse()
                        .map_err(|e| IpcError::Protocol(format!("invalid --echo-in `{v}`: {e}")))?,
                );
            }
            "--echo-out" => {
                let v = iter
                    .next()
                    .ok_or_else(|| IpcError::Protocol("missing value for --echo-out".into()))?;
                cfg.echo_out_pin = Some(
                    v.parse()
                        .map_err(|e| IpcError::Protocol(format!("invalid --echo-out `{v}`: {e}")))?,
                );
            }
            "--banner" => {
                let v = iter
                    .next()
                    .ok_or_else(|| IpcError::Protocol("missing value for --banner".into()))?;
                cfg.uart_banner = v;
            }
            other => {
                return Err(IpcError::Protocol(format!("unknown flag `{other}`")));
            }
        }
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_loopback(stdin.lock(), stdout.lock(), &cfg)
}
