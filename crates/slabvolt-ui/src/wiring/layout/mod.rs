//! Schematic auto-layout: L1 metrics and lint, and L2 layered placement.
//!
//! Pure Rust and wasm-clean so both the GUI editor and headless `slabvolt-cli`
//! share the exact same metrics, lint rules, and deterministic auto-layout.

mod auto;
mod metrics;

use slabvolt_circuit::CircuitFile;
use slabvolt_parts::PartFile;

use crate::wiring::model::Schematic;

/// Part metadata lookup used by layout lint and auto-layout.
pub trait PartLookup {
    /// Look up a `part.toml` definition by library part id (e.g. `"generic.resistor"`).
    fn part_file(&self, id: &str) -> Option<&PartFile>;
}

impl PartLookup for crate::editor::palette::PaletteCatalog {
    fn part_file(&self, id: &str) -> Option<&PartFile> {
        self.part_file(id)
    }
}

/// Measured quality metrics for a routed schematic (L1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutMetrics {
    /// Foreign-net perpendicular wire crossings.
    pub crossings: usize,
    /// Crossing hops drawn across all routed nets.
    pub hops: usize,
    /// 90-degree corners across all routed wire polylines.
    pub bends: usize,
    /// Total routed wire length in schematic units.
    pub wire_length_units: f32,
    /// Total routed wire length in `GRID` units.
    pub wire_length_grid: f32,
    /// Total labels used: net labels + power symbols + ground symbols + stub-only pins.
    pub label_count: usize,
    /// Placed `[[label]]` net labels.
    pub net_label_count: usize,
    /// Placed `[[symbol]]` entries with `kind = "power"`.
    pub power_symbol_count: usize,
    /// Placed `[[symbol]]` entries with `kind = "ground"`.
    pub ground_symbol_count: usize,
    /// Number of layout lint violations.
    pub violation_count: usize,
}

/// One layout best-practice or geometry violation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LintViolation {
    /// Stable machine-readable rule code (e.g. `"junction-four-way"`, `"body-crossing"`).
    pub code: String,
    /// Human-readable detail with coordinates and ids.
    pub detail: String,
}

impl LintViolation {
    /// Construct a new violation.
    #[must_use]
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
        }
    }

    /// Format as `"code: detail"`.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}: {}", self.code, self.detail)
    }
}

/// Options controlling layout lint checks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LintConfig {
    /// Explicit grid step to enforce. When `None`, schematics whose component
    /// origins sit on `GRID` (4.0) are checked against `GRID`, and legacy
    /// hand-placed schematics on integer coordinates are checked against `1.0`.
    pub grid_step: Option<f32>,
}

/// Full L1 layout check report: metrics plus sorted lint violations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutReport {
    /// Measured layout metrics.
    pub metrics: LayoutMetrics,
    /// Best-practice and router-invariant violations, deterministically sorted.
    pub violations: Vec<LintViolation>,
}

impl LayoutReport {
    /// True when the schematic has zero layout violations.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }
}

pub use auto::{AutoLayoutOptions, AutoLayoutResult, auto_layout};
pub use metrics::{lint, measure};

