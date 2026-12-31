//! Breadboard geometry, placement, jumper routing, and physical checks (#134).

use std::path::{Path, PathBuf};

use slabvolt_circuit::breadboard::{
    BreadboardView, FindingKind, FindingSeverity, GUTTER_MM, HoleId, PITCH_MM, RailPolarity, RailSide, TerminalRow,
    UnplacedReason, build_breadboard,
};
use slabvolt_circuit::fs::{load_parts, read_circuit};
use slabvolt_circuit::{BreadboardKind, parse, save};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn board_830_and_400_have_exact_hole_counts_and_254mm_pitch() {
    let g830 = slabvolt_circuit::breadboard::BoardGeometry::new(BreadboardKind::Board830);
    assert_eq!(g830.all_holes().len(), 830, "830-point board must have 830 holes");

    let g400 = slabvolt_circuit::breadboard::BoardGeometry::new(BreadboardKind::Board400);
    assert_eq!(g400.all_holes().len(), 400, "400-point board must have 400 holes");

    let a1 = g830.hole_pos_mm(HoleId::Terminal {
        col: 1,
        row: TerminalRow::A,
    });
    let a2 = g830.hole_pos_mm(HoleId::Terminal {
        col: 2,
        row: TerminalRow::A,
    });
    let b1 = g830.hole_pos_mm(HoleId::Terminal {
        col: 1,
        row: TerminalRow::B,
    });
    let e1 = g830.hole_pos_mm(HoleId::Terminal {
        col: 1,
        row: TerminalRow::E,
    });
    let f1 = g830.hole_pos_mm(HoleId::Terminal {
        col: 1,
        row: TerminalRow::F,
    });

    assert!((a2[0] - a1[0] - PITCH_MM).abs() < 1e-6, "column pitch must be 2.54 mm");
    assert!((b1[1] - a1[1] - PITCH_MM).abs() < 1e-6, "row pitch must be 2.54 mm");
    assert!(
        (f1[1] - e1[1] - GUTTER_MM).abs() < 1e-6,
        "DIP gutter E-F must be 7.62 mm"
    );
}

#[test]
fn blink_demo_places_cleanly_on_830_board_without_changing_netlist() {
    let lib = load_parts(&repo().join("parts")).expect("load parts library");
    let (_, file) = read_circuit(&repo().join("circuits/demos/blink.circuit.toml")).expect("read blink");
    let before = save(&file);

    let view: BreadboardView = build_breadboard(&file, &lib);
    assert_eq!(view.kind, BreadboardKind::Board830);
    assert!(
        !view.is_preview_layout,
        "blink.circuit.toml has explicit breadboard layout"
    );
    assert!(
        view.findings.is_empty(),
        "blink breadboard should have zero findings: {:#?}",
        view.findings
    );
    assert!(
        view.unplaced.is_empty(),
        "blink parts should all have breadboard placement, got unplaced: {:?}",
        view.unplaced
    );
    let errors: Vec<_> = view
        .findings
        .iter()
        .filter(|f| f.severity == FindingSeverity::Error)
        .collect();
    assert!(
        errors.is_empty(),
        "blink breadboard should have zero errors: {errors:#?}"
    );
    assert!(!view.jumpers.is_empty(), "blink breadboard should route jumpers");
    assert!(!view.jumper_bom.is_empty(), "jumpers should summarize into BOM lines");

    // Building the breadboard view must never mutate the circuit file or nets.
    assert_eq!(save(&file), before);
}

#[test]
fn shorting_two_rails_with_jumper_reports_rail_short_error() {
    let lib = load_parts(&repo().join("parts")).expect("load parts library");
    let src = r#"format = 1

[circuit]
name = "Shorted rails"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
params = { current_limit = 0.5, on = true, series_r = 0.1, volts = 3.3 }

[component.breadboard]
hole = "T+1"
pin_holes = { "+" = "T+1", "-" = "T-1" }

[[net]]
name = "vdd"
kind = "power"
pins = ["PSU.+"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-"]

[breadboard]
board = "generic.breadboard-830"

[[breadboard.jumper]]
from = "T+5"
to = "T-5"
color = "red"
"#;
    let file = parse(src).expect("valid circuit file");
    let view = build_breadboard(&file, &lib);
    let short = view
        .findings
        .iter()
        .find(|f| f.kind == FindingKind::RailShort && f.severity == FindingSeverity::Error);
    assert!(
        short.is_some(),
        "expected RailShort error, got findings: {:#?}",
        view.findings
    );
    let short = short.expect("checked");
    assert!(short.holes.contains(&HoleId::Rail {
        side: RailSide::Top,
        polarity: RailPolarity::Plus,
        index: 5,
    }));
}

#[test]
fn two_different_nets_in_same_tied_strip_reports_strip_conflict() {
    let lib = load_parts(&repo().join("parts")).expect("load parts library");
    let src = r#"format = 1

[circuit]
name = "Shorted row"
ground = "gnd"

[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 330 }

[component.breadboard]
hole = "E10"
pin_holes = { 1 = "E10", 2 = "B10" }

[[net]]
name = "sig"
kind = "signal"
pins = ["R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]

[breadboard]
board = "generic.breadboard-830"
"#;
    let file = parse(src).expect("valid circuit file");
    let view = build_breadboard(&file, &lib);
    assert!(
        view.findings
            .iter()
            .any(|f| f.kind == FindingKind::StripNetConflict && f.severity == FindingSeverity::Error),
        "expected StripNetConflict error for two nets in A10..E10, got: {:#?}",
        view.findings
    );
}

#[test]
fn part_without_breadboard_dimensions_stays_unplaced_never_guesses_holes() {
    let lib = load_parts(&repo().join("parts")).expect("load parts library");
    let src = r#"format = 1

[circuit]
name = "Unplaced sensor"
ground = "gnd"

[[component]]
ref = "U1"
part = "bosch.bme280"

[[net]]
name = "gnd"
kind = "ground"
pins = ["U1.GND"]
"#;
    let file = parse(src).expect("valid circuit file");
    let view = build_breadboard(&file, &lib);
    assert!(
        view.placed.iter().all(|p| p.reference != "U1"),
        "U1 without breadboard data must not be placed"
    );
    let u1 = view
        .unplaced
        .iter()
        .find(|u| u.reference == "U1")
        .expect("U1 must be in unplaced list");
    assert_eq!(u1.reason, UnplacedReason::MissingBreadboardData);
    assert!(
        view.findings.iter().any(|f| f.kind == FindingKind::UnplacedPart),
        "expected UnplacedPart finding"
    );
}
