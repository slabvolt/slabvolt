// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pack (format 1) schema tests: format and API generations, capabilities,
//! the `[symbol]` table, the BOM flag and pack-local `[[test]]` benches.

use super::*;

const MINI: &str = r#"
format = 1

[part]
id = "test.diode"
name = "Test diode"
category = "discrete/diode"
model = "rust:diode"
verification = "community"
api = 1
capabilities = ["analog.primitive", "symbol.schematic", "tests.datasheet"]

[[pin]]
number = "1"
name = "A"
kind = "passive"
[[pin]]
number = "2"
name = "K"
kind = "passive"

[analog]
kind = "diode"
pins = ["A", "K"]

[symbol]
class = "diode"
frame = "pins"
axis = ["A", "K"]
body = [0.0, 0.0, 40.0, 24.0]
[[symbol.anchor]]
pin = "A"
at = [0.0, 12.0]
dir = "W"
[[symbol.anchor]]
pin = "K"
at = [40.0, 12.0]
dir = "E"
[[symbol.shape]]
kind = "segment"
points = [[0.0, 0.0, -1.0], [-7.0, 0.0]]
stroke = { role = "wire" }
lead = true
[[symbol.shape]]
kind = "polygon"
points = [[-7.0, -8.0], [7.0, 0.0], [-7.0, 8.0]]
stroke = { role = "wire" }

[[test]]
name = "forward"
kind = "dc"
circuit = "tests/forward.circuit.toml"
expect = { signal = "v(D1.A)", typ = 0.7, tol = 0.1, unit = "V" }

[license]
data = "CC-BY-SA-4.0"
artwork = "CC-BY-SA-4.0"
"#;

fn mini() -> PartFile {
    parse_part(MINI).unwrap()
}

#[test]
fn a_format_1_pack_parses_with_its_new_tables() {
    let p = mini();
    assert_eq!(p.format, Some(1));
    assert_eq!(p.part.api, Some(1));
    assert_eq!(
        p.part.capabilities,
        ["analog.primitive", "symbol.schematic", "tests.datasheet"]
    );
    assert!(p.in_bom(), "parts are in the BOM unless they say otherwise");
    let s = p.symbol.as_ref().unwrap();
    assert_eq!(s.class, "diode");
    assert_eq!(s.standard, "iec");
    assert_eq!(s.anchors.len(), 2);
    assert_eq!(s.anchors[1].dir, "E");
    let lead = &s.shapes[0];
    assert!(lead.lead);
    assert_eq!(
        lead.points(),
        vec![
            SymbolPoint::at(0.0, 0.0, End::Start),
            SymbolPoint::at(-7.0, 0.0, End::Centre),
        ]
    );
    assert_eq!(p.tests.len(), 1);
    assert_eq!(p.tests[0].expect.signal, "v(D1.A)");
    assert!(p.check().is_empty(), "{:?}", p.check());
}

#[test]
fn a_newer_format_is_refused_with_a_clear_error() {
    let src = MINI.replace("format = 1", "format = 2");
    let e = parse_part(&src).unwrap_err().to_string();
    assert!(e.contains("format 2") && e.contains("format 1"), "{e}");
}

#[test]
fn a_part_without_a_format_still_parses_as_a_legacy_part() {
    let src = MINI.replace("format = 1", "");
    assert_eq!(parse_part(&src).unwrap().format, None);
}

#[test]
fn a_newer_api_and_unknown_capabilities_are_reported_by_name() {
    let mut p = mini();
    p.part.api = Some(API + 1);
    p.part.capabilities.push("flux.capacitance".into());
    let problems = p.check();
    assert!(problems.iter().any(|m| m.contains("Component API 2")), "{problems:?}");
    assert!(problems.iter().any(|m| m.contains("flux.capacitance")), "{problems:?}");
}

#[test]
fn missing_capabilities_names_what_this_build_cannot_run() {
    let mut p = mini();
    assert!(p.missing_capabilities().is_empty());
    p.part.capabilities.push("wasm.behaviour".into());
    assert_eq!(p.missing_capabilities(), ["wasm.behaviour"]);
}

#[test]
fn declared_capabilities_must_cover_the_model_and_symbol() {
    let mut p = mini();
    p.part.capabilities = vec!["analog.primitive".into()];
    let problems = p.check();
    assert!(problems.iter().any(|m| m.contains("symbol.schematic")), "{problems:?}");
    let mut p = mini();
    p.part.capabilities = vec!["symbol.schematic".into()];
    assert!(
        p.check().iter().any(|m| m.contains("analog.primitive")),
        "{:?}",
        p.check()
    );
}

