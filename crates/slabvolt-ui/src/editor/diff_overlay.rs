//! Reusable visual diff overlay model for schematics.
//!
//! Pure Rust (compiles without the `gui` feature) so both revision diffs
//! (#218) and automated edit previews (#209) can share one classification,
//! badge, and focus model.

use std::collections::BTreeMap;

use slabvolt_circuit::diff::{CircuitDiff, ComponentDiffKind, NetDiffKind};

/// Visual diff classification for one schematic component or net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffVisualStatus {
    /// Present only in the new/proposed schematic.
    Added,
    /// Present only in the previous schematic.
    Removed,
    /// Part, parameter, firmware, or electrical connectivity changed.
    Modified,
    /// Only geometry (position, rotation, or wire waypoints) changed.
    Moved,
    /// Identical between before and after.
    Unchanged,
}

impl DiffVisualStatus {
    /// Non-color text badge shown beside changed schematic items for accessibility.
    #[must_use]
    pub fn badge(self) -> &'static str {
        match self {
            DiffVisualStatus::Added => "[+]",
            DiffVisualStatus::Removed => "[-]",
            DiffVisualStatus::Modified => "[~]",
            DiffVisualStatus::Moved => "[<>]",
            DiffVisualStatus::Unchanged => "",
        }
    }

    /// Human-readable status label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            DiffVisualStatus::Added => "Added",
            DiffVisualStatus::Removed => "Removed",
            DiffVisualStatus::Modified => "Modified",
            DiffVisualStatus::Moved => "Moved",
            DiffVisualStatus::Unchanged => "Unchanged",
        }
    }

    /// True when this status should render with a dashed stroke (non-color cue).
    #[must_use]
    pub fn is_dashed(self) -> bool {
        matches!(self, DiffVisualStatus::Removed)
    }
}

/// Layout mode for the visual schematic diff view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffViewMode {
    /// Both revisions rendered on a single shared canvas with ghosted removals.
    #[default]
    Overlay,
    /// Before (left) and After (right) canvases with synchronized bounds.
    SideBySide,
}

/// Item focused from the clickable change list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffFocusTarget {
    /// Focus a component by reference designator.
    Component(String),
    /// Focus a net by net name.
    Net(String),
}

/// Indexed visual overlay state built from a [`CircuitDiff`].
///
/// Designed to be shared between visual revision diffs (#218) and
/// automated edit previews (#209).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffOverlayModel {
    /// Active layout mode.
    pub mode: DiffViewMode,
    /// Optional focused component or net from the change list.
    pub focus: Option<DiffFocusTarget>,
    components: BTreeMap<String, DiffVisualStatus>,
    nets: BTreeMap<String, DiffVisualStatus>,
}

impl DiffOverlayModel {
    /// Build an indexed overlay model from a computed [`CircuitDiff`].
    #[must_use]
    pub fn from_diff(diff: &CircuitDiff) -> Self {
        let mut components = BTreeMap::new();
        for c in &diff.components {
            let status = match c.kind {
                ComponentDiffKind::Added => DiffVisualStatus::Added,
                ComponentDiffKind::Removed => DiffVisualStatus::Removed,
                ComponentDiffKind::Moved => DiffVisualStatus::Moved,
                ComponentDiffKind::Modified => DiffVisualStatus::Modified,
            };
            components.insert(c.reference.to_ascii_uppercase(), status);
        }

        let mut nets = BTreeMap::new();
        for n in &diff.nets {
            let status = match n.kind {
                NetDiffKind::Added => DiffVisualStatus::Added,
                NetDiffKind::Removed => DiffVisualStatus::Removed,
                NetDiffKind::Rerouted => DiffVisualStatus::Moved,
                NetDiffKind::Modified => DiffVisualStatus::Modified,
            };
            nets.insert(n.name.to_ascii_lowercase(), status);
        }

        Self {
            mode: DiffViewMode::Overlay,
            focus: None,
            components,
            nets,
        }
    }

    /// Look up the visual status of component `refdes` (case-insensitive).
    #[must_use]
    pub fn component_status(&self, refdes: &str) -> DiffVisualStatus {
        self.components
            .get(&refdes.to_ascii_uppercase())
            .copied()
            .unwrap_or(DiffVisualStatus::Unchanged)
    }

