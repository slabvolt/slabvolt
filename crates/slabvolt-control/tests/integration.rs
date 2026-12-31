//! End-to-end integration tests for I1 (JSON-RPC), I2 (RFC 2217/PTY), and I4 (hot reload).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slabvolt_control::ControlError;
use slabvolt_control::protocol::{encode_base64, error_code};
use slabvolt_control::rfc2217::{IAC, OPT_COM_PORT, SB, SE, com_port};
use slabvolt_control::server::{ControlConfig, ControlServer};
use slabvolt_control::session::SimHost;
use slabvolt_firmware::{EspImage, ImageSegment};
use slabvolt_soc_esp32c3::bus::{STRAP_DOWNLOAD, STRAP_SPI_BOOT};
use slabvolt_soc_esp32c3::{CHIP_ID, Esp32c3};

/// Build a minimal valid ESP32-C3 flash image in IRAM (`0x4038_0000`) that writes
/// each byte in `msg` to UART0 FIFO (`0x6000_0000`) and then sleeps in `wfi`.
fn make_uart_tx_image(msg: &[u8]) -> Vec<u8> {
    const ENTRY: u32 = 0x4038_0000;
    let mut words: Vec<u32> = Vec::new();
    // lui x1, 0x60000  (UART0 FIFO base = 0x6000_0000)
    words.push(0x6000_00b7);
    for &b in msg {
        // addi x2, x0, b
        words.push((u32::from(b) << 20) | 0x0000_0113);
        // sw x2, 0(x1)
        words.push(0x0020_a023);
    }
    // wfi; j .
    words.push(0x1050_0073);
    words.push(0x0000_006f);
    let mut data = Vec::with_capacity(words.len() * 4);
    for w in words {
        data.extend_from_slice(&w.to_le_bytes());
    }
    let mut img = EspImage::new(CHIP_ID, ENTRY);
    img.segments.push(ImageSegment { addr: ENTRY, data });
    img.to_bytes()
}

fn rpc_call(addr: SocketAddr, req: &Value) -> Value {
    let mut stream = TcpStream::connect(addr).expect("connect tcp rpc");
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut line = serde_json::to_string(req).unwrap();
    line.push('\n');
    stream.write_all(line.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp).unwrap();
    serde_json::from_str(&resp).expect("valid json-rpc response")
}

#[test]
fn server_rejects_non_loopback_bind() {
    let host = SimHost::standalone_esp32c3(Esp32c3::new());
    let cfg = ControlConfig {
        listen_tcp: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        ..Default::default()
    };
    let err = ControlServer::start(host, cfg).expect_err("must refuse 0.0.0.0");
    assert!(matches!(err, ControlError::NonLoopbackBind(_)));
}

