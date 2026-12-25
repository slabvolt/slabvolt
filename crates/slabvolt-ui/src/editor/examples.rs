//! Five bundled example circuits built with the Slabvolt 0.2 schematic editor (E7).
//!
//! Pure Rust (compiles without `gui`): embeds the canonical `.circuit.toml` files
//! from `circuits/examples/` along with beginner/intermediate metadata for the
//! onboarding panel and Examples menu.

/// Skill level tag shown beside each example in the gallery and menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExampleDifficulty {
    /// Entry-level circuit (passives, diodes, basic wiring).
    Beginner,
    /// Multi-stage or active IC circuit (transistors, op-amps, 74HC logic).
    Intermediate,
}

impl ExampleDifficulty {
    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Beginner => "Beginner",
            Self::Intermediate => "Intermediate",
        }
    }
}

/// One bundled 0.2 editor example circuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExampleEntry {
    /// Stable slug / stem (matches `circuits/examples/<id>.circuit.toml`).
    pub id: &'static str,
    /// Short title shown in the onboarding card and Examples menu.
    pub title: &'static str,
    /// Beginner or Intermediate difficulty tag.
    pub difficulty: ExampleDifficulty,
    /// One-sentence description of what the circuit does.
    pub summary: &'static str,
    /// What editor or circuit concepts this example demonstrates.
    pub demonstrates: &'static str,
    /// Repository-relative path to the canonical circuit file.
    pub path: &'static str,
    /// Embedded canonical TOML source.
    pub text: &'static str,
}

macro_rules! example_entry {
    ($id:literal, $title:literal, $diff:expr, $summary:literal, $demo:literal) => {
        ExampleEntry {
            id: $id,
            title: $title,
            difficulty: $diff,
            summary: $summary,
            demonstrates: $demo,
            path: concat!("circuits/examples/", $id, ".circuit.toml"),
            text: include_str!(concat!("../../../../circuits/examples/", $id, ".circuit.toml")),
        }
    };
}

/// All five bundled editor example circuits, in progression order.
pub const EXAMPLES: &[ExampleEntry] = &[
    example_entry!(
        "led-resistor",
        "LED & current-limiting resistor",
        ExampleDifficulty::Beginner,
        "5 V supply driving a red 0603 LED through 330 ohm (~9.3 mA).",
        "Parts palette, pin-to-pin wiring, ground symbol, and live current reading."
    ),
    example_entry!(
        "zener-regulator",
        "5.1 V Zener shunt regulator",
        ExampleDifficulty::Beginner,
        "9 V supply clamped to ~5.0 V across a 1 kohm load by a 1N4733A Zener.",
        "Zener diode breakdown clamping, net labels, and supply-variation response."
    ),
    example_entry!(
        "npn-led-switch",
        "2N3904 NPN low-side LED switch",
        ExampleDifficulty::Intermediate,
        "Saturated 2N3904 switches a green LED (~12.9 mA, V_CE ~0.08 V).",
        "BJT base biasing, low-side switching, and collector-emitter saturation."
    ),
    example_entry!(
        "lm358-amplifier",
        "LM358 non-inverting amplifier (x2)",
        ExampleDifficulty::Intermediate,
        "LM358 on 9 V doubles a 2.09 V divider input to 4.19 V on vout.",
        "SPICE op-amp macromodel, resistive feedback, and unused-channel termination."
    ),
    example_entry!(
        "hc08-and-gate",
        "74HC08 AND gate logic indicator",
        ExampleDifficulty::Intermediate,
        "SN74HC08N gate with pulled-up inputs drives a blue LED (~4.0 mA).",
        "74HC CMOS gate pinout, grounded unused inputs, and no-connect outputs."
    ),
];

/// Look up an example by its slug (`id`).
pub fn example(id: &str) -> Option<&'static ExampleEntry> {
    EXAMPLES.iter().find(|e| e.id == id)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::editor::checks::{CheckSeverity, run_checks_with_parts};
    use crate::editor::doc::{CircuitDocument, EditCommand};
    use crate::editor::palette;
    use crate::editor::wire::route_document;

    #[test]
    fn ships_five_unique_examples() {
        assert_eq!(EXAMPLES.len(), 5, "Editor E7 requires five complete examples");
        let ids: BTreeSet<&str> = EXAMPLES.iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), 5, "example IDs must be unique");
        for ex in EXAMPLES {
            assert!(example(ex.id).is_some());
            assert!(!ex.title.is_empty());
            assert!(!ex.summary.is_empty());
            assert!(!ex.demonstrates.is_empty());
            assert!(ex.path.starts_with("circuits/examples/"));
            assert!(ex.path.ends_with(".circuit.toml"));
        }
    }

    #[test]
    fn every_example_parses_routes_and_passes_erc_cleanly() {
        assert_eq!(EXAMPLES.len(), 5);
        let parts = palette::catalog().parts();
        for ex in EXAMPLES {
            let parsed = slabvolt_circuit::parse(ex.text).unwrap_or_else(|e| panic!("{}: failed to parse: {e}", ex.id));
            let findings = run_checks_with_parts(&parsed, parts, None);
            let bad: Vec<_> = findings
                .iter()
                .filter(|f| matches!(f.severity, CheckSeverity::Error | CheckSeverity::Warning))
                .collect();
            assert!(
                bad.is_empty(),
                "{}: expected 0 ERC errors/warnings, got: {bad:#?}",
                ex.id
            );
            let report = route_document(&parsed).unwrap_or_else(|e| panic!("{}: failed to route: {e}", ex.id));
            assert!(
                report.violations.is_empty(),
                "{}: expected 0 routing violations, got: {:#?}",
                ex.id,
                report.violations
            );
        }
    }

    #[test]
    fn opening_an_example_copies_on_first_edit_into_unsaved_doc() {
        let ex = example("led-resistor").expect("led-resistor example must exist");
        let parsed = slabvolt_circuit::parse(ex.text).expect("parse");
        let mut doc = CircuitDocument::from_demo(parsed);
        assert!(doc.is_demo());
        assert!(doc.path.is_none());
        assert!(!doc.is_dirty());

        let comp_ref = doc.file.components[0].reference.as_ref().to_owned();
        let orig_at = doc.file.components[0].at.unwrap_or([0.0, 0.0]);
        doc.apply(EditCommand::MoveItems {
            moves: vec![(comp_ref, [orig_at[0] + 8.0, orig_at[1]])],
            label_moves: Vec::new(),
            affected_waypoints: Vec::new(),
        })
        .expect("move should succeed");

        assert!(!doc.is_demo(), "first edit must detach from built-in example");
        assert!(doc.path.is_none(), "detached copy must be unsaved (no backing path)");
        assert!(doc.is_dirty(), "detached copy must be marked dirty");
    }
}
