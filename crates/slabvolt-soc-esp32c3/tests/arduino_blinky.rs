//! An unmodified Arduino-ESP32 app through the whole ESP32-C3 boot path.
//!
//! `firmware/esp32c3-arduino-blinky` is an Arduino-ESP32 3.3.12 blinky. On
//! the model the real mask ROM loads espflash's ESP-IDF second-stage
//! bootloader from flash offset 0; the bootloader reads the partition table
//! at `0x8000`, verifies the app at `0x10000`, and jumps to it; the app
//! prints a line and toggles GPIO8 every 500 µs. The ROM and the bootloader
//! are Espressif's and fetched, not committed (`scripts/fetch-esp-rom-elfs.sh`;
//! see `common/mod.rs`): these tests skip without them unless
//! `OF_REQUIRE_ESP_ROM` is set.

mod common;

use std::sync::OnceLock;

use slabvolt_analog::devices::PinDriver;
use slabvolt_analog::{AnalogEngine, Edge, EngineConfig, Options, SetParam};
use slabvolt_components::analog::{Board, Library, Placement, build};
use slabvolt_core::{HOST, Kernel, SimTime, Stop};
use slabvolt_soc_esp32c3::bootloader::espflash_flash_image;
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, PinLink, all_pin_codes};

const APP: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-blinky/app.bin");
const PARTITIONS: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-blinky/partitions.bin");

const HALF_PERIOD_US: u64 = 500;
const HALF_PERIOD: SimTime = SimTime::from_us(HALF_PERIOD_US);
const BOOT_LIMIT: SimTime = SimTime::from_ms(600);
const BOOT_STEP: SimTime = SimTime::from_ms(2);

fn booted() -> Option<Esp32c3> {
    static SOC: OnceLock<Option<Esp32c3>> = OnceLock::new();
    SOC.get_or_init(|| {
        let (rom, bootloader) = (common::rom()?, common::bootloader()?);
        let mut soc = Esp32c3::new();
        soc.write_flash(0, &espflash_flash_image(&bootloader).expect("bootloader image"));
        soc.write_flash(0x8000, PARTITIONS);
        soc.write_flash(0x1_0000, APP);
        soc.power_on_rom(&rom);

        let mut t = SimTime::ZERO;
        while t < BOOT_LIMIT {
            t = t.saturating_add(BOOT_STEP);
            soc.run_until(t);
            if soc.uart_text().contains("slabvolt arduino blinky") {
                return Some(soc);
            }
        }
        panic!(
            "firmware did not print banner within {BOOT_LIMIT:?}:\n{}",
            soc.uart_text()
        );
    })
    .clone()
}

#[test]
fn rom_boots_the_bootloader_which_boots_the_arduino_app() {
    let Some(soc) = booted() else { return };
    let text = soc.uart_text();

    assert!(text.contains("ESP-ROM:esp32c3"), "missing ROM log: {text:?}");
    assert!(
        text.contains("boot: Loaded app from partition at offset 0x10000"),
        "missing bootloader log: {text:?}"
    );
    assert!(
        text.contains("slabvolt arduino blinky"),
        "missing app banner in\n{text}"
    );
    assert!(!text.contains("Guru Meditation"), "app crashed:\n{text}");
    assert!(soc.resets().is_empty(), "{:?}", soc.resets());
    assert_eq!(soc.cpu_hz(), 160_000_000);
}

#[test]
fn gpio8_toggles_at_the_firmware_period() {
    let Some(mut soc) = booted() else { return };
    let start = soc.hart.local_time();
    let seen = soc.pin_edges().len();
    soc.run_until(start.saturating_add(SimTime::from_us(10 * HALF_PERIOD_US)));

    let edges: Vec<_> = soc.pin_edges()[seen..].iter().filter(|e| e.pin == 8).collect();
    assert!(
        edges.len() >= 8,
        "expected >= 8 GPIO8 toggles, got {}; uart=\n{}",
        edges.len(),
        soc.uart_text()
    );
    let tol = SimTime::from_us(150);
    for pair in edges.windows(2).take(6) {
        let dt = SimTime(pair[1].at.0 - pair[0].at.0);
        let diff = SimTime(dt.0.abs_diff(HALF_PERIOD.0));
        assert!(diff <= tol, "expected ~{HALF_PERIOD_US} us half-period, got {dt:?}");
    }
}

#[test]
fn arduino_blinky_drives_the_led_circuit() {
    const VDD: f64 = 3.3;
    const LED_ON: u32 = 1;
    const LED_OFF: u32 = 2;

    let Some(soc) = booted() else { return };
    let start = soc.hart.local_time();

    let lib = Library::load_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")).unwrap();
    let mut b = build(
        &lib,
        &Board {
            placements: vec![
                Placement::new("R1", "generic.resistor", &[("1", "gpio8"), ("2", "led_a")]).with("resistance", 330.0),
                Placement::new("D1", "generic.led-red-0603", &[("A", "led_a"), ("K", "0")]),
            ],
            ..Board::default()
        },
    )
    .unwrap();
    let pin = b.circuit.node("gpio8");
    let (v, r) = soc.pin(8).thevenin(VDD);
    b.circuit.add(PinDriver::new("u1_gpio8", pin, 0, v, r)).unwrap();
    let mut analog = AnalogEngine::new(
        "analog",
        b.circuit,
        Options::default(),
        EngineConfig {
            max_step: 5e-6,
            ..EngineConfig::default()
        },
    )
    .unwrap();
    for (code, out) in all_pin_codes(8) {
        let (v, r) = out.thevenin(VDD);
        let set = |param: &str, value| SetParam {
            device: "u1_gpio8".into(),
            param: param.into(),
            value,
        };
        analog.on_code(code, vec![set("v", v), set("r", r)]);
    }
    analog.watch("v(led_a)", 1.0, Edge::Rising, HOST, LED_ON).unwrap();
    analog.watch("v(led_a)", 1.0, Edge::Falling, HOST, LED_OFF).unwrap();

    let mut cpu = Esp32c3Engine::new("esp32c3", soc);
    cpu.link_pin(PinLink { pin: 8, target: 1 });
    let seen = cpu.soc.pin_edges().len();
    let mut k = Kernel::new(SimTime::from_us(50));
    let cpu = k.add_engine(Box::new(cpu));
    let an = k.add_engine(Box::new(analog));
    assert_eq!(an.0, 1);

    let mut crossings = Vec::new();
    let end = start.saturating_add(SimTime::from_us(8 * HALF_PERIOD_US));
    loop {
        match k.run_until(end).unwrap() {
            Stop::Host(ev) => crossings.push((ev.at, ev.code)),
            Stop::Reached(_) => break,
            other => panic!("unexpected stop {other:?}"),
        }
    }

    let soc = &k.engine_as::<Esp32c3Engine>(cpu).unwrap().soc;
    let gpio: Vec<_> = soc.pin_edges()[seen..]
        .iter()
        .filter(|e| e.pin == 8)
        .map(|e| e.at)
        .collect();
    assert!(gpio.len() >= 6, "{} GPIO edges", gpio.len());
    assert!(
        crossings.len() >= 6,
        "crossings {} gpio {}",
        crossings.len(),
        gpio.len()
    );
}
