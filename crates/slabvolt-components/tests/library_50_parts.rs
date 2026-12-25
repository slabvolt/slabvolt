// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Verification tests for the expanded 50-part library (#137): every part
//! checks cleanly and each new discrete, regulator, LED, passive, and sensor
//! matches its cited datasheet electrical behaviour.

mod common;

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_analog::{Circuit, Options, analysis};
use slabvolt_components::analog::{Board, Placement, build};

fn sim_circuit(placements: Vec<Placement>, stimulus: &str) -> Circuit {
    let lib = common::library();
    let board = Board {
        placements,
        ..Board::default()
    };
    let mut b = build(&lib, &board).expect("build board");
    let deck = slabvolt_netlist::spice::parse_str(&format!("stim\n{stimulus}\n.end\n")).expect("parse stim");
    add_deck(&mut b.circuit, &deck, &BuildEnv::default(), &mut Vec::new()).expect("add deck");
    b.circuit
}

fn op(placements: Vec<Placement>, stimulus: &str, sig: &str) -> f64 {
    let mut c = sim_circuit(placements, stimulus);
    analysis::operating_point(&mut c, &Options::default())
        .expect("op")
        .get(sig)
        .unwrap_or_else(|| panic!("missing {sig}"))
}

#[test]
fn library_reaches_50_official_parts() {
    let parts_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let loaded = slabvolt_parts::load_dir(&parts_dir).expect("load parts/");
    assert!(
        loaded.len() >= 50,
        "expected at least 50 parts in parts/, got {}",
        loaded.len()
    );
    for (dir, part) in &loaded {
        let problems = part.check_official(dir);
        assert!(
            problems.is_empty(),
            "{} ({}): {problems:?}",
            part.part.id,
            dir.display()
        );
    }
}

#[test]
fn ams1117_5v_regulates_to_5v() {
    let v = op(
        vec![
            Placement::new("U1", "ams.ams1117-5.0", &[("VIN", "in"), ("VOUT", "out"), ("GND", "0")]).with("rja", 1e-3),
        ],
        "VIN in 0 7.0\nIL out 0 0.1",
        "v(out)",
    );
    assert!((4.925..=5.075).contains(&v), "AMS1117-5.0 Vout = {v}");
}

#[test]
fn schottky_rectifier_and_zener_diodes_match_ratings() {
    let vf_5819 = op(
        vec![Placement::new("D1", "onsemi.1n5819", &[("A", "a"), ("K", "0")])],
        "I1 0 a 0.1",
        "v(a)",
    );
    let vf_ss14 = op(
        vec![Placement::new("D1", "vishay.ss14", &[("A", "a"), ("K", "0")])],
        "I1 0 a 0.1",
        "v(a)",
    );
    let vf_4007 = op(
        vec![Placement::new("D1", "onsemi.1n4007", &[("A", "a"), ("K", "0")])],
        "I1 0 a 0.1",
        "v(a)",
    );
    assert!((0.20..=0.50).contains(&vf_5819), "1N5819 Vf@100mA = {vf_5819}");
    assert!((0.20..=0.50).contains(&vf_ss14), "SS14 Vf@100mA = {vf_ss14}");
    assert!((0.60..=0.95).contains(&vf_4007), "1N4007 Vf@100mA = {vf_4007}");
    assert!(vf_5819 < vf_4007, "Schottky must have lower Vf than silicon rectifier");

    // Zener breakdown at Iz = 5 mA.
    let vz_3v3 = op(
        vec![Placement::new("DZ1", "nexperia.bzx84c3v3", &[("A", "0"), ("K", "k")])],
        "I1 0 k 5m",
        "v(k)",
    );
    let vz_5v1 = op(
        vec![Placement::new("DZ1", "nexperia.bzx84c5v1", &[("A", "0"), ("K", "k")])],
        "I1 0 k 5m",
        "v(k)",
    );
    assert!((3.1..=3.5).contains(&vz_3v3), "BZX84-C3V3 Vz = {vz_3v3}");
    assert!((4.8..=5.4).contains(&vz_5v1), "BZX84-C5V1 Vz = {vz_5v1}");
}

#[test]
fn pnp_bjts_and_logic_level_mosfets_switch_cleanly() {
    // PNP high-side switches (2N3906, BC557B): emitter at 5 V, base pulled down through 10k, collector load 1k.
    for id in ["onsemi.2n3906", "onsemi.bc557b"] {
        let vc = op(
            vec![Placement::new("Q1", id, &[("E", "vcc"), ("B", "b"), ("C", "c")])],
            "VCC vcc 0 5\nRB b 0 10k\nRL c 0 1k",
            "v(c)",
        );
        assert!(vc > 4.6, "{id} saturated high-side Vc = {vc}");
    }

    // Logic-level NMOS (AO3400A, IRLZ44N) driven at 3.3 V sinking 1 A -> Vds < 0.15 V.
    for id in ["aos.ao3400a", "infineon.irlz44n"] {
        let vds = op(
            vec![Placement::new("M1", id, &[("D", "d"), ("G", "g"), ("S", "0")])],
            "VG g 0 3.3\nID 0 d 1.0",
            "v(d)",
        );
        assert!((0.0..=0.15).contains(&vds), "{id} Vds@1A,3.3V = {vds}");
    }

    // Logic-level PMOS (AO3401A) high-side switch on 3.3 V rail, gate = 0 V, 1 A load -> Vd > 3.1 V.
    let vd_p = op(
        vec![Placement::new(
            "M1",
            "aos.ao3401a",
            &[("S", "vdd"), ("G", "0"), ("D", "d")],
        )],
        "VDD vdd 0 3.3\nIL d 0 1.0",
        "v(d)",
    );
    assert!(vd_p > 3.05 && vd_p < 3.3, "AO3401A high-side Vd@1A = {vd_p}");
}

