//! Round-trip FST waveform writer tests using `fst-reader`.

use std::io::Cursor;

use fst_reader::{FstFilter, FstHierarchyEntry, FstReader, FstSignalHandle, FstSignalValue, FstVarType};
use slabvolt_analog::Waveforms;

struct DecodedFst {
    timescale_exp: i8,
    scope: String,
    vars: Vec<(String, FstVarType, u32, FstSignalHandle)>,
    reals: Vec<(u64, usize, f64)>,
    bits: Vec<(u64, usize, String)>,
}

fn decode_fst(bytes: &[u8]) -> DecodedFst {
    let mut reader = FstReader::open(Cursor::new(bytes)).expect("open FST with fst-reader");
    let header = reader.get_header();
    let timescale_exp = header.timescale_exponent;

    let mut scope = String::new();
    let mut vars = Vec::new();
    reader
        .read_hierarchy(|entry| match entry {
            FstHierarchyEntry::Scope { name, .. } => {
                if scope.is_empty() {
                    scope = name;
                }
            }
            FstHierarchyEntry::Var {
                tpe,
                name,
                length,
                handle,
                ..
            } => {
                vars.push((name, tpe, length, handle));
            }
            _ => {}
        })
        .expect("read FST hierarchy");

    let mut reals = Vec::new();
    let mut bits = Vec::new();
    let filter = FstFilter::all();
    reader
        .read_signals(&filter, |time, handle, val| {
            match val {
                FstSignalValue::Real(v) => reals.push((time, handle.get_index(), v)),
                FstSignalValue::String(s) => {
                    bits.push((time, handle.get_index(), String::from_utf8_lossy(s).into_owned()))
                }
            }
            Ok::<(), ()>(())
        })
        .expect("read FST signals");

    DecodedFst {
        timescale_exp,
        scope,
        vars,
        reals,
        bits,
    }
}

#[test]
fn waveforms_write_fst_round_trips_real_and_wire_signals() {
    let waves = Waveforms::from_columns(
        "time",
        vec![0.0, 1e-6, 2e-6, 3e-6],
        vec!["v(out)".into(), "d(U1.GPIO8)".into(), "i(R1)".into()],
        vec![
            vec![0.0, 1.65, 3.3, 3.3],
            vec![0.0, 1.0, 1.0, f64::NAN],
            vec![0.0, 1.5e-3, 3.0e-3, 2.5e-3],
        ],
    );
    let wire = [false, true, false];

    let mut fst_bytes = Vec::new();
    waves.write_fst_wires(&mut fst_bytes, &wire).expect("write_fst_wires");

    let decoded = decode_fst(&fst_bytes);
    assert_eq!(decoded.timescale_exp, -15, "1fs timescale matching VCD");
    assert_eq!(decoded.scope, "circuit");
    assert_eq!(decoded.vars.len(), 3);
    assert_eq!(decoded.vars[0].0, "v_out");
    assert_eq!(decoded.vars[0].1, FstVarType::Real);
    assert_eq!(decoded.vars[1].0, "d_U1_GPIO8");
    assert_eq!(decoded.vars[1].1, FstVarType::Wire);
    assert_eq!(decoded.vars[1].2, 1);
    assert_eq!(decoded.vars[2].0, "i_R1");
    assert_eq!(decoded.vars[2].1, FstVarType::Real);

    // Check analog samples (signal 0: v(out), unchanged at 3us so 3 events: 0, 1e9, 2e9)
    let v_out: Vec<(u64, f64)> = decoded
        .reals
        .iter()
        .filter(|&&(_, idx, _)| idx == 0)
        .map(|&(t, _, v)| (t, v))
        .collect();
    assert_eq!(v_out, vec![(0, 0.0), (1_000_000_000, 1.65), (2_000_000_000, 3.3)]);

    // Check digital wire samples (signal 1: d(U1.GPIO8): 0 at 0, 1 at 1us, unchanged at 2us, x at 3us)
    let gpio: Vec<(u64, &str)> = decoded
        .bits
        .iter()
        .filter(|&&(_, idx, _)| idx == 1)
        .map(|(t, _, s)| (*t, s.as_str()))
        .collect();
    assert_eq!(gpio, vec![(0, "0"), (1_000_000_000, "1"), (3_000_000_000, "x")]);
}

#[test]
fn waveforms_write_fst_handles_large_compressed_waveform() {
    let n = 500;
    let x: Vec<f64> = (0..n).map(|k| k as f64 * 1e-6).collect();
    let sin_col: Vec<f64> = (0..n).map(|k| (k as f64 * 0.1).sin()).collect();
    let sq_col: Vec<f64> = (0..n).map(|k| if (k / 10) % 2 == 0 { 0.0 } else { 1.0 }).collect();
    let waves = Waveforms::from_columns(
        "time",
        x,
        vec!["v(sin)".into(), "d(clk)".into()],
        vec![sin_col.clone(), sq_col],
    );

    let mut fst_bytes = Vec::new();
    waves
        .write_fst_wires(&mut fst_bytes, &[false, true])
        .expect("write large FST");

    let decoded = decode_fst(&fst_bytes);
    let got_sin: Vec<f64> = decoded
        .reals
        .iter()
        .filter(|&&(_, idx, _)| idx == 0)
        .map(|&(_, _, v)| v)
        .collect();
    assert_eq!(got_sin.len(), n);
    for (k, (&got, &want)) in got_sin.iter().zip(&sin_col).enumerate() {
        assert!((got - want).abs() < 1e-15, "sample {k}: got {got}, want {want}");
    }
    let got_clk: Vec<(u64, &str)> = decoded
        .bits
        .iter()
        .filter(|&&(_, idx, _)| idx == 1)
        .map(|(t, _, s)| (*t, s.as_str()))
        .collect();
    assert_eq!(got_clk[0], (0, "0"));
    assert_eq!(got_clk[1], (10_000_000_000, "1"));
    assert_eq!(got_clk[2], (20_000_000_000, "0"));
}

#[test]
fn waveforms_write_fst_handles_empty_and_single_point() {
    let empty = Waveforms::from_columns("time", vec![], vec!["v(a)".into()], vec![vec![]]);
    let mut buf = Vec::new();
    empty.write_fst(&mut buf).expect("write empty FST");
    let decoded = decode_fst(&buf);
    assert_eq!(decoded.vars.len(), 1);
    assert!(decoded.reals.is_empty());

    let single = Waveforms::from_columns("time", vec![5e-6], vec!["v(a)".into()], vec![vec![2.5]]);
    let mut buf = Vec::new();
    single.write_fst(&mut buf).expect("write single-point FST");
    let decoded = decode_fst(&buf);
    assert_eq!(decoded.reals, vec![(5_000_000_000, 0, 2.5)]);
}
