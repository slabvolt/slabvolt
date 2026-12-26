//! The Mabuchi FA-130RA-2270 pack, placed through the parts bridge, against
//! the FA-130RA sheet's performance table at 1.5 V. The table is the whole
//! datasheet (one straight speed-torque line); the model's parameters come
//! from its no-load and stall points, so the maximum-efficiency row is the
//! independent check. Tolerances: ±1 % where the table gives three
//! significant figures, ±2 % on the 0.20 A and 0.43 W two-figure entries.

mod common;

use std::f64::consts::PI;

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_analog::{Circuit, Options, analysis};
use slabvolt_components::analog::{Board, Placement, build, to_spice};

const FA130: &str = "mabuchi.fa-130ra-2270";

fn placement(params: &[(&str, f64)]) -> Placement {
    let mut p = Placement::new("M1", FA130, &[("+", "p"), ("-", "0")]);
    for (k, v) in params {
        p = p.with(k, *v);
    }
    p
}

/// M1 on `V1 p 0 {v}` with placement `params` (`load` in N·m, ...).
fn bench(params: &[(&str, f64)], v: &str) -> Circuit {
    let lib = common::library();
    let board = Board {
        placements: vec![placement(params)],
        ..Board::default()
    };
    let mut b = build(&lib, &board).unwrap();
    assert!(b.warnings.is_empty(), "{:?}", b.warnings);
    let deck = slabvolt_netlist::spice::parse_str(&format!("bench\nV1 p 0 {v}\n.end\n")).unwrap();
    add_deck(&mut b.circuit, &deck, &BuildEnv::default(), &mut Vec::new()).unwrap();
    b.circuit
}

/// (r/min, A) at `volts` against a load torque (N·m).
fn run(volts: f64, load: f64) -> (f64, f64) {
    let mut c = bench(&[("load", load)], &format!("DC {volts}"));
    let op = analysis::operating_point(&mut c, &Options::default()).unwrap();
    // V1 delivers the motor current, so i(v1) is its negative.
    (op.get("rpm(m1)").unwrap(), -op.get("i(v1)").unwrap())
}

fn rel(got: f64, want: f64) -> f64 {
    (got - want).abs() / want.abs()
}

#[test]
fn pinout_follows_the_end_cap_drawing() {
    let lib = common::library();
    let p = &lib.get(FA130).unwrap().part;
    let pins: Vec<_> = p.pins.iter().map(|p| (p.number.as_str(), p.name.as_str())).collect();
    assert_eq!(pins, vec![("1", "+"), ("2", "-")]);
    assert_eq!(p.analog.as_ref().unwrap().kind, "motor");
}

#[test]
fn no_load_point() {
    // 9100 r/min (±1 %) at 0.20 A (±2 %).
    let (n, i) = run(1.5, 0.0);
    assert!(rel(n, 9100.0) < 0.01, "{n}");
    assert!(rel(i, 0.20) < 0.02, "{i}");
    // Reversed supply, reversed shaft: the model is symmetric.
    let (nr, ir) = run(-1.5, 0.0);
    assert!(rel(-nr, n) < 1e-6 && rel(-ir, i) < 1e-6, "{nr} {ir}");
}

#[test]
fn maximum_efficiency_point() {
    // At 0.59 mN·m: 6990 r/min, 0.66 A (±1 %) and 0.43 W out (±2 %).
    let t = 0.59e-3;
    let (n, i) = run(1.5, t);
    let out = t * n * PI / 30.0;
    assert!(rel(n, 6990.0) < 0.01, "{n}");
    assert!(rel(i, 0.66) < 0.01, "{i}");
    assert!(rel(out, 0.43) < 0.02, "{out}");
    // And it is the most efficient load: the peak of P_out / P_in over the
    // whole line falls within ±10 % of 0.59 mN·m.
    let (mut best, mut at) = (0.0, 0.0);
    for k in 1..=240 {
        let t = k as f64 * 1e-5;
        let (n, i) = run(1.5, t);
        let eta = t * n * PI / 30.0 / (1.5 * i);
        if eta > best {
            (best, at) = (eta, t);
        }
    }
    assert!(rel(at, 0.59e-3) < 0.10, "peak at {at}");
    // 0.43 W / (1.5 V × 0.66 A) = 43 %.
    assert!(rel(best, 0.434) < 0.02, "{best}");
}

#[test]
fn stall_torque_and_current() {
    // The speed-torque line reaches zero speed at 2.55 mN·m (±1 %), read
    // as the datasheet draws it: extrapolated from two running points.
    let (t1, t2) = (0.5e-3, 2.0e-3);
    let (n1, _) = run(1.5, t1);
    let (n2, _) = run(1.5, t2);
    let ts = t1 + n1 * (t2 - t1) / (n1 - n2);
    assert!(rel(ts, 2.55e-3) < 0.01, "{ts}");
    // Locked rotor (an immovable load inertia): 2.20 A (±1 %) once the
    // armature inductance has settled.
    let mut c = bench(&[("j_load", 1e6)], "PULSE(0 1.5 0 1u 1u 1 2)");
    let req = analysis::TranRequest {
        tstep: 10e-6,
        tstop: 5e-3,
        ..Default::default()
    };
    let w = analysis::transient(&mut c, &Options::default(), &req).unwrap();
    let i = -*w.signal("i(v1)").unwrap().last().unwrap();
    assert!(rel(i, 2.20) < 0.01, "{i}");
    // The current rises with τe = L/R = 0.33 ms (the pack's estimate):
    // 63 % of the final value within ±10 % of it.
    let is = w.signal("i(v1)").unwrap();
    let k = (0..w.x.len()).find(|&k| -is[k] > 0.632 * i).unwrap();
    let tau = w.x[k] - 1e-6;
    assert!(rel(tau, 2.0e-4 / 0.60751) < 0.10, "{tau}");
}