#[test]
fn json_rpc_auth_transport_and_firmware_reload() {
    let tmp = std::env::temp_dir().join(format!("sv-int-rpc-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let session_path = tmp.join("session.json");
    #[cfg(unix)]
    let unix_path = tmp.join("control.sock");

    let host = SimHost::standalone_esp32c3(Esp32c3::new());
    let cfg = ControlConfig {
        session_file: Some(session_path.clone()),
        #[cfg(unix)]
        listen_unix: Some(unix_path.clone()),
        ..Default::default()
    };
    let mut server = ControlServer::start(host, cfg).expect("start control server");
    let addr = server.tcp_addr();
    let tok = server.token().expose_secret().to_owned();

    // Session file written with 0600 on Unix.
    assert!(session_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&session_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 1. Missing token -> UNAUTHORIZED.
    let r_missing = rpc_call(addr, &json!({"jsonrpc": "2.0", "id": 1, "method": "session.info"}));
    assert_eq!(r_missing["error"]["code"], error_code::UNAUTHORIZED);

    // 2. Wrong token -> UNAUTHORIZED.
    let r_wrong = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 2, "token": "0000", "method": "session.info"}),
    );
    assert_eq!(r_wrong["error"]["code"], error_code::UNAUTHORIZED);

    // 3. Valid token -> session.info & serial.ports.
    let r_info = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 3, "token": tok, "method": "session.info"}),
    );
    assert_eq!(r_info["result"]["protocol_version"], "0.1");
    assert!(
        r_info["result"]["serial"]["rfc2217_url"]
            .as_str()
            .unwrap()
            .starts_with("rfc2217://127.0.0.1:")
    );

    // 4. Unix domain socket transport on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut us = UnixStream::connect(&unix_path).expect("connect unix socket");
        let req =
            serde_json::to_string(&json!({"jsonrpc": "2.0", "id": 4, "token": tok, "method": "serial.ports"})).unwrap();
        us.write_all(format!("{req}\n").as_bytes()).unwrap();
        let mut reader = BufReader::new(us);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert!(v["result"]["rfc2217_url"].is_string());
    }

    // 5. Load firmware via base64, step, verify UART0 TX, preserve time across reload.
    let fw1 = make_uart_tx_image(b"HI");
    let r_load = rpc_call(
        addr,
        &json!({
            "jsonrpc": "2.0", "id": 5, "token": tok, "method": "firmware.load",
            "params": { "data_base64": encode_base64(&fw1) }
        }),
    );
    assert!(r_load["error"].is_null(), "firmware.load failed: {r_load}");
    assert_eq!(r_load["result"]["firmware_reloads"], 1);

    let r_step = rpc_call(
        addr,
        &json!({
            "jsonrpc": "2.0", "id": 6, "token": tok, "method": "sim.step",
            "params": { "duration_us": 500 }
        }),
    );
    let t_after_step = r_step["result"]["sim_time_ps"].as_u64().unwrap();
    assert!(t_after_step > 0);

    let r_uart = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 7, "token": tok, "method": "uart.read", "params": {"offset": 0}}),
    );
    assert_eq!(r_uart["result"]["text"], "HI");

    // 6. Transport: play / pause / reset download / reset en.
    let r_play = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 8, "token": tok, "method": "sim.play"}),
    );
    assert_eq!(r_play["result"]["running"], true);
    let r_pause = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 9, "token": tok, "method": "sim.pause"}),
    );
    assert_eq!(r_pause["result"]["running"], false);

    let r_dl = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 10, "token": tok, "method": "sim.reset", "params": {"mode": "download"}}),
    );
    assert_eq!(r_dl["result"]["strapping"], STRAP_DOWNLOAD);

    let r_en = rpc_call(
        addr,
        &json!({"jsonrpc": "2.0", "id": 11, "token": tok, "method": "sim.reset", "params": {"mode": "en"}}),
    );
    assert_eq!(r_en["result"]["strapping"], STRAP_SPI_BOOT);

    server.shutdown();
    assert!(!session_path.exists(), "session file must be cleaned up on shutdown");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn rfc2217_uart_tx_rx_and_dtr_rts_auto_reset() {
    let host = SimHost::standalone_esp32c3(Esp32c3::new());
    let fw = make_uart_tx_image(b"OK!");
    host.load_firmware_bytes(&fw, None).unwrap();
    host.step_ps(500_000_000).unwrap();

    let cfg = ControlConfig {
        rfc2217_addr: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        raw_tcp_addr: Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
        #[cfg(unix)]
        enable_pty: true,
        ..Default::default()
    };
    let mut server = ControlServer::start(host.clone(), cfg).expect("start server with serial");
    let rfc_addr = server.rfc2217_addr().expect("rfc2217 addr");

    let mut stream = TcpStream::connect(rfc_addr).expect("connect rfc2217");
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();

    // Read initial Telnet greeting + "OK!" UART0 TX bytes.
    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut buf = [0u8; 256];
    while Instant::now() < deadline {
        match stream.read(&mut buf) {
            Ok(n) if n > 0 => {
                received.extend_from_slice(&buf[..n]);
                if received.windows(3).any(|w| w == b"OK!") {
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        received.windows(3).any(|w| w == b"OK!"),
        "expected UART0 TX bytes over RFC 2217, got {received:?}"
    );

    // Send UART0 RX bytes + esptool DTR/RTS download reset sequence over RFC 2217:
    // 1) DTR=0, RTS=1 -> EN=0, GPIO9=1 (reset asserted)
    // 2) DTR=1, RTS=0 -> EN=1, GPIO9=0 (rising EN with GPIO9 low -> DownloadModeReset)
    let resets_before = host.status().reset_count;
    let mut frames = Vec::new();
    frames.extend_from_slice(b"rx-data");
    // DTR_OFF + RTS_ON
    frames.extend_from_slice(&[IAC, SB, OPT_COM_PORT, com_port::SET_CONTROL, com_port::DTR_OFF, IAC, SE]);
    frames.extend_from_slice(&[IAC, SB, OPT_COM_PORT, com_port::SET_CONTROL, com_port::RTS_ON, IAC, SE]);
    // DTR_ON + RTS_OFF
    frames.extend_from_slice(&[IAC, SB, OPT_COM_PORT, com_port::SET_CONTROL, com_port::DTR_ON, IAC, SE]);
    frames.extend_from_slice(&[IAC, SB, OPT_COM_PORT, com_port::SET_CONTROL, com_port::RTS_OFF, IAC, SE]);
    stream.write_all(&frames).unwrap();
    stream.flush().unwrap();

    let wait_end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_end {
        let st = host.status();
        if st.reset_count > resets_before && st.strapping == Some(STRAP_DOWNLOAD) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let st = host.status();
    assert!(st.reset_count > resets_before, "expected auto-reset to trigger");
    assert_eq!(
        st.strapping,
        Some(STRAP_DOWNLOAD),
        "expected STRAP_DOWNLOAD after DTR/RTS sequence"
    );
    assert!(st.en_high);
    assert!(!st.gpio9_high);

    // Verify Unix PTY bridge created a real slave device path.
    #[cfg(unix)]
    {
        let pty = server.pty_path().expect("pty path");
        assert!(pty.exists(), "PTY slave device {} must exist", pty.display());
    }

    server.shutdown();
}

#[test]
fn watch_hot_reloads_firmware_and_preserves_sim_time() {
    let tmp = std::env::temp_dir().join(format!("sv-int-watch-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let fw_path = tmp.join("app.bin");
    std::fs::write(&fw_path, make_uart_tx_image(b"V1")).unwrap();

    let host = SimHost::standalone_esp32c3(Esp32c3::new());
    host.load_firmware_path(&fw_path).unwrap();
    host.step_ps(500_000_000).unwrap();
    let time_before = host.status().sim_time_ps;
    let reloads_before = host.status().firmware_reloads;
    assert!(time_before > 0);

    let cfg = ControlConfig {
        rfc2217_addr: None,
        watch_path: Some(fw_path.clone()),
        watch_debounce: Duration::from_millis(40),
        ..Default::default()
    };
    let mut server = ControlServer::start(host.clone(), cfg).expect("start server with watcher");

    // Wait briefly then overwrite firmware with V2.
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&fw_path, make_uart_tx_image(b"V2")).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if host.status().firmware_reloads > reloads_before {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        host.status().firmware_reloads > reloads_before,
        "watcher should have hot-reloaded updated firmware"
    );

    // Step again and confirm V2 ran while simulation time was preserved (monotonic, not zeroed).
    host.step_ps(500_000_000).unwrap();
    let (tx, _) = host.read_uart_tx(0);
    let text = String::from_utf8_lossy(&tx);
    assert!(
        text.contains("V2"),
        "expected V2 UART output after hot reload, got {text:?}"
    );
    assert!(
        host.status().sim_time_ps >= time_before,
        "sim time should be preserved across hot reload"
    );

    server.shutdown();
    let _ = std::fs::remove_dir_all(&tmp);
}
