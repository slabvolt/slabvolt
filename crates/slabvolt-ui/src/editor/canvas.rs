//! Headless interactive schematic canvas state machine (E2):
//! tool modes, hit-testing, selection, placement, coalesced drag-move,
//! rotation, deletion, and duplication.

use std::collections::BTreeMap;

use slabvolt_circuit::{CircuitFile, spanned};

use super::breadboard::BreadboardEditorState;
use super::doc::{CircuitDocument, DocError, EditCommand, GRID, MergeKey, snap_pt};
use super::inspector::GroupFilter;
use super::palette::{PaletteCatalog, PaletteCategory, PaletteItemKind};
use super::synth::{build_component_entry, build_symbol_entry, ref_prefix_from_ref, synthesize_schematic};
use super::wire::{
    LabelPlaceOutcome, WireClickOutcome, WireSegmentHit, WireStart, place_label_at, segment_drag_waypoints, wire_click,
};
use crate::wiring::Schematic;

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
    /// Interactive click-to-wire tool (`W` shortcut).
    WireDraw {
        /// Pin or wire segment where the current wire started, if any.
        start: Option<WireStart>,
        /// Grid-snapped intermediate waypoints dropped along the wire.
        waypoints: Vec<[f32; 2]>,
        /// Last snapped world cursor position, if inside the canvas.
        cursor: Option<[f32; 2]>,
    },
    /// Dragging an orthogonal wire segment perpendicular to its axis.
    SegmentDrag {
        /// Segment captured on pointer-down.
        hit: WireSegmentHit,
        /// Coalescing key so the whole segment drag is one undo step.
        merge_key: MergeKey,
        /// True once the pointer moved at least one grid step.
        moved: bool,
    },
    /// Armed to place a `[[label]]` on a wire or pin (`L` shortcut).
    LabelPlace {
        /// Net name typed by the user (empty uses the clicked net's existing name).
        net_name: String,
        /// Last snapped world cursor position, if inside the canvas.
        cursor: Option<[f32; 2]>,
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
    /// View-only visual groups/layers display filter (show/dim/hide).
    pub groups: GroupFilter,
    /// Monotonic counter for generating unique drag `MergeKey`s.
    next_drag_id: u64,
    /// The command palette asked to show the editable canvas for a demo
    /// circuit, so a chosen component or net is visible and selected.
    pub palette_reveal_canvas: bool,
    /// Component or net the command palette chose; the canvas centres it
    /// and scrolls it into view on the next frame.
    pub reveal: Option<RevealTarget>,
    /// View shift (screen points) applied to centre a revealed item when
    /// the canvas is taller than its visible area.
    pub view_shift: [f32; 2],
    /// Interactive breadboard editor view state (#172).
    pub breadboard: BreadboardEditorState,
}

