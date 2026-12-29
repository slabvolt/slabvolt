//! End-to-end tests of the pack `[[test]]` runner, `slabvolt validate-parts --run` (E6, #50; #215).
//! Benches are real circuit files built from library packs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let p = e.unwrap().path();
        let to = dst.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_dir(&p, &to);
        } else {
            std::fs::copy(&p, &to).unwrap();
        }
    }
}

/// A minimal two-pack library (`bench.psu` + `generic.resistor`) with the
/// resistor pack's `[[test]]` entries replaced by `tests` and the divider
/// bench written beside it.
fn library_with_resistor_tests(name: &str, tests: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slabvolt-pack-run-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&repo().join("parts/bench/psu"), &dir.join("bench/psu"));
    copy_dir(&repo().join("parts/passives/resistor"), &dir.join("passives/resistor"));
    let pack = dir.join("passives/resistor");
    let part = pack.join("part.toml");
    let existing = std::fs::read_to_string(&part).unwrap();
    let base = existing.split("[[test]]").next().unwrap().trim_end();
    let mut text = format!("{base}\n{tests}");
    if tests.trim().is_empty() {
        text = text.replace(", \"tests.datasheet\"", "");
    } else if !text.contains("\"tests.datasheet\"") {
        text = text.replace(
            "capabilities = [\"analog.primitive\", \"symbol.schematic\"]",
            "capabilities = [\"analog.primitive\", \"symbol.schematic\", \"tests.datasheet\"]",
        );
    }
    std::fs::write(&part, text).unwrap();
    std::fs::create_dir_all(pack.join("tests")).unwrap();
    std::fs::write(
        pack.join("tests/divider.circuit.toml"),
        r#"format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "PSU1"
part = "bench.psu"
params = { volts = 3.3, series_r = 0.1, current_limit = 0.5, on = true }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10000 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 10000 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU1.+", "R1.1"]

[[net]]
name = "mid"
kind = "signal"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU1.-", "R2.2"]
"#,
    )
    .unwrap();
    dir
}

fn validate(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .arg("validate-parts")
        .args(args)
        .output()
        .unwrap()
}

const PASSING: &str = r#"
[[test]]
name = "divider-mid"
kind = "dc"
circuit = "tests/divider.circuit.toml"
expect = { signal = "v(mid)", typ = 1.65, tol = 0.01, unit = "V" }

[[test]]
name = "divider-current"
kind = "tran"
at = 1e-3
circuit = "tests/divider.circuit.toml"
expect = { signal = "i(R1)", min = 1.6e-4, max = 1.7e-4, unit = "A" }
"#;

#[test]
fn run_passes_dc_and_tran_benches_within_their_cited_bands() {
    let dir = library_with_resistor_tests("pass", PASSING);
    let out = validate(&[dir.to_str().unwrap(), "--run"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{all}");
    assert!(all.contains("pass generic.resistor divider-mid"), "{all}");
    assert!(all.contains("pass generic.resistor divider-current"), "{all}");
    assert!(all.contains("3 bench(es) passed"), "{all}");
}

#[test]
fn run_fails_a_bench_outside_its_band_and_names_the_part_and_test() {
    let dir = library_with_resistor_tests(
        "fail",
        r#"
[[test]]
name = "wrong-mid"
kind = "dc"
circuit = "tests/divider.circuit.toml"
expect = { signal = "v(mid)", typ = 3.0, tol = 0.01, unit = "V" }
"#,
    );
    let out = validate(&["--run", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("FAIL generic.resistor wrong-mid"), "{err}");
    assert!(err.contains("v(mid)") && err.contains("1.6"), "{err}");
}

#[test]
fn run_applies_the_test_params_to_the_part_under_test() {
    let dir = library_with_resistor_tests(
        "params",
        r#"
[[test]]
name = "params-330"
kind = "dc"
circuit = "tests/divider.circuit.toml"
params = { resistance = 330.0 }
expect = { signal = "i(R1)", typ = 0.005, tol = 0.01, unit = "A" }
"#,
    );
    let out = validate(&[dir.to_str().unwrap(), "--run"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{all}");
}

#[test]
fn run_reports_a_signal_the_bench_does_not_have() {
    let dir = library_with_resistor_tests(
        "nosig",
        r#"
[[test]]
name = "missing-signal"
kind = "dc"
circuit = "tests/divider.circuit.toml"
expect = { signal = "v(nowhere)", typ = 1.0 }
"#,
    );
    let out = validate(&[dir.to_str().unwrap(), "--run"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("missing-signal") && err.contains("v(nowhere)"), "{err}");
}

#[test]
fn without_run_benches_are_not_simulated() {
    let dir = library_with_resistor_tests(
        "norun",
        r#"
[[test]]
name = "wrong-mid"
kind = "dc"
circuit = "tests/divider.circuit.toml"
expect = { signal = "v(mid)", typ = 3.0, tol = 0.01, unit = "V" }
"#,
    );
    let out = validate(&[dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn official_mode_fails_when_a_pack_has_no_smoke_bench() {
    let dir = library_with_resistor_tests("nobench", "");
    let out = validate(&[dir.to_str().unwrap(), "--official", "--run"]);
    assert!(!out.status.success());
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(all.contains("generic.resistor"), "{all}");
    assert!(all.contains("missing [[test]]"), "{all}");
}