#[test]
fn symbol_anchors_must_name_pins_and_cover_every_pin() {
    let mut p = mini();
    let s = p.symbol.as_mut().unwrap();
    s.anchors[0].pin = "Q".into();
    let problems = p.check();
    assert!(problems.iter().any(|m| m.contains("anchor 'Q'")), "{problems:?}");
    assert!(
        problems.iter().any(|m| m.contains("pin A has no symbol anchor")),
        "{problems:?}"
    );
}

#[test]
fn a_box_symbol_takes_its_pins_from_the_placement() {
    let mut p = mini();
    let s = p.symbol.as_mut().unwrap();
    s.class = "box".into();
    s.frame = None;
    s.axis = None;
    s.anchors.clear();
    s.shapes.clear();
    assert!(p.check().is_empty(), "{:?}", p.check());
}

#[test]
fn bad_symbol_shapes_are_reported() {
    let mut p = mini();
    let s = p.symbol.as_mut().unwrap();
    s.class = "teapot".into();
    s.shapes[0].kind = "spline".into();
    s.shapes[1].when = Some("sometimes".into());
    s.shapes[1].stroke.as_mut().unwrap().role = "chartreuse".into();
    s.shapes[1].raw_points.push(vec![pack::Coord::One(1.0)]);
    s.axis = Some(["A".into(), "nope".into()]);
    let problems = p.check();
    for want in [
        "teapot",
        "spline",
        "sometimes",
        "chartreuse",
        "point 4",
        "axis pin 'nope'",
    ] {
        assert!(problems.iter().any(|m| m.contains(want)), "{want}: {problems:?}");
    }
}

#[test]
fn pack_tests_need_a_kind_and_a_bound() {
    let mut p = mini();
    p.tests[0].kind = "ac".into();
    p.tests[0].expect.typ = None;
    p.tests[0].expect.tol = None;
    let problems = p.check();
    assert!(
        problems
            .iter()
            .any(|m| m.contains("test 'forward'") && m.contains("ac")),
        "{problems:?}"
    );
    assert!(problems.iter().any(|m| m.contains("no expected value")), "{problems:?}");
}

#[test]
fn the_bom_flag_leaves_a_part_off_the_bom() {
    let src = MINI.replace("api = 1", "api = 1\nbom = false");
    assert!(!parse_part(&src).unwrap().in_bom());
}

#[test]
fn an_official_pack_must_be_complete() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parts/leds/red-0603");
    let mut p = mini();
    p.format = None;
    p.part.api = None;
    p.symbol = None;
    p.license.artwork = "CC0-1.0".into();
    let problems = p.check_official(&dir);
    for want in [
        "format",
        "api",
        "no [symbol]",
        "artwork",
        "variant",
        "tests/forward.circuit.toml",
    ] {
        assert!(problems.iter().any(|m| m.contains(want)), "{want}: {problems:?}");
    }
}

#[test]
fn mosfet_and_photodiode_kinds_check_their_pins_and_capability() {
    let mut p = mini();
    let a = p.analog.as_mut().unwrap();
    a.kind = "nmos".into();
    let problems = p.check();
    assert!(
        problems.iter().any(|m| m.contains("'nmos' needs 3 pins")),
        "{problems:?}"
    );
    assert!(problems.iter().any(|m| m.contains("'analog.mosfet'")), "{problems:?}");
    let mut p = mini();
    p.analog.as_mut().unwrap().kind = "photodiode".into();
    assert!(p.check().is_empty(), "{:?}", p.check());
}

/// `[analog.curves.<name>]` tables (`x`, `y`) parse, interpolate
/// linearly, hold their end values outside the range, and are checked:
/// equal lengths, at least two points, `x` rising, all finite.
#[test]
fn analog_curves_parse_interpolate_and_are_checked() {
    let text = MINI.replace(
        "[analog]\nkind = \"diode\"\npins = [\"A\", \"K\"]\n",
        "[analog]\nkind = \"diode\"\npins = [\"A\", \"K\"]\n[analog.curves.spectral]\nx_unit = \"nm\"\nx = [400.0, 900.0, 1100.0]\ny = [0.0, 1.0, 0.0]\n",
    );
    let mut p = parse_part(&text).unwrap();
    assert!(p.check().is_empty(), "{:?}", p.check());
    let c = &p.analog.as_ref().unwrap().curves["spectral"];
    assert_eq!(c.x_unit.as_deref(), Some("nm"));
    assert!((c.at(650.0) - 0.5).abs() < 1e-12);
    assert!((c.at(1000.0) - 0.5).abs() < 1e-12);
    assert_eq!((c.at(300.0), c.at(2000.0)), (0.0, 0.0));
    let c = p.analog.as_mut().unwrap().curves.get_mut("spectral").unwrap();
    c.x = vec![400.0, 400.0, f64::NAN];
    c.y.pop();
    let problems = p.check();
    for want in ["curve 'spectral'", "lengths", "rising", "finite"] {
        assert!(problems.iter().any(|m| m.contains(want)), "{want}: {problems:?}");
    }
}

