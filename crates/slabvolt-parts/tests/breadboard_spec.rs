//! Tests for optional `[breadboard]` metadata on `part.toml` (#134).

// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use slabvolt_parts::{BreadboardPackage, BreadboardSpec, parse_part};

#[test]
fn parses_and_validates_breadboard_spec_on_part() {
    let toml = r#"
format = 1

[part]
id = "test.resistor"
name = "Test Resistor"
category = "passive/resistor"
model = "rust:resistor"
verification = "datasheet"

[[pin]]
number = "1"
name = "1"
kind = "passive"

[[pin]]
number = "2"
name = "2"
kind = "passive"

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"

[breadboard]
style = "axial"
body_mm = [6.5, 2.5]
spans_gutter = false
flex_span = [2, 6]

[[breadboard.pin]]
pin = "1"
at = [0, 0]

[[breadboard.pin]]
pin = "2"
at = [4, 0]
"#;
    let part = parse_part(toml).expect("valid part with breadboard spec");
    let bb: &BreadboardSpec = part.breadboard.as_ref().expect("breadboard spec present");
    assert_eq!(bb.style, BreadboardPackage::Axial);
    assert_eq!(bb.body_mm, [6.5, 2.5]);
    assert!(!bb.spans_gutter);
    assert!(!bb.off_board);
    assert_eq!(bb.flex_span, Some([2, 6]));
    assert_eq!(bb.pins.len(), 2);
    assert_eq!(bb.pins[1].at, [4, 0]);
}

#[test]
fn rejects_invalid_breadboard_body_dimensions() {
    let toml = r#"
format = 1

[part]
id = "test.bad"
name = "Bad Part"
category = "passive/resistor"
model = "rust:resistor"
verification = "datasheet"

[[pin]]
number = "1"
name = "1"
kind = "passive"

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"

[breadboard]
style = "axial"
body_mm = [0.0, 2.5]
"#;
    let err = parse_part(toml).unwrap_err();
    assert!(
        err.to_string().contains("breadboard"),
        "expected breadboard validation error, got: {err}"
    );
}
