//! Breadboard TOML round-trip and validation tests (#134).

// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use slabvolt_circuit_format::{BreadboardKind, parse, save};

#[test]
fn breadboard_section_and_component_placement_round_trip_canonically() {
    let src = r#"format = 1

[circuit]
name = "Breadboard round-trip"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 330 }

[component.breadboard]
hole = "G12"
pin_holes = { 1 = "G12", 2 = "G16" }

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]

[breadboard]
board = "generic.breadboard-830"

[[breadboard.jumper]]
from = "J16"
to = "B-10"
color = "black"
net = "gnd"
"#;

    let file = parse(src).expect("valid breadboard circuit file");
    let bb = file.breadboard.as_ref().expect("breadboard settings");
    assert_eq!(bb.board, BreadboardKind::Board830);
    assert_eq!(bb.jumpers.len(), 1);
    assert_eq!(bb.jumpers[0].from.get_ref(), "J16");
    assert_eq!(bb.jumpers[0].to.get_ref(), "B-10");
    assert_eq!(bb.jumpers[0].color.as_deref(), Some("black"));

    let cbb = file.components[0].breadboard.as_ref().expect("component breadboard");
    assert_eq!(cbb.hole.get_ref(), "G12");
    assert_eq!(cbb.pin_holes.get("1").map(String::as_str), Some("G12"));

    let saved = save(&file);
    assert_eq!(saved, src, "canonical save must round-trip byte for byte");
}

#[test]
fn rejects_invalid_breadboard_hole_coordinate() {
    let src = r#"format = 1

[circuit]
name = "Bad hole"
ground = "gnd"

[[net]]
name = "gnd"
kind = "ground"
pins = []

[breadboard]
board = "generic.breadboard-830"

[[breadboard.jumper]]
from = "Z99"
to = "A1"
"#;
    let err = parse(src).unwrap_err();
    assert!(
        err.message.contains("breadboard hole"),
        "expected invalid hole error, got: {err:?}"
    );
}
