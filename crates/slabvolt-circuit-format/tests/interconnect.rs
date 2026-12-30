//! Tests for W1 wire and PCB trace properties in `slabvolt-circuit-format`.

use slabvolt_circuit_format::{
    ConductorMaterial, IEC_60228_SIZES_MM2, InterconnectModel, InterconnectUnits, RatingMethod, TraceLayer, WireClass,
    awg_to_mm2, copper_oz_to_um, copper_um_to_oz, mm2_to_awg, nearest_awg, parse, resistance_at_temp, save,
    steady_state_wire_temp_c, trace_ampacity_ipc2221_a, wire_ampacity_a,
};

#[test]
fn awg_mm2_conversion_matches_astm_b258_for_10_to_30_awg() {
    // ASTM B258: d(n) = 0.127 * 92^((36 - n)/39), A(n) = pi/4 * d(n)^2.
    for awg in 10..=30 {
        let d = 0.127_f64 * 92.0_f64.powf((36.0 - f64::from(awg)) / 39.0);
        let expected_mm2 = std::f64::consts::FRAC_PI_4 * d * d;
        let got_mm2 = awg_to_mm2(f64::from(awg));
        let rel_err = (got_mm2 - expected_mm2).abs() / expected_mm2;
        assert!(rel_err < 1e-12, "AWG {awg}: got {got_mm2}, expected {expected_mm2}");

        let roundtrip = mm2_to_awg(got_mm2);
        assert!(
            (roundtrip - f64::from(awg)).abs() < 1e-9,
            "AWG {awg} roundtrip: {roundtrip}"
        );
        assert_eq!(nearest_awg(got_mm2), awg);
    }
    // Check known reference sizes from docs/design/interconnects.md:
    assert!((awg_to_mm2(28.0) - 0.08098).abs() < 1e-4);
    assert!((awg_to_mm2(22.0) - 0.3255).abs() < 1e-3);
    assert!(IEC_60228_SIZES_MM2.contains(&0.5));
    assert!(IEC_60228_SIZES_MM2.contains(&1.5));
    assert!(IEC_60228_SIZES_MM2.contains(&2.5));
}

#[test]
fn copper_weight_oz_and_um_conversions() {
    assert!((copper_oz_to_um(1.0) - 35.0).abs() < 1e-9);
    assert!((copper_oz_to_um(0.5) - 17.5).abs() < 1e-9);
    assert!((copper_oz_to_um(2.0) - 70.0).abs() < 1e-9);
    assert!((copper_um_to_oz(35.0) - 1.0).abs() < 1e-9);
}

#[test]
fn physical_resistance_matches_resistivity_and_temperature() {
    // 1 m of 0.5 mm^2 copper at 20 C: 1.68e-8 * 1.0 / 0.5e-6 = 0.0336 ohm.
    let r20 = resistance_at_temp(ConductorMaterial::Copper, 1000.0, 0.5, 20.0);
    assert!((r20 - 0.0336).abs() < 1e-6, "r20 = {r20}");

    // At 70 C (delta T = 50 K): R(70) = R(20) * (1 + 0.00393 * 50).
    let r70 = resistance_at_temp(ConductorMaterial::Copper, 1000.0, 0.5, 70.0);
    let expected_r70 = 0.0336 * (1.0 + 0.00393 * 50.0);
    assert!((r70 - expected_r70).abs() < 1e-9, "r70 = {r70}");

    // 0.25 mm wide, 35 um (1 oz) PCB trace: ~1.966 mohm/mm at 20 C.
    let trace_r_per_mm = resistance_at_temp(ConductorMaterial::PcbCopper, 1.0, 0.25 * 0.035, 20.0);
    assert!((trace_r_per_mm - 1.72e-8 / (0.25 * 0.035 * 1e-3)).abs() < 1e-9);
}

