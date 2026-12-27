//! End-to-end verification of the five Editor E7 example circuits under
//! `circuits/examples/` (issue #170):
//! - `slabvolt circuit check circuits/examples`
//! - `slabvolt circuit fmt --check circuits/examples`
//! - headless `slabvolt run` smoke test on each example with realistic physics.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const EXPECTED_EXAMPLES: [&str; 5] = [
    "led-resistor",
    "zener-regulator",
    "npn-led-switch",
    "lm358-amplifier",
    "hc08-and-gate",
];

fn slabvolt() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn parse_last_csv_row(csv: &str) -> HashMap<String, f64> {
    let mut lines = csv.lines();
    let header: Vec<&str> = lines.next().expect("csv header").split(',').collect();
    let last: Vec<&str> = lines.last().expect("csv data row").split(',').collect();
    assert_eq!(header.len(), last.len(), "header/row column count mismatch");
    header
        .into_iter()
        .zip(last)
        .map(|(k, v)| (k.to_owned(), v.parse::<f64>().expect("numeric csv cell")))
        .collect()
}

fn assert_range(name: &str, row: &HashMap<String, f64>, col: &str, lo: f64, hi: f64) {
    let val = *row
        .get(col)
        .unwrap_or_else(|| panic!("{name}: missing column {col} in {row:?}"));
    assert!(
        (lo..=hi).contains(&val),
        "{name}: {col} = {val} out of expected range [{lo}, {hi}]"
    );
}

#[test]
fn examples_pass_circuit_check_and_fmt() {
    let root = repo();
    let examples_dir = root.join("circuits/examples");
    assert!(examples_dir.is_dir(), "circuits/examples directory must exist");

    for name in EXPECTED_EXAMPLES {
        let path = examples_dir.join(format!("{name}.circuit.toml"));
        assert!(path.is_file(), "missing example: {}", path.display());
    }

    let check = slabvolt()
        .current_dir(&root)
        .args(["circuit", "check", "circuits/examples"])
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "circuit check failed:\n{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );

    let fmt = slabvolt()
        .current_dir(&root)
        .args(["circuit", "fmt", "--check", "circuits/examples"])
        .output()
        .unwrap();
    assert!(
        fmt.status.success(),
        "circuit fmt --check failed:\n{}{}",
        String::from_utf8_lossy(&fmt.stdout),
        String::from_utf8_lossy(&fmt.stderr)
    );
}

#[test]
fn examples_smoke_run_headlessly_with_realistic_readings() {
    let root = repo();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("e7-examples-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    for name in EXPECTED_EXAMPLES {
        let circuit_path = format!("circuits/examples/{name}.circuit.toml");
        let csv_path = tmp.join(format!("{name}.csv"));
        let out = slabvolt()
            .current_dir(&root)
            .args([
                "run",
                &circuit_path,
                "--until",
                "2ms",
                "--step",
                "500us",
                "--out",
                csv_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name}: headless smoke run failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let csv = std::fs::read_to_string(&csv_path).expect("csv output");
        let row = parse_last_csv_row(&csv);
        match name {
            "led-resistor" => {
                assert_range(name, &row, "v(vcc)", 4.95, 5.05);
                assert_range(name, &row, "v(led_a)", 1.7, 2.2);
                assert_range(name, &row, "i(R1)", 8.0e-3, 11.0e-3);
            }
            "zener-regulator" => {
                assert_range(name, &row, "v(vin)", 8.95, 9.05);
                assert_range(name, &row, "v(vreg)", 4.8, 5.3);
                assert_range(name, &row, "i(R2)", 4.5e-3, 5.5e-3);
            }
            "npn-led-switch" => {
                assert_range(name, &row, "v(base)", 0.6, 0.85);
                assert_range(name, &row, "v(col)", 0.01, 0.3);
                assert_range(name, &row, "i(R2)", 10.0e-3, 16.0e-3);
            }
            "lm358-amplifier" => {
                assert_range(name, &row, "v(vin)", 2.0, 2.2);
                assert_range(name, &row, "v(vout)", 4.0, 4.4);
                let gain = row["v(vout)"] / row["v(vin)"];
                assert!((1.95..=2.05).contains(&gain), "{name}: gain = {gain}");
            }
            "hc08-and-gate" => {
                assert_range(name, &row, "v(out_y)", 4.5, 5.05);
                assert_range(name, &row, "v(led_a)", 2.5, 3.4);
                assert_range(name, &row, "i(R3)", 3.0e-3, 6.0e-3);
            }
            _ => unreachable!(),
        }
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
