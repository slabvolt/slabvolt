//! Headless interactive schematic canvas state machine (E2):
//! tool modes, hit-testing, selection, placement, coalesced drag-move,
//! rotation, deletion, and duplication.

use std::collections::BTreeMap;

use slabvolt_circuit::{CircuitFile, spanned};

use super::doc::{CircuitDocument, DocError, EditCommand, GRID, MergeKey, snap_pt};
use super::palette::{PaletteCatalog, PaletteCategory, PaletteItemKind};
use super::synth::{build_component_entry, build_symbol_entry, ref_prefix_from_ref, synthesize_schematic};

/// Active pointer tool on the schematic canvas (M0 §6.2).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum CanvasTool {
    /// Default selection and manipulation tool.
    #[default]
    Select,
    /// Armed to place a palette item at the snapped cursor position.
    PlaceGhost {
        /// Palette entry id.
        entry_id: String,
        /// Pending clockwise rotation in degrees (`0 | 90 | 180 | 270`).
        rot: u16,
        /// Last snapped world cursor position, if inside the canvas.
        cursor: Option<[f32; 2]>,
    },
    /// Actively dragging one or more selected items.
    DragMove {
        /// World coordinates where the drag started.
        start_world: [f32; 2],
        /// Original positions of dragged components and symbols.
        orig_positions: BTreeMap<String, [f32; 2]>,
        /// Original positions of dragged net labels.
        orig_label_positions: BTreeMap<usize, [f32; 2]>,
        /// Coalescing key so the whole drag commits as one undo step.
        merge_key: MergeKey,
        /// True once the pointer has moved at least one grid step.
        moved: bool,
    },
    /// Rubber-band box selection on empty canvas.
    BoxSelect {
        /// Drag start in world coordinates.
        start: [f32; 2],
        /// Current pointer in world coordinates.
        current: [f32; 2],
    },
}

/// View-only editor state paired with a `CircuitDocument`.
#[derive(Debug, Clone, Default)]
pub struct EditorState {
    /// Active canvas tool.
    pub tool: CanvasTool,
    /// Whether the parts palette panel is expanded.
    pub palette_open: bool,
    /// Current search filter text in the parts palette.
    pub palette_search: String,
    /// Optional active category filter in the parts palette.
    pub palette_category: Option<PaletteCategory>,
    /// Monotonic counter for generating unique drag `MergeKey`s.
    next_drag_id: u64,
}

impl EditorState {
    /// Arm the placement ghost for `entry_id` at 0° rotation.
    pub fn arm_place(&mut self, entry_id: impl Into<String>) {
        self.tool = CanvasTool::PlaceGhost {
            entry_id: entry_id.into(),
            rot: 0,
            cursor: None,
        };
    }

    /// Cancel any active placement, drag, or box-select tool back to `Select`.
    pub fn cancel_tool(&mut self) {
        self.tool = CanvasTool::Select;
    }

    /// Rotate an armed placement ghost by `delta_deg` (multiple of 90°).
    pub fn rotate_ghost(&mut self, delta_deg: i16) -> bool {
        let CanvasTool::PlaceGhost { rot, .. } = &mut self.tool else {
            return false;
        };
        let steps = (((delta_deg / 90) % 4) + 4) as u16 % 4;
        *rot = (*rot + steps * 90) % 360;
        true
    }

