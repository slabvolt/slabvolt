//! `slabvolt serve`: headless JSON-RPC 2.0 control server, virtual serial port
//!
//! (RFC 2217 / raw TCP / Unix PTY), and debounced firmware hot-reload watcher.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use slabvolt_control::server::{ControlConfig, ControlServer};
use slabvolt_control::session::SimHost;
use slabvolt_soc_esp32c3::Esp32c3;

const SERVE_USAGE: &str = "Usage:
  slabvolt serve [FILE.circuit.toml] [--elf FILE.elf|FILE.bin] [--parts DIR]...
                 [--listen 127.0.0.1:0] [--unix PATH]
                 [--rfc2217 127.0.0.1:0 | --no-rfc2217] [--raw-serial 127.0.0.1:0] [--pty]
                 [--watch PATH] [--debounce-ms 100] [--session-file PATH] [--paused]
";

#[derive(Debug)]
struct ServeArgs {
    circuit: Option<PathBuf>,
    firmware: Option<PathBuf>,
    parts: Vec<PathBuf>,
    config: ControlConfig,
}

fn default_session_file() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("slabvolt-session.json");
    }
    std::env::temp_dir().join(format!("slabvolt-session-{}.json", std::process::id()))
}

fn parse_args(args: &[String]) -> Result<Option<ServeArgs>, String> {
    let mut circuit: Option<PathBuf> = None;
    let mut firmware: Option<PathBuf> = None;
    let mut parts: Vec<PathBuf> = Vec::new();
    let mut config = ControlConfig {
        listen_tcp: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        listen_unix: None,
        rfc2217_addr: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        raw_tcp_addr: None,
        enable_pty: false,
        watch_path: None,
        watch_debounce: Duration::from_millis(100),
        session_file: Some(default_session_file()),
        start_running: true,
    };

    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--elf" | "--firmware" => {
                firmware = Some(PathBuf::from(it.next().ok_or("--elf needs a file path")?));
            }
            "--parts" => {
                parts.push(PathBuf::from(it.next().ok_or("--parts needs a directory")?));
            }
            "--listen" => {
                let raw = it
                    .next()
                    .ok_or("--listen needs a loopback address (e.g. 127.0.0.1:4444)")?;
                config.listen_tcp = raw
                    .parse()
                    .map_err(|_| format!("invalid --listen address '{raw}' (expected host:port)"))?;
            }
            "--unix" => {
                config.listen_unix = Some(PathBuf::from(it.next().ok_or("--unix needs a socket path")?));
            }
            "--rfc2217" => {
                let raw = it
                    .next()
                    .ok_or("--rfc2217 needs a loopback address (e.g. 127.0.0.1:4000)")?;
                let addr: SocketAddr = raw
                    .parse()
                    .map_err(|_| format!("invalid --rfc2217 address '{raw}' (expected host:port)"))?;
                config.rfc2217_addr = Some(addr);
            }
            "--no-rfc2217" => {
                config.rfc2217_addr = None;
            }
            "--raw-serial" => {
                let raw = it.next().ok_or("--raw-serial needs a loopback address")?;
                let addr: SocketAddr = raw
                    .parse()
                    .map_err(|_| format!("invalid --raw-serial address '{raw}' (expected host:port)"))?;
                config.raw_tcp_addr = Some(addr);
            }
            "--pty" => {
                config.enable_pty = true;
            }
            "--watch" => {
                config.watch_path = Some(PathBuf::from(it.next().ok_or("--watch needs a file or directory")?));
            }
            "--debounce-ms" => {
                let raw = it.next().ok_or("--debounce-ms needs milliseconds")?;
                let ms: u64 = raw
                    .parse()
                    .map_err(|_| format!("invalid --debounce-ms value '{raw}'"))?;
                config.watch_debounce = Duration::from_millis(ms);
            }
            "--session-file" => {
                config.session_file = Some(PathBuf::from(it.next().ok_or("--session-file needs a path")?));
            }
            "--paused" => {
                config.start_running = false;
            }
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if circuit.is_none() => circuit = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }

    Ok(Some(ServeArgs {
        circuit,
        firmware,
        parts,
        config,
    }))
}

/// Run `slabvolt serve`.
pub fn run(args: &[String]) -> ExitCode {
    let parsed = match parse_args(args) {
        Ok(None) => {
            println!("{SERVE_USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Some(a)) => a,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("{SERVE_USAGE}");
            return ExitCode::from(2);
        }
    };

    let host = match &parsed.circuit {
        Some(path) => match SimHost::from_circuit_file(path, &parsed.parts) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => SimHost::standalone_esp32c3(Esp32c3::new()),
    };

    if let Some(fw) = &parsed.firmware
        && let Err(e) = host.load_firmware_path(fw)
    {
        eprintln!("error: loading firmware {}: {e}", fw.display());
        return ExitCode::FAILURE;
    }

    let mut server = match ControlServer::start(host, parsed.config) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Security rule: NEVER print the session token to stdout or stderr.
    eprintln!("slabvolt control server listening on {}", server.tcp_addr());
    if let Some(upath) = server.unix_path() {
        eprintln!("slabvolt unix socket: {}", upath.display());
    }
    if let Some(rfc) = server.rfc2217_addr() {
        eprintln!("slabvolt virtual serial (RFC 2217): rfc2217://{rfc}");
    }
    if let Some(raw) = server.raw_tcp_addr() {
        eprintln!("slabvolt virtual serial (raw TCP): {raw}");
    }
    #[cfg(unix)]
    if let Some(pty) = server.pty_path() {
        eprintln!("slabvolt virtual serial (PTY): {}", pty.display());
    }
    if let Some(sf) = server.session_file_path() {
        eprintln!("slabvolt session file (mode 0600): {}", sf.display());
    }

    while !server.is_stopped() {
        std::thread::sleep(Duration::from_millis(50));
    }
    server.shutdown();
    ExitCode::SUCCESS
}
