//! Core unit tests for auth and RFC 2217 / auto-reset.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use slabvolt_control::auth::{SessionFile, SessionToken, constant_time_eq, validate_loopback};
use slabvolt_control::rfc2217::{AutoResetCircuit, AutoResetEvent, Rfc2217Event, Rfc2217Parser};

#[test]
fn token_generation_and_redaction() {
    let t1 = SessionToken::generate().expect("generate token 1");
    let t2 = SessionToken::generate().expect("generate token 2");
    assert_eq!(t1.expose_secret().len(), 64);
    assert!(t1.expose_secret().chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(t1.expose_secret(), t2.expose_secret());
    assert!(t1.verify(t1.expose_secret()));
    assert!(!t1.verify(t2.expose_secret()));
    assert!(!t1.verify(""));
    let dbg = format!("{t1:?}");
    assert!(dbg.contains("REDACTED"), "Debug must redact token: {dbg}");
    assert!(!dbg.contains(t1.expose_secret()), "Debug leaked secret!");
}

#[test]
fn constant_time_equality_handles_lengths_and_mismatches() {
    assert!(constant_time_eq(b"hello", b"hello"));
    assert!(!constant_time_eq(b"hello", b"hellp"));
    assert!(!constant_time_eq(b"hello", b"hell"));
    assert!(!constant_time_eq(b"", b"a"));
    assert!(constant_time_eq(b"", b""));
}

#[test]
fn loopback_validation_rejects_wildcard_and_external() {
    assert!(validate_loopback(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).is_ok());
    assert!(validate_loopback(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 4444)).is_ok());
    assert!(validate_loopback(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 4444)).is_err());
    assert!(validate_loopback(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), 4444)).is_err());
}

#[test]
fn session_file_permissions_and_cleanup() {
    let dir = std::env::temp_dir().join(format!("sv-test-sf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("slabvolt-session.json");
    {
        let sf = SessionFile::write(path.clone(), &serde_json::json!({"token": "abc"})).unwrap();
        assert!(sf.path().exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(sf.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "session file must be 0600, got {mode:o}");
        }
    }
    assert!(!path.exists(), "session file should be removed on drop");
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn esp32c3_auto_reset_truth_table_and_edges() {
    let mut ar = AutoResetCircuit::new();
    // (0, 0) -> EN=1, GPIO9=1
    assert!(ar.en_high());
    assert!(ar.gpio9_high());

    // (1, 1) -> EN=1, GPIO9=1 (no reset)
    assert_eq!(ar.set_lines(true, true), None);
    assert!(ar.en_high());
    assert!(ar.gpio9_high());

    // Classic esptool download reset sequence:
    // Step 1: DTR=0, RTS=1 -> EN=0, GPIO9=1 (chip in reset)
    assert_eq!(ar.set_lines(false, true), None);
    assert!(!ar.en_high());
    assert!(ar.gpio9_high());

    // Step 2: DTR=1, RTS=0 -> EN=1, GPIO9=0 (rising EN while GPIO9 low -> DownloadModeReset)
    assert_eq!(ar.set_lines(true, false), Some(AutoResetEvent::DownloadModeReset));
    assert!(ar.en_high());
    assert!(!ar.gpio9_high());

    // Release GPIO9: DTR=0, RTS=0 -> EN=1, GPIO9=1 (no rising EN edge)
    assert_eq!(ar.set_lines(false, false), None);
    assert!(ar.en_high());
    assert!(ar.gpio9_high());

    // Normal boot reset: DTR=0, RTS=1 (EN=0) then DTR=0, RTS=0 (EN=1, GPIO9=1)
    assert_eq!(ar.set_lines(false, true), None);
    assert!(!ar.en_high());
    assert_eq!(ar.set_lines(false, false), Some(AutoResetEvent::NormalBootReset));
    assert!(ar.en_high());
    assert!(ar.gpio9_high());
}

#[test]
fn rfc2217_parser_handles_baud_dtr_rts_and_escaping() {
    let mut parser = Rfc2217Parser::new();
    // Telnet IAC SB COM-PORT-OPTION(44) SET-BAUDRATE(1) 115200 (0x0001C200) IAC SE
    let baud_frame = [255, 250, 44, 1, 0x00, 0x01, 0xC2, 0x00, 255, 240];
    let events = parser.feed(&baud_frame);
    assert!(events.contains(&Rfc2217Event::BaudRate(115_200)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Rfc2217Event::Reply(r) if r.starts_with(&[255, 250, 44, 101])))
    );

    // SET-CONTROL(5): DTR_ON(8) and RTS_OFF(12)
    let dtr_on = [255, 250, 44, 5, 8, 255, 240];
    let events = parser.feed(&dtr_on);
    assert!(events.contains(&Rfc2217Event::ModemLines { dtr: true, rts: false }));

    // Escaped 0xFF in data stream: "A" + IAC IAC + "B" -> [b'A', 0xFF, b'B']
    let escaped = [b'A', 255, 255, b'B'];
    let events = parser.feed(&escaped);
    assert_eq!(events, vec![Rfc2217Event::Data(vec![b'A', 0xFF, b'B'])]);

    // TX escaping
    assert_eq!(
        Rfc2217Parser::escape_tx(&[0x01, 0xFF, 0x02]),
        vec![0x01, 0xFF, 0xFF, 0x02]
    );
}