#[test]
fn yellow_white_leds_inductor_electrolytic_and_ntc_behave_physically() {
    let vf_y = op(
        vec![Placement::new(
            "D1",
            "kingbright.apt1608syck",
            &[("A", "a"), ("K", "0")],
        )],
        "I1 0 a 20m",
        "v(a)",
    );
    let vf_w = op(
        vec![Placement::new("D1", "kingbright.apt1608qwf", &[("A", "a"), ("K", "0")])],
        "I1 0 a 20m",
        "v(a)",
    );
    assert!((1.8..=2.3).contains(&vf_y), "Yellow LED Vf = {vf_y}");
    assert!((2.7..=3.5).contains(&vf_w), "White LED Vf = {vf_w}");

    // Inductor RL step: L = 47 uH, R = 47 Ohm -> tau = 1 us; at t = 1 us, i(L) ~ (1 - 1/e) * 1V/47 ~ 13.4 mA.
    let mut c_rl = sim_circuit(
        vec![Placement::new("L1", "bourns.srr1260", &[("1", "in"), ("2", "out")])],
        "VIN in 0 PULSE(0 1 0 1n 1n 10u 20u)\nR1 out 0 47",
    );
    let tr = analysis::transient(
        &mut c_rl,
        &Options::default(),
        &analysis::TranRequest {
            tstep: 50e-9,
            tstop: 5e-6,
            ..Default::default()
        },
    )
    .expect("rl tran");
    let v_1us = tr.at("v(out)", 1e-6).expect("v(out) at 1us");
    assert!((v_1us - 0.632).abs() < 0.05, "RL step at 1 tau: {v_1us}");

    // Electrolytic capacitor 100 uF + 100 Ohm -> tau = 10 ms.
    let mut c_rc = sim_circuit(
        vec![Placement::new(
            "C1",
            "nichicon.uvr1e101mdd",
            &[("1", "out"), ("2", "0")],
        )],
        "VIN in 0 PULSE(0 5 0 1u 1u 50m 100m)\nR1 in out 100",
    );
    let tr_c = analysis::transient(
        &mut c_rc,
        &Options::default(),
        &analysis::TranRequest {
            tstep: 500e-6,
            tstop: 30e-3,
            ..Default::default()
        },
    )
    .expect("rc tran");
    let vc_10ms = tr_c.at("v(out)", 10e-3).expect("v(out) at 10ms");
    assert!((vc_10ms - 5.0 * 0.632).abs() < 0.2, "RC step at 1 tau: {vc_10ms}");

    // NTC 10k thermistor divider at 25 C: 10k + 10k on 3.3 V -> 1.65 V, and curve is monotonically decreasing.
    let v_ntc = op(
        vec![Placement::new(
            "RT1",
            "murata.ncp18xh103f03rb",
            &[("1", "out"), ("2", "0")],
        )],
        "VDD vdd 0 3.3\nR1 vdd out 10k",
        "v(out)",
    );
    assert!((v_ntc - 1.65).abs() < 1e-3, "NTC 25C divider: {v_ntc}");
    let lib = common::library();
    let ntc = lib.get("murata.ncp18xh103f03rb").unwrap();
    let curve = &ntc.part.analog.as_ref().unwrap().curves["resistance_temp"];
    assert!(curve.at(0.0) > curve.at(25.0) && curve.at(25.0) > curve.at(85.0));
}

#[test]
fn tl431_pin_numbers_match_the_to92_package() {
    // TI SLVS543S Table 5-1, LP (TO-92): cathode 1, anode 2, reference 3.
    // The DBZ SOT-23 pinout differs (cathode 1, reference 2, anode 3), so
    // this pack lists only the TO-92 variant.
    let lib = common::library();
    let tl = lib.get("ti.tl431").expect("tl431");
    let name = |n: &str| tl.part.pin(n).map(|p| p.name.as_str());
    assert_eq!(name("1"), Some("K"), "pin 1");
    assert_eq!(name("2"), Some("A"), "pin 2");
    assert_eq!(name("3"), Some("REF"), "pin 3");
    assert!(
        tl.part.variants.iter().all(|v| v.mpn != "TL431AIDBZR"),
        "SOT-23 DBZ pinout does not match the TO-92 pin table"
    );
}
