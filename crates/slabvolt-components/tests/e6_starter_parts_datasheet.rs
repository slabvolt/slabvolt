//! Datasheet verification benches for Editor E6 (#169) starter analog and logic parts:
//! - TI LM358P dual op-amp (SLOS068)
//! - TI LM393P dual open-collector comparator (SLCS005)
//! - TI SN74HC08N (AND), SN74HC32N (OR), SN74HC02N (NOR), SN74HC86N (XOR)
//! - onsemi BSS84 P-channel enhancement MOSFET
//! - onsemi 2N3906 PNP small-signal BJT
//! - onsemi 1N5819 40 V 1 A Schottky rectifier
//! - onsemi 1N4733A 5.1 V 1 W Zener diode
//! - generic.inductor wirewound/ferrite inductor

mod common;

use slabvolt_analog::analysis::TranRequest;
use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_analog::{Circuit, Options, analysis};
use slabvolt_components::analog::{Board, Placement, build};

fn run_dc(placements: Vec<Placement>, deck: &str) -> slabvolt_analog::OpPoint {
    let lib = common::library();
    let board = Board {
        placements,
        ..Board::default()
    };
    let mut b = build(&lib, &board).expect("board build");
    assert!(b.warnings.is_empty(), "unexpected warnings: {:?}", b.warnings);
    let parsed = slabvolt_netlist::spice::parse_str(&format!("bench\n{deck}\n.end\n")).expect("parse deck");
    add_deck(&mut b.circuit, &parsed, &BuildEnv::default(), &mut Vec::new()).expect("add deck");
    analysis::operating_point(&mut b.circuit, &Options::default()).expect("dc op")
}

fn bench_part(part: &str, deck: &str) -> Circuit {
    let lib = common::library();
    let p = &lib.get(part).unwrap_or_else(|| panic!("missing part {part}")).part;
    let names: Vec<(String, String)> = p
        .pins
        .iter()
        .map(|pin| {
            let net = if pin.name == "GND" {
                "0".to_owned()
            } else {
                pin.name.to_ascii_lowercase()
            };
            (pin.name.clone(), net)
        })
        .collect();
    let map: Vec<(&str, &str)> = names.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let board = Board {
        placements: vec![Placement::new("U1", part, &map)],
        ..Board::default()
    };
    let mut b = build(&lib, &board).expect("board build");
    assert!(b.warnings.is_empty(), "unexpected warnings: {:?}", b.warnings);
    let parsed = slabvolt_netlist::spice::parse_str(&format!("bench\n{deck}\n.end\n")).expect("parse deck");
    add_deck(&mut b.circuit, &parsed, &BuildEnv::default(), &mut Vec::new()).expect("add deck");
    b.circuit
}

