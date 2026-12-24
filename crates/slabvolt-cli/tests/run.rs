//! End-to-end tests of `slabvolt run`.

use std::process::Command;

fn slabvolt() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
}

#[test]
fn runs_op_and_tran_and_writes_files() {
    let dir = std::env::temp_dir().join(format!("slabvolt-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cir = dir.join("rc.cir");
    std::fs::write(
        &cir,
        "rc\nV1 in 0 PULSE(0 1 0 1n)\nR1 in out 1k\nC1 out 0 1u\n.op\n.tran 10u 1m\n.end\n",
    )
    .unwrap();
    let csv = dir.join("rc.csv");
    let vcd = dir.join("rc.vcd");
    let out = slabvolt()
        .arg("run")
        .arg(&cir)
        .arg("--out")
        .arg(&csv)
        .arg("--vcd")
        .arg(&vcd)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("v(out)"), "{stdout}");
    let data = std::fs::read_to_string(&csv).unwrap();
    assert!(data.starts_with("time,"), "{data}");
    let last: Vec<f64> = data
        .lines()
        .last()
        .unwrap()
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!((last[0] - 1e-3).abs() < 1e-12);
    assert!(std::fs::read_to_string(&vcd).unwrap().contains("$enddefinitions"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn reports_errors_with_a_failure_code() {
    let out = slabvolt().args(["run", "/nonexistent/x.cir"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("error"));
    let out = slabvolt().arg("bogus").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn validate_parts_accepts_the_library() {
    let parts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let out = slabvolt().args(["validate-parts"]).arg(&parts).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ok  "), "{stdout}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("validated"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn runs_ohms_multimeter_instrument_on_circuit_file() {
    let dir = std::env::temp_dir().join(format!("slabvolt-cli-ohms-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let circuit = dir.join("ohm.circuit.toml");
    std::fs::write(
        &circuit,
        r#"format = 1

[circuit]
name = "ohm-cli"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 330.0 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]

[[net]]
name = "a"
pins = ["R1.1"]

[[instrument]]
ref = "XMM1"
kind = "multimeter"
profile = "fluke.87v"
mode = "ohms"
probes = ["v(a,gnd)"]
"#,
    )
    .unwrap();
    let parts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let out = slabvolt()
        .args(["run"])
        .arg(&circuit)
        .args(["--ohms", "--parts"])
        .arg(&parts)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("XMM1"), "{stdout}");
    assert!(stdout.contains("330.0"), "{stdout}");
    assert!(stdout.contains("Fluke 87V"), "{stdout}");
    std::fs::remove_dir_all(&dir).ok();
}
