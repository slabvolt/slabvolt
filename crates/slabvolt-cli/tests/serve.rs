//! CLI integration tests for `slabvolt serve`.

use std::process::Command;

#[test]
fn serve_help_succeeds() {
    let out = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args(["serve", "--help"])
        .output()
        .expect("run slabvolt serve --help");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("slabvolt serve"));
}

#[test]
fn serve_refuses_non_loopback_listen() {
    let out = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args(["serve", "--listen", "0.0.0.0:4444", "--no-rfc2217"])
        .output()
        .expect("run slabvolt serve with 0.0.0.0");
    assert!(!out.status.success(), "0.0.0.0 bind must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("loopback"), "expected loopback error, got: {stderr}");
}