#[test]
fn lm358_non_inverting_follower_clamp_and_quiescent() {
    // Channel 1: non-inverting 3x amp (R1=10k, R2=20k), Vin=1.0 V -> 3.0 V.
    // Channel 2: unity-gain follower, Vin=2.0 V -> 2.0 V.
    let op = run_dc(
        vec![Placement::new(
            "U1",
            "ti.lm358p",
            &[
                ("1OUT", "out1"),
                ("1IN-", "fb1"),
                ("1IN+", "in1"),
                ("GND", "0"),
                ("2IN+", "in2"),
                ("2IN-", "out2"),
                ("2OUT", "out2"),
                ("VCC", "vcc"),
            ],
        )],
        "VCC vcc 0 DC 5\n         VIN1 in1 0 DC 1.0\n         R1 fb1 0 10k\n         R2 out1 fb1 20k\n         VIN2 in2 0 DC 2.0\n",
    );
    let v1 = op.get("v(out1)").unwrap();
    let v2 = op.get("v(out2)").unwrap();
    let icc = -op.get("i(vcc)").unwrap();
    assert!((v1 - 3.0).abs() < 0.05, "LM358 3x amp expected ~3.0 V, got {v1:.4} V");
    assert!((v2 - 2.0).abs() < 0.05, "LM358 follower expected ~2.0 V, got {v2:.4} V");
    assert!(
        (0.2e-3..=1.2e-3).contains(&icc),
        "LM358 ICC expected 0.2..1.2 mA at 5 V, got {:.3} mA",
        icc * 1e3
    );

    // High-rail swing clamp: follower driven to 4.9 V on 5 V supply clamps near VCC - 1.5 V (~3.5 V).
    let clamp = run_dc(
        vec![Placement::new(
            "U1",
            "ti.lm358p",
            &[
                ("1OUT", "out1"),
                ("1IN-", "out1"),
                ("1IN+", "in1"),
                ("GND", "0"),
                ("2IN+", "in2"),
                ("2IN-", "out2"),
                ("2OUT", "out2"),
                ("VCC", "vcc"),
            ],
        )],
        "VCC vcc 0 DC 5\n         VIN1 in1 0 DC 4.9\n         RL1 out1 0 10k\n         VIN2 in2 0 DC 0.0\n",
    );
    let voh = clamp.get("v(out1)").unwrap();
    assert!(
        (3.1..=3.9).contains(&voh),
        "LM358 VOH clamp at 5 V expected ~3.5 V (VCC-1.5 V), got {voh:.3} V"
    );
    let vol = clamp.get("v(out2)").unwrap();
    assert!(vol < 0.05, "LM358 VOL at 0 V in expected <50 mV, got {vol:.4} V");
}

#[test]
fn lm358_inverting_amplifier_around_mid_supply() {
    let op = run_dc(
        vec![Placement::new(
            "U1",
            "ti.lm358p",
            &[
                ("1OUT", "out1"),
                ("1IN-", "inv1"),
                ("1IN+", "vref"),
                ("GND", "0"),
                ("2IN+", "vref"),
                ("2IN-", "out2"),
                ("2OUT", "out2"),
                ("VCC", "vcc"),
            ],
        )],
        "VCC vcc 0 DC 10\n         VREF vref 0 DC 5.0\n         VIN in 0 DC 6.0\n         R1 in inv1 10k\n         R2 inv1 out1 20k\n",
    );
    let v1 = op.get("v(out1)").unwrap();
    assert!(
        (v1 - 3.0).abs() < 0.05,
        "LM358 inverting -2x expected ~3.0 V, got {v1:.4} V"
    );
}

#[test]
fn lm393_open_collector_comparator_both_channels() {
    // Channel 1: IN+ > IN- -> high-Z, pulls up to separate 3.3 V rail.
    // Channel 2: IN+ < IN- -> open-collector sinks ~4 mA to GND (VOL <= 0.4 V).
    let op = run_dc(
        vec![Placement::new(
            "U1",
            "ti.lm393p",
            &[
                ("1OUT", "out1"),
                ("1IN-", "ref"),
                ("1IN+", "in1"),
                ("GND", "0"),
                ("2IN+", "in2"),
                ("2IN-", "ref"),
                ("2OUT", "out2"),
                ("VCC", "vcc"),
            ],
        )],
        "VCC vcc 0 DC 5\n         VPU vpu 0 DC 3.3\n         VREF ref 0 DC 2.5\n         VIN1 in1 0 DC 2.6\n         VIN2 in2 0 DC 2.4\n         RPU1 vpu out1 1k\n         RPU2 vcc out2 1.2k\n",
    );
    let v1 = op.get("v(out1)").unwrap();
    let v2 = op.get("v(out2)").unwrap();
    let icc = -op.get("i(vcc)").unwrap() - (5.0 - v2) / 1200.0;
    assert!(v1 > 3.25, "LM393 open-collector high-Z expected ~3.3 V, got {v1:.3} V");
    assert!(v2 < 0.40, "LM393 VOL at ~4 mA sink expected <0.40 V, got {v2:.3} V");
    assert!(
        (0.15e-3..=1.0e-3).contains(&icc),
        "LM393 ICC expected 0.15..1.0 mA at 5 V, got {:.3} mA",
        icc * 1e3
    );
}

