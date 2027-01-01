//! Unmodified Arduino-ESP32 push-button demos (polling and GPIO interrupt).
//!
//! `firmware/esp32c3-arduino-button` holds two Arduino-ESP32 3.3.12 sketches
//! on the same board: GPIO9 is the button input (pressed = low, internal
//! pull-up enabled) and GPIO8 drives a red LED through 330 Ω.
//!
//! Skipped unless `scripts/fetch-esp-rom-elfs.sh` has been run (set
//! `OF_REQUIRE_ESP_ROM=1` to fail instead).

mod common;

use std::sync::OnceLock;

use slabvolt_analog::devices::{Capacitor, PinDriver, SourceValue, VoltageSource};
use slabvolt_analog::{AnalogEngine, Edge, EngineConfig, Options, SetParam};
use slabvolt_components::analog::{Board, Library, Placement, build};
use slabvolt_core::{Kernel, SimTime, Stop};
use slabvolt_soc_esp32c3::bootloader::espflash_flash_image;
use slabvolt_soc_esp32c3::{
    Esp32c3, Esp32c3Engine, PinLink, VIH_FRACTION, VIL_FRACTION, all_pin_codes, initial_input_level, input_code,
};

const PARTITIONS: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-button/partitions.bin");
const POLL: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-button/button_poll.bin");
const IRQ: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-button/button_irq.bin");

const VDD: f64 = 3.3;
const BUTTON: u8 = 9;
const LED: u8 = 8;

const PRESS: u32 = 1;
const RELEASE: u32 = 2;

const BOOT_LIMIT: SimTime = SimTime::from_ms(600);
const BOOT_STEP: SimTime = SimTime::from_ms(2);

fn booted(app: &[u8], banner: &str) -> Option<Esp32c3> {
    let (rom, bootloader) = (common::rom()?, common::bootloader()?);
    let mut soc = Esp32c3::new();
    soc.write_flash(0, &espflash_flash_image(&bootloader).expect("bootloader image"));
    soc.write_flash(0x8000, PARTITIONS);
    soc.write_flash(0x1_0000, app);
    soc.power_on_rom(&rom);
    soc.bus.gpio.set_input(usize::from(BUTTON), true);

    let mut t = SimTime::ZERO;
    while t < BOOT_LIMIT {
        t = t.saturating_add(BOOT_STEP);
        soc.run_until(t);
        if soc.uart_text().contains(banner) {
            // Give the app a moment to enter loop() and arm its poll/ISR.
            soc.run_until(t.saturating_add(SimTime::from_ms(2)));
            return Some(soc);
        }
    }
    panic!(
        "firmware did not print {banner:?} within {BOOT_LIMIT:?}:\n{}",
        soc.uart_text()
    );
}

fn poll_app() -> Option<Esp32c3> {
    static SOC: OnceLock<Option<Esp32c3>> = OnceLock::new();
    SOC.get_or_init(|| booted(POLL, "slabvolt arduino button (polling)\r\n"))
        .clone()
}

fn irq_app() -> Option<Esp32c3> {
    static SOC: OnceLock<Option<Esp32c3>> = OnceLock::new();
    SOC.get_or_init(|| booted(IRQ, "slabvolt arduino button (interrupt)\r\n"))
        .clone()
}

#[derive(Clone, Copy)]
struct BoardSetup {
    pullup: Option<f64>,
    cap: Option<f64>,
}

const BARE: BoardSetup = BoardSetup {
    pullup: None,
    cap: None,
};

struct Run {
    led: Vec<(SimTime, bool)>,
    uart: String,
    kernel: Kernel,
}

