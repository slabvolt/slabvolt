// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Datasheet verification tests for LM358, MCP6002, LM393, and TL431
//! macromodels placed through the parts bridge.

mod common;

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_analog::{Circuit, Options, analysis};
use slabvolt_components::analog::{Board, Placement, build};

fn build_with_stimulus(placements: Vec<Placement>, stimulus: &str) -> Circuit {
    let lib = common::library();
    let board = Board {
        placements,
        ..Board::default()
    };
    let mut b = build(&lib, &board).expect("build board");
    let deck = slabvolt_netlist::spice::parse_str(&format!("stimulus\n{stimulus}\n.end\n")).expect("parse stimulus");
    add_deck(&mut b.circuit, &deck, &BuildEnv::default(), &mut Vec::new()).expect("add deck");
    b.circuit
}

fn op_val(placements: Vec<Placement>, stimulus: &str, sig: &str) -> f64 {
    let mut c = build_with_stimulus(placements, stimulus);
    analysis::operating_point(&mut c, &Options::default())
        .expect("op")
        .get(sig)
        .unwrap_or_else(|| panic!("missing signal {sig}"))
}

fn lm358_ch1(vcc: &str, gnd: &str, inp: &str, inm: &str, out: &str) -> Placement {
    Placement::new(
        "U1",
        "ti.lm358",
        &[
            ("OUT1", out),
            ("IN1-", inm),
            ("IN1+", inp),
            ("GND", gnd),
            ("IN2+", gnd),
            ("IN2-", "u1_out2"),
            ("OUT2", "u1_out2"),
            ("VCC", vcc),
        ],
    )
}