#[test]
fn hc08_hc32_hc02_hc86_truth_tables_and_voh_vol() {
    let cases: [(&str, [bool; 4]); 4] = [
        ("ti.sn74hc08n", [false, false, false, true]), // AND
        ("ti.sn74hc32n", [false, true, true, true]),   // OR
        ("ti.sn74hc02n", [true, false, false, false]), // NOR (pins 1,4,10,13 are outputs!)
        ("ti.sn74hc86n", [false, true, true, false]),  // XOR
    ];
    let inputs = [(0.0, 0.0), (0.0, 5.0), (5.0, 0.0), (5.0, 5.0)];
    for (part, truth) in cases {
        for ((va, vb), exp_high) in inputs.into_iter().zip(truth) {
            let mut deck = String::from("VCC vcc 0 DC 5\n");
            for g in 1..=4 {
                deck.push_str(&format!("VA{g} {g}a 0 DC {va}\nVB{g} {g}b 0 DC {vb}\n"));
            }
            let mut ckt = bench_part(part, &deck);
            let op = analysis::operating_point(&mut ckt, &Options::default()).unwrap();
            for g in 1..=4 {
                let vy = op.get(&format!("v({g}y)")).unwrap();
                if exp_high {
                    assert!(vy > 4.9, "{part} gate {g} ({va},{vb}) expected HIGH, got {vy:.3} V");
                } else {
                    assert!(vy < 0.1, "{part} gate {g} ({va},{vb}) expected LOW, got {vy:.3} V");
                }
            }
        }
    }
}

#[test]
fn bss84_pmos_off_and_on_rds() {
    // Off-state: VGS = 0 V, VDS = -5 V (S at 5 V, G at 5 V, D pulled to GND via 1k).
    let off = run_dc(
        vec![Placement::new(
            "Q1",
            "onsemi.bss84",
            &[("D", "d"), ("G", "vcc"), ("S", "vcc")],
        )],
        "VCC vcc 0 DC 5\nRD d 0 1k\n",
    );
    let vd_off = off.get("v(d)").unwrap();
    assert!(vd_off < 0.01, "BSS84 off-state leakage too high: V(d)={vd_off:.4} V");

    // On-state: VGS = -5 V (S at 5 V, G at 0 V), ID = -100 mA via 45 ohm load.
    let on = run_dc(
        vec![Placement::new(
            "Q1",
            "onsemi.bss84",
            &[("D", "d"), ("G", "0"), ("S", "vcc")],
        )],
        "VCC vcc 0 DC 5\nRD d 0 45\n",
    );
    let vd_on = on.get("v(d)").unwrap();
    let id = vd_on / 45.0;
    let rds_on = (5.0 - vd_on) / id;
    assert!(
        rds_on <= 10.0,
        "BSS84 RDS(on) at VGS=-5V expected <=10 ohm, got {rds_on:.2} ohm (Vd={vd_on:.3} V)"
    );
}

#[test]
fn pnp_2n3906_active_hfe_and_saturation() {
    // Forward active: E at 5 V, C to GND via 100 ohm, base current ~50 uA pulled to GND.
    let active = run_dc(
        vec![Placement::new(
            "Q1",
            "onsemi.2n3906",
            &[("C", "c"), ("B", "b"), ("E", "e")],
        )],
        "VE e 0 DC 5\nIB b 0 DC 50u\nRC c 0 100\n",
    );
    let vc = active.get("v(c)").unwrap();
    let vb = active.get("v(b)").unwrap();
    let ic = vc / 100.0;
    let hfe = ic / 50e-6;
    let veb = 5.0 - vb;
    assert!(
        (100.0..=300.0).contains(&hfe),
        "2N3906 hFE at ~10 mA expected 100..300, got {hfe:.1}"
    );
    assert!(
        (0.60..=0.85).contains(&veb),
        "2N3906 VEB expected 0.60..0.85 V, got {veb:.3} V"
    );

    // Saturation: IC ~10 mA, IB = 1 mA -> VEC(sat) <= 0.25 V.
    let sat = run_dc(
        vec![Placement::new(
            "Q1",
            "onsemi.2n3906",
            &[("C", "c"), ("B", "b"), ("E", "e")],
        )],
        "VE e 0 DC 5\nIB b 0 DC 1m\nRC c 0 490\n",
    );
    let vec_sat = 5.0 - sat.get("v(c)").unwrap();
    assert!(vec_sat < 0.25, "2N3906 VEC(sat) expected <0.25 V, got {vec_sat:.3} V");
}