#[test]
fn wire_ampacity_and_steady_state_temperature_are_consistent() {
    let rating = wire_ampacity_a(0.33, ConductorMaterial::Copper, 25.0, 70.0);
    assert_eq!(rating.method, RatingMethod::FreeAirModel);
    assert!(
        rating.ampacity_a > 2.0 && rating.ampacity_a < 15.0,
        "ampacity = {}",
        rating.ampacity_a
    );

    // At exactly ampacity, steady-state temperature equals rated_c (70 C).
    let t_at_limit = steady_state_wire_temp_c(0.33, ConductorMaterial::Copper, 25.0, rating.ampacity_a);
    assert!(
        (t_at_limit - 70.0).abs() < 1e-6,
        "t_at_limit = {t_at_limit}, expected 70.0"
    );
    // At zero current, temperature equals ambient.
    let t_zero = steady_state_wire_temp_c(0.33, ConductorMaterial::Copper, 25.0, 0.0);
    assert!((t_zero - 25.0).abs() < 1e-9);
}

#[test]
fn ipc2221_trace_ampacity_matches_published_formula() {
    // 0.25 mm wide, 35 um thick external trace, 10 K rise:
    // A_mil2 = (0.25 * 0.035) / (0.0254^2) = 13.562527...
    // I = 0.048 * 10^0.44 * A_mil2^0.725
    let area_mil2: f64 = (0.25 * 0.035) / (0.0254 * 0.0254);
    let expected_ext = 0.048 * 10.0_f64.powf(0.44) * area_mil2.powf(0.725);
    let ext = trace_ampacity_ipc2221_a(0.25, 35.0, TraceLayer::External, 25.0, 10.0);
    assert_eq!(ext.method, RatingMethod::Ipc2221Fit);
    assert!((ext.ampacity_a - expected_ext).abs() / expected_ext < 1e-6);

    let int = trace_ampacity_ipc2221_a(0.25, 35.0, TraceLayer::Internal, 25.0, 10.0);
    assert!((int.ampacity_a - expected_ext * 0.5).abs() / (expected_ext * 0.5) < 1e-6);
}

#[test]
fn circuit_file_wire_and_trace_toml_round_trip() {
    let src = r#"format = 1

[circuit]
name = "Interconnect demo"
ground = "gnd"

[interconnect]
model = "resistive"
units = "metric"
ambient_c = 25
drop_warn = 0.03

[interconnect.defaults.wire]
size_mm2 = 0.33
material = "copper"
class = 1
insulation = { material = "pvc", rated_c = 70, rated_v = 300 }
length_mm = 100

[[component]]
ref = "PSU"
part = "bench.psu"

[[component]]
ref = "R1"
part = "generic.resistor"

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
class = 5
insulation = { material = "pvc", rated_c = 70, rated_v = 300 }
length_mm = 200
colour = "red"

[[trace]]
name = "T_RET"
net = "gnd"
from = "R1.2"
to = "PSU.-"
width_mm = 0.25
copper_um = 35
layer = "external"
length_mm = 18
vias = { count = 1, drill_mm = 0.3, plating_um = 20 }
"#;

    let file = parse(src).expect("should parse valid interconnect circuit");
    assert_eq!(file.interconnect.model, Some(InterconnectModel::Resistive));
    assert_eq!(file.interconnect.units, InterconnectUnits::Metric);
    assert_eq!(file.wires.len(), 1);
    assert_eq!(file.wires[0].class, Some(WireClass::Flexible));
    assert_eq!(file.traces.len(), 1);
    assert_eq!(file.traces[0].layer, Some(TraceLayer::External));

    let canonical = save(&file);
    let reparsed = parse(&canonical).expect("canonical save should reparse");
    assert_eq!(save(&reparsed), canonical, "canonical save must be idempotent");
}

#[test]
fn validation_rejects_bad_wire_and_trace_entries() {
    let bad = r#"format = 1

[circuit]
name = "Bad"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"

[[component]]
ref = "R1"
part = "generic.resistor"

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]

[[wire]]
net = "missing_net"
from = "PSU.+"
to = "PSU.+"
size_mm2 = -1
length_mm = 0
"#;

    let err = parse(bad).expect_err("invalid wire must fail validation");
    let msg = err.to_string();
    assert!(msg.contains("missing_net") || msg.contains("unknown net"), "err: {msg}");
}
