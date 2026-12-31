//! FST waveform export from the CLI (#211): `--fst [FILE]` and `--log FILE.fst`.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use fst_reader::{FstFilter, FstHierarchyEntry, FstReader, FstSignalValue, FstVarType};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slabvolt-fst-cli-{}-{name}", std::process::id()));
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

fn clean_name(n: &str) -> String {
    let clean: String = n
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    clean.trim_end_matches('_').to_owned()
}

struct ParsedVcd {
    vars: Vec<(String, String)>,
    reals: HashMap<usize, Vec<(u64, f64)>>,
    bits: HashMap<usize, Vec<(u64, String)>>,
}

/// Parse a VCD file written by Slabvolt.
fn parse_vcd(text: &str) -> ParsedVcd {
    let mut vars = Vec::new();
    let mut id_to_idx = HashMap::new();
    let mut reals: HashMap<usize, Vec<(u64, f64)>> = HashMap::new();
    let mut bits: HashMap<usize, Vec<(u64, String)>> = HashMap::new();
    let mut cur_t = 0u64;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("$var ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            // $var <type> <size> <id> <name> $end
            let idx = vars.len();
            id_to_idx.insert(parts[3].to_owned(), idx);
            vars.push((parts[4].to_owned(), parts[1].to_owned()));
        } else if let Some(t) = line.strip_prefix('#') {
            cur_t = t.parse().unwrap();
        } else if let Some(rest) = line.strip_prefix('r') {
            let mut it = rest.split_whitespace();
            let val: f64 = it.next().unwrap().parse().unwrap();
            let id = it.next().unwrap();
            if let Some(&idx) = id_to_idx.get(id) {
                reals.entry(idx).or_default().push((cur_t, val));
            }
        } else if line.starts_with(['0', '1', 'x', 'z']) && !line.starts_with('$') {
            let bit = &line[..1];
            let id = &line[1..];
            if let Some(&idx) = id_to_idx.get(id) {
                bits.entry(idx).or_default().push((cur_t, bit.to_owned()));
            }
        }
    }
    ParsedVcd { vars, reals, bits }
}

/// Sample value at time `t` from a sparse (time, val) change list (step-hold).
fn sample_at_f64(events: &[(u64, f64)], t: u64) -> f64 {
    let pos = events.partition_point(|&(te, _)| te <= t);
    events[pos.saturating_sub(1)].1
}

fn sample_at_str(events: &[(u64, String)], t: u64) -> &str {
    let pos = events.partition_point(|&(te, _)| te <= t);
    &events[pos.saturating_sub(1)].1
}

#[test]
fn spice_netlist_fst_matches_csv_and_vcd() {
    let dir = tmp("spice");
    let cir = dir.join("rc.cir");
    std::fs::write(
        &cir,
        "rc\nV1 in 0 PULSE(0 5 0 1n 1n 1 2)\nR1 in out 1k\nC1 out 0 1u\n.tran 10u 200u\n.end\n",
    )
    .unwrap();
    let csv = dir.join("rc.csv");
    let vcd = dir.join("rc.vcd");
    let fst = dir.join("rc.fst");

    let o = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args(["run"])
        .arg(&cir)
        .args(["--out"])
        .arg(&csv)
        .args(["--vcd"])
        .arg(&vcd)
        .args(["--fst"])
        .arg(&fst)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    let (header, rows) = csv_rows(&std::fs::read_to_string(&csv).unwrap());
    let ParsedVcd {
        vars: vcd_vars,
        reals: vcd_reals,
        ..
    } = parse_vcd(&std::fs::read_to_string(&vcd).unwrap());

    let fst_bytes = std::fs::read(&fst).unwrap();
    let mut reader = FstReader::open(Cursor::new(&fst_bytes)).unwrap();
    assert_eq!(reader.get_header().timescale_exponent, -15);

    let mut fst_vars = Vec::new();
    reader
        .read_hierarchy(|e| {
            if let FstHierarchyEntry::Var { name, tpe, .. } = e {
                fst_vars.push((name, tpe));
            }
        })
        .unwrap();
    let expected_names: Vec<String> = header[1..].iter().map(|n| clean_name(n)).collect();
    assert_eq!(
        fst_vars.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        expected_names
    );
    assert_eq!(
        vcd_vars.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        expected_names
    );

    let mut fst_reals: HashMap<usize, Vec<(u64, f64)>> = HashMap::new();
    reader
        .read_signals(&FstFilter::all(), |t, h, v| {
            if let FstSignalValue::Real(val) = v {
                fst_reals.entry(h.get_index()).or_default().push((t, val));
            }
            Ok::<(), ()>(())
        })
        .unwrap();

    for row in &rows {
        let t_fs = (row[0] * 1e15).round() as u64;
        for (j, &csv_val) in row[1..].iter().enumerate() {
            let fst_val = sample_at_f64(&fst_reals[&j], t_fs);
            let vcd_val = sample_at_f64(&vcd_reals[&j], t_fs);
            assert!(
                (fst_val - csv_val).abs() <= 1e-10 * csv_val.abs().max(1.0),
                "fst vs csv col {j} at {t_fs}"
            );
            assert!(
                (fst_val - vcd_val).abs() <= 1e-9 * vcd_val.abs().max(1.0),
                "fst vs vcd col {j} at {t_fs}"
            );
        }
    }

    // Also verify bare `--fst` (no filename) writes <stem>.fst next to netlist.
    std::fs::remove_file(&fst).unwrap();
    let o2 = Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .args(["run"])
        .arg(&cir)
        .args(["--out"])
        .arg(&csv)
        .arg("--fst")
        .output()
        .unwrap();
    assert!(o2.status.success(), "{}", String::from_utf8_lossy(&o2.stderr));
    assert!(fst.exists(), "bare --fst should create {}", fst.display());
}

