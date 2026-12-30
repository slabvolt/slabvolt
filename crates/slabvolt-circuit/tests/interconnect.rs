//! Integration tests for W1 wire and PCB trace simulation in `slabvolt-circuit`.

use std::path::Path;
use std::sync::Arc;

use slabvolt_circuit::build::build;
use slabvolt_circuit::embedded::EmbeddedResolver;
use slabvolt_circuit::interconnect::wire_bom_lines;
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::{ConductorMaterial, Health, parse, resistance_at_temp};
use slabvolt_components::analog::Library;
use slabvolt_core::SimTime;
use slabvolt_engine::Registry;
use slabvolt_instruments::service::Probeable;

fn parts_and_registry() -> (PartsIndex, Registry) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let parts = PartsIndex::new(
        slabvolt_parts::load_dir(&dir)
            .expect("load parts")
            .into_iter()
            .map(|(_, p)| p),
    );
    let lib = Arc::new(Library::load_dir(&dir).expect("load analog lib"));
    let mut reg = Registry::new();
    slabvolt_soc_esp32c3::register_all(&mut reg, lib, slabvolt_parts::Corner::Typical, Default::default());
    (parts, reg)
}

#[test]
fn wire_voltage_drop_matches_ohms_law() {
    // 5 V supply with 0.001 ohm series_r into a 10 ohm load through a 200 mm
    // 0.08 mm^2 CCA jumper on vdd (at 25 C).
    // R_wire(25 C) = 2.60e-8 * (1 + 0.004 * 5) * 0.2 / 0.08e-6 = 0.0663 ohm.
    let src = r#"format = 1

[circuit]
name = "Wire drop"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_VDD"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.08
material = "cca"
length_mm = 200
"#;

    let file = parse(src).expect("parse");
    let (parts, reg) = parts_and_registry();
    let mut built = build(src, &file, &parts, &reg, &EmbeddedResolver::new()).expect("build");
    built.session.run_until(SimTime::from_ms(1)).expect("step");
    let healths = built.session.commit().expect("commit");

    let v_src = built.session.pin_volts("PSU", "+").expect("PSU.+ volts");
    let v_load = built.session.pin_volts("R1", "1").expect("R1.1 volts");
    let v_drop = v_src - v_load;
    let i_load = v_load / 10.0;

    let expected_r = resistance_at_temp(ConductorMaterial::Cca, 200.0, 0.08, 25.0);
    let expected_drop = i_load * expected_r;

    assert!(v_drop > 0.02, "expected measurable wire drop, got {v_drop}");
    let rel_err = (v_drop - expected_drop).abs() / expected_drop;
    assert!(
        rel_err < 1e-3,
        "wire drop {v_drop} V vs expected {expected_drop} V (rel_err {rel_err})"
    );

    // ~0.5 A is well below 0.08 mm^2 CCA free-air ampacity (~1.9 A), so no overload warning.
    let w_health = healths.iter().find(|(r, _)| r == "W_VDD").map(|(_, h)| h);
    assert_eq!(w_health, Some(&Health::Ok), "expected W_VDD Ok, got {w_health:?}");
}

#[test]
fn overloaded_wire_emits_warning_naming_wire_and_stays_silent_below_ampacity() {
    // Thin 0.05 mm^2 CCA wire carrying ~1.8 A (above its ~1.5 A free-air rating).
    let overloaded_src = r#"format = 1

[circuit]
name = "Overload"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 10, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 5 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_THIN"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.05
material = "cca"
insulation = { material = "pvc", rated_c = 70 }
length_mm = 200
"#;

    let file = parse(overloaded_src).expect("parse");
    let (parts, reg) = parts_and_registry();
    let mut built = build(overloaded_src, &file, &parts, &reg, &EmbeddedResolver::new()).expect("build");
    built.session.run_until(SimTime::from_ms(1)).expect("step");
    let healths = built.session.commit().expect("commit");

    let w_health = healths.iter().find(|(r, _)| r == "W_THIN").expect("W_THIN present");
    match &w_health.1 {
        Health::Warning(msg) | Health::Damaged(msg) => {
            assert!(msg.contains("W_THIN"), "diagnostic must name wire: {msg}");
            assert!(
                msg.contains("ampacity") || msg.contains("overload") || msg.contains("exceeds"),
                "msg: {msg}"
            );
        }
        Health::Ok => panic!("expected overload warning for W_THIN, got Ok"),
    }
}

#[test]
fn pcb_trace_drop_and_overload_warning() {
    // 0.1 mm wide, 17.5 um (0.5 oz) internal trace has low ampacity (~0.15 A);
    // at 0.5 A it must drop real voltage AND trigger an overload warning naming T_PWR.
    let src = r#"format = 1

[circuit]
name = "Trace drop"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[trace]]
name = "T_PWR"
net = "vdd"
from = "PSU.+"
to = "R1.1"
width_mm = 0.1
copper_oz = 0.5
layer = "internal"
length_mm = 50
"#;

    let file = parse(src).expect("parse");
    let (parts, reg) = parts_and_registry();
    let mut built = build(src, &file, &parts, &reg, &EmbeddedResolver::new()).expect("build");
    built.session.run_until(SimTime::from_ms(1)).expect("step");
    let healths = built.session.commit().expect("commit");

    let v_src = built.session.pin_volts("PSU", "+").expect("PSU.+");
    let v_load = built.session.pin_volts("R1", "1").expect("R1.1");
    let i_load = v_load / 10.0;
    let expected_r = resistance_at_temp(ConductorMaterial::PcbCopper, 50.0, 0.1 * 0.0175, 25.0);
    let expected_drop = i_load * expected_r;
    assert!(((v_src - v_load) - expected_drop).abs() / expected_drop < 1e-3);

    let t_health = healths.iter().find(|(r, _)| r == "T_PWR").expect("T_PWR present");
    match &t_health.1 {
        Health::Warning(msg) | Health::Damaged(msg) => {
            assert!(msg.contains("T_PWR"), "diagnostic must name trace: {msg}");
        }
        Health::Ok => panic!("expected overload warning for T_PWR, got Ok"),
    }
}