fn run(soc: Esp32c3, setup: BoardSetup, script: &[(SimTime, bool)], span: SimTime) -> Run {
    let lib = Library::load_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")).unwrap();
    let mut placements = vec![
        Placement::new("SW1", "generic.pushbutton", &[("1", "gpio9"), ("2", "0")]),
        Placement::new("R2", "generic.resistor", &[("1", "gpio8"), ("2", "led_a")]).with("resistance", 330.0),
        Placement::new("D1", "generic.led-red-0603", &[("A", "led_a"), ("K", "0")]),
    ];
    if let Some(r) = setup.pullup {
        placements
            .push(Placement::new("R1", "generic.resistor", &[("1", "vdd"), ("2", "gpio9")]).with("resistance", r));
    }
    let mut b = build(
        &lib,
        &Board {
            placements,
            ..Board::default()
        },
    )
    .unwrap();
    let vdd = b.circuit.node("vdd");
    b.circuit
        .add(VoltageSource::new("vdd", vdd, 0, SourceValue::dc(VDD)))
        .unwrap();
    let btn = b.circuit.node("gpio9");
    if let Some(c) = setup.cap {
        b.circuit.add(Capacitor::new("c1", btn, 0, c, None)).unwrap();
    }
    for pin in [BUTTON, LED] {
        let node = b.circuit.node(&format!("gpio{pin}"));
        let (v, r) = soc.pin(usize::from(pin)).thevenin(VDD);
        b.circuit
            .add(PinDriver::new(&format!("u1_gpio{pin}"), node, 0, v, r))
            .unwrap();
    }
    let press = b.switch_param("SW1", true).unwrap();
    let release = b.switch_param("SW1", false).unwrap();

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
    for pin in [BUTTON, LED] {
        for (code, out) in all_pin_codes(pin) {
            let (v, r) = out.thevenin(VDD);
            let set = |param: &str, value| SetParam {
                device: format!("u1_gpio{pin}"),
                param: param.into(),
                value,
            };
            analog.on_code(code, vec![set("v", v), set("r", r)]);
        }
    }
    analog.on_code(PRESS, vec![press]);
    analog.on_code(RELEASE, vec![release]);
    analog
        .watch_relative(
            "v(gpio9)",
            "v(vdd)",
            VIH_FRACTION,
            Edge::Rising,
            0,
            input_code(BUTTON, true),
        )
        .unwrap();
    analog
        .watch_relative(
            "v(gpio9)",
            "v(vdd)",
            VIL_FRACTION,
            Edge::Falling,
            0,
            input_code(BUTTON, false),
        )
        .unwrap();
    let v0 = analog.value("v(gpio9)").unwrap();

    let start = soc.hart.local_time();
    let mut cpu = Esp32c3Engine::new("esp32c3", soc);
    cpu.link_pin(PinLink { pin: BUTTON, target: 1 });
    cpu.link_pin(PinLink { pin: LED, target: 1 });
    cpu.link_input(BUTTON, initial_input_level(v0, VDD));
    let sent = cpu.soc.pin_edges().len();

    let mut k = Kernel::new(SimTime::from_us(50));
    assert_eq!(k.add_engine(Box::new(cpu)).0, 0);
    assert_eq!(k.add_engine(Box::new(analog)).0, 1);
    for &(at, closed) in script {
        k.schedule(start.saturating_add(at), 1, if closed { PRESS } else { RELEASE });
    }
    let end = start.saturating_add(span);
    assert_eq!(k.run_until(end).unwrap(), Stop::Reached(end));

    let soc = &k.engine_as::<Esp32c3Engine>(slabvolt_core::EngineId(0)).unwrap().soc;
    let led = soc.pin_edges()[sent..]
        .iter()
        .filter(|e| e.pin == LED)
        .map(|e| (SimTime(e.at.0 - start.0), e.out.level.expect("LED driven")))
        .collect();
    let uart = soc.uart_text();
    Run { led, uart, kernel: k }
}

fn us(t: f64) -> SimTime {
    SimTime::from_secs_f64(t * 1e-6)
}

#[test]
fn polling_follows_the_button() {
    let Some(soc) = poll_app() else { return };
    let script = [(us(200.0), true), (us(1_200.0), false)];
    let mut r = run(soc, BARE, &script, us(2_000.0));
    assert_eq!(
        r.led.iter().map(|e| e.1).collect::<Vec<_>>(),
        [true, false],
        "led={:?}\nuart={}",
        r.led,
        r.uart
    );
    assert!(
        r.uart.contains("poll: 1 low") && r.uart.contains("poll: 2 high"),
        "{}",
        r.uart
    );
    let a = r.kernel.engine_as::<AnalogEngine>(slabvolt_core::EngineId(1)).unwrap();
    assert!(a.value("v(gpio9)").unwrap() > 3.2);
}

#[test]
fn interrupt_toggles_the_led_on_each_falling_edge() {
    let Some(soc) = irq_app() else { return };
    let script = [
        (us(200.0), true),
        (us(1_000.0), false),
        (us(2_000.0), true),
        (us(2_800.0), false),
        (us(4_000.0), true),
        (us(4_800.0), false),
    ];
    let mut r = run(soc, BARE, &script, us(6_000.0));
    assert_eq!(
        r.led.iter().map(|e| e.1).collect::<Vec<_>>(),
        [true, false, true],
        "led={:?}\nuart={}",
        r.led,
        r.uart
    );
    assert!(
        r.uart.contains("irq: 1") && r.uart.contains("irq: 2") && r.uart.contains("irq: 3"),
        "{}",
        r.uart
    );
    let a = r.kernel.engine_as::<AnalogEngine>(slabvolt_core::EngineId(1)).unwrap();
    assert!(a.value("v(led_a)").unwrap() > 1.5, "LED should be on after 3rd press");
}

#[test]
fn rc_debounce_stops_bounce_on_interrupt() {
    let Some(soc) = irq_app() else { return };
    let bounce = [
        (us(200.0), true),
        (us(260.0), false),
        (us(320.0), true),
        (us(380.0), false),
        (us(440.0), true),
    ];
    // Without RC filter, all 3 falling edges fire the ISR.
    let raw = run(soc.clone(), BARE, &bounce, us(2_000.0));
    assert_eq!(raw.led.len(), 3, "raw bounce led={:?}", raw.led);

    // With 10 kΩ pull-up and 100 nF cap (tau = 1 ms), the 60 us bounces stay
    // below V_IH, so only one falling edge crosses V_IL.
    let filtered = run(
        soc,
        BoardSetup {
            pullup: Some(10_000.0),
            cap: Some(100e-9),
        },
        &bounce,
        us(3_000.0),
    );
    assert_eq!(filtered.led.len(), 1, "filtered bounce led={:?}", filtered.led);
}
