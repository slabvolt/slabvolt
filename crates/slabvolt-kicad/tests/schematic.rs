// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Integration tests for KiCad 8/9 `.kicad_sch` schematic export (#139).

use std::collections::BTreeMap;
use std::path::Path;

use slabvolt_bom::load_parts_map;
use slabvolt_circuit_format::parse;
use slabvolt_kicad::{FabOptions, export_fabrication, export_schematic, html_schematic_for_circuit};

fn repo() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn parts() -> BTreeMap<String, slabvolt_parts::PartFile> {
    load_parts_map(&repo().join("parts")).expect("parts")
}

/// Checks that an S-expression string has balanced parentheses outside quoted
/// strings and is wrapped in a single top-level list.
fn assert_balanced_sexpr(text: &str) {
    let mut depth: i32 = 0;
    let mut in_str = false;
    let mut escaped = false;
    let mut saw_root = false;
    for (i, ch) in text.chars().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '(' => {
                if depth == 0 && saw_root {
                    panic!("multiple top-level S-expressions at char {i}");
                }
                depth += 1;
                saw_root = true;
            }
            ')' => {
                depth -= 1;
                assert!(depth >= 0, "unmatched ')' at char {i}");
            }
            _ => {}
        }
    }
    assert!(!in_str, "unterminated string literal");
    assert_eq!(depth, 0, "unbalanced parentheses: depth={depth}");
    assert!(saw_root, "empty S-expression");
}

#[test]
fn hc08_and_blink_export_valid_deterministic_kicad_sch() {
    let parts = parts();
    for rel in [
        "circuits/demos/blink.circuit.toml",
        "circuits/examples/hc08-and-gate.circuit.toml",
    ] {
        let src = std::fs::read_to_string(repo().join(rel)).expect("read circuit");
        let file = parse(&src).expect("parse circuit");
        let opts = FabOptions {
            source: Some(rel.to_owned()),
            footprint_libs: None,
        };
        let export = export_fabrication(&file, &parts, &opts).expect("export_fabrication");
        let direct = export_schematic(&file, &parts, &opts).expect("export_schematic");
        assert_eq!(
            export.schematic, direct,
            "schematic must be deterministic and match FabExport"
        );
        assert_balanced_sexpr(&export.schematic);

        assert!(export.schematic.starts_with("(kicad_sch\n"));
        assert!(export.schematic.contains("(version 20231120)"));
        assert!(export.schematic.contains("(generator \"slabvolt\")"));
        assert!(export.schematic.contains("(lib_symbols"));
        assert!(export.schematic.contains("(wire (pts (xy "));
        assert!(export.schematic.contains("(property \"Footprint\""));
        assert!(export.schematic.contains("(property \"MPN\""));
        assert!(export.schematic.contains("(sheet_instances"));
    }

    // Specific checks on hc08-and-gate: U1, C1, R1..R3, D1, GND power symbol, NC markers, LCSC.
    let src = std::fs::read_to_string(repo().join("circuits/examples/hc08-and-gate.circuit.toml")).unwrap();
    let file = parse(&src).unwrap();
    let sch = export_schematic(&file, &parts, &FabOptions::default()).unwrap();
    assert!(sch.contains("\"U1\""));
    assert!(sch.contains("\"C1\""));
    assert!(sch.contains("(lib_id \"power:GND\")"));
    assert!(sch.contains("(no_connect (at "));
    assert!(sch.contains("(property \"LCSC\""));
    assert!(sch.contains("(junction (at "));
}

#[test]
fn labels_rotations_waypoints_and_missing_schematic_fallback_work() {
    let parts = parts();
    let toml = r#"
format = 1

[circuit]
name = "Fallback & Labels"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
at = [100, 100]
rot = 90
params = { resistance = 10000 }

[component.schematic]
body = [0, 0, 24, 48]
pins = [
  { pin = "1", at = [12, 0], dir = "N" },
  { pin = "2", at = [12, 48], dir = "S" },
]

[[component]]
ref = "R2"
part = "generic.resistor"
params = { resistance = 330 }

[[label]]
net = "sig"
at = [160, 100]
kind = "local"

[[label]]
net = "gnd"
at = [160, 140]
kind = "global"

[[net]]
name = "sig"
kind = "signal"
pins = ["R1.1", "R2.1"]
waypoints = [[140, 80], [180, 80]]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2", "R2.2"]
"#;
    let file = parse(toml).expect("parse");
    let sch = export_schematic(&file, &parts, &FabOptions::default()).expect("export");
    assert_balanced_sexpr(&sch);
    assert!(sch.contains("(label \"sig\""));
    assert!(sch.contains("(global_label \"gnd\""));
    assert!(sch.contains("(property \"Reference\" \"R1\""));
    assert!(sch.contains("(property \"Reference\" \"R2\""));

    let html_sch = html_schematic_for_circuit(&file, &parts);
    assert_eq!(html_sch.symbols.len(), 2);
    assert!(!html_sch.wires.is_empty());
}