#[test]
fn ideal_model_and_unspecified_wires_remain_zero_ohm() {
    let src = r#"format = 1

[circuit]
name = "Ideal"
ground = "gnd"

[interconnect]
model = "ideal"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_IGNORED"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.05
material = "cca"
length_mm = 500
"#;

    let file = parse(src).expect("parse");
    let (parts, reg) = parts_and_registry();
    let mut built = build(src, &file, &parts, &reg, &EmbeddedResolver::new()).expect("build");
    built.session.run_until(SimTime::from_ms(1)).expect("step");
    let v_src = built.session.pin_volts("PSU", "+").expect("PSU.+");
    let v_load = built.session.pin_volts("R1", "1").expect("R1.1");
    assert!((v_src - v_load).abs() < 1e-12, "ideal model must have zero drop");
}

#[test]
fn wire_bom_rolls_up_matching_wires() {
    let src = r#"format = 1

[circuit]
name = "BOM"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"

[[component]]
ref = "R1"
part = "generic.resistor"

[[component]]
ref = "R2"
part = "generic.resistor"

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2", "R2.2"]

[[wire]]
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.33
material = "copper"
length_mm = 150
colour = "red"

[[wire]]
net = "vdd"
from = "PSU.+"
to = "R2.1"
size_mm2 = 0.33
material = "copper"
length_mm = 250
colour = "red"
"#;

    let file = parse(src).expect("parse");
    let lines = wire_bom_lines(&file);
    assert_eq!(lines.len(), 1);
    assert!((lines[0].total_length_mm - 400.0).abs() < 1e-9);
    assert_eq!(lines[0].count, 2);
}

#[test]
fn thermal_model_self_heating_increases_resistance_and_drop() {
    let make_src = |model: &str| {
        format!(
            r#"format = 1

[circuit]
name = "Thermal"
ground = "gnd"

[interconnect]
model = "{model}"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = {{ volts = 10, series_r = 0.001, current_limit = 2 }}

[[component]]
ref = "R1"
part = "generic.resistor"
params = {{ resistance = 5 }}

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_HOT"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.05
material = "cca"
length_mm = 200
"#
        )
    };

    let (parts, reg) = parts_and_registry();

    let src_res = make_src("resistive");
    let file_res = parse(&src_res).expect("parse resistive");
    let mut b_res = build(&src_res, &file_res, &parts, &reg, &EmbeddedResolver::new()).expect("build resistive");
    b_res.session.run_until(SimTime::from_ms(1)).expect("step");
    let _ = b_res.session.commit().expect("commit");
    let drop_res = b_res.session.pin_volts("PSU", "+").unwrap() - b_res.session.pin_volts("R1", "1").unwrap();

    let src_th = make_src("thermal");
    let file_th = parse(&src_th).expect("parse thermal");
    let mut b_th = build(&src_th, &file_th, &parts, &reg, &EmbeddedResolver::new()).expect("build thermal");
    // Step twice so thermal commit updates R(T) and next solve uses the heated resistance.
    b_th.session.run_until(SimTime::from_ms(1)).expect("step 1");
    let _ = b_th.session.commit().expect("commit 1");
    b_th.session.run_until(SimTime::from_ms(2)).expect("step 2");
    let _ = b_th.session.commit().expect("commit 2");
    let drop_th = b_th.session.pin_volts("PSU", "+").unwrap() - b_th.session.pin_volts("R1", "1").unwrap();

    assert!(
        drop_th > drop_res * 1.15,
        "thermal model drop ({drop_th} V) should exceed ambient resistive drop ({drop_res} V) due to I^2R heating"
    );
}

#[test]
fn supply_and_return_wires_both_drop_voltage() {
    let src = r#"format = 1

[circuit]
name = "Supply and return"
ground = "gnd"

[interconnect]
model = "resistive"
ambient_c = 25

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 5, series_r = 0.001, current_limit = 2 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
name = "W_POS"
net = "vdd"
from = "PSU.+"
to = "R1.1"
size_mm2 = 0.08
material = "copper"
length_mm = 200

[[wire]]
name = "W_GND"
net = "gnd"
from = "PSU.-"
to = "R1.2"
size_mm2 = 0.08
material = "copper"
length_mm = 200
"#;

    let file = parse(src).expect("parse");
    let (parts, reg) = parts_and_registry();
    let mut built = build(src, &file, &parts, &reg, &EmbeddedResolver::new()).expect("build");
    built.session.run_until(SimTime::from_ms(1)).expect("step");

    let v_psu_plus = built.session.pin_volts("PSU", "+").unwrap();
    let v_r1_1 = built.session.pin_volts("R1", "1").unwrap();
    let v_r1_2 = built.session.pin_volts("R1", "2").unwrap();
    let v_psu_minus = built.session.pin_volts("PSU", "-").unwrap();

    assert!(v_psu_minus.abs() < 1e-12, "PSU.- stays anchored at 0 V");
    let i_load = (v_r1_1 - v_r1_2) / 10.0;
    let r_wire = resistance_at_temp(ConductorMaterial::Copper, 200.0, 0.08, 25.0);
    let total_drop = (v_psu_plus - v_r1_1) + (v_r1_2 - v_psu_minus);
    let expected = 2.0 * i_load * r_wire;
    assert!((total_drop - expected).abs() / expected < 1e-3);
}
