//! CLI integration tests for `slabvolt sweep`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn divider_circuit() -> &'static str {
    r#"
format = 1

[circuit]
name = "CLI divider"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5.0, current_limit = 1.0, series_r = 0.01, on = true }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 1000.0 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 1000.0 }

[[net]]
name = "vdd"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "mid"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R2.2"]
"#
}

#[test]
fn cli_sweep_pass_and_determinism_json_csv_junit() {
    let tmp = std::env::temp_dir().join("slabvolt_cli_sweep_pass");
    let _ = fs::create_dir_all(&tmp);
    fs::write(tmp.join("divider.circuit.toml"), divider_circuit()).unwrap();
    let sweep_path = tmp.join("grid.sweep.toml");
    fs::write(
        &sweep_path,
        r#"
[sweep]
name = "CLI grid sweep"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
seed = 101
mode = "grid"

[[var]]
target = "PSU.volts"
grid = { from = 3.0, to = 5.0, steps = 3 }

[[check]]
name = "Midpoint"
measure = "v(mid)"
min = 1.4
max = 2.6
"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_slabvolt");
    let parts = repo_root().join("parts");

    let out1 = Command::new(bin)
        .args([
            "sweep",
            sweep_path.to_str().unwrap(),
            "--parts",
            parts.to_str().unwrap(),
            "--jobs",
            "1",
            "--format",
            "csv",
        ])
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    let out4 = Command::new(bin)
        .args([
            "sweep",
            "run",
            sweep_path.to_str().unwrap(),
            "--parts",
            parts.to_str().unwrap(),
            "--jobs",
            "4",
            "--format",
            "csv",
        ])
        .output()
        .unwrap();
    assert!(
        out4.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out4.stderr)
    );
    assert_eq!(out1.stdout, out4.stdout, "CSV must match across --jobs 1 and --jobs 4");

    let json_out = Command::new(bin)
        .args([
            "sweep",
            sweep_path.to_str().unwrap(),
            "--parts",
            parts.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let json_txt = String::from_utf8_lossy(&json_out.stdout);
    assert!(json_txt.contains("\"passed\": 3"));

    let junit_out = Command::new(bin)
        .args([
            "sweep",
            sweep_path.to_str().unwrap(),
            "--parts",
            parts.to_str().unwrap(),
            "--format",
            "junit",
        ])
        .output()
        .unwrap();
    assert!(junit_out.status.success());
    let junit_txt = String::from_utf8_lossy(&junit_out.stdout);
    assert!(junit_txt.contains("<testsuites tests=\"3\" failures=\"0\" errors=\"0\">"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_sweep_exits_nonzero_on_failed_check() {
    let tmp = std::env::temp_dir().join("slabvolt_cli_sweep_fail");
    let _ = fs::create_dir_all(&tmp);
    fs::write(tmp.join("divider.circuit.toml"), divider_circuit()).unwrap();
    let sweep_path = tmp.join("fail.sweep.toml");
    fs::write(
        &sweep_path,
        r#"
[sweep]
name = "CLI failing sweep"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
mode = "grid"

[[var]]
target = "PSU.volts"
values = [4.0, 8.0]

[[check]]
name = "Strict ceiling"
measure = "v(mid)"
max = 3.0
"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_slabvolt");
    let parts = repo_root().join("parts");
    let out = Command::new(bin)
        .args([
            "sweep",
            sweep_path.to_str().unwrap(),
            "--parts",
            parts.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "expected non-zero exit code on failed check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("FAIL  scenario #1"), "stdout: {stdout}");
    assert!(stdout.contains("Strict ceiling"), "stdout: {stdout}");

    let _ = fs::remove_dir_all(&tmp);
}