/// What the command palette wants the canvas to bring into view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealTarget {
    /// A component or symbol reference.
    Component(String),
    /// A net name.
    Net(String),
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
            if self.groups.is_ref_hidden(&doc.file, r) {
                continue;
            }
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
        let hits = hit_test_box_filtered(&doc.file, catalog, start, current, &self.groups);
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

    /// Arm the interactive Wire tool (`W` shortcut).
    pub fn arm_wire(&mut self) {
        self.tool = CanvasTool::WireDraw {
            start: None,
            waypoints: Vec::new(),
            cursor: None,
        };
    }

    /// Handle a click in Wire tool mode, returning to `Select` once connected.
    pub fn click_wire(
        &mut self,
        doc: &mut CircuitDocument,
        board: &Schematic,
        catalog: &PaletteCatalog,
        world_pt: [f32; 2],
    ) -> Result<WireClickOutcome, DocError> {
        let CanvasTool::WireDraw { start, waypoints, .. } = &mut self.tool else {
            return Ok(WireClickOutcome::Ignored);
        };
        let outcome = wire_click(doc, board, catalog, start, waypoints, world_pt)?;
        if let WireClickOutcome::Connected { ref net } = outcome {
            doc.selection.clear();
            if !net.is_empty() {
                doc.selection.nets.push(net.clone());
            }
            self.tool = CanvasTool::Select;
        }
        Ok(outcome)
    }

    /// Begin dragging an orthogonal wire segment.
    pub fn begin_segment_drag(&mut self, hit: WireSegmentHit) {
        let key = MergeKey::EditWaypoints(hit.net.clone());
        self.tool = CanvasTool::SegmentDrag {
            hit,
            merge_key: key,
            moved: false,
        };
    }

    /// Update an active wire segment drag, coalescing waypoints into one undo step.
    pub fn update_segment_drag(
        &mut self,
        doc: &mut CircuitDocument,
        board: &Schematic,
        current_world: [f32; 2],
    ) -> Result<bool, DocError> {
        let CanvasTool::SegmentDrag { hit, merge_key, moved } = &mut self.tool else {
            return Ok(false);
        };
        let delta = if hit.horizontal {
            (current_world[1] - hit.a[1]).abs()
        } else {
            (current_world[0] - hit.a[0]).abs()
        };
        if !*moved && delta < GRID * 0.5 {
            return Ok(false);
        }
        let waypoints = segment_drag_waypoints(board, hit, current_world);
        doc.apply_coalesced(
            EditCommand::EditWaypoints {
                net: hit.net.clone(),
                waypoints,
            },
            Some(merge_key.clone()),
        )?;
        *moved = true;
        Ok(true)
    }

    /// Finish an active wire segment drag and return to `Select`.
    pub fn finish_segment_drag(&mut self) {
        if matches!(self.tool, CanvasTool::SegmentDrag { .. }) {
            self.tool = CanvasTool::Select;
        }
    }

    /// Arm the Net Label tool (`L` shortcut).
    pub fn arm_label(&mut self, net_name: impl Into<String>) {
        self.tool = CanvasTool::LabelPlace {
            net_name: net_name.into(),
            cursor: None,
        };
    }

    /// Place the armed net label at `world_pt` and return to `Select`.
    pub fn click_label(
        &mut self,
        doc: &mut CircuitDocument,
        board: &Schematic,
        catalog: &PaletteCatalog,
        world_pt: [f32; 2],
    ) -> Result<LabelPlaceOutcome, DocError> {
        let CanvasTool::LabelPlace { net_name, .. } = &self.tool else {
            return Err(DocError::Invalid("label tool is not armed".to_owned()));
        };
        let name = net_name.clone();
        let outcome = place_label_at(doc, board, catalog, world_pt, &name)?;
        doc.selection.clear();
        if !doc.file.labels.is_empty() {
            doc.selection.labels.push(doc.file.labels.len() - 1);
        }
        self.tool = CanvasTool::Select;
        Ok(outcome)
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
    hit_test_ref_filtered(file, catalog, world_pt, &GroupFilter::default())
}

