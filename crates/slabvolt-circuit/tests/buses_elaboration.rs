#![cfg(feature = "engine")]
//! Integration tests for `[[bus]]` `level` elaboration in `slabvolt-circuit`.

use std::path::Path;
use std::sync::Arc;

use slabvolt_circuit::build::{BusLevel, build, build_engine};
use slabvolt_circuit::library::{PartsIndex, Resolver};
use slabvolt_circuit::parse;
use slabvolt_components::Corner;
use slabvolt_components::analog::{Env, Library};
use slabvolt_engine::Registry;

fn parts_and_registry() -> (PartsIndex, Registry) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts");
    let parts = PartsIndex::new(
        slabvolt_parts::load_dir(&dir)
            .expect("parts dir")
            .into_iter()
            .map(|(_, p)| p),
    );
    let lib = Arc::new(Library::load_dir(&dir).expect("analog library"));
    let mut reg = Registry::new();
    slabvolt_soc_esp32c3::register_all(&mut reg, lib, Corner::Typical, Env::default());
    (parts, reg)
}

struct NoFirmware;
impl Resolver for NoFirmware {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        Err(format!("unexpected firmware read: {path}"))
    }
}

#[test]
fn bus_level_defaults_to_transaction_and_honors_pin() {
    let (parts, reg) = parts_and_registry();
    let src = r#"
format = 1

[circuit]
name = "bus-levels"
ground = "gnd"

[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 4700 }

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 4700 }

[[component]]
ref = "U2"
part = "tdk.mpu6050"

[[net]]
name = "3v3"
pins = ["V1.+", "R1.1", "R2.1", "U2.VCC"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "U2.GND", "U2.AD0"]

[[net]]
name = "sda"
pins = ["R1.2", "U2.SDA"]

[[net]]
name = "scl"
pins = ["R2.2", "U2.SCL"]

[[bus]]
name = "i2c_default"
kind = "i2c"
nets = { sda = "sda", scl = "scl" }

[[bus]]
name = "i2c_pin"
kind = "i2c"
level = "pin"
nets = { sda = "sda", scl = "scl" }
"#;
    let file = parse(src).expect("parse circuit");
    let built = build(src, &file, &parts, &reg, &NoFirmware).expect("build circuit");
    assert_eq!(built.buses.len(), 2);
    assert_eq!(built.buses[0].name, "i2c_default");
    assert_eq!(built.buses[0].level, BusLevel::Transaction);
    assert_eq!(built.buses[1].name, "i2c_pin");
    assert_eq!(built.buses[1].level, BusLevel::Pin);
    assert!(built.buses[1].components.contains(&"U2".to_owned()));
}

#[test]
fn invalid_bus_role_is_rejected_with_clear_error() {
    let (parts, reg) = parts_and_registry();
    let src = r#"
format = 1

[circuit]
name = "bad-bus-role"
ground = "gnd"

[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 1000 }

[[net]]
name = "3v3"
pins = ["V1.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2"]

[[bus]]
name = "i2c0"
kind = "i2c"
nets = { bogus = "3v3" }
"#;
    let file = parse(src).expect("parse circuit");
    let err = build_engine(src, &file, &parts, &reg, &NoFirmware)
        .err()
        .expect("should reject unknown role");
    let msg = err.to_string();
    assert!(msg.contains("i2c0"), "error should name bus: {msg}");
    assert!(msg.contains("bogus"), "error should name role: {msg}");
}

#[test]
fn pin_level_bus_net_with_single_component_names_component() {
    let (parts, reg) = parts_and_registry();
    let src = r#"
format = 1

[circuit]
name = "single-component-bus"
ground = "gnd"

[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 3.3 }

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 1000 }

[[component]]
ref = "U2"
part = "generic.sd-card-spi"

[[net]]
name = "3v3"
pins = ["V1.+", "R1.1", "U2.VCC"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2", "U2.GND"]

[[net]]
name = "sck"
pins = ["U2.SCK"]

[[net]]
name = "mosi"
pins = ["U2.MOSI"]

[[net]]
name = "miso"
pins = ["U2.MISO"]

[[net]]
name = "cs"
pins = ["U2.CS"]

[[bus]]
name = "spi2"
kind = "spi"
level = "pin"
nets = { sck = "sck", mosi = "mosi", miso = "miso", cs = "cs" }
"#;
    let file = parse(src).expect("parse circuit");
    let err = build_engine(src, &file, &parts, &reg, &NoFirmware)
        .err()
        .expect("should reject single-component pin-level bus net");
    let msg = err.to_string();
    assert!(msg.contains("spi2"), "error should name bus: {msg}");
    assert!(msg.contains("U2"), "error should name the sole component U2: {msg}");
}
