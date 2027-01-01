//! Classic ESP32 dev boards (DOIT ESP32 DevKit V1 and ESP32-DevKitC V4):
//! part packs, pin mapping onto `rust:esp32`, breadboard placement and native
//! Rust Xtensa LX6 simulation (zero QEMU).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use slabvolt_circuit::breadboard::{HoleId, build_breadboard};
use slabvolt_circuit::build::build;
use slabvolt_circuit::fs::{FsResolver, load_parts};
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::parse;
use slabvolt_components::analog::{Env, Library};
use slabvolt_engine::Registry;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn parts() -> PartsIndex {
    load_parts(&repo().join("parts")).expect("parts library")
}

fn registry() -> Registry {
    let lib = Arc::new(Library::load_dir(&repo().join("parts")).expect("analog library"));
    let mut reg = Registry::new();
    slabvolt_soc_esp32::register_all(&mut reg, lib, slabvolt_components::Corner::Typical, Env::default());
    reg
}

#[test]
fn devkit_v1_pack_lists_the_30_pin_physical_order() {
    let lib = parts();
    let p = lib.get("doit.esp32-devkit-v1").expect("devkit v1 part");
    let names: Vec<&str> = p.pins.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "EN", "GPIO36", "GPIO39", "GPIO34", "GPIO35", "GPIO32", "GPIO33", "GPIO25", "GPIO26", "GPIO27", "GPIO14",
            "GPIO12", "GPIO13", "GND", "VIN", "GPIO23", "GPIO22", "GPIO1", "GPIO3", "GPIO21", "GPIO19", "GPIO18",
            "GPIO5", "GPIO17", "GPIO16", "GPIO4", "GPIO2", "GPIO15", "GND2", "3V3"
        ]
    );
    for (i, pin) in p.pins.iter().enumerate() {
        assert_eq!(pin.number, (i + 1).to_string());
    }
    for input_only in ["GPIO34", "GPIO35", "GPIO36", "GPIO39"] {
        let pin = p.pins.iter().find(|q| q.name == input_only).expect(input_only);
        assert_eq!(pin.kind.as_deref(), Some("input"), "{input_only} is input-only");
    }
    assert!(
        !names.contains(&"GPIO0"),
        "GPIO0 is only on the BOOT button of the 30-pin board"
    );
}

#[test]
fn devkitc_pack_lists_the_38_pin_espressif_order() {
    let lib = parts();
    let p = lib.get("espressif.esp32-devkitc-v4").expect("devkitc part");
    let names: Vec<&str> = p.pins.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "3V3", "EN", "GPIO36", "GPIO39", "GPIO34", "GPIO35", "GPIO32", "GPIO33", "GPIO25", "GPIO26", "GPIO27",
            "GPIO14", "GPIO12", "GND", "GPIO13", "GPIO9", "GPIO10", "GPIO11", "5V", "GND2", "GPIO23", "GPIO22",
            "GPIO1", "GPIO3", "GPIO21", "GND3", "GPIO19", "GPIO18", "GPIO5", "GPIO17", "GPIO16", "GPIO4", "GPIO0",
            "GPIO2", "GPIO15", "GPIO8", "GPIO7", "GPIO6"
        ]
    );
    for (i, pin) in p.pins.iter().enumerate() {
        assert_eq!(pin.number, (i + 1).to_string());
    }
}

#[test]
fn both_boards_span_ten_pitches_across_the_gutter() {
    let lib = parts();
    for id in ["doit.esp32-devkit-v1", "espressif.esp32-devkitc-v4"] {
        let bb = lib
            .get(id)
            .and_then(|p| p.breadboard.as_ref())
            .expect("breadboard spec");
        assert!(bb.spans_gutter, "{id}");
        assert_eq!(
            bb.pins.len(),
            lib.get(id).expect(id).pins.len(),
            "{id}: every pin placed"
        );
        let dys: std::collections::BTreeSet<i16> = bb.pins.iter().map(|p| p.at[1]).collect();
        assert_eq!(
            dys.into_iter().collect::<Vec<_>>(),
            [-4, 6],
            "{id}: rows A and I from anchor E"
        );
    }
}

