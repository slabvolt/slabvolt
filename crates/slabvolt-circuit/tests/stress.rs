//! Component stress states, first slice (V1, #143).
#![cfg(feature = "engine")]

use std::sync::Arc;

use slabvolt_circuit::build::build;
use slabvolt_circuit::embedded::EmbeddedResolver;
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::parse;
use slabvolt_circuit::stress::{StressMonitor, StressState};
use slabvolt_components::analog::{Env, Library};
use slabvolt_components::{Corner, register_builtin};
use slabvolt_core::SimTime;
use slabvolt_engine::Registry;

fn parts_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")
}

fn parts() -> PartsIndex {
    PartsIndex::new(
        slabvolt_parts::load_dir(&parts_dir())
            .unwrap()
            .into_iter()
            .map(|(_, p)| p),
    )
}

fn registry() -> Registry {
    let lib = Arc::new(Library::load_dir(&parts_dir()).unwrap());
    let mut reg = Registry::new();
    register_builtin(&mut reg, lib, Corner::Typical, Env::default());
    slabvolt_soc_esp32c3::register(&mut reg);
    reg
}

/// LED + series resistor + bench PSU, no MCU.
fn led_circuit(volts: f64, resistance: f64, led_first: bool) -> String {
    let (a, k) = if led_first { ("D1.K", "D1.A") } else { ("D1.A", "D1.K") };
    format!(
        "format = 1

[circuit]
name = \"LED\"

[[component]]
ref = \"R1\"
part = \"generic.resistor\"
params = {{ resistance = {resistance} }}

[[component]]
ref = \"D1\"
part = \"generic.led-red-0603\"

[[component]]
ref = \"PSU\"
part = \"bench.psu\"
params = {{ volts = {volts} }}

[[net]]
name = \"vdd\"
kind = \"power\"
pins = [\"PSU.+\", \"R1.1\"]

[[net]]
name = \"anode\"
pins = [\"R1.2\", \"{a}\"]

[[net]]
name = \"gnd\"
kind = \"ground\"
pins = [\"{k}\", \"PSU.-\"]
"
    )
}

/// Run src for until seconds sampling every step, observing stress.
fn run(src: &str, until: f64, step: f64) -> StressMonitor {
    let f = parse(src).unwrap();
    let p = parts();
    let mut b = build(src, &f, &p, &registry(), &slabvolt_circuit::demos::resolver()).unwrap();
    let mut m = StressMonitor::new(&b.file, &p);
    let health = b.session.commit().unwrap();
    m.observe(&mut b.session, &health);
    let steps = (until / step).round() as u64;
    for k in 1..=steps {
        let t = SimTime::from_secs_f64((k as f64 * step).min(until));
        b.session.run_until(t).unwrap();
        let health = b.session.commit().unwrap();
        m.observe(&mut b.session, &health);
    }
    m
}

fn state(m: &StressMonitor, r: &str) -> StressState {
    m.component(r).unwrap_or_else(|| panic!("no stress for {r}")).state
}

fn led_ma(m: &StressMonitor) -> f64 {
    let d = m.component("D1").unwrap();
    d.checks
        .iter()
        .find(|c| c.quantity == "forward current")
        .unwrap_or_else(|| panic!("no forward current check in {:?}", d.checks))
        .value
        * 1e3
}

/// Tune the supply so the LED draws about target_ma.
fn led_at(target_ma: f64) -> StressMonitor {
    let mut volts = 2.0 + target_ma * 1e-3 * 100.0;
    let mut m = run(&led_circuit(volts, 100.0, false), 2e-3, 50e-6);
    for _ in 0..6 {
        let got = led_ma(&m);
        volts += (target_ma - got) * 1e-3 * 110.0;
        m = run(&led_circuit(volts, 100.0, false), 2e-3, 50e-6);
    }
    m
}

#[test]
fn led_forward_current_sets_normal_warning_and_over_limit() {
    let m = led_at(10.0);
    assert!((led_ma(&m) - 10.0).abs() < 0.5, "{}", led_ma(&m));
    assert_eq!(state(&m, "D1"), StressState::Normal);

    let m = led_at(26.0);
    assert!((led_ma(&m) - 26.0).abs() < 0.5, "{}", led_ma(&m));
    assert_eq!(state(&m, "D1"), StressState::Warning);

    let m = led_at(35.0);
    assert!((led_ma(&m) - 35.0).abs() < 0.5, "{}", led_ma(&m));
    assert_eq!(state(&m, "D1"), StressState::OverLimit);
    let d = m.component("D1").unwrap();
    let c = d.worst().unwrap();
    assert_eq!(c.quantity, "forward current");
    assert!((c.limit - 0.03).abs() < 1e-9);
    assert!(c.source.contains("Kingbright"), "{}", c.source);
}

#[test]
fn a_part_held_over_its_limit_latches_damaged() {
    let m = led_at(35.0);
    assert_eq!(state(&m, "D1"), StressState::OverLimit);
    let m = run(&led_circuit(6.2, 100.0, false), 50e-3, 50e-6);
    assert_eq!(state(&m, "D1"), StressState::Damaged, "{:?}", m.component("D1"));
}

#[test]
fn transitions_are_logged_with_the_component_and_rating() {
    let m = led_at(35.0);
    let ev: Vec<_> = m.events().iter().filter(|e| e.refdes == "D1").collect();
    assert!(!ev.is_empty(), "no D1 events");
    let last = ev.last().unwrap();
    assert_eq!(last.to, StressState::OverLimit);
    assert!(last.message.contains("D1"), "{}", last.message);
    assert!(last.message.contains("forward current"), "{}", last.message);
    assert!(last.message.contains("30"), "{}", last.message);
}

#[test]
fn a_reversed_led_is_checked_against_its_reverse_voltage() {
    // Reversed behind 330 ohm from 3.3 V: 3.3 V reverse, under VR 5 V.
    let m = run(&led_circuit(3.3, 330.0, true), 2e-3, 50e-6);
    let d = m.component("D1").unwrap();
    let c = d
        .checks
        .iter()
        .find(|c| c.quantity == "reverse voltage")
        .expect("reverse check");
    assert!((c.value - 3.3).abs() < 0.05, "{c:?}");
    assert_eq!(d.state, StressState::Normal);
    // Reversed from 9 V: above VR 5 V.
    let m = run(&led_circuit(9.0, 330.0, true), 2e-3, 50e-6);
    let d = m.component("D1").unwrap();
    assert_eq!(d.state, StressState::OverLimit, "{d:?}");
    assert_eq!(d.worst().unwrap().quantity, "reverse voltage");
}

#[test]
fn demo_boards_stay_normal() {
    for demo in ["blink", "ne555-astable", "ne555-monostable", "ne555-pwm-dimmer"] {
        let path = format!("../../circuits/demos/{demo}.circuit.toml");
        let src = std::fs::read_to_string(&path).unwrap();
        let m = run(&src, 20e-3, 50e-6);
        let bad: Vec<_> = m.components().filter(|c| c.state != StressState::Normal).collect();
        assert!(bad.is_empty(), "{demo}: {bad:?}");
        assert!(m.events().is_empty(), "{demo}: {:?}", m.events());
    }
}

#[test]
fn resistor_power_uses_the_assumed_package_rating() {
    let src = led_circuit(5.0, 100.0, false);
    let m = run(&src, 1e-3, 50e-6);
    let r = m.component("R1").unwrap();
    let c = r.checks.iter().find(|c| c.quantity == "power").expect("power check");
    assert!(c.assumed);
    assert!((c.limit - 0.1).abs() < 1e-9);
}

#[test]
fn summary_lists_every_component_and_its_state() {
    let m = led_at(35.0);
    let s = m.summary();
    assert!(s.contains("stress"), "{s}");
    assert!(s.contains("D1") && s.contains("over-limit"), "{s}");
    assert!(s.contains("R1"), "{s}");
}

#[test]
fn pwm_led_is_judged_by_its_average_not_its_peak() {
    // The 555 PWM dimmer at about 50 % duty with R3 = 39 ohm: the LED
    // peaks near 41 mA but averages about 22 mA, under if_max 30 mA.
    let src = std::fs::read_to_string("../../circuits/demos/ne555-pwm-dimmer.circuit.toml")
        .unwrap()
        .replace("resistance = 220", "resistance = 39");
    let f = parse(&src).unwrap();
    let p = parts();
    let mut b = build(&src, &f, &p, &registry(), &slabvolt_circuit::demos::resolver()).unwrap();
    let mut m = StressMonitor::new(&b.file, &p);
    let mut peak = 0.0f64;
    for k in 0..=2000 {
        b.session.run_until(SimTime::from_secs_f64(k as f64 * 10e-6)).unwrap();
        let h = b.session.commit().unwrap();
        m.observe(&mut b.session, &h);
        if k > 1000 {
            peak = peak.max(b.session.terminal_currents("D3").unwrap()[0]);
        }
    }
    assert!(peak > 0.038, "peak {} mA", peak * 1e3);
    let d = m.component("D3").unwrap();
    let c = d.checks.iter().find(|c| c.quantity == "forward current").unwrap();
    assert!(c.value < 0.026 && c.value > 0.018, "average {} mA", c.value * 1e3);
    assert_eq!(d.state, StressState::Normal, "{d:?}");
}
