//! Headless interactive breadboard editor state machine (#172):
//! placing parts onto holes, hole-to-hole drag move, rotation, jumper wiring
//! with live schematic net sync, selection, and hit-testing — all backed by
//! the shared [`CircuitDocument`] undo/redo command stack.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use slabvolt_circuit::breadboard::{BreadboardView, HoleId, JumperColor, RailPolarity, StripId, build_breadboard};
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::{BreadboardKind, CircuitFile, ComponentBreadboard, NetKind, spanned};

use super::canvas::{CanvasTool, EditorState, delete_selected};
use super::doc::{CircuitDocument, DocError, EditCommand, MergeKey, PinRef, snap_pt};
use super::palette::{PaletteCatalog, PaletteItemKind};
use super::synth::build_component_entry;

/// Active pointer tool on the breadboard canvas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BreadboardTool {
    /// Default selection and hole-to-hole drag tool.
    #[default]
    Select,
    /// Armed to place an existing unplaced schematic component onto a hole.
    PlaceExisting {
        /// Reference designator of the unplaced component.
        refdes: String,
        /// Pending clockwise rotation in 90° steps.
        rot: u16,
    },
    /// Interactive click-to-wire jumper tool (`W` shortcut).
    JumperWire {
        /// Starting hole clicked so far, if any.
        start: Option<HoleId>,
    },
}

/// Active hole-to-hole component drag state on the breadboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadboardDrag {
    /// Reference designator being dragged.
    pub refdes: String,
    /// Original anchor hole when the drag started.
    pub orig_hole: HoleId,
    /// Most recent anchor hole the component was moved to.
    pub current_hole: HoleId,
    /// Current clockwise rotation in 90° steps.
    pub rot: u16,
    /// Coalescing key so the whole drag commits as one undo step.
    pub merge_key: MergeKey,
    /// True once the component moved to at least one different hole.
    pub moved: bool,
}

/// View-only breadboard editor state paired with [`EditorState`].
#[derive(Debug, Clone, Default)]
pub struct BreadboardEditorState {
    /// Active breadboard pointer tool.
    pub tool: BreadboardTool,
    /// Zero-based indices of currently selected `[[breadboard.jumper]]` entries.
    pub selected_jumpers: Vec<usize>,
    /// Active component drag state, if any.
    pub drag: Option<BreadboardDrag>,
    /// Chosen jumper colour (`None` auto-picks from the net kind / rail polarity).
    pub jumper_color: Option<JumperColor>,
    /// Monotonic counter for generating unique breadboard drag `MergeKey`s.
    next_drag_id: u64,
}

impl BreadboardEditorState {
    /// Arm the hole-to-hole jumper wiring tool.
    pub fn arm_jumper(&mut self) {
        self.drag = None;
        self.tool = BreadboardTool::JumperWire { start: None };
    }

    /// Arm placement of an existing unplaced schematic component onto a hole.
    pub fn arm_place_existing(&mut self, refdes: impl Into<String>) {
        self.drag = None;
        self.tool = BreadboardTool::PlaceExisting {
            refdes: refdes.into(),
            rot: 0,
        };
    }

    /// Cancel any active breadboard tool or drag back to [`BreadboardTool::Select`].
    pub fn cancel_tool(&mut self) {
        self.drag = None;
        self.tool = BreadboardTool::Select;
    }

    /// Rotate an armed [`BreadboardTool::PlaceExisting`] ghost by `delta_deg` (multiple of 90°).
    pub fn rotate_ghost(&mut self, delta_deg: i16) -> bool {
        let BreadboardTool::PlaceExisting { rot, .. } = &mut self.tool else {
            return false;
        };
        let steps = (((delta_deg / 90) % 4) + 4) as u16 % 4;
        *rot = (*rot + steps * 90) % 360;
        true
    }

    /// Clear selected jumpers.
    pub fn clear_selection(&mut self) {
        self.selected_jumpers.clear();
    }

    /// Allocate a fresh [`MergeKey::MoveBreadboard`] for a drag gesture.
    pub fn next_drag_merge_key(&mut self) -> MergeKey {
        self.next_drag_id = self.next_drag_id.wrapping_add(1);
        MergeKey::MoveBreadboard(self.next_drag_id)
    }
}