/// Hit-test a world coordinate, skipping items hidden by `groups`.
pub fn hit_test_ref_filtered(
    file: &CircuitFile,
    catalog: &PaletteCatalog,
    world_pt: [f32; 2],
    groups: &GroupFilter,
) -> Option<String> {
    let pad = 2.0;
    for y in file.symbols.iter().rev() {
        if groups.is_ref_hidden(file, y.reference()) {
            continue;
        }
        if let Some(b) = item_world_bounds(file, catalog, y.reference())
            && pt_in_bounds(world_pt, b, pad)
        {
            return Some(y.reference().to_owned());
        }
    }
    for c in file.components.iter().rev() {
        if groups.is_ref_hidden(file, c.reference()) {
            continue;
        }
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
    hit_test_box_filtered(file, catalog, a, b, &GroupFilter::default())
}

/// Return all non-hidden component and symbol refs whose world bounds intersect `a..=b`.
pub fn hit_test_box_filtered(
    file: &CircuitFile,
    catalog: &PaletteCatalog,
    a: [f32; 2],
    b: [f32; 2],
    groups: &GroupFilter,
) -> Vec<String> {
    let sel = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
    let mut hits = Vec::new();
    for c in &file.components {
        if groups.is_ref_hidden(file, c.reference()) {
            continue;
        }
        if let Some(bounds) = item_world_bounds(file, catalog, c.reference())
            && rects_intersect(sel, bounds)
        {
            hits.push(c.reference().to_owned());
        }
    }
    for y in &file.symbols {
        if groups.is_ref_hidden(file, y.reference()) {
            continue;
        }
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

    #[test]
    fn wire_tool_state_machine_starts_adds_waypoint_connects_and_returns_to_select() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();
        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [60.0, 60.0]).unwrap();
        state.place_at(&mut doc, cat, [160.0, 60.0]).unwrap();
        state.cancel_tool();

        let board = crate::editor::wire::route_document(&doc.file).unwrap().schematic;
        let p1 =
            crate::editor::wire::pin_world_pos(&doc.file, cat, &crate::editor::doc::PinRef::new("R1", "2")).unwrap();
        let p2 =
            crate::editor::wire::pin_world_pos(&doc.file, cat, &crate::editor::doc::PinRef::new("R2", "1")).unwrap();

        state.arm_wire();
        assert!(matches!(state.tool, CanvasTool::WireDraw { start: None, .. }));
        assert!(matches!(
            state.click_wire(&mut doc, &board, cat, p1).unwrap(),
            WireClickOutcome::Started(_)
        ));
        assert!(matches!(
            state.click_wire(&mut doc, &board, cat, [112.0, 96.0]).unwrap(),
            WireClickOutcome::WaypointAdded(_)
        ));
        assert!(matches!(
            state.click_wire(&mut doc, &board, cat, p2).unwrap(),
            WireClickOutcome::Connected { .. }
        ));
        assert_eq!(state.tool, CanvasTool::Select);
    }

    #[test]
    fn segment_drag_tool_coalesces_waypoints_and_finishes_to_select() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();
        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [60.0, 60.0]).unwrap();
        state.place_at(&mut doc, cat, [160.0, 60.0]).unwrap();
        state.cancel_tool();

        doc.apply(EditCommand::ConnectPins {
            from: crate::editor::doc::PinRef::new("R1", "2"),
            to: crate::editor::doc::PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let board = crate::editor::wire::route_document(&doc.file).unwrap().schematic;
        let net_id = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.len() == 2)
            .unwrap()
            .name()
            .to_owned();
        let seg = board
            .net(&net_id)
            .unwrap()
            .route
            .as_ref()
            .unwrap()
            .polylines
            .iter()
            .flat_map(|p| p.windows(2))
            .find(|w| (w[0].y - w[1].y).abs() <= 1e-3 && w[0].distance(w[1]) >= 8.0)
            .unwrap();
        let mid = [(seg[0].x + seg[1].x) * 0.5, seg[0].y];
        let hit =
            crate::editor::wire::hit_test_wire_segment(&board, mid, crate::editor::wire::WIRE_HIT_RADIUS).unwrap();

        let pos_before = doc.position;
        state.begin_segment_drag(hit);
        assert!(matches!(state.tool, CanvasTool::SegmentDrag { .. }));
        assert!(
            state
                .update_segment_drag(&mut doc, &board, [mid[0], mid[1] + 20.0])
                .unwrap()
        );
        assert!(
            state
                .update_segment_drag(&mut doc, &board, [mid[0], mid[1] + 32.0])
                .unwrap()
        );
        state.finish_segment_drag();
        assert_eq!(state.tool, CanvasTool::Select);
        assert_eq!(doc.position, pos_before + 1);
    }

    #[test]
    fn label_tool_places_and_returns_to_select() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();
        state.arm_place("generic.resistor");
        state.place_at(&mut doc, cat, [60.0, 60.0]).unwrap();
        state.place_at(&mut doc, cat, [160.0, 60.0]).unwrap();
        state.cancel_tool();

        doc.apply(EditCommand::ConnectPins {
            from: crate::editor::doc::PinRef::new("R1", "2"),
            to: crate::editor::doc::PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let board = crate::editor::wire::route_document(&doc.file).unwrap().schematic;
        let p =
            crate::editor::wire::pin_world_pos(&doc.file, cat, &crate::editor::doc::PinRef::new("R1", "2")).unwrap();

        state.arm_label("CLK");
        let res = state.click_label(&mut doc, &board, cat, p).unwrap();
        assert_eq!(res.net, "CLK");
        assert_eq!(state.tool, CanvasTool::Select);
    }

    #[test]
    fn hidden_group_items_are_skipped_by_hit_test_and_box_select() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut state = EditorState::default();
        state.arm_place("generic.resistor");
        let r1 = state.place_at(&mut doc, cat, [80.0, 80.0]).unwrap();
        let r2 = state.place_at(&mut doc, cat, [160.0, 80.0]).unwrap();

        doc.apply(EditCommand::SetGroups {
            refs: vec![r1.clone()],
            groups: vec!["power".to_owned()],
        })
        .unwrap();

        state.groups.set_mode("power", crate::editor::GroupMode::Hide);
        let b1 = item_world_bounds(&doc.file, cat, &r1).unwrap();
        let mid1 = [(b1[0] + b1[2]) * 0.5, (b1[1] + b1[3]) * 0.5];
        assert!(hit_test_ref_filtered(&doc.file, cat, mid1, &state.groups).is_none());

        state.begin_box_select([0.0, 0.0]);
        state.update_box_select([300.0, 300.0]);
        state.finish_box_select(&mut doc, cat, false);
        assert_eq!(doc.selection.refs, vec![r2]);
    }
}
