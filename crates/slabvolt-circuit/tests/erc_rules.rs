//! Integration tests for the shared ERC engine (`slabvolt_circuit::erc`, #136).

use std::collections::BTreeMap;
use std::path::Path;

use slabvolt_circuit::erc::{
    CheckSeverity, OperatingPoint, format_json_report, run_checks_with_op, run_checks_with_parts,
};
use slabvolt_circuit::parse;
use slabvolt_parts::{PartFile, load_dir};

fn official_parts() -> BTreeMap<String, PartFile> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    load_dir(&dir)
        .expect("load official parts")
        .into_iter()
        .map(|(_, p)| (p.part.id.clone(), p))
        .collect()
}

#[test]
fn shorted_power_rails_flags_two_psus_on_same_net() {
    let src = r#"
format = 1
[circuit]
name = "Shorted rails"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "V2"
part = "bench.psu"
params = { volts = 5.0 }
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "V2.+"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "V2.-"]
"#;
    let file = parse(src).expect("parse");
    let findings = run_checks_with_parts(&file, &official_parts(), None);
    let f = findings
        .iter()
        .find(|f| f.id == "erc.shorted_power_rails")
        .expect("expected erc.shorted_power_rails");
    assert_eq!(f.severity, CheckSeverity::Error);
    assert!(
        f.components.iter().any(|c| c == "V1") && f.components.iter().any(|c| c == "V2"),
        "{f:?}"
    );
}

#[test]
fn logic_level_mismatch_flags_3v3_mcu_driving_5v_74hc08() {
    let src = r#"
format = 1
[circuit]
name = "Logic level mismatch"
ground = "gnd"
[[component]]
ref = "V3"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "V5"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "U1"
part = "espressif.esp32-c3"
[[component]]
ref = "U2"
part = "ti.sn74hc08n"
nc = ["2A", "2B", "2Y", "3A", "3B", "3Y", "4A", "4B", "4Y", "1Y"]
[[component]]
ref = "C1"
part = "generic.capacitor-mlcc"
params = { capacitance = 100e-9 }
[[net]]
name = "v3v3"
kind = "power"
pins = ["V3.+", "U1.3V3"]
[[net]]
name = "v5"
kind = "power"
pins = ["V5.+", "U2.VCC", "C1.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V3.-", "V5.-", "U1.GND", "U2.GND", "C1.2", "U2.1B"]
[[net]]
name = "sig"
kind = "signal"
pins = ["U1.GPIO8", "U2.1A"]
"#;
    let file = parse(src).expect("parse");
    let findings = run_checks_with_parts(&file, &official_parts(), None);
    let f = findings
        .iter()
        .find(|f| f.id == "erc.logic_level_mismatch")
        .expect("expected erc.logic_level_mismatch");
    assert_eq!(f.severity, CheckSeverity::Warning);
    assert!(
        f.components.iter().any(|c| c == "U1") && f.components.iter().any(|c| c == "U2"),
        "{f:?}"
    );
    assert!(f.citation.is_some(), "expected citation on logic mismatch: {f:?}");
}

#[test]
fn gpio_overvoltage_flags_5v_output_into_esp32c3_gpio() {
    let src = r#"
format = 1
[circuit]
name = "5V into 3.3V GPIO"
ground = "gnd"
[[component]]
ref = "V3"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "V5"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "U1"
part = "espressif.esp32-c3"
[[component]]
ref = "U2"
part = "ti.sn74hc08n"
nc = ["2A", "2B", "2Y", "3A", "3B", "3Y", "4A", "4B", "4Y"]
[[component]]
ref = "C1"
part = "generic.capacitor-mlcc"
params = { capacitance = 100e-9 }
[[net]]
name = "v3v3"
kind = "power"
pins = ["V3.+", "U1.3V3"]
[[net]]
name = "v5"
kind = "power"
pins = ["V5.+", "U2.VCC", "U2.1A", "U2.1B", "C1.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V3.-", "V5.-", "U1.GND", "U2.GND", "C1.2"]
[[net]]
name = "sig"
kind = "signal"
pins = ["U2.1Y", "U1.GPIO4"]
"#;
    let file = parse(src).expect("parse");
    let findings = run_checks_with_parts(&file, &official_parts(), None);
    let f = findings
        .iter()
        .find(|f| f.id == "erc.gpio_overvoltage")
        .expect("expected erc.gpio_overvoltage");
    assert_eq!(f.severity, CheckSeverity::Error);
    assert!(f.components.iter().any(|c| c == "U1"), "{f:?}");
    assert!(f.citation.is_some(), "expected citation on gpio overvoltage: {f:?}");
}

