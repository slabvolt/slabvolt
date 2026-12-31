//! End-to-end integration tests for the deterministic parallel sweep runner.

use std::fs;
use std::path::{Path, PathBuf};

use slabvolt_sweep::{RunOptions, RunStatus, SweepSpec, format_csv, format_json, run_sweep};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn divider_circuit_toml() -> &'static str {
    r#"
format = 1

[circuit]
name = "Resistor divider"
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
fn parallel_grid_sweep_is_bit_identical_across_worker_counts() {
    let tmp = std::env::temp_dir().join("slabvolt_sweep_test_grid");
    let _ = fs::create_dir_all(&tmp);
    let circuit_path = tmp.join("divider.circuit.toml");
    fs::write(&circuit_path, divider_circuit_toml()).unwrap();

    let sweep_toml = r#"
[sweep]
name = "Divider supply & temperature grid"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
seed = 20261230
mode = "grid"

[[var]]
target = "PSU.volts"
grid = { from = 3.0, to = 5.0, steps = 5 }

[[var]]
target = "temperature"
values = [-20, 25, 85]

[[check]]
name = "Midpoint voltage"
measure = "v(mid)"
min = 1.4
max = 2.6

[[check]]
name = "R1 power"
measure = "p(R1)"
max = 0.01
"#;
    let spec = SweepSpec::from_toml(sweep_toml).unwrap();
    let parts_dir = repo_root().join("parts");

    let r1 = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 1,
            parts_dirs: vec![parts_dir.clone()],
        },
    )
    .unwrap();
    let r4 = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 4,
            parts_dirs: vec![parts_dir],
        },
    )
    .unwrap();

    assert_eq!(r1.results.len(), 15);
    assert!(r1.all_passed(), "expected all scenarios to pass: {:?}", r1.results);
    assert_eq!(
        format_csv(&r1),
        format_csv(&r4),
        "CSV must be bit-identical across --jobs 1 vs 4"
    );
    assert_eq!(
        format_json(&r1),
        format_json(&r4),
        "JSON must be bit-identical across --jobs 1 vs 4"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn corner_mode_resolves_part_tolerances_and_reports_failing_checks() {
    let tmp = std::env::temp_dir().join("slabvolt_sweep_test_corners");
    let _ = fs::create_dir_all(&tmp);
    let circuit_path = tmp.join("divider.circuit.toml");
    fs::write(&circuit_path, divider_circuit_toml()).unwrap();

    let sweep_toml = r#"
[sweep]
name = "Tight midpoint check over resistor corners"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
seed = 7
mode = "corners"

[[var]]
target = "R1.resistance"
tolerance = "part"

[[var]]
target = "R2.resistance"
tolerance = "part"

[[check]]
name = "Ultra-tight midpoint"
measure = "v(mid)"
min = 2.49
max = 2.51
"#;
    let spec = SweepSpec::from_toml(sweep_toml).unwrap();
    let parts_dir = repo_root().join("parts");
    let report = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 2,
            parts_dirs: vec![parts_dir],
        },
    )
    .unwrap();

    assert_eq!(report.results.len(), 4);
    // With +/-1% tolerances: (min, min) and (max, max) give ~2.50 V (pass),
    // while (min, max) gives ~2.525 V and (max, min) gives ~2.475 V (fail).
    let s = report.summary();
    assert_eq!(s.passed, 2);
    assert_eq!(s.failed, 2);
    assert_eq!(s.errored, 0);
    assert!(!report.all_passed());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn unknown_component_target_records_scenario_error() {
    let tmp = std::env::temp_dir().join("slabvolt_sweep_test_error");
    let _ = fs::create_dir_all(&tmp);
    let circuit_path = tmp.join("divider.circuit.toml");
    fs::write(&circuit_path, divider_circuit_toml()).unwrap();

    let sweep_toml = r#"
[sweep]
name = "Missing refdes"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
mode = "grid"

[[var]]
target = "NO_SUCH_PART.resistance"
values = [100.0]

[[check]]
name = "Mid"
measure = "v(mid)"
min = 0.0
"#;
    let spec = SweepSpec::from_toml(sweep_toml).unwrap();
    let parts_dir = repo_root().join("parts");
    let report = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 1,
            parts_dirs: vec![parts_dir],
        },
    )
    .unwrap();
    assert_eq!(report.results.len(), 1);
    assert!(matches!(report.results[0].status, RunStatus::Error(_)));
    assert!(!report.all_passed());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn transient_sweep_evaluates_windowed_measures_deterministically() {
    let tmp = std::env::temp_dir().join("slabvolt_sweep_test_tran");
    let _ = fs::create_dir_all(&tmp);
    let circuit_path = tmp.join("divider.circuit.toml");
    fs::write(&circuit_path, divider_circuit_toml()).unwrap();

    let sweep_toml = r#"
[sweep]
name = "Transient divider check"
circuit = "divider.circuit.toml"
analysis = { kind = "tran", stop = "2ms", step = "200us" }
seed = 99
mode = "grid"

[[var]]
target = "PSU.volts"
values = [4.0, 6.0]

[[check]]
name = "Windowed avg voltage"
measure = "avg(v(mid), 500us..2ms)"
min = 1.9
max = 3.1

[[check]]
name = "Resistor current"
measure = "max(i(R1))"
min = 1.5e-3
max = 3.5e-3
"#;
    let spec = SweepSpec::from_toml(sweep_toml).unwrap();
    let parts_dir = repo_root().join("parts");
    let r1 = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 1,
            parts_dirs: vec![parts_dir.clone()],
        },
    )
    .unwrap();
    let r2 = run_sweep(
        &spec,
        &tmp,
        &RunOptions {
            jobs: 2,
            parts_dirs: vec![parts_dir],
        },
    )
    .unwrap();
    assert_eq!(r1.results.len(), 2);
    assert!(r1.all_passed(), "expected tran scenarios to pass: {:?}", r1.results);
    assert_eq!(format_csv(&r1), format_csv(&r2));

    let _ = fs::remove_dir_all(&tmp);
}
