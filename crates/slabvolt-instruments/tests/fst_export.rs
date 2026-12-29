//! Logic analyser FST export and time-window slicing tests (#211).

use std::io::Cursor;

use fst_reader::{FstFilter, FstHierarchyEntry, FstReader, FstSignalValue, FstVarType};
use slabvolt_instruments::LogicAnalyser;
use slabvolt_instruments::signal::Signal;
use slabvolt_instruments::{ProbeError, Probeable};

struct Pins {
    t: f64,
    scl: f64,
    sda: f64,
    tx: f64,
}

impl Probeable for Pins {
    fn now_secs(&self) -> f64 {
        self.t
    }
    fn sample(&mut self, s: &Signal) -> Result<f64, ProbeError> {
        Err(ProbeError::NotAnalog(s.clone()))
    }
    fn pin_volts(&mut self, _refdes: &str, pin: &str) -> Result<f64, ProbeError> {
        Ok(match pin {
            "SCL" => self.scl,
            "SDA" => self.sda,
            "TX" => self.tx,
            _ => 0.0,
        })
    }
}

fn sig(s: &str) -> Signal {
    s.parse().expect("valid signal")
}

#[test]
fn logic_analyser_write_fst_matches_vcd_channels_and_edges() {
    let mut la = LogicAnalyser::ideal(vec![sig("d(U1.SCL)"), sig("d(U1.SDA)")]).unwrap();
    for (t, scl, sda) in [(0.0, 3.3, 3.3), (1e-6, 3.3, 0.0), (2e-6, 0.0, 0.0), (3e-6, 3.3, 3.3)] {
        let mut p = Pins { t, scl, sda, tx: 0.0 };
        la.capture(&mut p).unwrap();
    }

    let mut fst_buf = Vec::new();
    la.write_fst(&mut fst_buf).expect("write_fst");

    let mut reader = FstReader::open(Cursor::new(&fst_buf)).expect("open FST");
    assert_eq!(
        reader.get_header().timescale_exponent,
        -12,
        "1ps timescale matching VCD"
    );

    let mut names = Vec::new();
    reader
        .read_hierarchy(|e| {
            if let FstHierarchyEntry::Var { name, tpe, length, .. } = e {
                assert_eq!(tpe, FstVarType::Wire);
                assert_eq!(length, 1);
                names.push(name);
            }
        })
        .unwrap();
    assert_eq!(names, vec!["U1_SCL", "U1_SDA"]);

    let mut events: Vec<(u64, usize, String)> = Vec::new();
    reader
        .read_signals(&FstFilter::all(), |t, h, v| {
            if let FstSignalValue::String(b) = v {
                events.push((t, h.get_index(), String::from_utf8_lossy(b).into_owned()));
            }
            Ok::<(), ()>(())
        })
        .unwrap();

    let scl: Vec<(u64, &str)> = events
        .iter()
        .filter(|e| e.1 == 0)
        .map(|e| (e.0, e.2.as_str()))
        .collect();
    let sda: Vec<(u64, &str)> = events
        .iter()
        .filter(|e| e.1 == 1)
        .map(|e| (e.0, e.2.as_str()))
        .collect();
    assert_eq!(scl, vec![(0, "1"), (2_000_000, "0"), (3_000_000, "1")]);
    assert_eq!(sda, vec![(0, "1"), (1_000_000, "0"), (3_000_000, "1")]);
}

#[test]
fn logic_analyser_slice_window_preserves_initial_state_and_bounds_edges() {
    let mut la = LogicAnalyser::ideal(vec![sig("d(U1.TX)")]).unwrap();
    for (t, tx) in [(0.0, 3.3), (1e-6, 0.0), (2e-6, 3.3), (4e-6, 0.0)] {
        let mut p = Pins {
            t,
            scl: 0.0,
            sda: 0.0,
            tx,
        };
        la.capture(&mut p).unwrap();
    }

    let sliced = la.slice_window(1.5e-6, 3.0e-6);
    assert_eq!(sliced.channels[0].initial, Some((1.5e-6, false)));
    assert_eq!(sliced.channels[0].edges, vec![(2e-6, true)]);

    let mut fst_buf = Vec::new();
    sliced.write_fst(&mut fst_buf).expect("write sliced FST");
    let mut reader = FstReader::open(Cursor::new(&fst_buf)).unwrap();
    let mut events = Vec::new();
    reader
        .read_signals(&FstFilter::all(), |t, _h, v| {
            if let FstSignalValue::String(b) = v {
                events.push((t, String::from_utf8_lossy(b).into_owned()));
            }
            Ok::<(), ()>(())
        })
        .unwrap();
    assert_eq!(events, vec![(1_500_000, "0".to_owned()), (2_000_000, "1".to_owned())]);
}
