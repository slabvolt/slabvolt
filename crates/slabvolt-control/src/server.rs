//! JSON-RPC 2.0 control server over loopback TCP and Unix domain sockets (I1).

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

use crate::ControlError;
use crate::auth::{SessionFile, SessionToken, validate_loopback};
use crate::protocol::{
    PROTOCOL_VERSION, ResetMode, RpcRequest, RpcResponse, SerialEndpoints, decode_base64, encode_base64, error_code,
};
#[cfg(unix)]
use crate::serial::PtyBridge;
use crate::serial::{RawTcpSerialServer, Rfc2217Server};
use crate::session::SimHost;
use crate::watch::FirmwareWatcher;

const ACCEPT_POLL: Duration = Duration::from_millis(5);
const SIM_TICK_INTERVAL: Duration = Duration::from_millis(5);
const SIM_TICK_QUANTUM_PS: u64 = 1_000_000_000; // 1 ms virtual quantum per tick
const DEFAULT_STEP_US: u64 = 1_000;

/// Configuration for starting a [`ControlServer`].
#[derive(Debug, Clone)]
pub struct ControlConfig {
    /// Loopback TCP listen address for JSON-RPC 2.0 (default `127.0.0.1:0`).
    pub listen_tcp: SocketAddr,
    /// Optional Unix domain socket path for JSON-RPC 2.0 (Unix only).
    pub listen_unix: Option<PathBuf>,
    /// Optional RFC 2217 loopback TCP listen address.
    pub rfc2217_addr: Option<SocketAddr>,
    /// Optional raw TCP serial loopback listen address.
    pub raw_tcp_addr: Option<SocketAddr>,
    /// Enable a Unix PTY bridge for UART0 (ignored on non-Unix).
    pub enable_pty: bool,
    /// Optional firmware file or build directory to watch for hot reload (I4).
    pub watch_path: Option<PathBuf>,
    /// Debounce window for the firmware watcher (default 100 ms).
    pub watch_debounce: Duration,
    /// Optional session discovery file path (written with 0600 on Unix, removed on drop).
    pub session_file: Option<PathBuf>,
    /// Start simulation playing immediately (default `false` -> paused).
    pub start_running: bool,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            listen_tcp: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            listen_unix: None,
            rfc2217_addr: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
            raw_tcp_addr: None,
            enable_pty: false,
            watch_path: None,
            watch_debounce: Duration::from_millis(100),
            session_file: None,
            start_running: false,
        }
    }
}

/// Running JSON-RPC 2.0 control server, virtual serial ports, and optional watcher.
pub struct ControlServer {
    tcp_addr: SocketAddr,
    unix_path: Option<PathBuf>,
    token: SessionToken,
    host: SimHost,
    stop: Arc<AtomicBool>,
    rfc2217: Option<Rfc2217Server>,
    raw_tcp: Option<RawTcpSerialServer>,
    #[cfg(unix)]
    pty: Option<PtyBridge>,
    watcher: Option<FirmwareWatcher>,
    session_file: Option<SessionFile>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for ControlServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlServer")
            .field("tcp_addr", &self.tcp_addr)
            .field("unix_path", &self.unix_path)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl ControlServer {
    /// Start the control server, optional serial endpoints, and optional watcher.
    ///
    /// # Errors
    /// Returns [`ControlError::NonLoopbackBind`] if any TCP bind address is non-loopback,
    /// or [`ControlError::Io`] / [`ControlError::Rng`] on setup failure.
    pub fn start(host: SimHost, config: ControlConfig) -> Result<Self, ControlError> {
        validate_loopback(config.listen_tcp)?;
        if let Some(addr) = config.rfc2217_addr {
            validate_loopback(addr)?;
        }
        if let Some(addr) = config.raw_tcp_addr {
            validate_loopback(addr)?;
        }

        let token = SessionToken::generate()?;
        if config.start_running {
            host.play();
        }

        let rfc2217 = match config.rfc2217_addr {
            Some(addr) => Some(Rfc2217Server::start(addr, host.clone())?),
            None => None,
        };
        let raw_tcp = match config.raw_tcp_addr {
            Some(addr) => Some(RawTcpSerialServer::start(addr, host.clone())?),
            None => None,
        };
        #[cfg(unix)]
        let pty = if config.enable_pty {
            Some(PtyBridge::start(host.clone())?)
        } else {
            None
        };

        let endpoints = SerialEndpoints {
            rfc2217_url: rfc2217.as_ref().map(Rfc2217Server::url),
            raw_tcp_addr: raw_tcp.as_ref().map(|s| s.local_addr().to_string()),
            #[cfg(unix)]
            pty_path: pty.as_ref().map(|p| p.slave_path().display().to_string()),
            #[cfg(not(unix))]
            pty_path: None,
        };
        host.set_serial_endpoints(endpoints.clone());

        let watcher = config
            .watch_path
            .map(|path| FirmwareWatcher::start(path, host.clone(), config.watch_debounce, Duration::from_millis(25)));

        let listener = TcpListener::bind(config.listen_tcp)?;
        let tcp_addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();

        // Background sim ticker thread.
        {
            let stop_tick = Arc::clone(&stop);
            let host_tick = host.clone();
            threads.push(thread::spawn(move || {
                while !stop_tick.load(Ordering::Relaxed) {
                    let _ = host_tick.tick_if_running(SIM_TICK_QUANTUM_PS);
                    thread::sleep(SIM_TICK_INTERVAL);
                }
            }));
        }

        // Loopback TCP JSON-RPC listener thread.
        {
            let stop_tcp = Arc::clone(&stop);
            let host_tcp = host.clone();
            let token_tcp = token.clone();
            threads.push(thread::spawn(move || {
                while !stop_tcp.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let h = host_tcp.clone();
                            let t = token_tcp.clone();
                            let s = Arc::clone(&stop_tcp);
                            thread::spawn(move || handle_rpc_stream(stream, &h, &t, &s));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
                        Err(_) => break,
                    }
                }
            }));
        }