#[test]
fn devkit_blinky_example_breadboards_on_rows_a_and_i() {
    let lib = parts();
    let path = repo().join("circuits/examples/esp32-devkit-blinky.circuit.toml");
    let src = std::fs::read_to_string(&path).expect("example");
    let file = parse(&src).expect("parse example");
    let view = build_breadboard(&file, &lib);
    let errors: Vec<_> = view
        .findings
        .iter()
        .filter(|f| f.severity == slabvolt_circuit::breadboard::FindingSeverity::Error)
        .map(|f| f.message.clone())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let u1 = view.placed.iter().find(|c| c.reference == "U1").expect("U1 placed");
    assert_eq!(u1.pins.len(), 30);
    let hole = |pin: &str| u1.pins.iter().find(|p| p.pin == pin).map(|p| p.hole).expect(pin);
    assert_eq!(hole("EN"), HoleId::parse("A10", view.kind).expect("A10"));
    assert_eq!(hole("GPIO23"), HoleId::parse("I10", view.kind).expect("I10"));
    assert_eq!(hole("3V3"), HoleId::parse("I24", view.kind).expect("I24"));
}

#[test]
fn running_classic_firmware_natively_toggles_led_and_logs_uart0_without_qemu() {
    let lib = parts();
    let path = repo().join("circuits/examples/esp32-devkit-blinky.circuit.toml");
    let src = std::fs::read_to_string(&path).expect("example");
    let file = parse(&src).expect("parse example");
    let reg = registry();
    let res = FsResolver::for_file(&path);
    let mut b = build(&src, &file, &lib, &reg, &res).expect("build esp32 blinky");

    let mut saw_on = false;
    let mut saw_off = false;
    for step in 1..=20 {
        let t = slabvolt_core::SimTime::from_us(step * 150);
        b.session.run_until(t).expect("native esp32 step");
        let v_gpio2 = b.session.analog().value("v(gpio2)").expect("v(gpio2)");
        let v_led = b.session.analog().value("v(led_a)").expect("v(led_a)");
        let i_led = (v_gpio2 - v_led) / 330.0;
        if v_gpio2 > 2.5 && i_led > 1e-3 {
            saw_on = true;
        }
        if v_gpio2 < 0.5 && i_led.abs() < 1e-4 {
            saw_off = true;
        }
    }
    assert!(
        saw_on && saw_off,
        "expected LED to blink on and off natively (on={saw_on}, off={saw_off})"
    );

    let cpu = b
        .session
        .engine_as::<slabvolt_soc_esp32::Esp32NativeEngine>("U1")
        .expect("U1 should run on Esp32NativeEngine");
    assert_eq!(cpu.soc.uart_text(), "slabvolt esp32 blinky\n");
    let gpio2_edges = cpu.soc.pin_edges().iter().filter(|e| e.pin == 2).count();
    assert!(gpio2_edges >= 4, "expected >= 4 GPIO2 edges, got {gpio2_edges}");
}

#[test]
fn devkitc_maps_input_only_and_flash_pins_and_ties_grounds() {
    let lib = parts();
    let src = r#"format = 1

[circuit]
name = "DevKitC pin mapping"
ground = "gnd"

[[component]]
ref = "U1"
part = "espressif.esp32-devkitc-v4"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10000 }

[[component]]
ref = "PSU1"
part = "bench.psu"
params = { volts = 3.3, on = true }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU1.+", "U1.3V3", "R1.1"]

[[net]]
name = "sense"
kind = "signal"
pins = ["R1.2", "U1.GPIO39"]

[[net]]
name = "flash"
kind = "signal"
pins = ["U1.GPIO6", "U1.GPIO11"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU1.-", "U1.GND3"]
"#;
    let file = parse(src).expect("parse");
    let reg = registry();
    let res = slabvolt_circuit::embedded::EmbeddedResolver::new();
    let mut b = build(src, &file, &lib, &reg, &res).expect("build without firmware or QEMU");
    let v = b.session.analog().value("v(sense)").expect("v(sense)");
    assert!((v - 3.3).abs() < 0.01, "input-only GPIO39 pulled up reads {v}");
}
