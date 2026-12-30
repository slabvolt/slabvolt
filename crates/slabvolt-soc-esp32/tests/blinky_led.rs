//! End-to-end co-simulation: classic ESP32 firmware running in an out-of-process
//! sidecar drives a parts-library LED and series resistor in the analog engine.

use std::path::Path;
use std::process::Command;

use slabvolt_analog::devices::PinDriver;
use slabvolt_analog::{AnalogEngine, Edge, EngineConfig, Options, SetParam};
use slabvolt_components::analog::{Board, Library, Placement, build};
use slabvolt_core::{HOST, Kernel, SimTime, Stop};
use slabvolt_cpu_qemu_ipc::{ProcessTransport, SidecarClient};
use slabvolt_soc_esp32::{
    Esp32Engine, Esp32Error, Esp32Image, Esp32ImageKind, Esp32Soc, PinLink, all_pin_codes, decode_pin_code, input_code,
};

const VDD: f64 = 3.3;
const R_SERIES: f64 = 330.0;
const LED_ON: u32 = 1;
const LED_OFF: u32 = 2;

/// Minimal valid classic ESP32 ROM application image header (magic 0xE9, chip_id 0x0000).
fn sample_esp32_bin_image() -> Vec<u8> {
    let mut img = vec![0u8; 32];
    img[0] = 0xE9; // ESP_IMAGE_HEADER_MAGIC
    img[1] = 1; // segment count
    img[2] = 0x02; // DIO flash mode
    img[3] = 0x20; // 4 MB flash, 40 MHz
    // Entry point 0x4008_0400 (IRAM) little-endian
    img[4..8].copy_from_slice(&0x4008_0400u32.to_le_bytes());
    // Extended header: chip_id at bytes 12..14 = 0x0000 (classic ESP32)
    img[12] = 0x00;
    img[13] = 0x00;
    img
}

#[test]
fn led_current_follows_the_classic_esp32_firmware() {
    let parts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let lib = Library::load_dir(&parts_dir).expect("load parts library");
    let board = Board {
        placements: vec![
            Placement::new("R1", "generic.resistor", &[("1", "gpio2"), ("2", "led_a")]).with("resistance", R_SERIES),
            Placement::new("D1", "generic.led-red-0603", &[("A", "led_a"), ("K", "0")]),
        ],
        ..Board::default()
    };
    let mut built = build(&lib, &board).expect("build analog board");
    let pin = built.circuit.node("gpio2");
    built
        .circuit
        .add(PinDriver::new("u1_gpio2", pin, 0, 0.0, 1e9))
        .expect("add pin driver");

    let mut analog = AnalogEngine::new(
        "analog",
        built.circuit,
        Options::default(),
        EngineConfig {
            max_step: 5e-6,
            ..EngineConfig::default()
        },
    )
    .expect("create analog engine");

    for (code, out) in all_pin_codes(2) {
        let (v, r) = out.thevenin(VDD);
        let set = |param: &str, value| SetParam {
            device: "u1_gpio2".into(),
            param: param.into(),
            value,
        };
        analog.on_code(code, vec![set("v", v), set("r", r)]);
    }
    analog.watch("v(led_a)", 1.0, Edge::Rising, HOST, LED_ON).unwrap();
    analog.watch("v(led_a)", 1.0, Edge::Falling, HOST, LED_OFF).unwrap();

    let image = Esp32Image::parse(&sample_esp32_bin_image()).expect("parse esp32 image");
    assert_eq!(image.kind(), Esp32ImageKind::EspBinary);

    let bin = Path::new(env!("CARGO_BIN_EXE_slabvolt-esp32-loopback"));
    let mut cmd = Command::new(bin);
    cmd.args(["--mode", "blinky", "--pin", "2", "--period-us", "500"]);
    let transport = ProcessTransport::spawn(cmd).expect("spawn sidecar");
    let client = SidecarClient::connect(transport, "esp32", None).expect("handshake");

    let mut soc = Esp32Soc::new(client);
    soc.load_image(image).expect("load esp32 image");
    let mut cpu = Esp32Engine::new("esp32", soc);
    cpu.link_pin(PinLink { pin: 2, target: 1 });

    let mut k = Kernel::new(SimTime::from_us(50));
    let cpu = k.add_engine(Box::new(cpu));
    let an = k.add_engine(Box::new(analog));
    assert_eq!(an.0, 1);

    let mut crossings = Vec::new();
    let mut on_current = Vec::new();
    let end = SimTime::from_us(2_600);
    loop {
        match k.run_until(end).expect("kernel run") {
            Stop::Host(ev) => {
                crossings.push((ev.at, ev.code));
                if ev.code == LED_ON {
                    k.add_breakpoint(ev.at.saturating_add(SimTime::from_us(100)));
                }
            }
            Stop::Breakpoint(_) => {
                let a = k.engine_as::<AnalogEngine>(an).unwrap();
                let i = (a.value("v(gpio2)").unwrap() - a.value("v(led_a)").unwrap()) / R_SERIES;
                on_current.push(i);
            }
            Stop::Reached(_) => break,
            other => panic!("unexpected stop {other:?}"),
        }
    }

    let soc = &k.engine_as::<Esp32Engine>(cpu).unwrap().soc;
    assert_eq!(soc.uart_text(), "slabvolt esp32 blinky\n");

    let gpio: Vec<_> = soc.pin_edges().iter().filter(|e| e.pin == 2).map(|e| e.at).collect();
    assert_eq!(crossings.len(), gpio.len(), "crossings {crossings:?}");
    for (n, &(at, code)) in crossings.iter().enumerate() {
        assert_eq!(code, if n % 2 == 0 { LED_ON } else { LED_OFF });
        let lag = at.0.checked_sub(gpio[n].0).expect("crossing must follow GPIO edge");
        assert!(lag < 1_000_000, "crossing {n} lags GPIO edge by {lag} ps");
    }
    let on: Vec<_> = crossings.iter().filter(|c| c.1 == LED_ON).map(|c| c.0.0).collect();
    assert!(on.len() >= 5, "expected at least 5 LED pulses, got {}", on.len());
    for w in on.windows(2) {
        assert!(
            (w[1] - w[0]).abs_diff(500_000_000) < 1_000_000,
            "period {} ps",
            w[1] - w[0]
        );
    }
    assert!(!on_current.is_empty());
    for i in on_current {
        assert!((3.0e-3..4.5e-3).contains(&i), "LED on-current {i} A");
    }
}

