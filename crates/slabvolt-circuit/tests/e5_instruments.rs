//! Engine E5 follow-up tests: E5f resistance mode and mid-run meter re-elaboration.
#![cfg(feature = "engine")]

use std::sync::Arc;

use slabvolt_circuit::build::{build, re_elaborate_with_loads};
use slabvolt_circuit::embedded::EmbeddedResolver;
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::loads::InstrumentLoad;
use slabvolt_circuit::resistance::{ResistanceReading, measure_resistance};
use slabvolt_circuit::{diagnostics, parse};
use slabvolt_components::analog::{Env, Library};
use slabvolt_components::{Corner, register_builtin};
use slabvolt_core::SimTime;
use slabvolt_engine::Registry;
use slabvolt_instruments::profile::{AmpInput, lookup, multimeters};
use slabvolt_instruments::{Probeable, Reading, Signal};

fn parts_and_registry() -> (PartsIndex, Registry) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let index = PartsIndex::new(
        slabvolt_parts::load_dir(&dir)
            .expect("load parts index")
            .into_iter()
            .map(|(_, p)| p),
    );
    let lib = Arc::new(Library::load_dir(&dir).expect("load parts library"));
    let mut reg = Registry::new();
    register_builtin(&mut reg, lib, Corner::Typical, Env::default());
    (index, reg)
}

#[test]
fn ohms_mode_parses_and_validates() {
    let src = r#"
format = 1

[circuit]
name = "ohm-parse"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 330.0 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]

[[net]]
name = "a"
pins = ["R1.1"]

[[instrument]]
ref = "XMM1"
kind = "multimeter"
profile = "fluke.87v"
mode = "ohms"
probes = ["v(a,gnd)"]
"#;
    let file = parse(src).expect("parse ohms mode");
    let diags = diagnostics(src, &file);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
}

#[test]
fn ideal_and_fluke_ohmmeter_measure_series_parallel_high_r_and_open() {
    let (parts, reg) = parts_and_registry();
    let res = EmbeddedResolver::default();
    let fluke = multimeters().find(|p| p.id == "fluke.87v").expect("fluke 87v");

    let src = r#"
format = 1

[circuit]
name = "resistor-bench"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { on = true, volts = 5.0, amps = 1.0 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 1000.0 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 2200.0 }

[[component]]
ref = "R3"
part = "generic.resistor"
params = { resistance = 1000.0 }

[[component]]
ref = "R4"
part = "generic.resistor"
params = { resistance = 1000.0 }

[[component]]
ref = "R5"
part = "generic.resistor"
params = { resistance = 330.0 }

[[component]]
ref = "R6"
part = "generic.resistor"
params = { resistance = 40e6 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R2.2", "R3.2", "R4.2", "R5.2", "R6.2"]

[[net]]
name = "vdd"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "mid"
pins = ["R1.2", "R2.1"]

[[net]]
name = "par"
pins = ["R3.1", "R4.1"]

[[net]]
name = "low_r"
pins = ["R5.1"]

[[net]]
name = "hi_r"
pins = ["R6.1"]
"#;
    let file = parse(src).expect("parse");

    // Series R1 + R2 = 3.2 kΩ (with PSU automatically turned off to high-Z).
    let series = measure_resistance(src, &file, &parts, &reg, &res, "vdd", "gnd", None).unwrap();
    let ResistanceReading::Ohms(r_ser) = series else {
        panic!("expected Ohms, got {series:?}");
    };
    assert!((r_ser - 3200.0).abs() < 1.0, "expected ~3200 Ω, got {r_ser}");

    // Parallel R3 || R4 = 500 Ω.
    let parallel = measure_resistance(src, &file, &parts, &reg, &res, "par", "gnd", None).unwrap();
    let ResistanceReading::Ohms(r_par) = parallel else {
        panic!("expected Ohms, got {parallel:?}");
    };
    assert!((r_par - 500.0).abs() < 0.5, "expected ~500 Ω, got {r_par}");

    // Fluke 87V on 330 Ω and 40 MΩ (autoranging test current).
    let low = measure_resistance(src, &file, &parts, &reg, &res, "low_r", "gnd", Some(fluke)).unwrap();
    let ResistanceReading::Ohms(r_low) = low else {
        panic!("expected Ohms, got {low:?}");
    };
    assert!((r_low - 330.0).abs() < 0.5, "expected ~330 Ω, got {r_low}");
    assert_eq!(
        Reading::Ohms(r_low).on(fluke, AmpInput::Milli).unwrap().to_string(),
        "330.0 \u{b1} 0.9 \u{3a9}"
    );

    let hi = measure_resistance(src, &file, &parts, &reg, &res, "hi_r", "gnd", Some(fluke)).unwrap();
    let ResistanceReading::Ohms(r_hi) = hi else {
        panic!("expected Ohms, got {hi:?}");
    };
    assert!((r_hi - 40e6).abs() / 40e6 < 1e-3, "expected ~40 MΩ, got {r_hi}");

    // Open circuit (1 GΩ exceeds Fluke 87V's 50 MΩ top range -> OpenCircuit).
    let open_src = r#"
format = 1

[circuit]
name = "open-bench"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 1e9 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]

[[net]]
name = "open_node"
pins = ["R1.1"]
"#;
    let open_file = parse(open_src).expect("parse open");
    let open = measure_resistance(
        open_src,
        &open_file,
        &parts,
        &reg,
        &res,
        "open_node",
        "gnd",
        Some(fluke),
    )
    .unwrap();
    assert_eq!(open, ResistanceReading::OpenCircuit);
}

