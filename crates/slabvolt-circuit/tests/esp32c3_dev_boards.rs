//! ESP32-C3 development boards (`generic.esp32-c3-supermini`,
//! `espressif.esp32-c3-devkitm-1`) on the native ESP32-C3 engine.
#![cfg(feature = "engine")]

use std::sync::Arc;

use slabvolt_circuit::build::{build, build_engine};
use slabvolt_circuit::embedded::EmbeddedResolver;
use slabvolt_circuit::library::{PartsIndex, sha256_hex};
use slabvolt_circuit::parse;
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

const BLINKY: &[u8] = include_bytes!("../../../firmware/esp32c3-blinky/blinky.elf");

fn fw() -> EmbeddedResolver {
    EmbeddedResolver::new().with_file("fw/blinky.elf", BLINKY)
}

/// Bare-metal blinky drives GPIO8 high then low. The external LED is wired
/// from `led_pin` through 330 ohm to ground, and the board is powered
/// through `supply` (`3V3` or `5V`).
fn board_blink(part: &str, led_pin: &str, supply: &str) -> String {
    format!(
        r#"format = 1

[circuit]
name = "Board blink"
ground = "gnd"

[[component]]
ref = "U1"
part = "{part}"
params = {{ quiescent_a = 0 }}

[component.firmware]
app = "fw/blinky.elf"
app_sha256 = "{sha}"
boot = "direct"

[[component]]
ref = "R1"
part = "generic.resistor"
params = {{ resistance = 330 }}

[[component]]
ref = "D1"
part = "generic.led-red-0603"

[[component]]
ref = "PSU"
part = "bench.psu"
params = {{ volts = {volts} }}

[[net]]
name = "gpio"
pins = ["U1.{led_pin}", "R1.1"]

[[net]]
name = "led_a"
pins = ["R1.2", "D1.A"]

[[net]]
name = "vdd"
kind = "power"
pins = ["U1.{supply}", "PSU.+"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["U1.GND", "D1.K", "PSU.-"]
"#,
        sha = sha256_hex(BLINKY),
        volts = if supply == "5V" { 5.0 } else { 3.3 },
    )
}

/// LED anode voltage every 100 µs up to `until_us`.
fn led_currents(src: &str, until_us: u64) -> Vec<f64> {
    let f = parse(src).unwrap_or_else(|e| panic!("parse: {e:?}"));
    let mut b = build(src, &f, &parts(), &registry(), &fw()).unwrap_or_else(|e| panic!("build: {e}"));
    let mut out = Vec::new();
    for us in 1..=until_us {
        b.session.run_until(SimTime::from_us(us * 100)).unwrap();
        out.push(b.session.value("v(led_a)").unwrap());
    }
    out
}

#[test]
fn supermini_firmware_blinks_an_external_breadboard_led() {
    let src = board_blink("generic.esp32-c3-supermini", "GPIO8", "3V3");
    let i = led_currents(&src, 50);
    let hi = i.iter().copied().fold(0.0, f64::max);
    let lo = i.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(hi > 1.0, "external LED anode never went high: {i:?}");
    assert!(lo < hi / 10.0, "external LED never turned off: {i:?}");
}

#[test]
fn supermini_runs_from_its_5v_pin() {
    let src = board_blink("generic.esp32-c3-supermini", "GPIO8", "5V");
    let f = parse(&src).unwrap();
    let mut b = build(&src, &f, &parts(), &registry(), &fw()).unwrap_or_else(|e| panic!("build: {e}"));
    b.session.run_until(SimTime::from_ms(5)).unwrap();
    let v = b.session.value("v(vdd)").unwrap();
    assert!((4.5..5.5).contains(&v), "5V rail {v}");
    let cpu = b
        .session
        .engine_as::<slabvolt_soc_esp32c3::Esp32c3Engine>("U1")
        .expect("U1 engine");
    assert!(
        cpu.soc.uart_text().contains("blinky"),
        "firmware ran from the 5V pin: {:?}",
        cpu.soc.uart_text()
    );
}

#[test]
fn devkitm1_repeated_supply_pins_are_the_same_rails() {
    // Power through 3V3_2 and return through GND_10.
    let src = board_blink("espressif.esp32-c3-devkitm-1", "GPIO8", "3V3")
        .replace("U1.3V3", "U1.3V3_2")
        .replace("U1.GND", "U1.GND_10");
    let i = led_currents(&src, 50);
    let hi = i.iter().copied().fold(0.0, f64::max);
    assert!(hi > 1.0, "external LED anode never went high: {i:?}");
}

#[test]
fn devkitm1_firmware_blinks_gpio8_and_accepts_tx_rx_names() {
    let mut src = board_blink("espressif.esp32-c3-devkitm-1", "GPIO8", "3V3");
    src.push_str("\n[[net]]\nname = \"tx\"\npins = [\"U1.TX\", \"U1.RX\", \"U1.RST\"]\n");
    let i = led_currents(&src, 50);
    let hi = i.iter().copied().fold(0.0, f64::max);
    assert!(hi > 1.0, "external LED anode never went high: {i:?}");
    let f = parse(&src).unwrap();
    let mut b = build(&src, &f, &parts(), &registry(), &fw()).unwrap();
    b.session.run_until(SimTime::from_ms(3)).unwrap();
    let cpu = b
        .session
        .engine_as::<slabvolt_soc_esp32c3::Esp32c3Engine>("U1")
        .expect("U1 engine");
    assert!(!cpu.soc.uart_text().is_empty(), "blinky banner on UART0");
}

#[test]
fn board_parts_have_breadboard_footprints_that_straddle_the_trench() {
    let lib = parts();
    for (id, pins, span) in [
        ("generic.esp32-c3-supermini", 16, 6),
        ("espressif.esp32-c3-devkitm-1", 30, 9),
    ] {
        let p = lib.get(id).unwrap_or_else(|| panic!("{id} missing"));
        assert_eq!(p.part.model, "rust:esp32c3");
        assert_eq!(p.pins.len(), pins, "{id}");
        let bb = p
            .breadboard
            .as_ref()
            .unwrap_or_else(|| panic!("{id} has no [breadboard]"));
        assert!(bb.spans_gutter);
        assert_eq!(bb.pins.len(), pins, "{id}");
        let ys: Vec<i16> = bb.pins.iter().map(|b| b.at[1]).collect();
        let (lo, hi) = (ys.iter().min().unwrap(), ys.iter().max().unwrap());
        assert_eq!(hi - lo, span, "{id} header row spacing");
        // Row E is pitch 4; the trench lies between pitch 4 and pitch 7.
        assert!(
            4 + lo < 5 && 4 + hi >= 7,
            "{id} does not straddle the trench from row E"
        );
        assert!(4 + lo > 0 && 4 + hi < 11, "{id} leaves no free row beside the board");
    }
}

#[test]
fn unknown_board_pin_is_still_rejected() {
    let src = board_blink("generic.esp32-c3-supermini", "GPIO12", "3V3");
    let f = parse(&src).unwrap();
    assert!(build_engine(&src, &f, &parts(), &registry(), &fw()).is_err());
}