/// Result of wiring a breadboard jumper between two holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireBreadboardOutcome {
    /// Index of the newly appended jumper in `file.breadboard.jumpers`.
    pub jumper_index: usize,
    /// Schematic pins connected alongside the jumper, if it bridged two nets.
    pub connected_pins: Option<(PinRef, PinRef)>,
}

/// Pick a tidy, non-overlapping schematic coordinate for a component placed
/// from the breadboard view.
fn next_open_schematic_pos(file: &CircuitFile) -> [f32; 2] {
    let mut max_x: f32 = 40.0;
    let mut base_y: f32 = 80.0;
    let mut count = 0usize;
    for c in &file.components {
        if let Some(at) = c.at {
            max_x = max_x.max(at[0] + 64.0);
            base_y = at[1];
            count += 1;
        }
    }
    if count == 0 {
        snap_pt([80.0, 80.0])
    } else {
        snap_pt([max_x, base_y])
    }
}

/// Place the currently armed Parts Palette item (`CanvasTool::PlaceGhost`) onto
/// `hole` on the breadboard AND into the schematic as a single undoable step.
///
/// Parts without `[breadboard]` footprint metadata are rejected rather than
/// silently guessing holes.
pub fn place_palette_on_breadboard(
    doc: &mut CircuitDocument,
    editor: &mut EditorState,
    catalog: &PaletteCatalog,
    hole: HoleId,
) -> Result<String, DocError> {
    let CanvasTool::PlaceGhost { entry_id, rot, .. } = &editor.tool else {
        return Err(DocError::Invalid("no palette item armed".to_owned()));
    };
    let rot = *rot % 360;
    let Some(entry) = catalog.by_id(entry_id) else {
        return Err(DocError::NotFound(format!("unknown palette item '{entry_id}'")));
    };
    let PaletteItemKind::Part(part_id) = &entry.kind else {
        return Err(DocError::Invalid(
            "power and ground symbols belong on the schematic; wire to the breadboard power rails instead".to_owned(),
        ));
    };
    let Some(part) = catalog.part_file(part_id) else {
        return Err(DocError::NotFound(format!("unknown library part '{part_id}'")));
    };
    if part.breadboard.is_none() {
        return Err(DocError::Invalid(format!(
            "{} has no [breadboard] physical dimensions yet; place it on the schematic instead",
            entry.name
        )));
    }

    let sch_pos = next_open_schematic_pos(&doc.file);
    let mut comp = build_component_entry(doc, entry, part, sch_pos, 0);
    let refdes = comp.reference().to_owned();
    comp.breadboard = Some(ComponentBreadboard {
        board: None,
        hole: spanned(hole.to_string()),
        rot,
        pin_holes: BTreeMap::new(),
    });

    if doc.file.breadboard.is_none() {
        doc.apply(EditCommand::Batch {
            label: format!("Place {refdes} at {hole}"),
            cmds: vec![
                EditCommand::SetBreadboardKind {
                    kind: BreadboardKind::Board830,
                },
                EditCommand::PlaceComponent { entry: Box::new(comp) },
            ],
        })?;
    } else {
        doc.apply(EditCommand::PlaceComponent { entry: Box::new(comp) })?;
    }

    doc.selection.clear();
    doc.selection.refs.push(refdes.clone());
    editor.breadboard.clear_selection();
    Ok(refdes)
}

/// Place an existing unplaced schematic component onto `hole` on the breadboard.
pub fn place_existing_on_breadboard(
    doc: &mut CircuitDocument,
    refdes: &str,
    hole: HoleId,
    rot: u16,
) -> Result<(), DocError> {
    doc.apply(EditCommand::PlaceOnBreadboard {
        refdes: refdes.to_owned(),
        hole: hole.to_string(),
        rot: rot % 360,
        pin_holes: BTreeMap::new(),
    })?;
    doc.selection.clear();
    doc.selection.refs.push(refdes.to_owned());
    Ok(())
}

/// Move a placed component to `hole` on the breadboard, optionally coalescing
/// continuous drag steps under `merge_key`.
pub fn move_component_on_breadboard(
    doc: &mut CircuitDocument,
    refdes: &str,
    hole: HoleId,
    rot: u16,
    merge_key: Option<MergeKey>,
) -> Result<(), DocError> {
    doc.apply_coalesced(
        EditCommand::PlaceOnBreadboard {
            refdes: refdes.to_owned(),
            hole: hole.to_string(),
            rot: rot % 360,
            pin_holes: BTreeMap::new(),
        },
        merge_key,
    )
}