#[test]
fn schottky_1n5819_low_vf_and_reverse_blocking() {
    let fwd = run_dc(
        vec![Placement::new("D1", "onsemi.1n5819", &[("A", "a"), ("K", "0")])],
        "IF 0 a DC 0.1\n",
    );
    let vf_100ma = fwd.get("v(a)").unwrap();
    assert!(
        (0.22..=0.42).contains(&vf_100ma),
        "1N5819 VF at 0.1 A expected 0.22..0.42 V, got {vf_100ma:.3} V"
    );

    let fwd1 = run_dc(
        vec![Placement::new("D1", "onsemi.1n5819", &[("A", "a"), ("K", "0")])],
        "IF 0 a DC 1.0\n",
    );
    let vf_1a = fwd1.get("v(a)").unwrap();
    assert!(vf_1a < 0.60, "1N5819 VF at 1 A expected <0.60 V, got {vf_1a:.3} V");

    let rev = run_dc(
        vec![Placement::new("D1", "onsemi.1n5819", &[("A", "0"), ("K", "k")])],
        "VR k 0 DC 20\n",
    );
    let ir = -rev.get("i(vr)").unwrap();
    assert!(
        ir < 1e-3,
        "1N5819 reverse leakage at 20 V expected <1 mA, got {ir:.3e} A"
    );
}

#[test]
fn zener_1n4733a_regulates_5v1() {
    let op = run_dc(
        vec![Placement::new("D1", "onsemi.1n4733a", &[("A", "0"), ("K", "vz")])],
        "VS vs 0 DC 10\nRS vs vz 100\n",
    );
    let vz = op.get("v(vz)").unwrap();
    assert!(
        (4.85..=5.35).contains(&vz),
        "1N4733A Zener voltage at ~49 mA expected 5.1 V +/-5%, got {vz:.3} V"
    );
}

#[test]
fn generic_inductor_dc_and_rl_step_response() {
    let lib = common::library();
    let mut pl = Placement::new("L1", "generic.inductor", &[("1", "vin"), ("2", "mid")]);
    pl.params.insert("inductance".into(), 100e-6);
    pl.params.insert("rser".into(), 0.2);
    let board = Board {
        placements: vec![pl],
        ..Board::default()
    };
    let mut b = build(&lib, &board).expect("build inductor");
    let deck =
        slabvolt_netlist::spice::parse_str("rl\nVIN vin 0 PULSE(0 5 0 1n 1n 1m 2m)\nRL mid 0 10\n.end\n").unwrap();
    add_deck(&mut b.circuit, &deck, &BuildEnv::default(), &mut Vec::new()).unwrap();

    // tau = L / (RL + rser) = 100u / 10.2 = 9.8039 us
    let tau = 100e-6 / 10.2;
    let req = TranRequest {
        tstep: 0.5e-6,
        tstop: 5.0 * tau,
        tstart: 0.0,
        tmax: 0.5e-6,
        uic: true,
        ic: Default::default(),
    };
    let tr = analysis::transient(&mut b.circuit, &Options::default(), &req).expect("rl tran");
    let i_tau = tr.at("v(mid)", tau).unwrap() / 10.0;
    let expected = (5.0 / 10.2) * (1.0 - (-1.0_f64).exp());
    assert!(
        (i_tau - expected).abs() / expected < 0.03,
        "RL step at t=tau: expected {expected:.4} A, got {i_tau:.4} A"
    );
}