    /// Place the currently armed palette item at `world_pt` (snapped to `GRID`).
    ///
    /// Stays in `PlaceGhost` for rapid multi-place and returns the allocated ref.
    pub fn place_at(
        &mut self,
        doc: &mut CircuitDocument,
        catalog: &PaletteCatalog,
        world_pt: [f32; 2],
    ) -> Result<String, DocError> {
        let CanvasTool::PlaceGhost { entry_id, rot, .. } = &self.tool else {
            return Err(DocError::Invalid("no palette item armed".to_owned()));
        };
        let rot = *rot;
        let Some(entry) = catalog.by_id(entry_id) else {
            return Err(DocError::NotFound(format!("unknown palette item '{entry_id}'")));
        };
        let snapped = snap_pt(world_pt);
        let refdes = match &entry.kind {
            PaletteItemKind::Part(part_id) => {
                let Some(part) = catalog.part_file(part_id) else {
                    return Err(DocError::NotFound(format!("unknown library part '{part_id}'")));
                };
                let comp = build_component_entry(doc, entry, part, snapped, rot);
                let refdes = comp.reference().to_owned();
                doc.apply(EditCommand::PlaceComponent { entry: Box::new(comp) })?;
                refdes
            }
            PaletteItemKind::GroundSymbol | PaletteItemKind::PowerSymbol { .. } => {
                let Some(sym) = build_symbol_entry(doc, &entry.kind, snapped, rot) else {
                    return Err(DocError::Invalid(format!("invalid symbol entry '{}'", entry.id)));
                };
                let refdes = sym.reference().to_owned();
                let net = sym.net.clone();
                doc.apply(EditCommand::PlaceSymbol {
                    entry: Box::new(sym),
                    net,
                })?;
                refdes
            }
        };
        doc.selection.clear();
        doc.selection.refs.push(refdes.clone());
        Ok(refdes)
    }

    /// Begin dragging the currently selected components/symbols from `start_world`.
    pub fn begin_drag(&mut self, doc: &CircuitDocument, start_world: [f32; 2]) -> bool {
        let mut orig_positions = BTreeMap::new();
        for r in &doc.selection.refs {
            if let Some(c) = doc
                .file
                .components
                .iter()
                .find(|c| c.reference().eq_ignore_ascii_case(r))
            {
                orig_positions.insert(c.reference().to_owned(), c.at.unwrap_or([0.0, 0.0]));
            } else if let Some(y) = doc.file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(r)) {
                orig_positions.insert(y.reference().to_owned(), y.at);
            }
        }
        let mut orig_label_positions = BTreeMap::new();
        for &idx in &doc.selection.labels {
            if let Some(l) = doc.file.labels.get(idx) {
                orig_label_positions.insert(idx, l.at);
            }
        }
        if orig_positions.is_empty() && orig_label_positions.is_empty() {
            return false;
        }
        self.next_drag_id = self.next_drag_id.wrapping_add(1);
        self.tool = CanvasTool::DragMove {
            start_world,
            orig_positions,
            orig_label_positions,
            merge_key: MergeKey::Move(self.next_drag_id),
            moved: false,
        };
        true
    }

    /// Update an active drag to `current_world`, coalescing into one undo step.
    pub fn update_drag(&mut self, doc: &mut CircuitDocument, current_world: [f32; 2]) -> Result<bool, DocError> {
        let CanvasTool::DragMove {
            start_world,
            orig_positions,
            orig_label_positions,
            merge_key,
            moved,
        } = &mut self.tool
        else {
            return Ok(false);
        };
        let delta = snap_pt([current_world[0] - start_world[0], current_world[1] - start_world[1]]);
        if !*moved && delta[0].abs() < 1e-4 && delta[1].abs() < 1e-4 {
            return Ok(false);
        }
        let moves: Vec<(String, [f32; 2])> = orig_positions
            .iter()
            .map(|(r, p)| (r.clone(), snap_pt([p[0] + delta[0], p[1] + delta[1]])))
            .collect();
        let label_moves: Vec<(usize, [f32; 2])> = orig_label_positions
            .iter()
            .map(|(&idx, p)| (idx, snap_pt([p[0] + delta[0], p[1] + delta[1]])))
            .collect();
        doc.apply_coalesced(
            EditCommand::MoveItems {
                moves,
                label_moves,
                affected_waypoints: Vec::new(),
            },
            Some(merge_key.clone()),
        )?;
        *moved = true;
        Ok(true)
    }

    /// Finish an active drag and return to `Select`.
    pub fn finish_drag(&mut self) {
        if matches!(self.tool, CanvasTool::DragMove { .. }) {
            self.tool = CanvasTool::Select;
        }
    }

    /// Begin rubber-band box selection at `start_world`.
    pub fn begin_box_select(&mut self, start_world: [f32; 2]) {
        self.tool = CanvasTool::BoxSelect {
            start: start_world,
            current: start_world,
        };
    }

    /// Update rubber-band box selection to `current_world`.
    pub fn update_box_select(&mut self, current_world: [f32; 2]) {
        if let CanvasTool::BoxSelect { current, .. } = &mut self.tool {
            *current = current_world;
        }
    }

    /// Finish rubber-band box selection, populating `doc.selection.refs`.
    pub fn finish_box_select(&mut self, doc: &mut CircuitDocument, catalog: &PaletteCatalog, additive: bool) {
        let CanvasTool::BoxSelect { start, current } = self.tool.clone() else {
            return;
        };
        let hits = hit_test_box(&doc.file, catalog, start, current);
        if !additive {
            doc.selection.clear();
        }
        for r in hits {
            if !doc
                .selection
                .refs
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&r))
            {
                doc.selection.refs.push(r);
            }
        }
        self.tool = CanvasTool::Select;
    }
}