#[test]
fn missing_decoupling_warns_without_cap_and_clears_with_100nf() {
    let base = r#"
format = 1
[circuit]
name = "Decoupling"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "U1"
part = "ti.sn74hc08n"
nc = ["1A", "1B", "1Y", "2A", "2B", "2Y", "3A", "3B", "3Y", "4A", "4B", "4Y"]
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "U1.VCC"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "U1.GND"]
"#;
    let f_no_cap = parse(base).expect("parse");
    let parts = official_parts();
    let findings = run_checks_with_parts(&f_no_cap, &parts, None);
    let f = findings
        .iter()
        .find(|f| f.id == "erc.missing_decoupling")
        .expect("expected erc.missing_decoupling");
    assert_eq!(f.severity, CheckSeverity::Warning);
    assert!(f.components.iter().any(|c| c == "U1"));
    assert!(f.citation.is_some());

    let with_cap = r#"
format = 1
[circuit]
name = "Decoupling ok"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "U1"
part = "ti.sn74hc08n"
nc = ["1A", "1B", "1Y", "2A", "2B", "2Y", "3A", "3B", "3Y", "4A", "4B", "4Y"]
[[component]]
ref = "C1"
part = "generic.capacitor-mlcc"
params = { capacitance = 100e-9 }
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "U1.VCC", "C1.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "U1.GND", "C1.2"]
"#;
    let f_ok = parse(with_cap).expect("parse");
    let findings_ok = run_checks_with_parts(&f_ok, &parts, None);
    assert!(
        !findings_ok.iter().any(|f| f.id == "erc.missing_decoupling"),
        "{findings_ok:?}"
    );
}

#[test]
fn i2c_pullup_flags_missing_and_excessive_rise_time_and_accepts_4k7() {
    let missing = r#"
format = 1
[circuit]
name = "I2C no pullups"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "U1"
part = "espressif.esp32-c3"
[[component]]
ref = "U2"
part = "tdk.mpu6050"
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "U1.3V3", "U2.VCC"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "U1.GND", "U2.GND", "U2.AD0"]
[[net]]
name = "sda"
kind = "signal"
pins = ["U1.GPIO6", "U2.SDA"]
[[net]]
name = "scl"
kind = "signal"
pins = ["U1.GPIO7", "U2.SCL"]
[[bus]]
name = "i2c0"
kind = "i2c"
level = "pin"
nets = { scl = "scl", sda = "sda" }
"#;
    let parts = official_parts();
    let findings = run_checks_with_parts(&parse(missing).unwrap(), &parts, None);
    let i2c_missing: Vec<_> = findings.iter().filter(|f| f.id == "erc.i2c_pullup").collect();
    assert_eq!(
        i2c_missing.len(),
        2,
        "expected missing pull-up on both SDA and SCL: {i2c_missing:?}"
    );

    // With 4.7k pull-ups -> clean
    let i2c_ok = include_str!("../../../circuits/buses/i2c-mpu6050.circuit.toml");
    let ok_findings = run_checks_with_parts(&parse(i2c_ok).unwrap(), &parts, None);
    assert!(
        !ok_findings.iter().any(|f| f.id == "erc.i2c_pullup"),
        "4.7k pull-ups should be clean: {ok_findings:?}"
    );

    // With 100k pull-ups -> rise time exceeds UM10204 Standard-mode 1000 ns limit
    let i2c_slow = i2c_ok.replace("resistance = 4700", "resistance = 100000");
    let slow_findings = run_checks_with_parts(&parse(&i2c_slow).unwrap(), &parts, None);
    let slow: Vec<_> = slow_findings.iter().filter(|f| f.id == "erc.i2c_pullup").collect();
    assert_eq!(slow.len(), 2, "expected rise-time warning on SDA and SCL: {slow:?}");
    assert!(
        slow[0].citation.as_deref().unwrap_or("").contains("UM10204"),
        "{slow:?}"
    );
}

#[test]
fn reversed_polarity_and_over_current_fire_from_operating_point() {
    let src = r#"
format = 1
[circuit]
name = "Operating point checks"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "C1"
part = "nichicon.uvr1e101mdd"
[[component]]
ref = "D1"
part = "generic.led-red-0603"
[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 68 }
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "C1.2", "R1.1"]
[[net]]
name = "led_a"
kind = "signal"
pins = ["R1.2", "D1.A"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "C1.1", "D1.K"]
"#;
    let file = parse(src).expect("parse");
    let parts = official_parts();
    let op = OperatingPoint::from_slices(
        &[("vcc".into(), 5.0), ("led_a".into(), 2.1), ("gnd".into(), 0.0)],
        // red-0603 pins: [K, A] -> current into K = -0.045 A, into A = +0.045 A (> 30 mA if_max)
        &[("D1".into(), vec![-0.045, 0.045])],
    );
    let findings = run_checks_with_op(&file, &parts, None, Some(&op));
    let rev = findings
        .iter()
        .find(|f| f.id == "erc.reversed_polarity")
        .expect("expected erc.reversed_polarity");
    assert_eq!(rev.severity, CheckSeverity::Error);
    assert!(rev.components.iter().any(|c| c == "C1"), "{rev:?}");

    let oc = findings
        .iter()
        .find(|f| f.id == "erc.over_current")
        .expect("expected erc.over_current");
    assert_eq!(oc.severity, CheckSeverity::Error);
    assert!(oc.components.iter().any(|c| c == "D1"), "{oc:?}");
    assert!(oc.citation.is_some(), "expected citation on over_current: {oc:?}");

    let json = format_json_report(&[("test.circuit.toml", &findings)]);
    assert!(json.contains("erc.reversed_polarity"), "{json}");
    assert!(json.contains("erc.over_current"), "{json}");
}

