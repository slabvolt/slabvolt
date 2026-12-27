//! Integration tests for `slabvolt circuit diff`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slabvolt-cli-diff-{tag}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CIRCUIT_A: &str = r#"
format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "V1"
part = "dc-supply"
at = [40.0, 80.0]
params = { volts = 5.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 10000.0 }

[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2"]
"#;

const CIRCUIT_B: &str = r#"
format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "V1"
part = "dc-supply"
at = [40.0, 80.0]
params = { volts = 5.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 4700.0 }

[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2"]
"#;

fn slabvolt_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slabvolt")
}

#[test]
fn cli_diff_human_and_json_output() {
    let dir = ScratchDir::new("ok");
    let a = dir.0.join("a.circuit.toml");
    let b = dir.0.join("b.circuit.toml");
    fs::write(&a, CIRCUIT_A).expect("write a");
    fs::write(&b, CIRCUIT_B).expect("write b");

    let same = Command::new(slabvolt_bin())
        .args(["circuit", "diff"])
        .arg(&a)
        .arg(&a)
        .output()
        .expect("run diff same");
    assert!(same.status.success());
    let same_out = String::from_utf8_lossy(&same.stdout);
    assert!(same_out.contains("No semantic differences."), "{same_out}");

    let human = Command::new(slabvolt_bin())
        .args(["circuit", "diff"])
        .arg(&a)
        .arg(&b)
        .output()
        .expect("run diff human");
    assert!(human.status.success());
    let human_out = String::from_utf8_lossy(&human.stdout);
    assert!(human_out.contains("R1: resistance: 10k -> 4.7k"), "{human_out}");
    assert!(human_out.contains("BOM delta:"), "{human_out}");

    let json = Command::new(slabvolt_bin())
        .args(["circuit", "diff", "--json"])
        .arg(&a)
        .arg(&b)
        .output()
        .expect("run diff json");
    assert!(json.status.success());
    let json_out = String::from_utf8_lossy(&json.stdout);
    assert!(json_out.contains("\"is_empty\": false"), "{json_out}");
    assert!(json_out.contains("\"reference\": \"R1\""), "{json_out}");
    assert!(json_out.contains("\"before\": \"10k\""), "{json_out}");
    assert!(json_out.contains("\"after\": \"4.7k\""), "{json_out}");
}

#[test]
fn cli_diff_rejects_bad_arg_count_and_missing_file() {
    let bad = Command::new(slabvolt_bin())
        .args(["circuit", "diff", "only-one.circuit.toml"])
        .output()
        .expect("run bad args");
    assert_eq!(bad.status.code(), Some(2));

    let missing = Command::new(slabvolt_bin())
        .args([
            "circuit",
            "diff",
            "does-not-exist-a.circuit.toml",
            "does-not-exist-b.circuit.toml",
        ])
        .output()
        .expect("run missing");
    assert_eq!(missing.status.code(), Some(1));
}