    /// Look up the visual status of net `name` (case-insensitive).
    #[must_use]
    pub fn net_status(&self, name: &str) -> DiffVisualStatus {
        self.nets
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(DiffVisualStatus::Unchanged)
    }

    /// True when `refdes` is the active focused component.
    #[must_use]
    pub fn is_component_focused(&self, refdes: &str) -> bool {
        matches!(
            &self.focus,
            Some(DiffFocusTarget::Component(r)) if r.eq_ignore_ascii_case(refdes)
        )
    }

    /// True when `name` is the active focused net.
    #[must_use]
    pub fn is_net_focused(&self, name: &str) -> bool {
        matches!(
            &self.focus,
            Some(DiffFocusTarget::Net(n)) if n.eq_ignore_ascii_case(name)
        )
    }
}

#[cfg(test)]
mod tests {
    use slabvolt_circuit::diff::diff_circuits;
    use slabvolt_circuit::parse_unchecked;

    use super::*;
    use crate::editor::doc::{CircuitDocument, EditCommand};

    const A: &str = r#"
format = 1
[circuit]
name = "Test"
ground = "gnd"
[[component]]
ref = "R1"
part = "resistor"
at = [100.0, 100.0]
params = { resistance = 10000.0 }
[[component]]
ref = "R2"
part = "resistor"
at = [180.0, 100.0]
params = { resistance = 10000.0 }
[[net]]
name = "n1"
kind = "signal"
pins = ["R1.1", "R2.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2", "R2.2"]
"#;

    const B: &str = r#"
format = 1
[circuit]
name = "Test"
ground = "gnd"
[[component]]
ref = "R1"
part = "resistor"
at = [100.0, 100.0]
params = { resistance = 4700.0 }
[[component]]
ref = "C1"
part = "capacitor"
at = [220.0, 100.0]
params = { capacitance = 1e-7 }
[[net]]
name = "n1"
kind = "signal"
pins = ["R1.1", "C1.1"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2", "C1.2"]
"#;

    #[test]
    fn overlay_model_indexes_statuses_and_focus() {
        let before = parse_unchecked(A).expect("parse A");
        let after = parse_unchecked(B).expect("parse B");
        let diff = diff_circuits(&before, &after);
        let mut model = DiffOverlayModel::from_diff(&diff);

        assert_eq!(model.component_status("r1"), DiffVisualStatus::Modified);
        assert_eq!(model.component_status("R2"), DiffVisualStatus::Removed);
        assert_eq!(model.component_status("C1"), DiffVisualStatus::Added);
        assert_eq!(model.component_status("U1"), DiffVisualStatus::Unchanged);
        assert_eq!(model.net_status("N1"), DiffVisualStatus::Modified);

        assert_eq!(DiffVisualStatus::Added.badge(), "[+]");
        assert_eq!(DiffVisualStatus::Removed.badge(), "[-]");
        assert!(DiffVisualStatus::Removed.is_dashed());
        assert!(!DiffVisualStatus::Added.is_dashed());

        model.focus = Some(DiffFocusTarget::Component("R1".to_owned()));
        assert!(model.is_component_focused("r1"));
        assert!(!model.is_component_focused("R2"));
    }

    #[test]
    fn replace_file_command_is_undoable() {
        let before = parse_unchecked(A).expect("parse A");
        let after = parse_unchecked(B).expect("parse B");
        let mut doc = CircuitDocument::from_file(before.clone(), None);

        doc.apply(EditCommand::ReplaceFile {
            label: "Restore revision".to_owned(),
            file: Box::new(after.clone()),
        })
        .expect("apply replace");

        assert_eq!(doc.file.components.len(), 2);
        assert!(doc.file.components.iter().any(|c| c.reference() == "C1"));
        assert_eq!(doc.undo_label(), Some("Restore revision"));

        assert!(doc.undo());
        assert!(doc.file.components.iter().any(|c| c.reference() == "R2"));
        assert!(!doc.file.components.iter().any(|c| c.reference() == "C1"));

        assert!(doc.redo());
        assert!(doc.file.components.iter().any(|c| c.reference() == "C1"));
    }
}
