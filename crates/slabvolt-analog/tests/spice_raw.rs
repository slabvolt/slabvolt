//! SPICE raw (ASCII) waveform export (#160).

use std::io::Write;
use std::process::Command;

use slabvolt_analog::raw::{RawData, read_spice_raw};
use slabvolt_analog::{Waveforms, analysis, netlist};

fn tran() -> Waveforms {
    let deck = slabvolt_netlist::spice::parse_str(
        "rc step\nV1 in 0 PULSE(0 5 0 1n 1n 1 2)\nR1 in out 1k\nC1 out 0 1u\n.tran 10u 200u\n",
    )
    .unwrap();
    let mut b = netlist::build(&deck).unwrap();
    let req = b.tran_request(&b.analyses[0].clone()).unwrap();
    let opts = b.options.clone();
    analysis::transient(&mut b.circuit, &opts, &req).unwrap()
}

fn raw_text(w: &Waveforms) -> String {
    let mut buf = Vec::new();
    w.write_spice_raw(&mut buf, "rc step").unwrap();
    String::from_utf8(buf).unwrap()
}

#[test]
fn transient_raw_has_the_ngspice_ascii_header_and_variables() {
    let w = tran();
    let text = raw_text(&w);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Title: rc step");
    assert!(lines.contains(&"Plotname: Transient Analysis"), "{text}");
    assert!(lines.contains(&"Flags: real"), "{text}");
    assert!(
        lines
            .iter()
            .any(|l| *l == format!("No. Variables: {}", w.names.len() + 1)),
        "{text}"
    );
    assert!(
        lines.iter().any(|l| *l == format!("No. Points: {}", w.x.len())),
        "{text}"
    );
    assert!(lines.contains(&"\t0\ttime\ttime"), "{text}");
    assert!(
        lines.iter().any(|l| l.starts_with("\t1\t") && l.ends_with("\tvoltage")),
        "{text}"
    );
    assert!(lines.contains(&"Values:"), "{text}");
}

#[test]
fn transient_raw_round_trips_every_sample_exactly() {
    let w = tran();
    let text = raw_text(&w);
    let plots = read_spice_raw(text.as_bytes()).unwrap();
    assert_eq!(plots.len(), 1);
    let p = &plots[0];
    assert_eq!(p.variables[0].name, "time");
    assert_eq!(p.points(), w.x.len());
    let RawData::Real(cols) = &p.data else {
        panic!("real plot")
    };
    assert_eq!(cols[0], w.x);
    for (j, name) in w.names.iter().enumerate() {
        assert_eq!(&p.variables[j + 1].name, name);
        assert_eq!(&cols[j + 1], &w.columns[j], "{name}");
    }
}

#[test]
fn raw_matches_the_csv_log_sample_for_sample() {
    let w = tran();
    let mut csv = Vec::new();
    w.write_csv(&mut csv).unwrap();
    let csv = String::from_utf8(csv).unwrap();
    let plots = read_spice_raw(raw_text(&w).as_bytes()).unwrap();
    let RawData::Real(cols) = &plots[0].data else {
        panic!("real plot")
    };
    for (k, line) in csv.lines().skip(1).enumerate() {
        for (j, cell) in line.split(',').enumerate() {
            let v: f64 = cell.parse().unwrap();
            assert!((cols[j][k] - v).abs() <= 1e-12 * v.abs().max(1e-300) + 1e-15, "{k},{j}");
        }
    }
}

#[test]
fn dc_sweep_raw_names_the_swept_source_as_the_scale() {
    let deck =
        slabvolt_netlist::spice::parse_str("divider\nV1 in 0 1\nR1 in out 1k\nR2 out 0 1k\n.dc V1 0 5 1\n").unwrap();
    let mut b = netlist::build(&deck).unwrap();
    let opts = b.options.clone();
    let s = analysis::dc_sweep(&mut b.circuit, &opts, "v1", 0.0, 5.0, 1.0).unwrap();
    let text = raw_text(&s);
    assert!(text.contains("Plotname: DC transfer characteristic"), "{text}");
    assert!(
        text.contains("\t0\tV1\tvoltage") || text.contains("\t0\tv1\tvoltage"),
        "{text}"
    );
    let plots = read_spice_raw(text.as_bytes()).unwrap();
    let RawData::Real(cols) = &plots[0].data else {
        panic!("real")
    };
    assert_eq!(cols[0], s.x);
}

#[test]
fn ac_raw_is_complex_with_frequency_as_the_scale() {
    let deck =
        slabvolt_netlist::spice::parse_str("ac\nV1 in 0 AC 1\nR1 in out 1k\nC1 out 0 1u\n.ac dec 2 10 1000\n").unwrap();
    let mut b = netlist::build(&deck).unwrap();
    let opts = b.options.clone();
    let a = b.analyses[0].clone();
    let freqs = netlist::Built::ac_frequencies(&a).unwrap();
    let ac = analysis::ac_analysis(&mut b.circuit, &opts, &freqs).unwrap();
    let mut buf = Vec::new();
    ac.write_spice_raw(&mut buf, "ac").unwrap();
    let text = String::from_utf8(buf).unwrap();
    assert!(text.contains("Plotname: AC Analysis"), "{text}");
    assert!(text.contains("Flags: complex"), "{text}");
    assert!(text.contains("\t0\tfrequency\tfrequency"), "{text}");
    let plots = read_spice_raw(text.as_bytes()).unwrap();
    let RawData::Complex(cols) = &plots[0].data else {
        panic!("complex plot")
    };
    for (k, f) in ac.freq.iter().enumerate() {
        assert_eq!(cols[0][k], (*f, 0.0));
    }
    for (j, _) in ac.names.iter().enumerate() {
        for k in 0..ac.freq.len() {
            assert_eq!(cols[j + 1][k], (ac.re[j][k], ac.im[j][k]));
        }
    }
}

#[test]
fn reader_reads_ngspice_binary_and_ascii_files_when_ngspice_is_installed() {
    if Command::new("ngspice").arg("-v").output().is_err() {
        eprintln!("ngspice not installed; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("slabvolt-raw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let w = tran();
    let ours = dir.join("ours.raw");
    std::fs::write(&ours, raw_text(&w)).unwrap();
    // ngspice loads our file and writes it back as binary.
    let deck = dir.join("load.cir");
    let bin = dir.join("ng_bin.raw");
    let mut f = std::fs::File::create(&deck).unwrap();
    writeln!(
        f,
        "* load\n.control\nload {}\nset filetype=binary\nwrite {}\n.endc\n.end",
        ours.display(),
        bin.display()
    )
    .unwrap();
    let out = Command::new("ngspice").arg("-b").arg(&deck).output().unwrap();
    assert!(bin.exists(), "{}", String::from_utf8_lossy(&out.stderr));
    let plots = read_spice_raw(&std::fs::read(&bin).unwrap()).unwrap();
    let RawData::Real(cols) = &plots[0].data else {
        panic!("real")
    };
    let ti = plots[0].variables.iter().position(|v| v.name == "time").unwrap();
    assert_eq!(cols[ti], w.x, "ngspice read back the same time axis");
    let oi = plots[0].variables.iter().position(|v| v.name == "v(out)").unwrap();
    let want = w.signal("v(out)").unwrap();
    assert_eq!(cols[oi], want);
}

#[test]
fn reader_rejects_a_truncated_file_and_names_the_problem() {
    let err = read_spice_raw(b"Title: x\nPlotname: Transient Analysis\n").unwrap_err();
    assert!(err.to_string().contains("raw"), "{err}");
}