/// Rotate all currently selected components that are placed on the breadboard
/// by `delta_deg` (must be a multiple of 90°).
pub fn rotate_selected_on_breadboard(doc: &mut CircuitDocument, delta_deg: i16) -> Result<bool, DocError> {
    if delta_deg % 90 != 0 {
        return Err(DocError::Invalid(format!(
            "rotation delta must be a multiple of 90° (got {delta_deg})"
        )));
    }
    let steps = (((delta_deg / 90) % 4) + 4) as u16 % 4;
    let mut cmds = Vec::new();
    for r in &doc.selection.refs {
        if let Some(comp) = doc
            .file
            .components
            .iter()
            .find(|c| c.reference().eq_ignore_ascii_case(r))
            && let Some(bb) = &comp.breadboard
        {
            let new_rot = (bb.rot + steps * 90) % 360;
            cmds.push(EditCommand::PlaceOnBreadboard {
                refdes: comp.reference().to_owned(),
                hole: bb.hole.get_ref().clone(),
                rot: new_rot,
                pin_holes: bb.pin_holes.clone(),
            });
        }
    }
    if cmds.is_empty() {
        return Ok(false);
    }
    if cmds.len() == 1 {
        let cmd = cmds.remove(0);
        doc.apply(cmd)?;
    } else {
        doc.apply(EditCommand::Batch {
            label: "Rotate breadboard parts".to_owned(),
            cmds,
        })?;
    }
    Ok(true)
}

/// Unplace all currently selected placed components from the breadboard while
/// keeping them in the schematic.
pub fn unplace_selected_from_breadboard(doc: &mut CircuitDocument) -> Result<bool, DocError> {
    let mut cmds = Vec::new();
    for r in &doc.selection.refs {
        if let Some(comp) = doc
            .file
            .components
            .iter()
            .find(|c| c.reference().eq_ignore_ascii_case(r))
            && comp.breadboard.is_some()
        {
            cmds.push(EditCommand::UnplaceFromBreadboard {
                refdes: comp.reference().to_owned(),
            });
        }
    }
    if cmds.is_empty() {
        return Ok(false);
    }
    if cmds.len() == 1 {
        let cmd = cmds.remove(0);
        doc.apply(cmd)?;
    } else {
        doc.apply(EditCommand::Batch {
            label: "Unplace from breadboard".to_owned(),
            cmds,
        })?;
    }
    Ok(true)
}

/// Delete selected breadboard jumpers and/or selected components/nets as one
/// undoable step.
pub fn delete_breadboard_selection(
    doc: &mut CircuitDocument,
    bb_editor: &mut BreadboardEditorState,
) -> Result<bool, DocError> {
    if bb_editor.selected_jumpers.is_empty() {
        if doc.selection.is_empty() {
            return Ok(false);
        }
        delete_selected(doc)?;
        return Ok(true);
    }

    let jumper_count = doc.file.breadboard.as_ref().map_or(0, |b| b.jumpers.len());
    let mut indices: Vec<usize> = bb_editor
        .selected_jumpers
        .iter()
        .copied()
        .filter(|&i| i < jumper_count)
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices.reverse();

    if indices.is_empty() && doc.selection.is_empty() {
        bb_editor.selected_jumpers.clear();
        return Ok(false);
    }

    let mut cmds: Vec<EditCommand> = indices
        .into_iter()
        .map(|index| EditCommand::RemoveBreadboardJumper { index })
        .collect();
    if !doc.selection.is_empty() {
        cmds.push(EditCommand::DeleteSelection {
            refs: doc.selection.refs.clone(),
            nets: doc.selection.nets.clone(),
            labels: doc.selection.labels.clone(),
        });
    }

    if cmds.len() == 1 {
        let cmd = cmds.remove(0);
        doc.apply(cmd)?;
    } else {
        doc.apply(EditCommand::Batch {
            label: "Delete breadboard selection".to_owned(),
            cmds,
        })?;
    }
    bb_editor.selected_jumpers.clear();
    doc.selection.clear();
    Ok(true)
}