#[test]
fn lm358_follower_non_inverting_and_inverting_gain() {
    // Unity-gain voltage follower on 5 V single supply: 1.5 V in -> 1.5 V out.
    let v_fol = op_val(
        vec![lm358_ch1("vcc", "0", "vin", "vout", "vout")],
        "VCC vcc 0 5\nVIN vin 0 1.5\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((v_fol - 1.5).abs() < 2e-3, "follower: {v_fol}");

    // Non-inverting gain G = 1 + 20k/10k = 3.0 on 10 V supply: 1.0 V -> 3.0 V.
    let v_ni = op_val(
        vec![lm358_ch1("vcc", "0", "vin", "fb", "vout")],
        "VCC vcc 0 10\nVIN vin 0 1.0\nR1 fb 0 10k\nRF vout fb 20k\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((v_ni - 3.0).abs() < 5e-3, "non-inverting: {v_ni}");

    // Inverting gain G = -20k/10k = -2.0 on +-5 V split supply: 1.0 V -> -2.0 V.
    let v_inv = op_val(
        vec![lm358_ch1("vcc", "vee", "0", "sum", "vout")],
        "VCC vcc 0 5\nVEE vee 0 -5\nVIN vin 0 1.0\nR1 vin sum 10k\nRF vout sum 20k\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((v_inv - (-2.0)).abs() < 5e-3, "inverting: {v_inv}");
}

#[test]
fn lm358_output_headroom_and_saturation() {
    // Non-rail-to-rail high swing on 5 V supply: TI SLOS068AA typ VOH ~ 3.3..3.6 V.
    let v_hi = op_val(
        vec![lm358_ch1("vcc", "0", "vin", "fb", "vout")],
        "VCC vcc 0 5\nVIN vin 0 2.5\nR1 fb 0 10k\nRF vout fb 20k\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((3.2..=3.7).contains(&v_hi), "LM358 VOH at 5V: {v_hi}");

    // Low swing close to GND (< 50 mV at 10 kOhm load).
    let v_lo = op_val(
        vec![lm358_ch1("vcc", "0", "vin", "vout", "vout")],
        "VCC vcc 0 5\nVIN vin 0 0.0\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((-0.02..=0.05).contains(&v_lo), "LM358 VOL at 5V: {v_lo}");
}

#[test]
fn lm358_slew_rate_and_bandwidth() {
    // Transient step on unity follower: 0.5 V -> 2.5 V, check finite slew rate (0.2..0.8 V/us).
    let mut c = build_with_stimulus(
        vec![lm358_ch1("vcc", "0", "vin", "vout", "vout")],
        "VCC vcc 0 10\nVIN vin 0 PULSE(0.5 2.5 1u 10n 10n 20u 40u)\nRL vout 0 10k",
    );
    let tr = analysis::transient(
        &mut c,
        &Options::default(),
        &analysis::TranRequest {
            tstep: 200e-9,
            tstop: 15e-6,
            ..Default::default()
        },
    )
    .expect("tran");
    let v = tr.signal("v(vout)").expect("v(vout)");
    // Find 10%-to-90% rise time between 0.7 V and 2.3 V.
    let t10 = tr.x.iter().zip(v).find(|(_, val)| **val >= 0.7).map(|(t, _)| *t);
    let t90 = tr.x.iter().zip(v).find(|(_, val)| **val >= 2.3).map(|(t, _)| *t);
    let (t10, t90) = (t10.expect("t10"), t90.expect("t90"));
    let sr_v_per_us = (2.3 - 0.7) / ((t90 - t10) * 1e6);
    assert!(
        (0.2..=0.8).contains(&sr_v_per_us),
        "LM358 slew rate {sr_v_per_us:.3} V/us (t10={t10:.3e}, t90={t90:.3e})"
    );

    // AC closed-loop -3 dB bandwidth on G=10 non-inverting amp should be ~100 kHz (GBW ~ 1 MHz).
    let mut c_ac = build_with_stimulus(
        vec![lm358_ch1("vcc", "0", "vin", "fb", "vout")],
        "VCC vcc 0 10\nVIN vin 0 DC 0.2 AC 1\nR1 fb 0 1k\nRF vout fb 9k\nRL vout 0 10k",
    );
    let freqs = [1e3, 1e5, 1e6];
    let ac = analysis::ac_analysis(&mut c_ac, &Options::default(), &freqs).expect("ac");
    let mag = ac.mag("v(vout)").expect("v(vout)");
    assert!((mag[0] - 10.0).abs() < 0.3, "1 kHz gain: {}", mag[0]);
    assert!(mag[1] < 9.0 && mag[1] > 4.5, "100 kHz rolloff: {}", mag[1]);
    assert!(mag[2] < 2.0, "1 MHz rolloff: {}", mag[2]);
}

#[test]
fn mcp6002_rail_to_rail_on_3v3_supply() {
    let mk = |inp: &str, inm: &str, out: &str| {
        Placement::new(
            "U1",
            "microchip.mcp6002",
            &[
                ("OUT1", out),
                ("IN1-", inm),
                ("IN1+", inp),
                ("VSS", "0"),
                ("IN2+", "0"),
                ("IN2-", "u1_out2"),
                ("OUT2", "u1_out2"),
                ("VDD", "vdd"),
            ],
        )
    };
    let v_mid = op_val(
        vec![mk("vin", "fb", "vout")],
        "VDD vdd 0 3.3\nVIN vin 0 0.8\nR1 fb 0 10k\nRF vout fb 10k\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((v_mid - 1.6).abs() < 5e-3, "MCP6002 G=2: {v_mid}");

    let v_hi = op_val(
        vec![mk("vin", "fb", "vout")],
        "VDD vdd 0 3.3\nVIN vin 0 2.5\nR1 fb 0 10k\nRF vout fb 10k\nRL vout 0 10k",
        "v(vout)",
    );
    assert!(v_hi > 3.24 && v_hi <= 3.31, "MCP6002 rail-to-rail VOH: {v_hi}");

    let v_lo = op_val(
        vec![mk("vin", "vout", "vout")],
        "VDD vdd 0 3.3\nVIN vin 0 0.0\nRL vout 0 10k",
        "v(vout)",
    );
    assert!((-0.01..=0.05).contains(&v_lo), "MCP6002 rail-to-rail VOL: {v_lo}");
}

#[test]
fn lm393_open_collector_and_schmitt_hysteresis() {
    let mk = |inp: &str, inm: &str, out: &str| {
        Placement::new(
            "U1",
            "ti.lm393",
            &[
                ("OUT1", out),
                ("IN1-", inm),
                ("IN1+", inp),
                ("GND", "0"),
                ("IN2+", "0"),
                ("IN2-", "0"),
                ("OUT2", "u1_out2"),
                ("VCC", "vcc"),
            ],
        )
    };
    // Open-collector high: VCC = 5 V, pull-up to 3.3 V logic rail -> Vout ~ 3.3 V when IN+ > IN-.
    let v_hi = op_val(
        vec![mk("inp", "inm", "out")],
        "VCC vcc 0 5\nVPU vpu 0 3.3\nRPU vpu out 10k\nVP inp 0 2.0\nVM inm 0 1.5",
        "v(out)",
    );
    assert!((v_hi - 3.3).abs() < 0.05, "LM393 open-collector high: {v_hi}");

    // Open-collector low: IN+ < IN- with 4 mA sink load (RPU = 1.2k to 5 V) -> VOL < 0.4 V.
    let v_lo = op_val(
        vec![mk("inp", "inm", "out")],
        "VCC vcc 0 5\nRPU vcc out 1.2k\nVP inp 0 1.0\nVM inm 0 1.5",
        "v(out)",
    );
    assert!((0.0..=0.4).contains(&v_lo), "LM393 VOL at ~4 mA: {v_lo}");

    // Schmitt trigger hysteresis: inverting comparator with Vref = 2.5 V, R1 = 100k, Rf = 100k,
    // Rpu = 10k on 5 V. Rising threshold ~ 3.29 V, falling threshold ~ 1.67 V.
    let mut c = build_with_stimulus(
        vec![mk("vp", "vin", "out")],
        "VCC vcc 0 5\nRPU vcc out 10k\nR1 vcc vp 100k\nR2 vp 0 100k\nRF out vp 100k\nVIN vin 0 PWL(0 0 50u 5 100u 0)",
    );
    let tr = analysis::transient(
        &mut c,
        &Options::default(),
        &analysis::TranRequest {
            tstep: 500e-9,
            tstop: 100e-6,
            ..Default::default()
        },
    )
    .expect("tran");
    let vin = tr.signal("v(vin)").unwrap();
    let vout = tr.signal("v(out)").unwrap();
    // Rising crossing (out drops below 2.5 V during first half t < 50 us)
    let v_th_hi =
        tr.x.iter()
            .zip(vin.iter().zip(vout))
            .find(|(t, (_, vo))| **t > 2e-6 && **t < 50e-6 && **vo < 2.5)
            .map(|(_, (vi, _))| *vi)
            .expect("rising threshold");
    // Falling crossing (out rises above 2.5 V during second half t > 50 us)
    let v_th_lo =
        tr.x.iter()
            .zip(vin.iter().zip(vout))
            .find(|(t, (_, vo))| **t > 52e-6 && **vo > 2.5)
            .map(|(_, (vi, _))| *vi)
            .expect("falling threshold");
    assert!(
        v_th_hi - v_th_lo > 1.0,
        "LM393 hysteresis: Vth+={v_th_hi:.3} V, Vth-={v_th_lo:.3} V"
    );
}

#[test]
fn tl431_shunt_reference_programmable_impedance_and_off_state() {
    let mk = |r: &str, a: &str, k: &str| Placement::new("U1", "ti.tl431", &[("REF", r), ("A", a), ("K", k)]);
    // 1) VKA = Vref (2.495 V) with REF tied to K, IK ~ 10 mA.
    let v_ref = op_val(vec![mk("k", "0", "k")], "VIN in 0 5\nRS in k 250", "v(k)");
    assert!((2.44..=2.55).contains(&v_ref), "TL431 Vref: {v_ref}");

    // 2) Programmable 5.0 V shunt: R1 = R2 = 10k -> VKA ~ 2.495 * 2 + Iref*10k ~ 5.01 V.
    let v_5 = op_val(
        vec![mk("ref", "0", "k")],
        "VIN in 0 10\nRS in k 500\nR1 k ref 10k\nR2 ref 0 10k",
        "v(k)",
    );
    assert!((4.90..=5.12).contains(&v_5), "TL431 5V programmable: {v_5}");

    // 3) Dynamic impedance |ZKA| < 0.5 Ohm between 5 mA and 50 mA.
    let v_5m = op_val(vec![mk("k", "0", "k")], "IK 0 k 5m", "v(k)");
    let v_50m = op_val(vec![mk("k", "0", "k")], "IK 0 k 50m", "v(k)");
    let z_ka = (v_50m - v_5m).abs() / 0.045;
    assert!(z_ka < 0.5, "TL431 Zka = {z_ka:.3} Ohm");

    // 4) Off-state cathode current < 1 uA when REF = 0 V.
    let i_off = -op_val(vec![mk("0", "0", "k")], "VK k 0 10", "i(vk)");
    assert!(i_off.abs() < 1e-6, "TL431 Ioff = {i_off:.3e} A");
}