/// World-space bounding box `[min_x, min_y, max_x, max_y]` of a component or symbol.
pub fn item_world_bounds(file: &CircuitFile, catalog: &PaletteCatalog, refdes: &str) -> Option<[f32; 4]> {
    if let Some(c) = file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
    {
        let origin = c.at.unwrap_or([0.0, 0.0]);
        let body = if let Some(sch) = &c.schematic {
            sch.body
        } else {
            let part = catalog.part_file(c.part_id())?;
            synthesize_schematic(part, c.rot).body
        };
        return Some([
            origin[0] + body[0].min(body[2]),
            origin[1] + body[1].min(body[3]),
            origin[0] + body[0].max(body[2]),
            origin[1] + body[1].max(body[3]),
        ]);
    }
    if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(refdes)) {
        return Some([
            y.at[0] + y.body[0].min(y.body[2]),
            y.at[1] + y.body[1].min(y.body[3]),
            y.at[0] + y.body[0].max(y.body[2]),
            y.at[1] + y.body[1].max(y.body[3]),
        ]);
    }
    None
}

fn pt_in_bounds(pt: [f32; 2], b: [f32; 4], pad: f32) -> bool {
    pt[0] >= b[0] - pad && pt[0] <= b[2] + pad && pt[1] >= b[1] - pad && pt[1] <= b[3] + pad
}