/// Collect all strips electrically reachable from `start` via existing jumpers.
fn reachable_strips(view: &BreadboardView, start: StripId) -> BTreeSet<StripId> {
    let mut adj: BTreeMap<StripId, Vec<StripId>> = BTreeMap::new();
    for j in &view.jumpers {
        let a = j.from.strip();
        let b = j.to.strip();
        if a != b {
            adj.entry(a).or_default().push(b);
            adj.entry(b).or_default().push(a);
        }
    }
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(start);
    queue.push_back(start);
    while let Some(cur) = queue.pop_front() {
        if let Some(nbrs) = adj.get(&cur) {
            for &next in nbrs {
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
    }
    visited
}

fn net_kind_of(file: &CircuitFile, net_name: &str) -> NetKind {
    file.nets
        .iter()
        .find(|n| n.name().eq_ignore_ascii_case(net_name))
        .map_or(NetKind::Signal, |n| n.kind)
}

fn find_pin_on_strips(view: &BreadboardView, strips: &BTreeSet<StripId>) -> Option<(PinRef, Option<String>)> {
    for comp in &view.placed {
        for pin in &comp.pins {
            if strips.contains(&pin.hole.strip()) {
                return Some((PinRef::new(&comp.reference, &pin.pin), pin.net.clone()));
            }
        }
    }
    None
}

fn strip_has_rail_polarity(strips: &BTreeSet<StripId>, polarity: RailPolarity) -> bool {
    strips
        .iter()
        .any(|s| matches!(s, StripId::Rail { polarity: p, .. } if *p == polarity))
}

/// Add a hole-to-hole jumper wire between `from` and `to` and, when the jumper
/// safely bridges two component pins on different schematic nets, connect them
/// in `CircuitFile.nets` inside the same atomic undo step.
///
/// If the jumper would short opposite power/ground rails (e.g. `T+` to `T-`, or
/// a `Power` net to a `Ground` net), the jumper is still placed on the board so
/// physical checks immediately surface the `RailShort` error without corrupting
/// the schematic's power/ground nets.
pub fn wire_breadboard_holes(
    doc: &mut CircuitDocument,
    lib: &PartsIndex,
    from: HoleId,
    to: HoleId,
    explicit_color: Option<JumperColor>,
) -> Result<WireBreadboardOutcome, DocError> {
    if from == to {
        return Err(DocError::Invalid(format!(
            "jumper endpoints must differ (both '{from}')"
        )));
    }

    let view = build_breadboard(&doc.file, lib);
    let from_strips = reachable_strips(&view, from.strip());
    let to_strips = reachable_strips(&view, to.strip());

    let pin_a = find_pin_on_strips(&view, &from_strips);
    let pin_b = find_pin_on_strips(&view, &to_strips);

    let rail_short = (strip_has_rail_polarity(&from_strips, RailPolarity::Plus)
        && strip_has_rail_polarity(&to_strips, RailPolarity::Minus))
        || (strip_has_rail_polarity(&from_strips, RailPolarity::Minus)
            && strip_has_rail_polarity(&to_strips, RailPolarity::Plus));

    let connect_pins = if rail_short {
        None
    } else if let (Some((pa, net_a)), Some((pb, net_b))) = (&pin_a, &pin_b) {
        let same_pin = pa == pb;
        let same_net = match (net_a, net_b) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let incompatible_rails = match (net_a, net_b) {
            (Some(a), Some(b)) => {
                let ka = net_kind_of(&doc.file, a);
                let kb = net_kind_of(&doc.file, b);
                matches!(
                    (ka, kb),
                    (NetKind::Power, NetKind::Ground)
                        | (NetKind::Ground, NetKind::Power)
                        | (NetKind::Power, NetKind::Power)
                ) && !a.eq_ignore_ascii_case(b)
            }
            _ => false,
        };
        if !same_pin && !same_net && !incompatible_rails {
            Some((pa.clone(), pb.clone()))
        } else {
            None
        }
    } else {
        None
    };

    let inferred_net = pin_a
        .as_ref()
        .and_then(|(_, n)| n.clone())
        .or_else(|| pin_b.as_ref().and_then(|(_, n)| n.clone()));
    let chosen_color = explicit_color.unwrap_or_else(|| {
        if strip_has_rail_polarity(&from_strips, RailPolarity::Plus)
            || strip_has_rail_polarity(&to_strips, RailPolarity::Plus)
        {
            JumperColor::Red
        } else if strip_has_rail_polarity(&from_strips, RailPolarity::Minus)
            || strip_has_rail_polarity(&to_strips, RailPolarity::Minus)
        {
            JumperColor::Black
        } else if let Some(ref net_name) = inferred_net {
            let kind = net_kind_of(&doc.file, net_name);
            JumperColor::for_net(kind, view.jumpers.len())
        } else {
            JumperColor::for_net(NetKind::Signal, view.jumpers.len())
        }
    });

    let add_cmd = EditCommand::AddBreadboardJumper {
        from: from.to_string(),
        to: to.to_string(),
        color: Some(chosen_color.as_str().to_owned()),
        net: inferred_net,
        note: None,
    };

    if let Some((ref pa, ref pb)) = connect_pins {
        doc.apply(EditCommand::Batch {
            label: format!("Jumper {from} to {to}"),
            cmds: vec![
                add_cmd,
                EditCommand::ConnectPins {
                    from: pa.clone(),
                    to: pb.clone(),
                    waypoints: Vec::new(),
                },
            ],
        })?;
    } else {
        doc.apply(add_cmd)?;
    }

    let jumper_index = doc
        .file
        .breadboard
        .as_ref()
        .map_or(0, |b| b.jumpers.len().saturating_sub(1));

    Ok(WireBreadboardOutcome {
        jumper_index,
        connected_pins: connect_pins,
    })
}

/// Hit-test placed components at physical millimetre coordinates `(x_mm, y_mm)`.
///
/// Checks in reverse draw order so the topmost component wins.
#[must_use]
pub fn hit_test_breadboard_component(view: &BreadboardView, x_mm: f64, y_mm: f64) -> Option<String> {
    const PAD_MM: f64 = 0.7;
    for comp in view.placed.iter().rev() {
        let [x0, y0, x1, y1] = comp.body_rect_mm;
        if x_mm >= x0 - PAD_MM && x_mm <= x1 + PAD_MM && y_mm >= y0 - PAD_MM && y_mm <= y1 + PAD_MM {
            return Some(comp.reference.clone());
        }
    }
    None
}

/// Hit-test routed jumpers at physical millimetre coordinates `(x_mm, y_mm)`
/// within `tol_mm`, returning the closest jumper index.
#[must_use]
pub fn hit_test_breadboard_jumper(view: &BreadboardView, x_mm: f64, y_mm: f64, tol_mm: f64) -> Option<usize> {
    let max_d2 = tol_mm * tol_mm;
    let mut best: Option<(usize, f64)> = None;
    for j in &view.jumpers {
        for seg in j.path_mm.windows(2) {
            let d2 = point_to_segment_dist2(x_mm, y_mm, seg[0][0], seg[0][1], seg[1][0], seg[1][1]);
            if d2 <= max_d2 && best.is_none_or(|(_, bd2)| d2 < bd2) {
                best = Some((j.index, d2));
            }
        }
    }
    best.map(|(idx, _)| idx)
}

fn point_to_segment_dist2(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-12 {
        return (px - ax).powi(2) + (py - ay).powi(2);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
    let qx = ax + t * dx;
    let qy = ay + t * dy;
    (px - qx).powi(2) + (py - qy).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::palette::catalog;
    use crate::kind::DemoKind;
    use slabvolt_circuit::breadboard::{FindingKind, TerminalRow};

    #[test]
    fn place_palette_part_on_breadboard_syncs_schematic_and_undoes() {
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        let cat = catalog();

        editor.arm_place("generic.resistor");
        let hole = HoleId::Terminal {
            col: 12,
            row: TerminalRow::E,
        };
        let refdes = place_palette_on_breadboard(&mut doc, &mut editor, cat, hole).expect("place resistor");
        assert_eq!(refdes, "R1");
        assert_eq!(doc.file.components.len(), 1);
        assert!(doc.file.components[0].schematic.is_some());
        assert_eq!(
            doc.file.components[0]
                .breadboard
                .as_ref()
                .map(|b| b.hole.get_ref().as_str()),
            Some("E12")
        );

        assert!(doc.undo());
        assert!(doc.file.components.is_empty());
        assert!(doc.redo());
        assert_eq!(doc.file.components.len(), 1);
    }

    #[test]
    fn wire_breadboard_holes_connects_schematic_nets_and_undoes_atomically() {
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        let cat = catalog();
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");

        editor.arm_place("generic.resistor");
        let r1 = place_palette_on_breadboard(
            &mut doc,
            &mut editor,
            cat,
            HoleId::Terminal {
                col: 10,
                row: TerminalRow::E,
            },
        )
        .expect("R1");
        let r2 = place_palette_on_breadboard(
            &mut doc,
            &mut editor,
            cat,
            HoleId::Terminal {
                col: 20,
                row: TerminalRow::E,
            },
        )
        .expect("R2");
        assert_eq!(r1, "R1");
        assert_eq!(r2, "R2");

        let nets_before = doc.file.nets.len();
        let from = HoleId::Terminal {
            col: 10,
            row: TerminalRow::A,
        };
        let to = HoleId::Terminal {
            col: 20,
            row: TerminalRow::A,
        };
        let outcome = wire_breadboard_holes(&mut doc, lib, from, to, None).expect("wire jumper");
        assert!(outcome.connected_pins.is_some(), "expected schematic net sync");
        assert_eq!(doc.file.breadboard.as_ref().unwrap().jumpers.len(), 1);
        assert!(
            doc.file.nets.iter().any(|n| n.pins.len() >= 2),
            "expected merged 2-pin net in schematic"
        );

        assert!(doc.undo());
        assert!(doc.file.breadboard.as_ref().unwrap().jumpers.is_empty());
        assert_eq!(doc.file.nets.len(), nets_before);
        assert!(!doc.file.nets.iter().any(|n| n.pins.len() >= 2));
    }

    #[test]
    fn wire_breadboard_rail_short_places_jumper_and_flags_error() {
        let mut doc = CircuitDocument::new_empty();
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");

        let from = HoleId::parse("T+2", BreadboardKind::Board830).unwrap();
        let to = HoleId::parse("T-2", BreadboardKind::Board830).unwrap();
        let outcome = wire_breadboard_holes(&mut doc, lib, from, to, Some(JumperColor::Red)).expect("place short");
        assert!(outcome.connected_pins.is_none());

        let view = build_breadboard(&doc.file, lib);
        assert!(
            view.findings.iter().any(|f| f.kind == FindingKind::RailShort),
            "expected RailShort finding after shorting T+2 to T-2"
        );
    }

    #[test]
    fn rotate_unplace_and_delete_breadboard_selection() {
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        let cat = catalog();
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");

        editor.arm_place("generic.resistor");
        place_palette_on_breadboard(
            &mut doc,
            &mut editor,
            cat,
            HoleId::Terminal {
                col: 15,
                row: TerminalRow::E,
            },
        )
        .unwrap();

        assert!(rotate_selected_on_breadboard(&mut doc, 90).unwrap());
        assert_eq!(doc.file.components[0].breadboard.as_ref().unwrap().rot, 90);

        let from = HoleId::parse("A15", BreadboardKind::Board830).unwrap();
        let to = HoleId::parse("A25", BreadboardKind::Board830).unwrap();
        let out = wire_breadboard_holes(&mut doc, lib, from, to, None).unwrap();
        doc.selection.clear();
        editor.breadboard.selected_jumpers = vec![out.jumper_index];
        assert!(delete_breadboard_selection(&mut doc, &mut editor.breadboard).unwrap());
        assert!(doc.file.breadboard.as_ref().unwrap().jumpers.is_empty());

        doc.selection.refs = vec!["R1".to_owned()];
        assert!(unplace_selected_from_breadboard(&mut doc).unwrap());
        assert!(doc.file.components[0].breadboard.is_none());
        assert_eq!(doc.file.components.len(), 1);
    }

    #[test]
    fn hit_test_breadboard_component_and_jumper() {
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");
        let blink = slabvolt_circuit::parse(crate::session_sim::demo_file(DemoKind::Blink).text).expect("blink");
        let view = build_breadboard(&blink, lib);

        let comp = view.placed.iter().find(|c| !c.off_board).expect("on-board part");
        let cx = 0.5 * (comp.body_rect_mm[0] + comp.body_rect_mm[2]);
        let cy = 0.5 * (comp.body_rect_mm[1] + comp.body_rect_mm[3]);
        assert_eq!(
            hit_test_breadboard_component(&view, cx, cy).as_deref(),
            Some(comp.reference.as_str())
        );

        let j = &view.jumpers[0];
        let mx = 0.5 * (j.path_mm[0][0] + j.path_mm[1][0]);
        let my = 0.5 * (j.path_mm[0][1] + j.path_mm[1][1]);
        assert_eq!(hit_test_breadboard_jumper(&view, mx, my, 1.5), Some(j.index));
    }
}
