//! Unmodified Arduino-ESP32 pot-to-ADC dimmer and LEDC hardware fade demos.
//!
//! `firmware/esp32c3-arduino-adc-pwm` holds two Arduino-ESP32 3.3.12 sketches
//! on the same board: a 10 kΩ potentiometer between GND and VDD with its wiper
//! on GPIO2 (ADC1_CH2), and a red LED with a 330 Ω resistor on GPIO8 (LEDC).
//!
//! Skipped unless `scripts/fetch-esp-rom-elfs.sh` has been run (set
//! `OF_REQUIRE_ESP_ROM=1` to fail instead).

mod common;

use std::sync::OnceLock;

use slabvolt_analog::devices::{PinDriver, SourceValue, VoltageSource};
use slabvolt_analog::{AnalogEngine, EngineConfig, Options, SetParam};
use slabvolt_components::analog::{Board, Library, Placement, build};
use slabvolt_core::{Kernel, SimTime, Stop};
use slabvolt_soc_esp32c3::bootloader::espflash_flash_image;
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, PinLink, adc_request_code, adc_value_code, all_pin_codes};

const PARTITIONS: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-adc-pwm/partitions.bin");
const DIMMER: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-adc-pwm/pot_dimmer.bin");
const FADE: &[u8] = include_bytes!("../../../firmware/esp32c3-arduino-adc-pwm/led_fade.bin");

const VDD: f64 = 3.3;
const POT_PAD: u8 = 2;
const LED: u8 = 8;
const TURN: u32 = 10;
const POSITIONS: [f64; 3] = [0.25, 0.50, 0.75];

const BOOT_LIMIT: SimTime = SimTime::from_ms(600);
const BOOT_STEP: SimTime = SimTime::from_ms(2);

fn booted(app: &[u8], banner: &str) -> Option<Esp32c3> {
    let (rom, bootloader) = (common::rom()?, common::bootloader()?);
    let mut soc = Esp32c3::new();
    soc.write_flash(0, &espflash_flash_image(&bootloader).expect("bootloader image"));
    soc.write_flash(0x8000, PARTITIONS);
    soc.write_flash(0x1_0000, app);
    soc.power_on_rom(&rom);

    let mut t = SimTime::ZERO;
    while t < BOOT_LIMIT {
        t = t.saturating_add(BOOT_STEP);
        soc.run_until(t);
        if soc.uart_text().contains(banner) {
            return Some(soc);
        }
    }
    panic!(
        "firmware did not print {banner:?} within {BOOT_LIMIT:?}:\n{}",
        soc.uart_text()
    );
}

fn dimmer_app() -> Option<Esp32c3> {
    static SOC: OnceLock<Option<Esp32c3>> = OnceLock::new();
    SOC.get_or_init(|| booted(DIMMER, "slabvolt arduino pot dimmer\r\n"))
        .clone()
}

fn fade_app() -> Option<Esp32c3> {
    static SOC: OnceLock<Option<Esp32c3>> = OnceLock::new();
    SOC.get_or_init(|| booted(FADE, "slabvolt arduino led fade\r\n"))
        .clone()
}

struct Run {
    led: Vec<(SimTime, bool)>,
    uart: String,
    new_uart: String,
    kernel: Kernel,
}