#[test]
fn gpio_input_event_reaches_sidecar_and_echoes_on_output_pin() {
    let bin = Path::new(env!("CARGO_BIN_EXE_slabvolt-esp32-loopback"));
    let mut cmd = Command::new(bin);
    cmd.args([
        "--mode",
        "blinky",
        "--pin",
        "2",
        "--period-us",
        "10000",
        "--echo-in",
        "4",
        "--echo-out",
        "5",
    ]);
    let transport = ProcessTransport::spawn(cmd).expect("spawn sidecar");
    let client = SidecarClient::connect(transport, "esp32", None).expect("handshake");
    let soc = Esp32Soc::new(client);
    let mut cpu = Esp32Engine::new("esp32", soc);
    cpu.link_input(4, false);
    cpu.link_pin(PinLink { pin: 5, target: HOST });

    let mut k = Kernel::new(SimTime::from_us(50));
    let cpu_id = k.add_engine(Box::new(cpu));
    k.schedule(SimTime::from_us(100), cpu_id.0, input_code(4, true));

    let mut saw_echo = None;
    loop {
        match k.run_until(SimTime::from_us(300)).expect("run") {
            Stop::Host(ev) => {
                if let Some((pin, out)) = decode_pin_code(ev.code)
                    && pin == 5
                {
                    saw_echo = Some((ev.at, out.level));
                }
            }
            Stop::Reached(_) => break,
            other => panic!("unexpected stop {other:?}"),
        }
    }
    assert_eq!(saw_echo, Some((SimTime::from_us(100), Some(true))));
}

#[test]
fn image_parser_accepts_esp32_and_rejects_riscv_or_garbage() {
    assert!(Esp32Image::parse(&sample_esp32_bin_image()).is_ok());

    // Valid Xtensa ELF32 header (e_machine = 94 / EM_XTENSA).
    let mut xtensa_elf = vec![0u8; 52];
    xtensa_elf[0..4].copy_from_slice(b"\x7fELF");
    xtensa_elf[4] = 1; // ELFCLASS32
    xtensa_elf[5] = 1; // ELFDATA2LSB
    xtensa_elf[18..20].copy_from_slice(&94u16.to_le_bytes());
    let parsed = Esp32Image::parse(&xtensa_elf).expect("xtensa elf");
    assert_eq!(parsed.kind(), Esp32ImageKind::XtensaElf);

    // RISC-V ELF32 (e_machine = 243) must be rejected.
    let mut riscv_elf = xtensa_elf.clone();
    riscv_elf[18..20].copy_from_slice(&243u16.to_le_bytes());
    let err = Esp32Image::parse(&riscv_elf).unwrap_err();
    assert!(matches!(err, Esp32Error::InvalidImage(_)));

    // Garbage bytes must be rejected.
    assert!(matches!(
        Esp32Image::parse(b"not firmware"),
        Err(Esp32Error::InvalidImage(_))
    ));
}