/// A point may measure `u` and `v` from different ends and add two offsets
/// per coordinate, in order; views carry their own frame and shapes.
#[test]
fn chained_points_and_views_parse() {
    let mut p = mini();
    let text = r#"
class = "switch"
body = [0.0, 0.0, 56.0, 36.0]
[view.inline]
frame = "box"
[[view.inline.shape]]
kind = "segment"
points = [[[8.0, 3.0], -4.0, -1, 0], [[-8.0, -4.0], [-4.0, 10.0], 1, 0]]
stroke = { role = "wire" }
[[view.inline.shape]]
kind = "text"
centre = [0.0, -11.0, 0, -1]
text = "PSU"
size = 12.0
align = "center-center"
fill = { role = "muted" }
[[view.inline.shape]]
kind = "slot"
name = "readout"
"#;
    let sym: Symbol = toml::from_str(text).unwrap();
    let shapes = sym.view_shapes(Some("inline")).unwrap();
    assert_eq!(
        shapes[0].points()[1],
        SymbolPoint {
            u: -8.0,
            v: -4.0,
            end: End::Far,
            u2: Some(-4.0),
            v2: Some(10.0),
            end_v: Some(End::Centre),
        }
    );
    assert!(sym.view_shapes(Some("nope")).is_none());
    p.symbol = Some(Symbol {
        anchors: p.symbol.as_ref().unwrap().anchors.clone(),
        class: "diode".into(),
        ..sym
    });
    let problems = p.check();
    assert!(!problems.iter().any(|e| e.contains("view")), "{problems:?}");
    let mut bad = p.symbol.clone().unwrap();
    bad.views.get_mut("inline").unwrap().shapes[1].align = Some("diagonal".into());
    bad.views.get_mut("inline").unwrap().frame = "sideways".into();
    p.symbol = Some(bad);
    let problems = p.check().join("\n");
    assert!(
        problems.contains("diagonal") && problems.contains("sideways"),
        "{problems}"
    );
}

/// The ground mark is a symbol file of its own, and it checks clean.
#[test]
fn the_ground_symbol_file_parses() {
    let f = parse_symbol(include_str!("../../../parts/symbols/ground/symbol.toml")).unwrap();
    assert_eq!(f.symbol.class, "ground");
    assert!(f.symbol.view_shapes(Some("inline")).is_some_and(|s| s.len() == 3));
    assert!(parse_symbol("format = 9\n[symbol]\nclass = \"ground\"\nbody = [0.0, 0.0, 1.0, 1.0]\n").is_err());
}

/// A `tran` bench may say when to read its signal (`at`, seconds).
#[test]
fn a_bench_can_state_when_a_transient_is_read() {
    let src = MINI.replace(
        "circuit = \"tests/forward.circuit.toml\"",
        "circuit = \"tests/forward.circuit.toml\"\nat = 2e-3",
    );
    assert_ne!(src, MINI);
    let p = parse_part(&src).unwrap();
    assert_eq!(p.tests[0].at, Some(2e-3));
    assert_eq!(mini().tests[0].at, None);
}

/// Pin kinds are one of the documented vocabulary, `power` and `ground`
/// included; anything else is reported by name.
#[test]
fn unknown_pin_kinds_are_reported() {
    for kind in ["power", "ground", "input", "output", "io", "passive"] {
        let p = parse_part(&MINI.replace("kind = \"passive\"", &format!("kind = \"{kind}\""))).unwrap();
        assert!(
            !p.check().iter().any(|e| e.contains("pin kind")),
            "{kind}: {:?}",
            p.check()
        );
    }
    let p = parse_part(&MINI.replace("kind = \"passive\"", "kind = \"supply\"")).unwrap();
    let problems = p.check().join("\n");
    assert!(problems.contains("pin 1 has unknown pin kind 'supply'"), "{problems}");
}

#[test]
fn inductor_symbol_class_is_accepted() {
    assert!(SYMBOL_CLASSES.contains(&"inductor"));
}