/// Build, route, and lint a circuit file in one step.
///
/// # Errors
/// Returns an error if the circuit file's schematic cannot be constructed.
pub fn check_circuit(
    file: &CircuitFile,
    parts: Option<&dyn PartLookup>,
    config: &LintConfig,
) -> Result<(Schematic, LayoutReport), String> {
    let schematic = crate::wiring::from_circuit(file, &crate::wiring::from_circuit::file_params)?;
    let report = lint(&schematic, Some(file), parts, config);
    Ok((schematic, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::palette::catalog;
    use crate::wiring::{
        Component, Direction, Net, NetKind, Pin, PinRef, Point, Rect, Route, Schematic, blink_board, button_board,
        dimmer_board, fade_board,
    };
    use slabvolt_circuit::{LabelEntry, LabelKind, parse, spanned};

    #[test]
    fn demo_boards_report_metrics_and_zero_violations() {
        let cases = [
            ("blink", blink_board(), 0usize),
            ("dimmer", dimmer_board(), 4usize),
            ("fade", fade_board(), 0usize),
            ("button", button_board(), 1usize),
        ];
        for (name, board, expected_crossings) in cases {
            let report = lint(&board, None, Some(catalog()), &LintConfig::default());
            assert!(
                report.is_clean(),
                "{name} should have 0 violations, got: {:?}",
                report.violations
            );
            assert_eq!(report.metrics.crossings, expected_crossings, "{name} crossings");
            assert_eq!(report.metrics.hops, expected_crossings, "{name} hops");
            assert!(report.metrics.bends > 0, "{name} should have bends");
            assert!(report.metrics.wire_length_grid > 0.0, "{name} should have wire length");
            assert_eq!(report.metrics.violation_count, 0, "{name} violation_count");
        }
    }

    #[test]
    fn fixture_with_four_way_junction_and_wire_over_symbol_is_flagged() {
        // Two nets / one net with a 4-way junction and a wire crossing a component body.
        let comp = Component {
            id: "u1".into(),
            reference: "U1".into(),
            body: Rect::from_min_max(Point::new(40.0, 40.0), Point::new(80.0, 80.0)),
            pins: vec![Pin {
                id: "p1".into(),
                name: "P1".into(),
                position: Point::new(40.0, 60.0),
                direction: Direction::West,
                net: Some("n1".into()),
                routed: true,
            }],
        };
        let schematic = Schematic {
            components: vec![comp],
            nets: vec![Net {
                id: "n1".into(),
                name: "N1".into(),
                kind: NetKind::Signal,
                terminals: vec![PinRef::new("u1", "p1")],
                waypoints: Vec::new(),
                route: Some(Route {
                    polylines: vec![
                        // Wire going straight through U1 body (40..80, 40..80)
                        vec![Point::new(20.0, 60.0), Point::new(100.0, 60.0)],
                        // Crossing same net at (28, 60) creating a 4-way junction
                        vec![Point::new(28.0, 40.0), Point::new(28.0, 80.0)],
                    ],
                    junctions: Vec::new(),
                    hops: Vec::new(),
                }),
            }],
            fixture_strokes: Vec::new(),
            keepouts: Vec::new(),
        };
        let report = lint(&schematic, None, None, &LintConfig::default());
        assert!(!report.is_clean(), "expected violations");
        assert!(
            report.violations.iter().any(|v| v.code == "junction-four-way"),
            "expected junction-four-way in {:?}",
            report.violations
        );
        assert!(
            report.violations.iter().any(|v| v.code == "body-crossing"),
            "expected body-crossing in {:?}",
            report.violations
        );
    }

    #[test]
    fn flags_off_grid_upside_down_text_ground_above_supply_and_reversed_flow() {
        // 1. Off-grid route vertex on a GRID-aligned schematic
        let mut s = Schematic {
            components: vec![Component {
                id: "u1".into(),
                reference: "U1".into(),
                body: Rect::from_min_max(Point::new(16.0, 16.0), Point::new(48.0, 48.0)),
                pins: vec![
                    Pin {
                        id: "gnd".into(),
                        name: "GND".into(),
                        position: Point::new(16.0, 20.0),
                        direction: Direction::West,
                        net: Some("gnd".into()),
                        routed: false,
                    },
                    Pin {
                        id: "vdd".into(),
                        name: "VDD".into(),
                        position: Point::new(16.0, 44.0),
                        direction: Direction::West,
                        net: Some("vdd".into()),
                        routed: false,
                    },
                ],
            }],
            nets: vec![
                Net {
                    id: "gnd".into(),
                    name: "GND".into(),
                    kind: NetKind::Ground,
                    terminals: vec![PinRef::new("u1", "gnd")],
                    waypoints: Vec::new(),
                    route: Some(Route {
                        polylines: vec![vec![Point::new(16.0, 20.0), Point::new(10.5, 20.0)]],
                        junctions: Vec::new(),
                        hops: Vec::new(),
                    }),
                },
                Net {
                    id: "vdd".into(),
                    name: "VDD".into(),
                    kind: NetKind::Power,
                    terminals: vec![PinRef::new("u1", "vdd")],
                    waypoints: Vec::new(),
                    route: Some(Route {
                        polylines: vec![vec![Point::new(16.0, 44.0), Point::new(12.0, 44.0)]],
                        junctions: Vec::new(),
                        hops: Vec::new(),
                    }),
                },
            ],
            fixture_strokes: Vec::new(),
            keepouts: Vec::new(),
        };
        let mut file = parse(crate::wiring::demos::BLINK).expect("parse blink");
        file.labels.push(LabelEntry {
            net: spanned("gpio8".to_owned()),
            at: [16.0, 16.0],
            rot: 180,
            kind: LabelKind::Local,
        });
        let report = lint(&s, Some(&file), None, &LintConfig { grid_step: Some(4.0) });
        assert!(
            report.violations.iter().any(|v| v.code == "off-grid"),
            "expected off-grid in {:?}",
            report.violations
        );
        assert!(
            report.violations.iter().any(|v| v.code == "ground-above-supply"),
            "expected ground-above-supply in {:?}",
            report.violations
        );
        assert!(
            report.violations.iter().any(|v| v.code == "upside-down-text"),
            "expected upside-down-text in {:?}",
            report.violations
        );

        // 2. Reversed signal flow: output driver (74HC08 Y1) placed right of input receiver (74HC08 A2)
        s.components.clear();
        let rev_toml = r#"
format = 1

[circuit]
name = "reversed"
ground = "gnd"

[[component]]
ref = "U1"
part = "ti.sn74hc08n"
at = [200, 40]

[component.schematic]
body = [0, 0, 80, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "1B", at = [0, 32], dir = "W" },
  { pin = "1Y", at = [80, 24], dir = "E" },
  { pin = "VCC", at = [40, 0], dir = "N", stub = true },
  { pin = "GND", at = [40, 64], dir = "S", stub = true },
]

[[component]]
ref = "U2"
part = "ti.sn74hc08n"
at = [20, 40]

[component.schematic]
body = [0, 0, 80, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "1B", at = [0, 32], dir = "W" },
  { pin = "1Y", at = [80, 24], dir = "E", stub = true },
  { pin = "VCC", at = [40, 0], dir = "N", stub = true },
  { pin = "GND", at = [40, 64], dir = "S", stub = true },
]

[[net]]
name = "sig"
kind = "signal"
pins = ["U1.1Y", "U2.1A"]

[[net]]
name = "in1"
kind = "signal"
pins = ["U1.1A", "U1.1B", "U2.1B"]

[[net]]
name = "vcc"
kind = "power"
pins = ["U1.VCC", "U2.VCC"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["U1.GND", "U2.GND"]
"#;
        let rev_file = parse(rev_toml).expect("parse rev");
        let (_sch, rev_report) = check_circuit(&rev_file, Some(catalog()), &LintConfig::default()).expect("check");
        assert!(
            rev_report.violations.iter().any(|v| v.code == "signal-flow-reversed"),
            "expected signal-flow-reversed in {:?}",
            rev_report.violations
        );
    }

    fn build_20_part_fixture(positions: &[[f32; 2]]) -> CircuitFile {
        assert_eq!(positions.len(), 20);
        let mut s = String::from("format = 1\n\n[circuit]\nname = \"twenty-part-board\"\nground = \"gnd\"\n\n");
        s.push_str(&format!(
            "[[component]]\nref = \"PSU\"\npart = \"bench.psu\"\nat = [{}, {}]\nparams = {{ volts = 5.0, current_limit = 0.5, on = true, series_r = 0.1 }}\n\n",
            positions[0][0], positions[0][1]
        ));
        for (i, p) in positions.iter().enumerate().take(5).skip(1) {
            s.push_str(&format!(
                "[[component]]\nref = \"U{i}\"\npart = \"ti.sn74hc08n\"\nat = [{}, {}]\n\n[component.schematic]\nbody = [0, 0, 64, 64]\npins = [\n  {{ pin = \"1A\", at = [0, 16], dir = \"W\" }},\n  {{ pin = \"1B\", at = [0, 32], dir = \"W\" }},\n  {{ pin = \"1Y\", at = [64, 24], dir = \"E\" }},\n  {{ pin = \"2A\", at = [0, 48], dir = \"W\" }},\n  {{ pin = \"2Y\", at = [64, 48], dir = \"E\" }},\n  {{ pin = \"VCC\", at = [32, 0], dir = \"N\" }},\n  {{ pin = \"GND\", at = [32, 64], dir = \"S\" }},\n]\n\n",
                p[0], p[1]
            ));
        }
        for (k, idx) in (5..=7).enumerate() {
            let p = positions[idx];
            let cnum = k + 1;
            s.push_str(&format!(
                "[[component]]\nref = \"C{cnum}\"\npart = \"generic.capacitor-mlcc\"\nat = [{}, {}]\nparams = {{ capacitance = 1e-7 }}\n\n[component.schematic]\nbody = [0, 0, 24, 32]\npins = [\n  {{ pin = \"1\", at = [12, 0], dir = \"N\" }},\n  {{ pin = \"2\", at = [12, 32], dir = \"S\" }},\n]\n\n",
                p[0], p[1]
            ));
        }
        for (k, idx) in (8..=13).enumerate() {
            let p = positions[idx];
            let rnum = k + 1;
            s.push_str(&format!(
                "[[component]]\nref = \"R{rnum}\"\npart = \"generic.resistor\"\nat = [{}, {}]\nparams = {{ resistance = 330 }}\n\n[component.schematic]\nbody = [0, 0, 48, 24]\npins = [\n  {{ pin = \"1\", at = [0, 12], dir = \"W\" }},\n  {{ pin = \"2\", at = [48, 12], dir = \"E\" }},\n]\n\n",
                p[0], p[1]
            ));
        }
        for (k, idx) in (14..=19).enumerate() {
            let p = positions[idx];
            let dnum = k + 1;
            s.push_str(&format!(
                "[[component]]\nref = \"D{dnum}\"\npart = \"generic.led-red-0603\"\nat = [{}, {}]\n\n[component.schematic]\nbody = [0, 0, 24, 24]\npins = [\n  {{ pin = \"A\", at = [0, 12], dir = \"W\" }},\n  {{ pin = \"K\", at = [24, 12], dir = \"E\" }},\n]\n\n",
                p[0], p[1]
            ));
        }
        s.push_str(r#"[[net]]
name = "vcc"
kind = "power"
pins = ["PSU.+", "U1.VCC", "U2.VCC", "U3.VCC", "U4.VCC", "C1.1", "C2.1", "C3.1", "U1.1A", "U1.1B", "U1.2A"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "U1.GND", "U2.GND", "U3.GND", "U4.GND", "C1.2", "C2.2", "C3.2", "D1.K", "D2.K", "D3.K", "D4.K", "D5.K", "D6.K"]

[[net]]
name = "s1"
kind = "signal"
pins = ["U1.1Y", "U2.1A", "R1.1"]

[[net]]
name = "s2"
kind = "signal"
pins = ["U1.2Y", "U2.1B", "U2.2A", "R2.1"]

[[net]]
name = "s3"
kind = "signal"
pins = ["U2.1Y", "U3.1A", "R3.1"]

[[net]]
name = "s4"
kind = "signal"
pins = ["U2.2Y", "U3.1B", "U3.2A", "R4.1"]

[[net]]
name = "s5"
kind = "signal"
pins = ["U3.1Y", "U4.1A", "U4.1B"]

[[net]]
name = "s6"
kind = "signal"
pins = ["U3.2Y", "U4.2A"]

[[net]]
name = "s7"
kind = "signal"
pins = ["U4.1Y", "R5.1"]

[[net]]
name = "s8"
kind = "signal"
pins = ["U4.2Y", "R6.1"]

[[net]]
name = "led1"
kind = "signal"
pins = ["R1.2", "D1.A"]

[[net]]
name = "led2"
kind = "signal"
pins = ["R2.2", "D2.A"]

[[net]]
name = "led3"
kind = "signal"
pins = ["R3.2", "D3.A"]

[[net]]
name = "led4"
kind = "signal"
pins = ["R4.2", "D4.A"]

[[net]]
name = "led5"
kind = "signal"
pins = ["R5.2", "D5.A"]

[[net]]
name = "led6"
kind = "signal"
pins = ["R6.2", "D6.A"]
"#);
        parse(&s).expect("parse 20-part fixture")
    }

    #[test]
    fn auto_layout_demos_no_more_crossings_and_zero_violations() {
        let demos = [
            ("blink", crate::wiring::demos::BLINK, 0usize),
            ("dimmer", crate::wiring::demos::DIMMER, 4usize),
            ("fade", crate::wiring::demos::FADE, 0usize),
            ("button", crate::wiring::demos::BUTTON, 1usize),
        ];
        for (name, toml, hand_crossings) in demos {
            let file = parse(toml).unwrap_or_else(|e| panic!("{name}: {e}"));
            let res = auto_layout(&file, catalog(), &AutoLayoutOptions::default())
                .unwrap_or_else(|e| panic!("{name} auto_layout failed: {e}"));
            let saved = slabvolt_circuit::save(&res.file);
            parse(&saved).unwrap_or_else(|e| panic!("{name} auto_layout file invalid: {e}"));
            assert!(
                res.after.is_clean(),
                "{name} auto_layout had violations: {:?}",
                res.after.violations
            );
            assert!(
                res.after.metrics.crossings <= hand_crossings,
                "{name} auto_layout crossings {} exceeded hand layout {}",
                res.after.metrics.crossings,
                hand_crossings
            );
        }
    }

    #[test]
    fn auto_layout_is_deterministic() {
        let file = parse(crate::wiring::demos::DIMMER).expect("parse dimmer");
        let a = auto_layout(&file, catalog(), &AutoLayoutOptions::default()).expect("run a");
        let b = auto_layout(&file, catalog(), &AutoLayoutOptions::default()).expect("run b");
        assert_eq!(slabvolt_circuit::save(&a.file), slabvolt_circuit::save(&b.file));
        assert_eq!(
            crate::wiring::serialize(&a.schematic),
            crate::wiring::serialize(&b.schematic)
        );
    }

    #[test]
    fn auto_layout_20_part_fixture_cuts_crossings_by_at_least_50_percent() {
        let mut slots: Vec<[f32; 2]> = Vec::new();
        for row in 0..4 {
            for col in 0..5 {
                slots.push([40.0 + (col as f32) * 140.0, 40.0 + (row as f32) * 120.0]);
            }
        }
        let mut seed: u64 = 0x5EED_0145_u64;
        for i in (1..slots.len()).rev() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let j = ((seed >> 33) as usize) % (i + 1);
            slots.swap(i, j);
        }
        let random_file = build_20_part_fixture(&slots);
        let (_rand_sch, rand_report) =
            check_circuit(&random_file, Some(catalog()), &LintConfig::default()).expect("random route");
        assert!(
            rand_report.metrics.crossings >= 8,
            "seeded random 20-part placement should have substantial crossings, got {}",
            rand_report.metrics.crossings
        );
        let res = auto_layout(&random_file, catalog(), &AutoLayoutOptions::default()).expect("auto_layout 20-part");
        let saved = slabvolt_circuit::save(&res.file);
        parse(&saved).unwrap_or_else(|e| panic!("20-part auto_layout invalid: {e}"));
        assert!(
            res.after.is_clean(),
            "20-part auto_layout had violations: {:?}",
            res.after.violations
        );
        assert!(
            res.after.metrics.crossings * 2 <= rand_report.metrics.crossings,
            "expected >= 50% crossing reduction: random={} auto={}",
            rand_report.metrics.crossings,
            res.after.metrics.crossings
        );
        assert!(
            res.after.metrics.label_count > 0,
            "20-part auto_layout should use power/ground symbols or net labels"
        );
    }

    #[test]
    fn auto_layout_places_decoupling_satellites_and_orders_signal_flow_left_to_right() {
        let mut slots = Vec::new();
        for row in 0..4 {
            for col in 0..5 {
                slots.push([40.0 + (col as f32) * 140.0, 40.0 + (row as f32) * 120.0]);
            }
        }
        let file = build_20_part_fixture(&slots);
        let res = auto_layout(&file, catalog(), &AutoLayoutOptions::default()).expect("auto_layout");
        let at_of = |r: &str| {
            res.file
                .components
                .iter()
                .find(|c| c.reference() == r)
                .and_then(|c| c.at)
                .unwrap_or_else(|| panic!("missing {r}"))
        };
        assert!(at_of("U1")[0] < at_of("U2")[0], "U1 left of U2");
        assert!(at_of("U2")[0] < at_of("U3")[0], "U2 left of U3");
        assert!(at_of("U3")[0] < at_of("U4")[0], "U3 left of U4");
        let u1 = at_of("U1");
        let c1 = at_of("C1");
        let dist = (u1[0] - c1[0]).hypot(u1[1] - c1[1]);
        assert!(dist <= 120.0, "decoupling cap C1 too far from U1: {dist}");
    }

    #[test]
    fn auto_layout_promotes_long_signal_nets_to_net_labels() {
        // 4-stage logic chain U1 -> U2 -> U3 -> U4 with a long feedback/bypass net U1.2Y -> U4.2A
        let toml = r#"
format = 1

[circuit]
name = "long-net-chain"
ground = "gnd"

[[component]]
ref = "U1"
part = "ti.sn74hc08n"
at = [0, 0]

[component.schematic]
body = [0, 0, 64, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "1Y", at = [64, 16], dir = "E" },
  { pin = "2Y", at = [64, 48], dir = "E" },
  { pin = "VCC", at = [32, 0], dir = "N" },
  { pin = "GND", at = [32, 64], dir = "S" },
]

[[component]]
ref = "U2"
part = "ti.sn74hc08n"
at = [0, 0]

[component.schematic]
body = [0, 0, 64, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "1Y", at = [64, 16], dir = "E" },
  { pin = "VCC", at = [32, 0], dir = "N" },
  { pin = "GND", at = [32, 64], dir = "S" },
]

[[component]]
ref = "U3"
part = "ti.sn74hc08n"
at = [0, 0]

[component.schematic]
body = [0, 0, 64, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "1Y", at = [64, 16], dir = "E" },
  { pin = "VCC", at = [32, 0], dir = "N" },
  { pin = "GND", at = [32, 64], dir = "S" },
]

