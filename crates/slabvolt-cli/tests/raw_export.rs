//! SPICE raw export from the CLI (#160).

use std::path::{Path, PathBuf};
use std::process::Command;

use slabvolt_analog::raw::{RawData, read_spice_raw};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slabvolt-raw-cli-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn csv_rows(text: &str) -> (Vec<String>, Vec<Vec<f64>>) {
    let mut lines = text.lines();
    let header = lines.next().unwrap().split(',').map(str::to_owned).collect();
    let rows = lines
        .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
        .collect();
    (header, rows)
}

#[test]
fn spice_netlist_tran_dc_and_ac_write_raw_alongside_csv() {
    let dir = tmp("netlist");
    for (name, deck) in [
        (
            "tran",
            "rc\nV1 in 0 PULSE(0 5 0 1n 1n 1 2)\nR1 in out 1k\nC1 out 0 1u\n.tran 10u 200u\n.end\n",
        ),
        (
            "dc",
            "divider\nV1 in 0 1\nR1 in out 1k\nR2 out 0 1k\n.dc V1 0 5 1\n.end\n",
        ),
        (
            "ac",
            "ac\nV1 in 0 AC 1\nR1 in out 1k\nC1 out 0 1u\n.ac dec 2 10 1000\n.end\n",
        ),
    ] {
        let cir = dir.join(format!("{name}.cir"));
        std::fs::write(&cir, deck).unwrap();
        let csv = dir.join(format!("{name}.csv"));
        let raw = dir.join(format!("{name}.raw"));
        let o = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
            .arg("run")
            .arg(&cir)
            .arg("--out")
            .arg(&csv)
            .arg("--raw")
            .arg(&raw)
            .output()
            .unwrap();
        assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
        let plots = read_spice_raw(&std::fs::read(&raw).unwrap()).unwrap();
        assert_eq!(plots.len(), 1, "{name}");
        let (header, rows) = csv_rows(&std::fs::read_to_string(&csv).unwrap());
        assert_eq!(plots[0].points(), rows.len(), "{name}");
        match &plots[0].data {
            RawData::Real(cols) => {
                assert_ne!(name, "ac");
                for (k, row) in rows.iter().enumerate() {
                    for (j, v) in row.iter().enumerate() {
                        assert!((cols[j][k] - v).abs() <= 1e-11 * v.abs().max(1.0), "{name} {k},{j}");
                    }
                }
                assert_eq!(plots[0].variables.len(), header.len());
            }
            RawData::Complex(cols) => {
                assert_eq!(name, "ac");
                for (k, row) in rows.iter().enumerate() {
                    assert!((cols[0][k].0 - row[0]).abs() <= 1e-9 * row[0], "freq {k}");
                    for j in 1..cols.len() {
                        let (re, im) = cols[j][k];
                        let mag = row[1 + 2 * (j - 1)];
                        assert!((re.hypot(im) - mag).abs() <= 1e-9 * mag.max(1.0), "ac {k},{j}");
                    }
                }
            }
        }
    }
}

#[test]
fn circuit_file_writes_raw_with_raw_flag_and_log_raw() {
    let dir = tmp("circuit");
    for flag in ["--raw", "--log"] {
        let raw = dir.join(format!("blink{}.raw", flag.trim_start_matches('-')));
        // --log writes the file's logged probes; --raw writes what --out does.
        let csv = if flag == "--log" {
            dir.join("blinklog.csv")
        } else {
            dir.join("blinkraw.csv")
        };
        if flag == "--log" {
            let o = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
                .current_dir(repo())
                .args([
                    "run",
                    "circuits/demos/blink.circuit.toml",
                    "--until",
                    "1ms",
                    "--step",
                    "50us",
                    "--log",
                ])
                .arg(&csv)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
        let o = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
            .current_dir(repo())
            .args([
                "run",
                "circuits/demos/blink.circuit.toml",
                "--until",
                "1ms",
                "--step",
                "50us",
            ])
            .args(if flag == "--log" {
                Vec::<&std::ffi::OsStr>::new()
            } else {
                vec!["--out".as_ref(), csv.as_os_str()]
            })
            .arg(flag)
            .arg(&raw)
            .output()
            .unwrap();
        assert!(o.status.success(), "{flag}: {}", String::from_utf8_lossy(&o.stderr));
        let plots = read_spice_raw(&std::fs::read(&raw).unwrap()).unwrap();
        let (header, rows) = csv_rows(&std::fs::read_to_string(&csv).unwrap());
        assert_eq!(plots[0].points(), 21);
        assert_eq!(plots[0].variables[0].unit, "time");
        let names: Vec<&str> = plots[0].variables[1..].iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, header[1..]);
        let RawData::Real(cols) = &plots[0].data else {
            panic!("real")
        };
        for (k, row) in rows.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                assert!((cols[j][k] - v).abs() <= 1e-11 * v.abs().max(1.0), "{flag} {k},{j}");
            }
        }
    }
}

#[test]
fn log_with_an_unknown_extension_names_raw_as_an_option() {
    let o = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .current_dir(repo())
        .args(["run", "circuits/demos/blink.circuit.toml", "--log", "x.txt"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains(".csv, .vcd, .fst or .raw"), "{e}");
}