fn run(soc: Esp32c3, turns: &[SimTime], span: SimTime) -> Run {
    let lib = Library::load_dir(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts")).unwrap();
    let placements = vec![
        Placement::new("RV1", "bourns.ptv09a-b103", &[("1", "0"), ("W", "gpio2"), ("3", "vdd")])
            .with("position", POSITIONS[0]),
        Placement::new("R2", "generic.resistor", &[("1", "gpio8"), ("2", "led_a")]).with("resistance", 330.0),
        Placement::new("D1", "generic.led-red-0603", &[("A", "led_a"), ("K", "0")]),
    ];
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
    let node = b.circuit.node("gpio8");
    let (v, r) = soc.pin(usize::from(LED)).thevenin(VDD);
    b.circuit.add(PinDriver::new("u1_gpio8", node, 0, v, r)).unwrap();
    let turn_params: Vec<Vec<SetParam>> = POSITIONS.iter().map(|&x| b.pot_params("RV1", x).unwrap()).collect();

    let mut analog = AnalogEngine::new(
        "analog",
        b.circuit,
        Options::default(),
        EngineConfig {
            max_step: 20e-6,
            ..EngineConfig::default()
        },
    )
    .unwrap();
    for (code, out) in all_pin_codes(LED) {
        let (v, r) = out.thevenin(VDD);
        let set = |param: &str, value| SetParam {
            device: "u1_gpio8".into(),
            param: param.into(),
            value,
        };
        analog.on_code(code, vec![set("v", v), set("r", r)]);
    }
    for (i, params) in turn_params.into_iter().enumerate() {
        analog.on_code(TURN + u32::try_from(i).unwrap(), params);
    }
    analog
        .sample_on(adc_request_code(POT_PAD), "v(gpio2)", 0, adc_value_code(POT_PAD))
        .unwrap();

    let start = soc.hart.local_time();
    let uart_before = soc.uart_text().len();
    let mut cpu = Esp32c3Engine::new("esp32c3", soc);
    cpu.link_pin(PinLink { pin: LED, target: 1 });
    cpu.link_adc(POT_PAD, 1);
    let sent = cpu.soc.pin_edges().len();

    let mut k = Kernel::new(SimTime::from_us(50));
    assert_eq!(k.add_engine(Box::new(cpu)).0, 0);
    assert_eq!(k.add_engine(Box::new(analog)).0, 1);
    for (i, &at) in turns.iter().enumerate() {
        k.schedule(start.saturating_add(at), 1, TURN + u32::try_from(i + 1).unwrap());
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
    let new_uart = uart[uart_before..].to_string();
    Run {
        led,
        uart,
        new_uart,
        kernel: k,
    }
}

fn duty_in(edges: &[(SimTime, bool)], from: SimTime, to: SimTime) -> f64 {
    let mut level = edges.iter().rfind(|e| e.0 <= from).is_some_and(|e| e.1);
    let mut t = from;
    let mut high = 0u128;
    for &(et, el) in edges.iter().filter(|e| e.0 > from && e.0 < to) {
        if level {
            high += u128::from(et.0 - t.0);
        }
        level = el;
        t = et;
    }
    if level {
        high += u128::from(to.0 - t.0);
    }
    high as f64 / (to.0 - from.0) as f64
}

fn ms(t: f64) -> SimTime {
    SimTime::from_secs_f64(t * 1e-3)
}

#[test]
fn pot_position_sets_the_led_pwm_duty() {
    let Some(soc) = dimmer_app() else { return };
    let r = run(soc, &[ms(15.0), ms(30.0)], ms(45.0));
    assert!(!r.uart.contains("Guru Meditation"), "{}", r.uart);

    // Measure PWM duty in the steady window of each pot position.
    let d0 = duty_in(&r.led, ms(7.0), ms(14.0));
    let d1 = duty_in(&r.led, ms(22.0), ms(29.0));
    let d2 = duty_in(&r.led, ms(37.0), ms(44.0));

    // Expected duties: pos * 3.3 / 2.5 -> 0.33, 0.66, 0.99.
    for (pos, got) in POSITIONS.iter().zip([d0, d1, d2]) {
        let want = (pos * VDD / 2.5).min(1.0);
        assert!(
            (got - want).abs() < 0.08,
            "pos={pos}: duty {got:.3}, want ~{want:.3}\nuart={}",
            r.new_uart
        );
    }
    assert!(d0 < d1 && d1 < d2, "duties not monotonic: {d0:.3}, {d1:.3}, {d2:.3}");
}

#[test]
fn ledc_hardware_fade_ramps_up_and_down() {
    let Some(soc) = fade_app() else { return };
    let mut r = run(soc, &[], ms(120.0));
    assert!(!r.uart.contains("Guru Meditation"), "{}", r.uart);
    assert!(
        r.new_uart.contains("fade: 1 up") && r.new_uart.contains("fade: 2 down"),
        "missing fade logs:\n{}",
        r.new_uart
    );

    // At 5 kHz, 255 steps of 1 tick/cycle takes 51 ms up (peak ~51 ms) and
    // 51 ms back down (bottom ~102 ms), matching the esp-hal fade demo.
    let early = duty_in(&r.led, ms(5.0), ms(15.0));
    let peak = duty_in(&r.led, ms(45.0), ms(57.0));
    let bottom = duty_in(&r.led, ms(96.0), ms(108.0));
    assert!(
        early < 0.4 && peak > 0.85 && bottom < 0.15,
        "expected 51 ms fade up then down: early={early:.3}, peak={peak:.3}, bottom={bottom:.3}"
    );
    let a = r.kernel.engine_as::<AnalogEngine>(slabvolt_core::EngineId(1)).unwrap();
    let _ = a.value("v(led_a)").unwrap();
}