[[component]]
ref = "U4"
part = "ti.sn74hc08n"
at = [0, 0]

[component.schematic]
body = [0, 0, 64, 64]
pins = [
  { pin = "1A", at = [0, 16], dir = "W" },
  { pin = "2A", at = [0, 48], dir = "W" },
  { pin = "VCC", at = [32, 0], dir = "N" },
  { pin = "GND", at = [32, 64], dir = "S" },
]

[[net]]
name = "vcc"
kind = "power"
pins = ["U1.VCC", "U2.VCC", "U3.VCC", "U4.VCC", "U1.1A"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["U1.GND", "U2.GND", "U3.GND", "U4.GND"]

[[net]]
name = "n12"
kind = "signal"
pins = ["U1.1Y", "U2.1A"]

[[net]]
name = "n23"
kind = "signal"
pins = ["U2.1Y", "U3.1A"]

[[net]]
name = "n34"
kind = "signal"
pins = ["U3.1Y", "U4.1A"]

[[net]]
name = "long_bypass"
kind = "signal"
pins = ["U1.2Y", "U4.2A"]
"#;
        let file = parse(toml).expect("parse long-net chain");
        let res = auto_layout(&file, catalog(), &AutoLayoutOptions::default()).expect("auto_layout");
        assert!(res.after.is_clean(), "violations: {:?}", res.after.violations);
        assert!(
            res.file.labels.iter().any(|l| l.net() == "long_bypass"),
            "expected long_bypass net to receive [[label]] entries, got {:?}",
            res.file.labels
        );
        assert_eq!(res.after.metrics.crossings, 0, "expected 0 crossings with net labels");
    }
}