        // Optional Unix domain socket listener thread.
        #[cfg(unix)]
        let mut unix_path: Option<PathBuf> = None;
        #[cfg(not(unix))]
        let unix_path: Option<PathBuf> = None;
        #[cfg(unix)]
        if let Some(path) = config.listen_unix {
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::net::UnixListener;
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            let ulistener = UnixListener::bind(&path)?;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            ulistener.set_nonblocking(true)?;
            unix_path = Some(path);
            let stop_u = Arc::clone(&stop);
            let host_u = host.clone();
            let token_u = token.clone();
            threads.push(thread::spawn(move || {
                while !stop_u.load(Ordering::Relaxed) {
                    match ulistener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let h = host_u.clone();
                            let t = token_u.clone();
                            let s = Arc::clone(&stop_u);
                            thread::spawn(move || handle_rpc_stream(stream, &h, &t, &s));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
                        Err(_) => break,
                    }
                }
            }));
        }

        let session_file = match config.session_file {
            Some(path) => {
                let meta = json!({
                    "pid": std::process::id(),
                    "protocol_version": PROTOCOL_VERSION,
                    "control_tcp": tcp_addr.to_string(),
                    "control_unix": unix_path.as_ref().map(|p| p.display().to_string()),
                    "serial": endpoints,
                    "token": token.expose_secret(),
                });
                Some(SessionFile::write(path, &meta)?)
            }
            None => None,
        };

        Ok(Self {
            tcp_addr,
            unix_path,
            token,
            host,
            stop,
            rfc2217,
            raw_tcp,
            #[cfg(unix)]
            pty,
            watcher,
            session_file,
            threads,
        })
    }

    /// Bound loopback TCP address for JSON-RPC 2.0.
    #[must_use]
    pub fn tcp_addr(&self) -> SocketAddr {
        self.tcp_addr
    }

    /// Bound Unix domain socket path, if enabled.
    #[must_use]
    pub fn unix_path(&self) -> Option<&Path> {
        self.unix_path.as_deref()
    }

    /// Bound RFC 2217 loopback address, if enabled.
    #[must_use]
    pub fn rfc2217_addr(&self) -> Option<SocketAddr> {
        self.rfc2217.as_ref().map(Rfc2217Server::local_addr)
    }

    /// Bound raw TCP serial loopback address, if enabled.
    #[must_use]
    pub fn raw_tcp_addr(&self) -> Option<SocketAddr> {
        self.raw_tcp.as_ref().map(RawTcpSerialServer::local_addr)
    }

    /// Unix PTY slave device path, if enabled.
    #[cfg(unix)]
    #[must_use]
    pub fn pty_path(&self) -> Option<&Path> {
        self.pty.as_ref().map(PtyBridge::slave_path)
    }

    /// Session bearer token (never logged).
    #[must_use]
    pub fn token(&self) -> &SessionToken {
        &self.token
    }

    /// Path to the session discovery file, if written.
    #[must_use]
    pub fn session_file_path(&self) -> Option<&Path> {
        self.session_file.as_ref().map(SessionFile::path)
    }

    /// Access the shared [`SimHost`].
    #[must_use]
    pub fn host(&self) -> &SimHost {
        &self.host
    }

    /// Returns `true` once shutdown has been requested (via `session.shutdown` or [`Self::shutdown`]).
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Stop all listeners, serial bridges, and watcher threads cleanly.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut w) = self.watcher.take() {
            w.stop();
        }
        if let Some(mut r) = self.rfc2217.take() {
            r.stop();
        }
        if let Some(mut r) = self.raw_tcp.take() {
            r.stop();
        }
        #[cfg(unix)]
        if let Some(mut p) = self.pty.take() {
            p.stop();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        if let Some(ref upath) = self.unix_path {
            let _ = std::fs::remove_file(upath);
        }
        self.session_file.take();
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_rpc_stream<S: Read + Write>(stream: S, host: &SimHost, token: &SessionToken, stop: &AtomicBool) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = dispatch_json_line(trimmed, host, token, stop);
                if let Ok(mut encoded) = serde_json::to_string(&resp) {
                    encoded.push('\n');
                    if reader.get_mut().write_all(encoded.as_bytes()).is_err() {
                        break;
                    }
                    let _ = reader.get_mut().flush();
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
}

/// Parse, authenticate, and dispatch a single JSON-RPC 2.0 request line.
pub fn dispatch_json_line(line: &str, host: &SimHost, expected_token: &SessionToken, stop: &AtomicBool) -> RpcResponse {
    let req: RpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            return RpcResponse::err(Value::Null, error_code::PARSE_ERROR, format!("parse error: {e}"));
        }
    };
    if req.jsonrpc != "2.0" {
        return RpcResponse::err(req.id, error_code::INVALID_REQUEST, "jsonrpc must be \"2.0\"");
    }

    // Constant-time per-session token check on every request.
    let candidate = req
        .token
        .as_deref()
        .or_else(|| req.params.get("token").and_then(Value::as_str));
    match candidate {
        Some(tok) if expected_token.verify(tok) => {}
        _ => {
            return RpcResponse::err(req.id, error_code::UNAUTHORIZED, "missing or invalid session token");
        }
    }

    match req.method.as_str() {
        "session.info" => {
            let status = host.status();
            RpcResponse::ok(
                req.id,
                json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "slabvolt_version": env!("CARGO_PKG_VERSION"),
                    "mcu_refdes": status.mcu_refdes,
                    "circuit_path": host.circuit_path().map(|p| p.display().to_string()),
                    "watch_path": host.watch_path().map(|p| p.display().to_string()),
                    "serial": host.serial_endpoints(),
                }),
            )
        }
        "session.shutdown" => {
            stop.store(true, Ordering::Relaxed);
            RpcResponse::ok(req.id, json!({ "shutting_down": true }))
        }
        "circuit.status" | "sim.state" => {
            let status = host.status();
            RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null))
        }
        "sim.play" | "sim.run" => {
            host.play();
            let status = host.status();
            RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null))
        }
        "sim.pause" => {
            host.pause();
            let status = host.status();
            RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null))
        }
        "sim.step" => {
            let duration_ps = if let Some(ps) = req.params.get("duration_ps").and_then(Value::as_u64) {
                ps
            } else {
                let us = req
                    .params
                    .get("duration_us")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_STEP_US);
                us.saturating_mul(1_000_000)
            };
            match host.step_ps(duration_ps) {
                Ok(status) => RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null)),
                Err(e) => RpcResponse::err(req.id, error_code::SIM_ERROR, e.to_string()),
            }
        }
        "sim.reset" => {
            let mode = match req.params.get("mode").and_then(Value::as_str) {
                None | Some("en") => ResetMode::En,
                Some("power_on") => ResetMode::PowerOn,
                Some("download") => ResetMode::Download,
                Some(other) => {
                    return RpcResponse::err(
                        req.id,
                        error_code::INVALID_PARAMS,
                        format!("unknown reset mode '{other}' (expected en, power_on, or download)"),
                    );
                }
            };
            match host.reset(mode) {
                Ok(status) => RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null)),
                Err(e) => RpcResponse::err(req.id, error_code::SIM_ERROR, e.to_string()),
            }
        }
        "sim.setSpeed" => {
            let Some(speed) = req.params.get("speed").and_then(Value::as_f64) else {
                return RpcResponse::err(req.id, error_code::INVALID_PARAMS, "missing numeric parameter 'speed'");
            };
            match host.set_speed(speed) {
                Ok(()) => {
                    let status = host.status();
                    RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null))
                }
                Err(e) => RpcResponse::err(req.id, error_code::INVALID_PARAMS, e.to_string()),
            }
        }
        "firmware.load" | "firmware.reload" => {
            if let Some(path_str) = req.params.get("path").and_then(Value::as_str) {
                match host.load_firmware_path(Path::new(path_str)) {
                    Ok(status) => RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null)),
                    Err(e) => RpcResponse::err(req.id, error_code::FIRMWARE_ERROR, e.to_string()),
                }
            } else if let Some(b64) = req.params.get("data_base64").and_then(Value::as_str) {
                match decode_base64(b64) {
                    Ok(bytes) => match host.load_firmware_bytes(&bytes, None) {
                        Ok(status) => RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null)),
                        Err(e) => RpcResponse::err(req.id, error_code::FIRMWARE_ERROR, e.to_string()),
                    },
                    Err(e) => RpcResponse::err(req.id, error_code::INVALID_PARAMS, e),
                }
            } else {
                RpcResponse::err(
                    req.id,
                    error_code::INVALID_PARAMS,
                    "expected 'path' or 'data_base64' parameter",
                )
            }
        }
        "flash.write" => {
            let Some(offset_u64) = req.params.get("offset").and_then(Value::as_u64) else {
                return RpcResponse::err(req.id, error_code::INVALID_PARAMS, "missing integer parameter 'offset'");
            };
            let Ok(offset) = u32::try_from(offset_u64) else {
                return RpcResponse::err(req.id, error_code::INVALID_PARAMS, "offset out of u32 range");
            };
            let reset = req.params.get("reset").and_then(Value::as_bool).unwrap_or(false);
            let bytes = if let Some(b64) = req.params.get("data_base64").and_then(Value::as_str) {
                match decode_base64(b64) {
                    Ok(b) => b,
                    Err(e) => return RpcResponse::err(req.id, error_code::INVALID_PARAMS, e),
                }
            } else if let Some(path_str) = req.params.get("path").and_then(Value::as_str) {
                match std::fs::read(path_str) {
                    Ok(b) => b,
                    Err(e) => return RpcResponse::err(req.id, error_code::FIRMWARE_ERROR, e.to_string()),
                }
            } else {
                return RpcResponse::err(req.id, error_code::INVALID_PARAMS, "expected 'path' or 'data_base64'");
            };
            match host.write_flash(offset, &bytes, reset) {
                Ok(status) => RpcResponse::ok(req.id, serde_json::to_value(status).unwrap_or(Value::Null)),
                Err(e) => RpcResponse::err(req.id, error_code::SIM_ERROR, e.to_string()),
            }
        }
        "uart.send" => {
            let bytes = if let Some(text) = req.params.get("text").and_then(Value::as_str) {
                text.as_bytes().to_vec()
            } else if let Some(b64) = req.params.get("data_base64").and_then(Value::as_str) {
                match decode_base64(b64) {
                    Ok(b) => b,
                    Err(e) => return RpcResponse::err(req.id, error_code::INVALID_PARAMS, e),
                }
            } else {
                return RpcResponse::err(req.id, error_code::INVALID_PARAMS, "expected 'text' or 'data_base64'");
            };
            match host.push_uart_rx(&bytes) {
                Ok(()) => RpcResponse::ok(req.id, json!({ "queued_bytes": bytes.len() })),
                Err(e) => RpcResponse::err(req.id, error_code::SIM_ERROR, e.to_string()),
            }
        }
        "uart.read" => {
            let offset = req.params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let (bytes, next_offset) = host.read_uart_tx(offset);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            RpcResponse::ok(
                req.id,
                json!({
                    "text": text,
                    "data_base64": encode_base64(&bytes),
                    "next_offset": next_offset,
                }),
            )
        }
        "serial.ports" => {
            let endpoints = host.serial_endpoints();
            RpcResponse::ok(req.id, serde_json::to_value(endpoints).unwrap_or(Value::Null))
        }
        "watch.status" => RpcResponse::ok(
            req.id,
            json!({
                "watch_path": host.watch_path().map(|p| p.display().to_string()),
                "firmware_reloads": host.status().firmware_reloads,
            }),
        ),
        other => RpcResponse::err(
            req.id,
            error_code::METHOD_NOT_FOUND,
            format!("unknown method '{other}'"),
        ),
    }
}