#[test]
fn mid_run_meter_re_elaboration_preserves_time_and_capacitor_voltage() {
    let (parts, reg) = parts_and_registry();
    let res = EmbeddedResolver::default();
    let src = r#"
format = 1

[circuit]
name = "rc-mid-run"
ground = "gnd"

[sim]
uic = true
max_step = 50e-6

[[component]]
ref = "PSU"
part = "bench.psu"
params = { on = true, volts = 5.0, amps = 1.0 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10e3 }

[[component]]
ref = "C1"
part = "generic.capacitor-mlcc"
params = { capacitance = 1e-6 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "C1.2"]

[[net]]
name = "vdd"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "cap"
pins = ["R1.2", "C1.1"]
"#;
    let file = parse(src).expect("parse rc");
    let mut built = build(src, &file, &parts, &reg, &res).expect("build rc");

    // Charge for 5 ms (tau = 10 ms -> V_cap ≈ 5 * (1 - e^-0.5) ≈ 1.967 V).
    let t_mid = SimTime::from_ms(5);
    built.session.run_until(t_mid).expect("run to 5 ms");
    let v_sig: Signal = "v(cap)".parse().unwrap();
    let v_before = built.session.sample(&v_sig).unwrap();
    assert!((v_before - 1.967).abs() < 0.05, "unexpected v(cap) at 5 ms: {v_before}");

    // Mid-run: attach a Fluke 87V voltmeter (10 MΩ shunt) and ammeter (100 Ω µA burden).
    let fluke = match lookup("fluke.87v").unwrap() {
        slabvolt_instruments::profile::Profile::Dmm(d) => d,
        _ => unreachable!(),
    };
    let loads = vec![
        InstrumentLoad {
            owner: "XMM1".into(),
            element: fluke.volts_load("cap", "gnd"),
        },
        InstrumentLoad {
            owner: "XMM2".into(),
            element: fluke.amps_load(AmpInput::Micro, "R1", "2"),
        },
    ];
    let mut rebuilt =
        re_elaborate_with_loads(src, &file, &loads, &parts, &reg, &res, &built.session).expect("re-elaborate mid-run");

    // Time and capacitor voltage must be preserved at t = 5 ms.
    assert_eq!(rebuilt.session.now(), t_mid);
    let v_after = rebuilt.session.sample(&v_sig).unwrap();
    assert!(
        (v_after - v_before).abs() < 1e-3,
        "capacitor voltage jumped on re-elaboration: before={v_before}, after={v_after}"
    );

    // Continue to 10 ms: capacitor must keep charging smoothly (≈ 3.16 V), not reset!
    rebuilt.session.run_until(SimTime::from_ms(10)).expect("run to 10 ms");
    assert_eq!(rebuilt.session.now(), SimTime::from_ms(10));
    let v_end = rebuilt.session.sample(&v_sig).unwrap();
    assert!(
        v_end > v_before + 0.8 && (v_end - 3.15).abs() < 0.1,
        "expected continued charging to ~3.15 V, got {v_end}"
    );
}