#[test]
fn circuit_file_fst_and_log_fst_match_csv_and_vcd_for_analog_and_digital() {
    let dir = tmp("circuit");
    let csv = dir.join("log.csv");
    let vcd = dir.join("log.vcd");
    let fst = dir.join("log.fst");
    let full_fst = dir.join("full.fst");

    let circuit = repo().join("circuits/demos/ne555-astable.circuit.toml");
    let parts = repo().join("parts");

    for target in [&csv, &vcd, &fst] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slabvolt"));
        cmd.arg("run")
            .arg(&circuit)
            .args(["--until", "1ms", "--step", "20us", "--parts"])
            .arg(&parts)
            .arg("--log")
            .arg(target);
        if target == &fst {
            cmd.arg("--fst").arg(&full_fst);
        }
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(full_fst.exists());

    let (header, rows) = csv_rows(&std::fs::read_to_string(&csv).unwrap());
    let ParsedVcd {
        vars: vcd_vars,
        reals: vcd_reals,
        bits: vcd_bits,
    } = parse_vcd(&std::fs::read_to_string(&vcd).unwrap());

    let fst_bytes = std::fs::read(&fst).unwrap();
    let mut reader = FstReader::open(Cursor::new(&fst_bytes)).unwrap();
    let mut fst_vars = Vec::new();
    reader
        .read_hierarchy(|e| {
            if let FstHierarchyEntry::Var { name, tpe, .. } = e {
                fst_vars.push((name, tpe));
            }
        })
        .unwrap();
    assert_eq!(fst_vars.len(), vcd_vars.len());
    for ((fn_, ft), (vn, vt)) in fst_vars.iter().zip(&vcd_vars) {
        assert_eq!(fn_, vn);
        match vt.as_str() {
            "wire" => assert_eq!(*ft, FstVarType::Wire),
            "real" => assert_eq!(*ft, FstVarType::Real),
            other => panic!("unexpected vcd type {other}"),
        }
    }

    let mut fst_reals: HashMap<usize, Vec<(u64, f64)>> = HashMap::new();
    let mut fst_bits: HashMap<usize, Vec<(u64, String)>> = HashMap::new();
    reader
        .read_signals(&FstFilter::all(), |t, h, v| {
            match v {
                FstSignalValue::Real(val) => fst_reals.entry(h.get_index()).or_default().push((t, val)),
                FstSignalValue::String(b) => fst_bits
                    .entry(h.get_index())
                    .or_default()
                    .push((t, String::from_utf8_lossy(b).into_owned())),
            }
            Ok::<(), ()>(())
        })
        .unwrap();

    assert_eq!(header.len() - 1, fst_vars.len());
    for row in &rows {
        let t_fs = (row[0] * 1e15).round() as u64;
        for (j, &csv_val) in row[1..].iter().enumerate() {
            if fst_vars[j].1 == FstVarType::Wire {
                let want = if csv_val == 0.0 {
                    "0"
                } else if csv_val == 1.0 {
                    "1"
                } else {
                    "x"
                };
                assert_eq!(sample_at_str(&fst_bits[&j], t_fs), want);
                assert_eq!(sample_at_str(&vcd_bits[&j], t_fs), want);
            } else {
                let fst_val = sample_at_f64(&fst_reals[&j], t_fs);
                let vcd_val = sample_at_f64(&vcd_reals[&j], t_fs);
                assert!((fst_val - csv_val).abs() <= 1e-10 * csv_val.abs().max(1.0));
                assert!((fst_val - vcd_val).abs() <= 1e-9 * vcd_val.abs().max(1.0));
            }
        }
    }
}