#[test]
fn spin_up_from_rest() {
    // From rest at 1.5 V the shaft reaches 63 % of the no-load speed in
    // about the mechanical time constant J·R/K² = 49 ms (the pack's inertia
    // is an estimate; this checks the model, not the motor), ±10 %.
    let (n0, _) = run(1.5, 0.0);
    let mut c = bench(&[], "PULSE(0 1.5 0 1u 1u 1 2)");
    let req = analysis::TranRequest {
        tstep: 0.2e-3,
        tstop: 0.25,
        ..Default::default()
    };
    let w = analysis::transient(&mut c, &Options::default(), &req).unwrap();
    let rpm = w.signal("rpm(m1)").unwrap();
    let k = (0..w.x.len()).find(|&k| rpm[k] > 0.632 * n0).unwrap();
    let tau = 1.3e-7 * 0.60751 / (1.275e-3f64 * 1.275e-3);
    assert!(rel(w.x[k], tau) < 0.10, "{} vs {tau}", w.x[k]);
    assert!(rel(*rpm.last().unwrap(), n0) < 0.01);
    // Inrush: the first milliseconds draw close to the stall current.
    let i = w.signal("i(v1)").unwrap();
    let peak = i.iter().fold(0.0f64, |a, &v| a.max(-v));
    assert!(peak > 2.0 && peak < 2.21, "{peak}");
}

#[test]
fn spice_export_is_the_linear_motor() {
    // With the two direction-dependent terms off, the exported E/F/C deck
    // and the native device agree; with them on, the deck says what it
    // leaves out.
    let lib = common::library();
    let lin = [("vb", 0.0), ("tc", 0.0), ("b", 1e-7), ("load", 0.3e-3)];
    let board = Board {
        placements: vec![placement(&lin)],
        ..Board::default()
    };
    let deck = to_spice(&lib, &board).unwrap();
    let text = format!("export\n{deck}\nV1 p 0 DC 1.5\n.end\n");
    let parsed = slabvolt_netlist::spice::parse_str(&text).unwrap();
    let mut c = slabvolt_analog::netlist::build(&parsed).unwrap().circuit;
    let op = analysis::operating_point(&mut c, &Options::default()).unwrap();
    let w_deck = op.get("v(m1_w)").unwrap();
    let mut c = bench(&lin, "DC 1.5");
    let op = analysis::operating_point(&mut c, &Options::default()).unwrap();
    let w_native = op.get("w(m1)").unwrap();
    assert!(rel(w_deck, w_native) < 1e-6, "{w_deck} vs {w_native}");
    let full = Board {
        placements: vec![placement(&[])],
        ..Board::default()
    };
    let deck = to_spice(&lib, &full).unwrap();
    assert!(deck.contains("Bm1_vb") && deck.contains("Bm1_tc"), "{deck}");
}

#[test]
fn inductive_flyback_on_turn_off() {
    // Drive M1 (locked rotor so current reaches stall ~2.2 A) through a
    // low-side switch that opens at t = 3 ms. Without a flyback diode,
    // L·di/dt drives v(n) far above 1.5 V; with a 1N4148 across the motor,
    // v(n) is clamped near 1.5 V + Vf.
    let lib = common::library();
    let run_peak = |extra: &str| -> f64 {
        let m = Placement::new("M1", FA130, &[("+", "vcc"), ("-", "sw")]).with("j_load", 1e6);
        let board = Board {
            placements: vec![m],
            ..Board::default()
        };
        let mut b = build(&lib, &board).unwrap();
        let src = format!(
            "bench\n             V1 vcc 0 DC 1.5\n             Vctrl ctrl 0 PULSE(5 0 3m 1u 1u 5m 10m)\n             .model swmod SW(Vt=2.5 Vh=0.1 Ron=0.05 Roff=100)\n             S1 sw 0 ctrl 0 swmod\n             {extra}\n             .end\n"
        );
        let deck = slabvolt_netlist::spice::parse_str(&src).unwrap();
        add_deck(&mut b.circuit, &deck, &BuildEnv::default(), &mut Vec::new()).unwrap();
        let req = analysis::TranRequest {
            tstep: 1e-6,
            tstop: 3.1e-3,
            tmax: 2e-6,
            ..Default::default()
        };
        let w = analysis::transient(&mut b.circuit, &Options::default(), &req).unwrap();
        w.signal("v(sw)").unwrap().iter().copied().fold(0.0f64, f64::max)
    };

    let unclamped = run_peak("");
    let clamped = run_peak(".model dclamp D(Is=2.52e-9 N=1.752 Rs=0.568)\nDfly sw vcc dclamp");
    assert!(
        unclamped > 15.0,
        "expected large inductive kick (>10x 1.5 V supply), got {unclamped} V"
    );
    assert!(
        clamped > 1.8 && clamped < 4.5,
        "expected flyback diode to clamp kick, got {clamped} V"
    );
}