#[test]
fn regulator_vout_shorted_to_psu_and_missing_22uf_decoupling_are_flagged() {
    let src = r#"
format = 1
[circuit]
name = "Regulator checks"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "V2"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "U1"
part = "ams.ams1117-3.3"
[[net]]
name = "vin"
kind = "power"
pins = ["V1.+", "U1.VIN"]
[[net]]
name = "v3v3"
kind = "power"
pins = ["U1.VOUT", "V2.+"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "V2.-", "U1.GND"]
"#;
    let file = parse(src).expect("parse");
    let findings = run_checks_with_parts(&file, &official_parts(), None);
    assert!(
        findings.iter().any(|f| f.id == "erc.shorted_power_rails"),
        "{findings:?}"
    );
    let dec = findings
        .iter()
        .find(|f| f.id == "erc.missing_decoupling")
        .expect("expected erc.missing_decoupling");
    assert!(
        dec.message.contains("22 uF") && !dec.message.contains("uF uF"),
        "{}",
        dec.message
    );
}

#[test]
fn bme280_breakout_internal_pullups_satisfy_i2c_pullup_check() {
    let src = r#"
format = 1
[circuit]
name = "BME280 breakout"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "U1"
part = "espressif.esp32-c3"
[[component]]
ref = "U2"
part = "bosch.bme280"
[[net]]
name = "v3v3"
kind = "power"
pins = ["V1.+", "U1.3V3", "U2.VDD"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "U1.GND", "U2.GND"]
[[net]]
name = "sda"
kind = "signal"
pins = ["U1.GPIO6", "U2.SDA"]
[[net]]
name = "scl"
kind = "signal"
pins = ["U1.GPIO7", "U2.SCL"]
[[bus]]
name = "i2c0"
kind = "i2c"
level = "pin"
nets = { scl = "scl", sda = "sda" }
"#;
    let file = parse(src).expect("parse");
    let findings = run_checks_with_parts(&file, &official_parts(), None);
    assert!(!findings.iter().any(|f| f.id == "erc.i2c_pullup"), "{findings:?}");
}

#[test]
fn over_power_fires_from_operating_point_and_skips_pending_limits() {
    let mut parts = official_parts();
    let custom = slabvolt_parts::parse_part(
        r#"
format = 1
[part]
id = "test.load"
name = "Test Load"
category = "passive/resistor"
datasheet = "https://example.invalid/load.pdf"
model = "rust:resistor"
verification = "datasheet"
api = 1
capabilities = ["rust.model"]
[[pin]]
number = "1"
name = "1"
kind = "passive"
[[pin]]
number = "2"
name = "2"
kind = "passive"
[interface.limits]
p_max = { value = 0.25, unit = "W", source = { document = "Load DS", clause = "Table 1" } }
[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#,
    )
    .expect("parse custom");
    parts.insert("test.load".into(), custom);
    let src = r#"
format = 1
[circuit]
name = "Over power"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "R1"
part = "test.load"
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2"]
"#;
    let file = parse(src).expect("parse");
    let op = OperatingPoint::from_slices(
        &[("vcc".into(), 5.0), ("gnd".into(), 0.0)],
        // 5V * 0.1A = 0.5W > 0.25W p_max
        &[("R1".into(), vec![0.1, -0.1])],
    );
    let findings = run_checks_with_op(&file, &parts, None, Some(&op));
    let opw = findings
        .iter()
        .find(|f| f.id == "erc.over_power")
        .expect("expected erc.over_power");
    assert_eq!(opw.severity, CheckSeverity::Error);
    assert!(opw.citation.is_some());

    // Marking p_max pending must produce zero over_power findings
    parts
        .get_mut("test.load")
        .unwrap()
        .interface
        .as_mut()
        .unwrap()
        .limits
        .as_mut()
        .unwrap()
        .p_max
        .as_mut()
        .unwrap()
        .pending = true;
    let findings_pending = run_checks_with_op(&file, &parts, None, Some(&op));
    assert!(
        !findings_pending.iter().any(|f| f.id == "erc.over_power"),
        "{findings_pending:?}"
    );
}
