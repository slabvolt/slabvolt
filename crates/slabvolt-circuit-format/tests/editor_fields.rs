//! Tests for E1 additive format-1 fields: `rot`, `power` symbols + `net`,
//! `[[label]]`, `label_hidden`, and `groups`.

use slabvolt_circuit_format::{LabelKind, diagnostics, parse, same_content, save};

#[test]
fn canonical_round_trip_all_editor_fields() {
    let src = r#"format = 1

[circuit]
name = "Editor E1 fields"
ground = "gnd"

[[component]]
ref = "R1"
part = "passive.resistor"
at = [80, 48]
rot = 90
params = { resistance = 330 }

[component.schematic]
groups = ["power", "led"]
body = [-4, -12, 4, 12]
pins = [
  { pin = "1", at = [0, -16], dir = "N" },
  { pin = "2", at = [0, 16], dir = "S" },
]

[[symbol]]
ref = "GND1"
kind = "ground"
at = [80, 96]
groups = ["power"]
body = [-8, 0, 8, 8]
pins = [
  { pin = "1", at = [0, 0], dir = "N" },
]

[[symbol]]
ref = "PWR1"
kind = "power"
net = "vdd"
at = [80, 16]
rot = 180
groups = ["power"]
body = [-8, -8, 8, 0]
pins = [
  { pin = "1", at = [0, 0], dir = "S" },
]

[[net]]
name = "gnd"
kind = "ground"
pins = ["GND1.1"]

[[net]]
name = "vdd"
label_hidden = true
kind = "power"
pins = ["PWR1.1", "R1.1"]

[[net]]
name = "net1"
label_hidden = true
kind = "signal"
pins = ["R1.2"]

[[label]]
net = "vdd"
at = [80, 24]

[[label]]
net = "vdd"
at = [120, 48]
rot = 90
kind = "global"
"#;

    let file = parse(src).expect("should parse and validate");
    assert_eq!(file.components[0].rot, 90);
    assert_eq!(
        file.components[0].schematic.as_ref().unwrap().groups,
        vec!["power", "led"]
    );
    assert_eq!(file.symbols[1].kind.get_ref(), "power");
    assert_eq!(file.symbols[1].net.as_deref(), Some("vdd"));
    assert_eq!(file.symbols[1].rot, 180);
    assert_eq!(file.symbols[1].groups, vec!["power"]);
    assert!(file.nets[1].label_hidden);
    assert_eq!(file.labels.len(), 2);
    assert_eq!(file.labels[0].net(), "vdd");
    assert_eq!(file.labels[0].rot, 0);
    assert_eq!(file.labels[0].kind, LabelKind::Local);
    assert_eq!(file.labels[1].rot, 90);
    assert_eq!(file.labels[1].kind, LabelKind::Global);

    let saved = save(&file);
    assert_eq!(saved, src, "canonical form must round-trip byte for byte");

    let reparsed = parse(&saved).expect("reparsed canonical must validate");
    assert!(same_content(&file, &reparsed));
}

#[test]
fn defaults_omitted_in_canonical_save() {
    let src = r#"format = 1

[circuit]
name = "Defaults"
ground = "gnd"

[[component]]
ref = "R1"
part = "passive.resistor"
at = [16, 16]
rot = 0

[component.schematic]
groups = []
body = [-12, -4, 12, 4]
pins = [
  { pin = "1", at = [-16, 0], dir = "W" },
]

[[net]]
name = "gnd"
label_hidden = false
kind = "ground"
pins = ["R1.1"]

[[label]]
net = "gnd"
at = [0, 16]
rot = 0
kind = "local"
"#;

    let file = parse(src).expect("should parse");
    let saved = save(&file);
    assert!(!saved.contains("rot = 0"));
    assert!(!saved.contains("groups = []"));
    assert!(!saved.contains("label_hidden = false"));
    assert!(!saved.contains(r#"kind = "local""#));
    assert!(parse(&saved).is_ok());
}

#[test]
fn rejects_invalid_rot_unknown_label_net_and_bad_power_net() {
    let src = r#"format = 1

[circuit]
name = "Invalid"
ground = "gnd"

[[component]]
ref = "R1"
part = "passive.resistor"
at = [16, 16]
rot = 45

[component.schematic]
groups = [""]
body = [-12, -4, 12, 4]
pins = [
  { pin = "1", at = [-16, 0], dir = "W" },
]

[[symbol]]
ref = "GND1"
kind = "ground"
net = "gnd"
at = [0, 0]
rot = 135
body = [-4, 0, 4, 4]
pins = [
  { pin = "1", at = [0, 0], dir = "N" },
]

[[symbol]]
ref = "PWR1"
kind = "power"
net = "missing_rail"
at = [0, 16]
body = [-4, 0, 4, 4]
pins = [
  { pin = "1", at = [0, 0], dir = "N" },
]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.1", "GND1.1", "PWR1.1"]

[[label]]
net = "no_such_net"
at = [0, 0]
rot = 30
"#;

    let file = slabvolt_circuit_format::parse_unchecked(src).expect("toml syntax is valid");
    let errs = diagnostics(src, &file);
    let msgs: Vec<&str> = errs.iter().map(|e| e.message.as_str()).collect();
    assert!(msgs.iter().any(|m| m.contains("R1: rot must be")), "{msgs:?}");
    assert!(
        msgs.iter().any(|m| m.contains("R1: group name must not be empty")),
        "{msgs:?}"
    );
    assert!(msgs.iter().any(|m| m.contains("GND1: rot must be")), "{msgs:?}");
    assert!(
        msgs.iter()
            .any(|m| m.contains("GND1: net is only valid on power symbols")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("PWR1: power symbol names unknown net")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("label names unknown net 'no_such_net'")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("label 'no_such_net': rot must be")),
        "{msgs:?}"
    );
}
