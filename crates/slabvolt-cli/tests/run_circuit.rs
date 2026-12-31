//! End-to-end tests of `slabvolt run <file.circuit.toml>`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .current_dir(repo())
        .arg("run")
        .args(args)
        .output()
        .unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn blink_prints_its_uart_banner() {
    let o = run(&["circuits/demos/blink.circuit.toml", "--until", "3ms", "--uart"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("ohmforge blink 1 Hz"), "{out}");
}

#[test]
fn blink_writes_nets_and_probes_as_csv_and_vcd() {
    let dir = std::env::temp_dir().join(format!("slabvolt-run-circuit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("blink.csv");
    let vcd = dir.join("blink.vcd");
    let o = run(&[
        "circuits/demos/blink.circuit.toml",
        "--until",
        "1ms",
        "--step",
        "50us",
        "--out",
        csv.to_str().unwrap(),
        "--vcd",
        vcd.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let data = std::fs::read_to_string(&csv).unwrap();
    let mut lines = data.lines();
    assert_eq!(lines.next(), Some("time,v(gpio8),v(led_a),v(vdd),i(R1)"));
    let rows: Vec<Vec<f64>> = lines
        .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), 21);
    assert!((rows[20][0] - 1e-3).abs() < 1e-12, "{:?}", rows[20]);
    for r in &rows {
        assert!((r[3] - 3.3).abs() < 0.01, "rail {r:?}");
        assert!(r.iter().all(|v| v.is_finite()), "{r:?}");
    }
    let lit = rows.iter().any(|r| r[4] > 1e-3);
    assert!(lit, "the LED never turned on in 1 ms");
    assert!(std::fs::read_to_string(&vcd).unwrap().contains("$enddefinitions"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn rom_demo_runs_or_says_the_rom_is_missing() {
    let o = run(&["circuits/demos/fade.circuit.toml", "--until", "1ms", "--uart"]);
    if !o.status.success() && stderr(&o).contains("not bundled") {
        assert!(
            slabvolt_core::env::env_var("REQUIRE_ESP_ROM").is_none(),
            "OF_REQUIRE_ESP_ROM is set: {}",
            stderr(&o)
        );
        eprintln!("skipping: {}", stderr(&o));
        return;
    }
    assert!(o.status.success(), "{}", stderr(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("ohmforge esp-hal led fade"), "{out}");
}

#[test]
fn bad_options_and_files_fail() {
    let o = run(&["circuits/demos/blink.circuit.toml", "--until", "soon"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("not a time"), "{}", stderr(&o));
    let o = run(&["missing.circuit.toml"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("missing.circuit.toml"), "{}", stderr(&o));
}

/// `(header, rows)` of a CSV file.
fn csv(path: &Path) -> (String, Vec<Vec<f64>>) {
    let data = std::fs::read_to_string(path).unwrap();
    let mut lines = data.lines();
    let header = lines.next().unwrap().to_owned();
    let rows = lines
        .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
        .collect();
    (header, rows)
}

#[test]
fn log_writes_the_probes_as_csv_and_vcd_equal_to_the_solver_trace() {
    let dir = std::env::temp_dir().join(format!("slabvolt-run-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let all = dir.join("blink-all.csv");
    let log = dir.join("blink-log.csv");
    let vcd = dir.join("blink-log.vcd");
    for target in [&log, &vcd] {
        let o = run(&[
            "circuits/demos/blink.circuit.toml",
            "--until",
            "1ms",
            "--step",
            "50us",
            "--out",
            all.to_str().unwrap(),
            "--log",
            target.to_str().unwrap(),
        ]);
        assert!(o.status.success(), "{}", stderr(&o));
    }
    let (header, rows) = csv(&log);
    // The instruments (XMM1, XSC1) read the `LED current` probe, so it is the one column.
    assert_eq!(header, "time,LED current");
    let (all_header, all_rows) = csv(&all);
    assert_eq!(all_header.split(',').next_back(), Some("i(R1)"));
    assert_eq!(rows.len(), all_rows.len());
    for (r, a) in rows.iter().zip(&all_rows) {
        assert_eq!(r[0].to_bits(), a[0].to_bits(), "same sample times");
        let (led, probe) = (r[1], *a.last().unwrap());
        // Both columns are the reported (ringing-free) terminal current of
        // R1: `--log` through the LED-current probe, `--out`'s `i(R1)`
        // through the same `session.sample`. PARITY: max(1 nA, 1 ppm).
        assert!(
            (led - probe).abs() <= 1e-9_f64.max(1e-6 * probe.abs()),
            "{led} vs {probe}"
        );
    }
    assert!(
        rows.iter().any(|r| r[1] > 1e-3),
        "the LED is lit at some point: {rows:?}"
    );
    let v = std::fs::read_to_string(&vcd).unwrap();
    assert!(v.contains("$var real 64") && v.contains("LED"), "{v}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn log_needs_a_csv_or_vcd_file() {
    let o = run(&["circuits/demos/blink.circuit.toml", "--log", "out.txt"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains(".csv, .vcd, .fst or .raw"), "{}", stderr(&o));
}

/// A Fluke 87V on a 10 kOhm/10 kOhm divider at 3.3 V (0.1 Ohm PSU) loads it with 10 MOhm (E5f).
#[test]
fn a_real_meter_loads_the_logged_circuit() {
    let dir = std::env::temp_dir().join(format!("slabvolt-run-e5f-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("divider.circuit.toml");
    std::fs::write(
        &file,
        r#"format = 1

[circuit]
name = "Divider"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 10000 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 10000 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "mid"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R2.2", "PSU.-"]

[[instrument]]
ref = "XMM1"
kind = "multimeter"
profile = "fluke.87v"
mode = "dc_v"
probes = ["v(mid)"]
"#,
    )
    .unwrap();
    let csv = dir.join("divider.csv");
    let o = run(&[
        file.to_str().unwrap(),
        "--until",
        "1ms",
        "--step",
        "500us",
        "--log",
        csv.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let data = std::fs::read_to_string(&csv).unwrap();
    let mut lines = data.lines();
    assert_eq!(lines.next(), Some("time,v(mid)"));
    let last: Vec<f64> = lines
        .next_back()
        .unwrap()
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    let low = 10e3 * 10e6 / (10e3 + 10e6);
    let want = 3.3 * low / (10e3 + 0.1 + low);
    assert!((last[1] - want).abs() <= 1e-6 * want, "{last:?} vs {want}");
}

/// A Saleae Logic 8 on a 9 kOhm/11 kOhm divider pin logs `d(R2.1)` as a 1-bit wire (E5g).
#[test]
fn a_logic_analyser_logs_digital_wires() {
    let dir = std::env::temp_dir().join(format!("slabvolt-run-e5g-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("logic.circuit.toml");
    std::fs::write(
        &file,
        r#"format = 1

[circuit]
name = "Logic"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 9000 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 11000 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "mid"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R2.2", "PSU.-"]

[[instrument]]
ref = "XLA1"
kind = "logic"
profile = "saleae.logic8"
probes = ["d(R2.1)", "d(PSU.-)"]
"#,
    )
    .unwrap();
    for (name, check) in [("logic.csv", false), ("logic.vcd", true)] {
        let out = dir.join(name);
        let o = run(&[
            file.to_str().unwrap(),
            "--until",
            "1ms",
            "--step",
            "250us",
            "--log",
            out.to_str().unwrap(),
        ]);
        assert!(o.status.success(), "{}", stderr(&o));
        let data = std::fs::read_to_string(&out).unwrap();
        if check {
            assert!(data.contains("$var wire 1 ! d_R2_1 $end"), "{data}");
            assert!(data.contains("\n1!\n") && data.contains("\n0\"\n"), "{data}");
        } else {
            let mut lines = data.lines();
            assert_eq!(lines.next(), Some("time,d(R2.1),d(PSU.-)"));
            for l in lines {
                let v: Vec<f64> = l.split(',').map(|x| x.parse().unwrap()).collect();
                assert_eq!((v[1], v[2]), (1.0, 0.0), "{l}");
            }
        }
    }
}

#[test]
fn a_uart_console_decodes_its_tx_pin() {
    // An idle-high line (the divider's mid point) decodes to no bytes and no
    // framing errors; the console line is printed under --uart.
    let dir = std::env::temp_dir().join(format!("slabvolt-run-uart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("uart.circuit.toml");
    std::fs::write(
        &file,
        r#"format = 1

[circuit]
name = "Uart"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 9000 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 11000 }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "mid"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R2.2", "PSU.-"]

[[instrument]]
ref = "XU1"
kind = "uart"
probes = ["d(R2.1)"]
params = { baud = 115200 }
"#,
    )
    .unwrap();
    let o = run(&[file.to_str().unwrap(), "--until", "200us", "--uart"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.lines().any(|l| l == "XU1 (d(R2.1) at 115200 baud, 8N1):"), "{out}");
    assert!(!stderr(&o).contains("framing"), "{}", stderr(&o));
}

#[test]
fn the_uart_console_on_u0txd_matches_the_chips_serial_output() {
    // The blink demo with GPIO21 (U0TXD) wired to a 100 kΩ pull-down and
    // a UART console on it at the reset baud: XTAL 40 MHz / (SCLK_DIV_NUM 1
    // + 1) / CLKDIV 694 = 28 818 Bd (ESP32-C3 TRM v1.4, Registers 26.18 and
    // 26.7); the bare-metal blinky leaves UART0 unconfigured.
    // Firmware paths are relative to the circuit file, so the file goes
    // under the workspace (cargo's per-test scratch directory).
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("u0txd");
    std::fs::create_dir_all(&dir).unwrap();
    let Ok(rel) = dir
        .canonicalize()
        .unwrap()
        .strip_prefix(&root)
        .map(|r| r.components().count())
    else {
        eprintln!("skipped: the target directory is outside the workspace");
        return;
    };
    let elf = format!("{}firmware/esp32c3-blink-1hz/blink_1hz.elf", "../".repeat(rel));
    let demo = std::fs::read_to_string(root.join("circuits/demos/blink.circuit.toml")).unwrap();
    let text =
        demo.replace(
            "\"../../firmware/esp32c3-blink-1hz/blink_1hz.elf\"",
            &format!("\"{elf}\""),
        )
        .replace(
            "pins = [\"U1.GND\", \"D1.K\", \"PSU.-\", \"GND.1\"]",
            "pins = [\"U1.GND\", \"D1.K\", \"PSU.-\", \"GND.1\", \"RTX.2\"]",
        ) + r#"
[[component]]
ref = "RTX"
part = "generic.resistor"
params = { resistance = 100000 }

[[net]]
name = "tx"
pins = ["U1.GPIO21", "RTX.1"]

[[instrument]]
ref = "XU1"
kind = "uart"
probes = ["d(U1.GPIO21)"]
params = { baud = 28818 }
"#;
    let file = dir.join("blink-tx.circuit.toml");
    std::fs::write(&file, text).unwrap();
    // 16 frames of 10 bits at 28.8 kBd: 5.6 ms.
    let o = run(&[file.to_str().unwrap(), "--until", "7ms", "--step", "1ms", "--uart"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    let header = "XU1 (d(U1.GPIO21) at 28818 baud, 8N1):\n";
    let rest = out
        .split_once(header)
        .map(|(_, r)| r)
        .unwrap_or_else(|| panic!("{out}"));
    // The console's text, then the chip's own UART0 log: the same bytes.
    assert!(rest.contains("ohmforge blink 1 Hz"), "{rest:?}");
    let (decoded, chip) = rest.split_at(rest.len() / 2);
    assert_eq!(decoded, chip, "{rest:?}");
    assert!(!stderr(&o).contains("framing"), "{}", stderr(&o));
}

/// A circuit file can place the L293D, the 74HC gates and the FA-130
/// (their models are registered), and leaves unused outputs as no-connect
/// pins (`nc`) instead of terminating them: L293D channels 1 and 2 drive the
/// motor forward, channels 3 and 4 and all six HC04 outputs stay open.
#[test]
fn half_h_cmos_gate_and_motor_parts_run_with_no_connect_pins() {
    let dir = std::env::temp_dir().join(format!("slabvolt-nc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("motor.circuit.toml");
    std::fs::write(
        &file,
        r#"format = 1

[circuit]
name = "nc"
ground = "gnd"

[sim]
max_step = 0.0001

[[component]]
ref = "PSU"
part = "bench.psu"
params = { current_limit = 1.0, on = true, series_r = 0.1, volts = 5 }

[[component]]
ref = "U1"
part = "ti.l293dne"
nc = ["3Y", "4Y"]

[[component]]
ref = "U2"
part = "ti.sn74hc04n"
nc = ["1Y", "2Y", "3Y", "4Y", "5Y", "6Y"]

[[component]]
ref = "M1"
part = "mabuchi.fa-130ra-2270"

[[net]]
name = "vcc"
kind = "power"
pins = ["PSU.+", "U1.VCC1", "U1.VCC2", "U1.1,2EN", "U1.1A", "U2.VCC"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "U1.GND4", "U1.GND5", "U1.GND12", "U1.GND13", "U1.2A", "U1.3,4EN", "U1.3A", "U1.4A", "U2.GND", "U2.1A", "U2.2A", "U2.3A", "U2.4A", "U2.5A", "U2.6A"]

[[net]]
name = "mp"
pins = ["U1.1Y", "M1.+"]

[[net]]
name = "mn"
pins = ["U1.2Y", "M1.-"]

[[probe]]
name = "Motor"
signal = "i(M1)"
"#,
    )
    .unwrap();
    let csv = dir.join("motor.csv");
    let o = run(&[
        file.to_str().unwrap(),
        "--until",
        "20ms",
        "--step",
        "1ms",
        "--out",
        csv.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let data = std::fs::read_to_string(&csv).unwrap();
    let mut lines = data.lines();
    let head: Vec<&str> = lines.next().unwrap().split(',').collect();
    let col = |name: &str| {
        head.iter()
            .position(|h| *h == name)
            .unwrap_or_else(|| panic!("{name}: {head:?}"))
    };
    let (mp, mn, im) = (col("v(mp)"), col("v(mn)"), col("i(M1)"));
    let last: Vec<f64> = lines.last().unwrap().split(',').map(|v| v.parse().unwrap()).collect();
    // The datasheet drops (about 1.4 V high, 1.2 V low) leave the motor
    // roughly 2.4 V, forward.
    let vm = last[mp] - last[mn];
    assert!((1.8..3.2).contains(&vm), "motor {vm} V: {last:?}");
    assert!(last[im] > 0.05, "motor current {}", last[im]);
    std::fs::remove_dir_all(&dir).ok();
}

/// `--parts` more than once: the folders merge, and a part id in two of
/// them is an error naming both files.
#[test]
fn parts_folders_merge_and_a_repeated_id_fails() {
    let split = [
        "--parts",
        "parts/mcu",
        "--parts",
        "parts/passives",
        "--parts",
        "parts/leds",
        "--parts",
        "parts/bench",
    ];
    let mut args = vec!["circuits/demos/blink.circuit.toml", "--until", "1ms", "--step", "100us"];
    args.extend(split);
    let o = run(&args);
    assert!(o.status.success(), "{}", stderr(&o));

    let dup = std::env::temp_dir().join(format!("slabvolt-run-dup-parts-{}", std::process::id()));
    std::fs::create_dir_all(dup.join("resistor")).unwrap();
    std::fs::copy(
        repo().join("parts/passives/resistor/part.toml"),
        dup.join("resistor/part.toml"),
    )
    .unwrap();
    let o = run(&[
        "circuits/demos/blink.circuit.toml",
        "--parts",
        "parts",
        "--parts",
        dup.to_str().unwrap(),
    ]);
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("part id 'generic.resistor' is declared twice"),
        "{}",
        stderr(&o)
    );
    std::fs::remove_dir_all(&dup).ok();
}

#[test]
fn relay_and_servo_circuit_runs_headless() {
    let dir = std::env::temp_dir().join(format!("slabvolt-electromech-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("electromech.circuit.toml");
    std::fs::write(
        &file,
        r#"format = 1
[circuit]
name = "Relay and servo bench"
ground = "gnd"

[sim]
quantum_us = 200
max_step = 50e-6

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 5.0
current_limit = 2.0

[[component]]
ref = "K1"
part = "omron.g5le-1-5vdc"

[[component]]
ref = "RNO"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[component]]
ref = "RNC"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[component]]
ref = "SRV1"
part = "emax.es9051"

[[net]]
name = "v5"
kind = "power"
pins = ["PSU.+", "K1.COIL+", "K1.COM", "SRV1.VCC"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "K1.COIL-", "RNO.2", "RNC.2", "SRV1.GND", "SRV1.SIG"]

[[net]]
name = "no"
pins = ["K1.NO", "RNO.1"]

[[net]]
name = "nc"
pins = ["K1.NC", "RNC.1"]

[[probe]]
name = "NO voltage"
signal = "v(no)"
"#,
    )
    .unwrap();
    let csv = dir.join("out.csv");
    let o = run(&[
        file.to_str().unwrap(),
        "--until",
        "2ms",
        "--step",
        "1ms",
        "--out",
        csv.to_str().unwrap(),
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let data = std::fs::read_to_string(&csv).unwrap();
    let mut lines = data.lines();
    let head: Vec<&str> = lines.next().unwrap().split(',').collect();
    let no_col = head.iter().position(|h| *h == "v(no)").unwrap();
    let nc_col = head.iter().position(|h| *h == "v(nc)").unwrap();
    let last: Vec<f64> = lines.last().unwrap().split(',').map(|v| v.parse().unwrap()).collect();
    assert!(last[no_col] > 4.9, "relay NO should be closed at 5 V DC: {last:?}");
    assert!(last[nc_col] < 0.1, "relay NC should be open at 5 V DC: {last:?}");
}

#[test]
fn run_prints_a_component_stress_summary() {
    let o = run(&["circuits/demos/blink.circuit.toml", "--until", "3ms"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("stress summary:"), "{err}");
    assert!(err.contains("D1") && err.contains("normal"), "{err}");
}
