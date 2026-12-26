//! `[[bus]]` naming and per-bus fidelity level (`transaction` | `pin`) tests (roadmap B2).

use slabvolt_circuit_format::{DEFAULT_BUS_LEVEL, diagnostics, parse, same_content, save};

#[test]
fn parses_and_round_trips_named_buses_with_levels() {
    let src = r#"format = 1

[circuit]
name = "i2c-bench"
ground = "gnd"

[[net]]
name = "gnd"
kind = "ground"
pins = []

[[net]]
name = "sda"
pins = []

[[net]]
name = "scl"
pins = []

[[bus]]
name = "i2c0"
kind = "i2c"
level = "pin"
nets = { scl = "scl", sda = "sda" }

[[bus]]
name = "spi2"
kind = "spi"
"#;
    let file = parse(src).expect("valid circuit with buses");
    assert_eq!(file.buses.len(), 2);
    let i2c0 = file.bus("i2c0").expect("i2c0 bus");
    assert_eq!(i2c0.kind(), "i2c");
    assert_eq!(i2c0.level(), "pin");
    assert_eq!(i2c0.nets.get("sda").map(|s| s.get_ref().as_str()), Some("sda"));
    let spi2 = file.bus("spi2").expect("spi2 bus");
    assert_eq!(spi2.kind(), "spi");
    assert_eq!(spi2.level(), DEFAULT_BUS_LEVEL);

    let saved = save(&file);
    let reparsed = parse(&saved).expect("saved file parses");
    assert!(same_content(&file, &reparsed));
    assert_eq!(save(&reparsed), saved);
}

#[test]
fn rejects_invalid_bus_kind_level_duplicate_and_unknown_net() {
    let bad = r#"format = 1

[circuit]
name = "bad-buses"

[[net]]
name = "sda"
pins = []

[[bus]]
name = "b1"
kind = "i2c"
level = "pin"
nets = { sda = "sda", scl = "missing_net" }

[[bus]]
name = "b1"
kind = "lin"
level = "fast"
"#;
    let file = slabvolt_circuit_format::parse_unchecked(bad).expect("toml syntax ok");
    let diags = diagnostics(bad, &file);
    assert!(diags.iter().any(|e| e.message.contains("missing_net")), "{diags:?}");
    assert!(diags.iter().any(|e| e.message.contains("duplicate bus")), "{diags:?}");
    assert!(
        diags.iter().any(|e| e.message.contains("unknown bus kind")),
        "{diags:?}"
    );
    assert!(
        diags.iter().any(|e| e.message.contains("unknown bus level")),
        "{diags:?}"
    );
}
