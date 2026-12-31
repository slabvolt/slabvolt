//! CLI tests for W1 wire/trace overload diagnostics in `slabvolt run`.

use std::path::PathBuf;
use std::process::Command;

fn parts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parts")
}

#[test]
fn run_reports_overloaded_wire_warning_and_stays_silent_below_ampacity() {
    let dir = std::env::temp_dir().join(format!("slabvolt-cli-w1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");

    let overloaded = dir.join("overloaded.circuit.toml");
    std::fs::write(
        &overloaded,
        r#"format = 1

[circuit]
name = "CLI Wire Overload"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 10, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 5 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_OVER"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.05
material = "cca"
length_mm = 200
"#,
    )
    .expect("write overloaded");

    let out_over = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args([
            "run",
            overloaded.to_str().unwrap(),
            "--parts",
            parts_dir().to_str().unwrap(),
            "--until",
            "1ms",
            "--step",
            "500us",
        ])
        .output()
        .expect("run slabvolt");
    assert!(
        out_over.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_over.stderr)
    );
    let stderr_over = String::from_utf8_lossy(&out_over.stderr);
    assert!(
        stderr_over.contains("W_OVER") && stderr_over.contains("ampacity"),
        "expected W_OVER ampacity warning on stderr, got: {stderr_over}"
    );

    let safe = dir.join("safe.circuit.toml");
    std::fs::write(
        &safe,
        r#"format = 1

[circuit]
name = "CLI Wire Safe"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 100 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_SAFE"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.5
material = "copper"
length_mm = 200
"#,
    )
    .expect("write safe");

    let out_safe = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args([
            "run",
            safe.to_str().unwrap(),
            "--parts",
            parts_dir().to_str().unwrap(),
            "--until",
            "1ms",
            "--step",
            "500us",
        ])
        .output()
        .expect("run slabvolt safe");
    assert!(out_safe.status.success());
    let stderr_safe = String::from_utf8_lossy(&out_safe.stderr);
    assert!(
        !stderr_safe.contains("W_SAFE"),
        "expected no warning for W_SAFE, got: {stderr_safe}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