fn rects_intersect(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

/// Hit-test a world coordinate against components and symbols (topmost/last wins).
pub fn hit_test_ref(file: &CircuitFile, catalog: &PaletteCatalog, world_pt: [f32; 2]) -> Option<String> {
    let pad = 2.0;
    for y in file.symbols.iter().rev() {
        if let Some(b) = item_world_bounds(file, catalog, y.reference())
            && pt_in_bounds(world_pt, b, pad)
        {
            return Some(y.reference().to_owned());
        }
    }
    for c in file.components.iter().rev() {
        if let Some(b) = item_world_bounds(file, catalog, c.reference())
            && pt_in_bounds(world_pt, b, pad)
        {
            return Some(c.reference().to_owned());
        }
    }
    None
}

/// Return all component and symbol refs whose world bounds intersect the rect `a..=b`.
pub fn hit_test_box(file: &CircuitFile, catalog: &PaletteCatalog, a: [f32; 2], b: [f32; 2]) -> Vec<String> {
    let sel = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
    let mut hits = Vec::new();
    for c in &file.components {
        if let Some(bounds) = item_world_bounds(file, catalog, c.reference())
            && rects_intersect(sel, bounds)
        {
            hits.push(c.reference().to_owned());
        }
    }
    for y in &file.symbols {
        if let Some(bounds) = item_world_bounds(file, catalog, y.reference())
            && rects_intersect(sel, bounds)
        {
            hits.push(y.reference().to_owned());
        }
    }
    hits
}

/// Rotate the current selection by `delta_deg` (multiple of 90°).
pub fn rotate_selected(doc: &mut CircuitDocument, delta_deg: i16) -> Result<bool, DocError> {
    if doc.selection.refs.is_empty() && doc.selection.labels.is_empty() {
        return Ok(false);
    }
    let refs = doc.selection.refs.clone();
    let label_indices = doc.selection.labels.clone();
    doc.apply(EditCommand::RotateItems {
        refs,
        label_indices,
        delta_deg,
    })?;
    Ok(true)
}

/// Delete the current selection and clear `doc.selection`.
pub fn delete_selected(doc: &mut CircuitDocument) -> Result<bool, DocError> {
    if doc.selection.is_empty() {
        return Ok(false);
    }
    let refs = doc.selection.refs.clone();
    let nets = doc.selection.nets.clone();
    let labels = doc.selection.labels.clone();
    doc.apply(EditCommand::DeleteSelection { refs, nets, labels })?;
    doc.selection.clear();
    Ok(true)
}

/// Duplicate selected components and symbols with auto-incremented refs offset
/// by `2 * GRID` (`[8.0, 8.0]`), selecting the newly created copies.
pub fn duplicate_selected(doc: &mut CircuitDocument) -> Result<Vec<String>, DocError> {
    if doc.selection.refs.is_empty() {
        return Ok(Vec::new());
    }
    let offset = 2.0 * GRID;
    let selected_refs = doc.selection.refs.clone();
    let mut created = Vec::new();

    for r in &selected_refs {
        if let Some(orig) = doc
            .file
            .components
            .iter()
            .find(|c| c.reference().eq_ignore_ascii_case(r))
            .cloned()
        {
            let prefix = ref_prefix_from_ref(orig.reference());
            let new_ref = doc.allocate_ref(prefix);
            let mut copy = orig;
            copy.reference = spanned(new_ref.clone());
            let pos = copy.at.unwrap_or([0.0, 0.0]);
            copy.at = Some(snap_pt([pos[0] + offset, pos[1] + offset]));
            if let Some(sch) = &mut copy.schematic {
                sch.id = None;
                sch.label = None;
            }
            doc.apply(EditCommand::PlaceComponent { entry: Box::new(copy) })?;
            created.push(new_ref);
        } else if let Some(orig) = doc
            .file
            .symbols
            .iter()
            .find(|s| s.reference().eq_ignore_ascii_case(r))
            .cloned()
        {
            let prefix = ref_prefix_from_ref(orig.reference());
            let new_ref = doc.allocate_ref(prefix);
            let mut copy = orig;
            copy.reference = spanned(new_ref.clone());
            copy.id = None;
            copy.at = snap_pt([copy.at[0] + offset, copy.at[1] + offset]);
            let net = copy.net.clone();
            doc.apply(EditCommand::PlaceSymbol {
                entry: Box::new(copy),
                net,
            })?;
            created.push(new_ref);
        }
    }

    if !created.is_empty() {
        doc.selection.clear();
        doc.selection.refs = created.clone();
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::catalog;

    #[test]
    fn arm_rotate_place_and_cancel_workflow() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();

        state.arm_place("generic.resistor");
        assert!(matches!(state.tool, CanvasTool::PlaceGhost { rot: 0, .. }));

        assert!(state.rotate_ghost(90));
        assert!(matches!(state.tool, CanvasTool::PlaceGhost { rot: 90, .. }));
        assert!(state.rotate_ghost(-90));
        assert!(matches!(state.tool, CanvasTool::PlaceGhost { rot: 0, .. }));
        assert!(state.rotate_ghost(-90));
        assert!(matches!(state.tool, CanvasTool::PlaceGhost { rot: 270, .. }));

        let r1 = state.place_at(&mut doc, cat, [41.0, 62.0]).expect("place R1");
        assert_eq!(r1, "R1");
        assert_eq!(doc.file.components[0].at, Some([40.0, 64.0]));
        assert_eq!(doc.file.components[0].rot, 270);
        // Stays in PlaceGhost for multi-place
        assert!(matches!(state.tool, CanvasTool::PlaceGhost { .. }));

        let r2 = state.place_at(&mut doc, cat, [120.0, 64.0]).expect("place R2");
        assert_eq!(r2, "R2");
        assert_eq!(doc.selection.refs, vec!["R2".to_owned()]);

        state.cancel_tool();
        assert_eq!(state.tool, CanvasTool::Select);
    }

    #[test]
    fn hit_test_ref_and_box_select_find_placed_items() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();

        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [40.0, 40.0]).expect("R1"); // body [40..64, 40..88]
        state.arm_place("symbol.ground");
        state.place_at(&mut doc, cat, [160.0, 40.0]).expect("GND1"); // body [160..184, 40..52]
        state.cancel_tool();

        assert_eq!(hit_test_ref(&doc.file, cat, [52.0, 60.0]).as_deref(), Some("R1"));
        assert_eq!(hit_test_ref(&doc.file, cat, [170.0, 46.0]).as_deref(), Some("GND1"));
        assert_eq!(hit_test_ref(&doc.file, cat, [0.0, 0.0]), None);

        // Box covering both
        let both = hit_test_box(&doc.file, cat, [30.0, 30.0], [190.0, 100.0]);
        assert_eq!(both, vec!["R1".to_owned(), "GND1".to_owned()]);

        // Box-select gesture populates selection
        state.begin_box_select([30.0, 30.0]);
        state.update_box_select([70.0, 95.0]);
        state.finish_box_select(&mut doc, cat, false);
        assert_eq!(doc.selection.refs, vec!["R1".to_owned()]);
        assert_eq!(state.tool, CanvasTool::Select);
    }

    #[test]
    fn drag_move_coalesces_into_single_undo_step() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();

        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [40.0, 40.0]).expect("R1");
        state.cancel_tool();

        let pos_before = doc.position;
        assert!(state.begin_drag(&doc, [50.0, 50.0]));
        state.update_drag(&mut doc, [58.0, 54.0]).expect("step 1");
        state.update_drag(&mut doc, [70.0, 66.0]).expect("step 2");
        state.finish_drag();

        // Moved by +20, +16 snapped
        assert_eq!(doc.file.components[0].at, Some([60.0, 56.0]));
        assert_eq!(doc.position, pos_before + 1, "drag must coalesce to 1 undo entry");

        // Single undo restores exact pre-drag position
        assert!(doc.undo());
        assert_eq!(doc.file.components[0].at, Some([40.0, 40.0]));
    }

    #[test]
    fn rotate_delete_and_duplicate_selection() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();

        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [40.0, 40.0]).expect("R1");
        state.cancel_tool();

        // Rotate R1 by 90 deg
        assert!(rotate_selected(&mut doc, 90).expect("rotate"));
        assert_eq!(doc.file.components[0].rot, 90);

        // Duplicate R1 -> R2 offset by [8.0, 8.0]
        let duped = duplicate_selected(&mut doc).expect("duplicate");
        assert_eq!(duped, vec!["R2".to_owned()]);
        assert_eq!(doc.file.components.len(), 2);
        assert_eq!(doc.file.components[1].reference(), "R2");
        assert_eq!(doc.file.components[1].at, Some([48.0, 48.0]));
        assert_eq!(doc.file.components[1].rot, 90);
        assert_eq!(doc.selection.refs, vec!["R2".to_owned()]);

        // Delete R2
        assert!(delete_selected(&mut doc).expect("delete"));
        assert_eq!(doc.file.components.len(), 1);
        assert!(doc.selection.is_empty());
    }
}
