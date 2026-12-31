//! Interactive schematic editor GUI: parts palette panel and editable
//! schematic canvas (E2, `gui` feature).

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use slabvolt_circuit::CircuitFile;

use crate::ne555::{Symbol, box_title, placed, symbol_of};
use crate::pack_symbol::{self, Frame, State};
use crate::schematic::draw_psu;
use crate::supply::{self, SupplyStatus};
use crate::wiring::{self, Direction, Point};

use super::canvas::{
    CanvasTool, EditorState, delete_selected, hit_test_ref_filtered, item_world_bounds, rotate_selected,
};
use super::checks::{CheckFinding, CheckSeverity};
use super::doc::{CircuitDocument, GRID, snap_pt};
use super::inspector::{
    GroupFilter, GroupMode, InspectorTarget, VariantMatch, add_group, component_param_fields, format_si_input,
    format_si_value, format_zar, inspect_target, match_component_variant, part_variants, ref_groups, remove_group,
    rename_net, rename_ref, select_component_variant, set_component_param_from_str, set_item_rotation,
    set_label_rotation, set_symbol_net, update_label,
};
use super::live_sim::LiveSimStatus;
use super::palette::{PaletteCategory, PaletteItemKind, catalog};
use super::synth::{build_symbol_entry, synthesize_schematic};
use super::wire::{
    LABEL_HIT_RADIUS, PIN_HIT_RADIUS, WIRE_HIT_RADIUS, WireStart, autoroute_net, hit_test_label, hit_test_pin,
    hit_test_wire_segment, label_preview_hint, route_document, wire_preview_polyline,
};

/// Minimum world-space canvas dimensions so a fresh "New" circuit has plenty
/// of open space to place parts.
const MIN_CANVAS_W: f32 = 560.0;
const MIN_CANVAS_H: f32 = 340.0;
const CANVAS_PAD: f32 = 32.0;

/// Draw the parts palette contents (search box, category filter, and clickable
/// part list that arms the placement ghost).
pub fn show_palette(ui: &mut Ui, editor: &mut EditorState) {
    let pal = crate::theme::current(ui.ctx());
    let cat = catalog();

    ui.horizontal(|ui| {
        ui.strong(pal.caps("Parts Palette"));
    });
    ui.add_space(4.0);

    ui.add(
        egui::TextEdit::singleline(&mut editor.palette_search)
            .hint_text("Search analog & logic...")
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);

    // Category filter bar (compact wrapping chips)
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(editor.palette_category.is_none(), "All").clicked() {
            editor.palette_category = None;
        }
        for &c in PaletteCategory::ALL {
            let active = editor.palette_category == Some(c);
            if ui.selectable_label(active, c.label()).clicked() {
                editor.palette_category = if active { None } else { Some(c) };
            }
        }
    });

    ui.separator();

    let armed_id: Option<String> = match &editor.tool {
        CanvasTool::PlaceGhost { entry_id, .. } => Some(entry_id.clone()),
        _ => None,
    };

    let matches = cat.search(&editor.palette_search, editor.palette_category);

    egui::ScrollArea::vertical()
        .id_salt("editor_palette_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if matches.is_empty() {
                ui.weak("No matching parts. Clear the search or pick another category.");
                return;
            }
            let mut last_cat: Option<PaletteCategory> = None;
            for entry in matches {
                if editor.palette_category.is_none() && last_cat != Some(entry.category) {
                    if last_cat.is_some() {
                        ui.add_space(4.0);
                    }
                    ui.label(egui::RichText::new(pal.caps(entry.category.label())).small().weak());
                    last_cat = Some(entry.category);
                }
                let is_armed = armed_id.as_deref() == Some(entry.id.as_str());
                let label = format!("{}  [{}]", entry.name, entry.ref_prefix);
                let resp = ui
                    .selectable_label(is_armed, label)
                    .on_hover_text(format!("{} ({}) — click to place", entry.id, entry.symbol_class));
                if resp.clicked() {
                    if is_armed {
                        editor.cancel_tool();
                    } else {
                        editor.arm_place(entry.id.clone());
                    }
                }
            }
        });

    ui.separator();
    match &editor.tool {
        CanvasTool::PlaceGhost { entry_id, rot, .. } => {
            let name = cat.by_id(entry_id).map_or(entry_id.as_str(), |e| e.name.as_str());
            ui.label(egui::RichText::new(format!("Placing {name} ({rot}°)")).small().strong());
            ui.weak("Click canvas · R rotate · Esc cancel");
        }
        _ => {
            ui.weak(format!(
                "Click a part to place · R rotate · Del delete · {} duplicate",
                crate::theme::shortcut_label("D")
            ));
        }
    }
}

/// Interactive schematic editor canvas: renders the current `CircuitDocument`
/// in Classic (default) or Cyber-brutalist theme, handles placement ghost,
/// selection, coalesced drag-move, and rubber-band box selection.
#[cfg(test)]
pub(crate) fn last_editor_transform(ctx: &egui::Context) -> Option<(Pos2, f32)> {
    ctx.data(|d| d.get_temp::<(Pos2, f32)>(egui::Id::NULL.with("slabvolt-last-editor-transform")))
}

pub(crate) fn show_editor_canvas(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    editor: &mut EditorState,
    supply: SupplyStatus,
    findings: &[CheckFinding],
    wire_overlay: Option<&crate::wire_flow::Overlay>,
    dc_overlay: Option<&crate::dc_values::DcOverlay>,
    last_error: &mut Option<String>,
) {
    let cat = catalog();
    let pal = crate::theme::current(ui.ctx());

    // Build routed schematic and verify invariants non-blockingly.
    let (board, route_violations) = match route_document(&doc.file) {
        Ok(report) => (report.schematic, report.violations),
        Err(e) => {
            *last_error = Some(e);
            (wiring::Schematic::default(), Vec::new())
        }
    };

    // Compact E3 tool strip: Select | Wire (W) | Label (L) | Autoroute net
    ui.horizontal(|ui| {
        let is_select = matches!(
            editor.tool,
            CanvasTool::Select
                | CanvasTool::DragMove { .. }
                | CanvasTool::BoxSelect { .. }
                | CanvasTool::SegmentDrag { .. }
        );
        let is_wire = matches!(editor.tool, CanvasTool::WireDraw { .. });
        let is_label = matches!(editor.tool, CanvasTool::LabelPlace { .. });

        if ui.selectable_label(is_select, "Select").clicked() {
            editor.cancel_tool();
        }
        if ui.selectable_label(is_wire, "Wire (W)").clicked() {
            if is_wire {
                editor.cancel_tool();
            } else {
                editor.arm_wire();
            }
        }
        if ui.selectable_label(is_label, "Label (L)").clicked() {
            if is_label {
                editor.cancel_tool();
            } else {
                editor.arm_label("");
            }
        }
        if let CanvasTool::LabelPlace { net_name, .. } = &mut editor.tool {
            ui.separator();
            ui.label("Net:");
            ui.add(
                egui::TextEdit::singleline(net_name)
                    .hint_text("net name (optional)")
                    .desired_width(120.0),
            );
        }
        if doc.selection.nets.len() == 1 {
            let sel_net = doc.selection.nets[0].clone();
            let has_wps = doc
                .file
                .nets
                .iter()
                .find(|n| n.name().eq_ignore_ascii_case(&sel_net))
                .is_some_and(|n| !n.waypoints.is_empty());
            ui.separator();
            if ui
                .add_enabled(has_wps, egui::Button::new("Autoroute net"))
                .on_hover_text("Clear manual waypoints on the selected net")
                .clicked()
            {
                match autoroute_net(doc, &sel_net) {
                    Ok(_) => *last_error = None,
                    Err(e) => *last_error = Some(e.to_string()),
                }
            }
        }
        ui.separator();
        if ui
            .add_enabled(!doc.file.components.is_empty(), egui::Button::new("Auto-layout"))
            .on_hover_text("Automatically place components to minimize crossings (L2; one undoable step)")
            .clicked()
        {
            match crate::wiring::layout::auto_layout(
                &doc.file,
                catalog(),
                &crate::wiring::layout::AutoLayoutOptions::default(),
            ) {
                Ok(res) => {
                    match doc.apply(super::doc::EditCommand::ReplaceFile {
                        label: "Auto-layout".to_owned(),
                        file: Box::new(res.file),
                    }) {
                        Ok(()) => *last_error = None,
                        Err(e) => *last_error = Some(e.to_string()),
                    }
                }
                Err(e) => *last_error = Some(e),
            }
        }

        // L1 layout metrics & lint status bar readout
        let layout_rep = crate::wiring::layout::lint(
            &board,
            Some(&doc.file),
            Some(catalog()),
            &crate::wiring::layout::LintConfig::default(),
        );
        let lm = &layout_rep.metrics;
        let summary = format!(
            "X:{}  Bends:{}  Len:{:.0}g  Labels:{}  Lint:{}",
            lm.crossings,
            lm.bends,
            lm.wire_length_grid,
            lm.label_count,
            if layout_rep.is_clean() {
                "OK".to_owned()
            } else {
                format!("{}!", lm.violation_count)
            }
        );
        let color = if layout_rep.is_clean() {
            ui.visuals().weak_text_color()
        } else {
            pal.warn
        };
        ui.separator();
        let resp = ui.label(RichText::new(summary).monospace().size(11.0).color(color));
        if layout_rep.is_clean() {
            resp.on_hover_text("Layout metrics: crossings, bends, wire length in grid units, labels, and lint status");
        } else {
            let tip = layout_rep
                .violations
                .iter()
                .take(8)
                .map(crate::wiring::layout::LintViolation::line)
                .collect::<Vec<_>>()
                .join("\n");
            resp.on_hover_text(tip);
        }
    });

    // Compact E4 Groups/Layers view-only filter strip (shown when the circuit has groups)
    let all_groups = GroupFilter::all_groups(&doc.file);
    if !all_groups.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("GROUPS:")
                    .monospace()
                    .size(11.0)
                    .color(ui.visuals().weak_text_color()),
            );
            for g in &all_groups {
                let mode = editor.groups.mode(g);
                let (label_text, color) = match mode {
                    GroupMode::Show => (format!("{g} [Show]"), ui.visuals().text_color()),
                    GroupMode::Dim => (format!("{g} [Dim]"), ui.visuals().weak_text_color()),
                    GroupMode::Hide => (format!("{g} [Hide]"), pal.warn),
                };
                if ui
                    .add(egui::Button::new(RichText::new(label_text).monospace().size(11.0).color(color)).small())
                    .on_hover_text("Click to cycle Show / Dim / Hide (view-only)")
                    .clicked()
                {
                    editor.groups.cycle(g);
                }
            }
            if editor.groups.has_active_filters()
                && ui
                    .add(egui::Button::new(RichText::new("Show all").monospace().size(11.0)).small())
                    .clicked()
            {
                editor.groups.show_all();
            }
        });
    }

    // Compute world bounds with generous default workspace.
    let (max_x, max_y) = board.components.iter().fold((MIN_CANVAS_W, MIN_CANVAS_H), |(w, h), c| {
        (w.max(c.body.max.x + 80.0), h.max(c.body.max.y + 80.0))
    });
    let world_size = vec2(max_x + CANVAS_PAD, max_y + CANVAS_PAD);

    crate::kit::framed(ui, |ui| {
        let avail_w = ui.available_width().max(260.0);
        let scale = (avail_w / world_size.x).clamp(0.5, 1.5);
        let desired = vec2(avail_w, (world_size.y * scale).clamp(240.0, 560.0));
        let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        crate::canvas_theme::paint_background(&painter, rect);

        // Command palette reveal: centre the chosen item when the canvas
        // clips the circuit, and scroll the page so the canvas is in view.
        if let Some(target) = editor.reveal.take() {
            let centre = reveal_centre(&doc.file, cat, &board, &target);
            editor.view_shift = [0.0, 0.0];
            if let Some([cx, cy]) = centre {
                let content = vec2(world_size.x * scale, world_size.y * scale + 24.0);
                let visible = rect.size();
                if content.y > visible.y {
                    editor.view_shift[1] = visible.y * 0.5 - (12.0 + cy * scale);
                }
                if content.x > visible.x {
                    editor.view_shift[0] = visible.x * 0.5 - (12.0 + cx * scale);
                }
                let clamp = |shift: f32, content: f32, visible: f32| {
                    if content <= visible {
                        0.0
                    } else {
                        shift.clamp(visible - content, 0.0)
                    }
                };
                editor.view_shift[0] = clamp(editor.view_shift[0], content.x, visible.x);
                editor.view_shift[1] = clamp(editor.view_shift[1], content.y, visible.y);
            }
            ui.scroll_to_rect_animation(
                rect,
                Some(egui::Align::Center),
                egui::style::ScrollAnimation {
                    points_per_second: f32::INFINITY,
                    duration: egui::Rangef::new(0.0, 0.0),
                },
            );
        }
        let origin = rect.min + vec2(12.0 + editor.view_shift[0], 12.0 + editor.view_shift[1]);
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(egui::Id::NULL.with("slabvolt-last-editor-transform"), (origin, scale));
        });
        let to_screen = |x: f32, y: f32| pos2(origin.x + x * scale, origin.y + y * scale);
        let pt = |p: Point| to_screen(p.x, p.y);
        let to_world = |s: Pos2| [(s.x - origin.x) / scale, (s.y - origin.y) / scale];

        // Subtle grid dots on 4 * GRID (16 world units) when zoomed in enough.
        let grid_step = 4.0 * GRID;
        if grid_step * scale >= 6.0 {
            let dot_color = ui.visuals().weak_text_color().gamma_multiply(0.28);
            let cols = ((rect.width() / scale) / grid_step).ceil() as i32;
            let rows = ((rect.height() / scale) / grid_step).ceil() as i32;
            for gx in 0..=cols {
                let wx = gx as f32 * grid_step;
                for gy in 0..=rows {
                    let wy = gy as f32 * grid_step;
                    let sp = to_screen(wx, wy);
                    if rect.contains(sp) {
                        painter.circle_filled(sp, 1.0, dot_color);
                    }
                }
            }
        }

        // Pointer interaction
        let hover_world = response.hover_pos().map(to_world);
        let shift = ui.input(|i| i.modifiers.shift);

        if response.secondary_clicked() && editor.tool != CanvasTool::Select {
            editor.cancel_tool();
        }

        // Context menu on a selected net with waypoints in Select mode
        if editor.tool == CanvasTool::Select && doc.selection.nets.len() == 1 {
            let sel_net = doc.selection.nets[0].clone();
            response.context_menu(|ui| {
                let has_wps = doc
                    .file
                    .nets
                    .iter()
                    .find(|n| n.name().eq_ignore_ascii_case(&sel_net))
                    .is_some_and(|n| !n.waypoints.is_empty());
                if ui.add_enabled(has_wps, egui::Button::new("Autoroute net")).clicked() {
                    match autoroute_net(doc, &sel_net) {
                        Ok(_) => *last_error = None,
                        Err(e) => *last_error = Some(e.to_string()),
                    }
                    ui.close();
                }
            });
        }

        match &mut editor.tool {
            CanvasTool::PlaceGhost { cursor, .. } => {
                *cursor = hover_world.map(snap_pt);
                if response.clicked()
                    && let Some(w) = hover_world
                {
                    match editor.place_at(doc, cat, w) {
                        Ok(_) => *last_error = None,
                        Err(e) => *last_error = Some(e.to_string()),
                    }
                }
            }
            CanvasTool::WireDraw { cursor, .. } => {
                *cursor = hover_world.map(snap_pt);
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    match editor.click_wire(doc, &board, cat, to_world(pos)) {
                        Ok(_) => *last_error = None,
                        Err(e) => *last_error = Some(e.to_string()),
                    }
                }
            }
            CanvasTool::LabelPlace { cursor, .. } => {
                *cursor = hover_world.map(snap_pt);
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    match editor.click_label(doc, &board, cat, to_world(pos)) {
                        Ok(_) => *last_error = None,
                        Err(e) => *last_error = Some(e.to_string()),
                    }
                }
            }
            CanvasTool::Select => {
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let w = to_world(pos);
                    if !shift
                        && let Some(pin_hit) = hit_test_pin(&doc.file, cat, w, PIN_HIT_RADIUS)
                        && !editor.groups.is_ref_hidden(&doc.file, &pin_hit.pin.reference)
                    {
                        editor.tool = CanvasTool::WireDraw {
                            start: Some(WireStart::Pin(pin_hit.pin)),
                            waypoints: Vec::new(),
                            cursor: Some(snap_pt(w)),
                        };
                    } else if let Some(lbl_idx) = hit_test_label(&doc.file, w, LABEL_HIT_RADIUS)
                        && doc
                            .file
                            .labels
                            .get(lbl_idx)
                            .is_none_or(|l| editor.groups.label_visibility(&doc.file, l) != GroupMode::Hide)
                    {
                        if shift {
                            if let Some(i) = doc.selection.labels.iter().position(|&x| x == lbl_idx) {
                                doc.selection.labels.remove(i);
                            } else {
                                doc.selection.labels.push(lbl_idx);
                            }
                        } else {
                            doc.selection.clear();
                            doc.selection.labels.push(lbl_idx);
                        }
                    } else if let Some(hit) = hit_test_ref_filtered(&doc.file, cat, w, &editor.groups) {
                        if shift {
                            if let Some(idx) = doc.selection.refs.iter().position(|r| r.eq_ignore_ascii_case(&hit)) {
                                doc.selection.refs.remove(idx);
                            } else {
                                doc.selection.refs.push(hit);
                            }
                        } else {
                            doc.selection.clear();
                            doc.selection.refs.push(hit);
                        }
                    } else if let Some(seg) = hit_test_wire_segment(&board, w, WIRE_HIT_RADIUS)
                        && doc
                            .file
                            .nets
                            .iter()
                            .find(|n| n.name().eq_ignore_ascii_case(&seg.net))
                            .is_none_or(|n| editor.groups.net_visibility(&doc.file, n) != GroupMode::Hide)
                    {
                        doc.selection.clear();
                        doc.selection.nets.push(seg.net);
                    } else if !shift {
                        doc.selection.clear();
                    }
                } else if response.drag_started()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let w = to_world(pos);
                    if let Some(lbl_idx) = hit_test_label(&doc.file, w, LABEL_HIT_RADIUS)
                        && doc
                            .file
                            .labels
                            .get(lbl_idx)
                            .is_none_or(|l| editor.groups.label_visibility(&doc.file, l) != GroupMode::Hide)
                    {
                        if !doc.selection.labels.contains(&lbl_idx) {
                            doc.selection.clear();
                            doc.selection.labels.push(lbl_idx);
                        }
                        editor.begin_drag(doc, w);
                    } else if let Some(hit) = hit_test_ref_filtered(&doc.file, cat, w, &editor.groups) {
                        if !doc.selection.refs.iter().any(|r| r.eq_ignore_ascii_case(&hit)) {
                            doc.selection.clear();
                            doc.selection.refs.push(hit);
                        }
                        editor.begin_drag(doc, w);
                    } else if let Some(seg) = hit_test_wire_segment(&board, w, WIRE_HIT_RADIUS)
                        && doc
                            .file
                            .nets
                            .iter()
                            .find(|n| n.name().eq_ignore_ascii_case(&seg.net))
                            .is_none_or(|n| editor.groups.net_visibility(&doc.file, n) != GroupMode::Hide)
                    {
                        doc.selection.clear();
                        doc.selection.nets.push(seg.net.clone());
                        editor.begin_segment_drag(seg);
                    } else {
                        editor.begin_box_select(w);
                    }
                }
            }
            CanvasTool::DragMove { .. } => {
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Err(e) = editor.update_drag(doc, to_world(pos))
                {
                    *last_error = Some(e.to_string());
                }
                if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    editor.finish_drag();
                }
            }
            CanvasTool::SegmentDrag { .. } => {
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Err(e) = editor.update_segment_drag(doc, &board, to_world(pos))
                {
                    *last_error = Some(e.to_string());
                }
                if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    editor.finish_segment_drag();
                }
            }
            CanvasTool::BoxSelect { .. } => {
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    editor.update_box_select(to_world(pos));
                }
                if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    editor.finish_box_select(doc, cat, shift);
                }
            }
        }

        // Paint routed wires and junctions
        let text = crate::canvas_theme::label(ui.ctx(), ui.visuals().text_color());
        let muted = crate::canvas_theme::muted(ui.ctx(), ui.visuals().weak_text_color());
        let wire = Stroke::new(
            crate::canvas_theme::wire_width(ui.ctx(), 1.7),
            crate::canvas_theme::wire(ui.ctx(), pal.wire.unwrap_or(muted)),
        );
        let lit = Stroke::new(
            crate::canvas_theme::live_width(ui.ctx(), 2.0),
            crate::canvas_theme::live(ui.ctx(), pal.data),
        );

        for net in &board.nets {
            let Some(route) = &net.route else { continue };
            let net_vis = doc
                .file
                .nets
                .iter()
                .find(|n| n.name().eq_ignore_ascii_case(&net.id))
                .map_or(GroupMode::Show, |n| editor.groups.net_visibility(&doc.file, n));
            if net_vis == GroupMode::Hide {
                continue;
            }
            let net_selected = doc.selection.nets.iter().any(|n| n.eq_ignore_ascii_case(&net.id));
            let volt_color = (!net_selected)
                .then(|| wire_overlay.and_then(|o| o.net_color(&net.id)))
                .flatten();
            let mut net_stroke = if net_selected {
                lit
            } else if let Some(vc) = volt_color {
                Stroke::new(wire.width, vc)
            } else {
                wire
            };
            let mut j_color = if net_selected {
                pal.data
            } else if let Some(vc) = volt_color {
                vc
            } else {
                pal.wire.unwrap_or(muted)
            };
            if net_vis == GroupMode::Dim {
                net_stroke.color = net_stroke.color.gamma_multiply(0.32);
                j_color = j_color.gamma_multiply(0.32);
            }
            for poly in &route.polylines {
                for piece in wiring::poly_with_hops(poly, &route.hops) {
                    if piece.len() >= 2 {
                        painter.add(Shape::line(piece.iter().map(|p| pt(*p)).collect(), net_stroke));
                    }
                }
            }
            for j in &route.junctions {
                painter.circle_filled(pt(*j), 3.0, j_color);
            }
            if net_selected {
                for wp in &net.waypoints {
                    let c = pt(*wp);
                    let r = Rect::from_center_size(c, vec2(6.0, 6.0));
                    painter.rect_filled(r, 0.0, pal.data);
                }
            }
        }

        // Paint components and symbols
        for comp in &board.components {
            let comp_vis = editor.groups.ref_visibility(&doc.file, &comp.reference);
            if comp_vis == GroupMode::Hide {
                continue;
            }
            let is_dim = comp_vis == GroupMode::Dim;
            let c_wire = if is_dim {
                Stroke::new(wire.width, wire.color.gamma_multiply(0.32))
            } else {
                wire
            };
            let c_text = if is_dim { text.gamma_multiply(0.32) } else { text };
            let c_muted = if is_dim { muted.gamma_multiply(0.32) } else { muted };
            let c_style = pack_symbol::Style {
                wire: c_wire,
                lit: if is_dim {
                    Stroke::new(lit.width, lit.color.gamma_multiply(0.32))
                } else {
                    lit
                },
                muted: c_muted,
                text: c_text,
            };
            let min = pt(comp.body.min);
            let max = pt(comp.body.max);
            let centre = pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
            let symbol = symbol_of(&doc.file, comp);
            let pack = placed(&doc.file, comp).and_then(|c| pack_symbol::symbol(c.part_id()));
            let paint_pack = |frame: &Frame, state: State| {
                if let Some(sym) = pack {
                    pack_symbol::paint(&painter, sym, frame, state, &c_style);
                }
            };

            match symbol {
                Symbol::Box | Symbol::Unknown => {
                    painter.rect_stroke(Rect::from_min_max(min, max), 3.0, c_wire, StrokeKind::Inside);
                    painter.text(
                        centre - vec2(0.0, 7.0),
                        Align2::CENTER_CENTER,
                        &comp.reference,
                        FontId::monospace(12.0),
                        c_text,
                    );
                    painter.text(
                        centre + vec2(0.0, 7.0),
                        Align2::CENTER_CENTER,
                        box_title(&doc.file, comp),
                        FontId::monospace(10.0),
                        c_muted,
                    );
                    for p in &comp.pins {
                        let (off, align) = match p.direction {
                            Direction::West => (vec2(4.0, 0.0), Align2::LEFT_CENTER),
                            Direction::East => (vec2(-4.0, 0.0), Align2::RIGHT_CENTER),
                            Direction::North => (vec2(0.0, 7.0), Align2::CENTER_CENTER),
                            Direction::South => (vec2(0.0, -7.0), Align2::CENTER_CENTER),
                        };
                        painter.text(pt(p.position) + off, align, &p.name, FontId::monospace(9.0), muted);
                    }
                }
                Symbol::Resistor | Symbol::Pot | Symbol::Capacitor | Symbol::Inductor => {
                    paint_pack(&Frame::body(min, max, false), State::default());
                }
                Symbol::Led | Symbol::Diode | Symbol::Mos | Symbol::Bjt | Symbol::Motor | Symbol::Photodiode => {
                    let pin = |name: &str| {
                        comp.pins
                            .iter()
                            .find(|p| p.name == name || p.id == name)
                            .map(|p| pt(p.position))
                    };
                    if let Some(frame) = pack.and_then(|sym| Frame::for_symbol(sym, min, max, pin)) {
                        let led = if symbol == Symbol::Led {
                            placed(&doc.file, comp).and_then(|e| pack_symbol::led_colour(e.part_id()))
                        } else {
                            None
                        };
                        paint_pack(
                            &frame,
                            State {
                                brightness: 0.0,
                                closed: false,
                                mirrored: false,
                                led,
                            },
                        );
                    }
                }
                Symbol::Switch => {
                    if let Some(frame) = pack.and_then(|sym| Frame::for_symbol(sym, min, max, |_| None)) {
                        paint_pack(&frame, State::default());
                    }
                }
                Symbol::Supply => {
                    let _ = draw_psu(
                        &painter,
                        min,
                        supply.volts,
                        supply.display_amps(),
                        supply.mode != supply::SupplyMode::Off,
                        supply::mode_label(supply.mode),
                        false,
                        muted,
                    );
                }
                Symbol::Ground => {
                    crate::schematic::draw_ground(&painter, None, Frame::boxed(min, max), wire);
                }
                Symbol::Power => {
                    let bar_y = min.y + (max.y - min.y) * 0.45;
                    painter.line_segment([pos2(centre.x, max.y), pos2(centre.x, bar_y)], wire);
                    painter.line_segment([pos2(min.x + 2.0, bar_y), pos2(max.x - 2.0, bar_y)], lit);
                    let label = doc
                        .file
                        .symbols
                        .iter()
                        .find(|y| y.reference() == comp.reference)
                        .and_then(|y| y.net.as_deref())
                        .unwrap_or(&comp.reference);
                    painter.text(
                        pos2(centre.x, bar_y - 3.0),
                        Align2::CENTER_BOTTOM,
                        label.to_uppercase(),
                        FontId::monospace(10.0),
                        text,
                    );
                }
            }

            // Pin connection dots
            for p in &comp.pins {
                painter.circle_stroke(pt(p.position), 2.2, Stroke::new(1.0, muted));
            }

            // Upright reference label outside the body for non-box, non-supply parts
            if !matches!(symbol, Symbol::Box | Symbol::Unknown | Symbol::Supply | Symbol::Power) {
                let has_keepout = doc
                    .file
                    .schematic
                    .keepouts
                    .iter()
                    .any(|k| k.note.as_deref() == Some(comp.reference.as_str()));
                if !has_keepout {
                    painter.text(
                        pos2(centre.x, min.y - 3.0),
                        Align2::CENTER_BOTTOM,
                        &comp.reference,
                        FontId::monospace(10.0),
                        text,
                    );
                }
            }
        }

        // Paint placed [[label]] entries
        for (idx, l) in doc.file.labels.iter().enumerate() {
            let lbl_vis = editor.groups.label_visibility(&doc.file, l);
            if lbl_vis == GroupMode::Hide {
                continue;
            }
            let lbl_color = if lbl_vis == GroupMode::Dim {
                pal.data.gamma_multiply(0.32)
            } else {
                pal.data
            };
            let anchor = to_screen(l.at[0], l.at[1]);
            let align = match l.rot {
                90 => Align2::CENTER_TOP,
                180 => Align2::RIGHT_BOTTOM,
                270 => Align2::CENTER_BOTTOM,
                _ => Align2::LEFT_BOTTOM,
            };
            let galley_rect = painter.text(
                anchor + vec2(0.0, -2.0),
                align,
                l.net(),
                FontId::monospace(10.0),
                lbl_color,
            );
            painter.circle_filled(anchor, 2.0, lbl_color);
            if doc.selection.labels.contains(&idx) {
                painter.rect_stroke(
                    galley_rect.expand(2.0),
                    1.0,
                    Stroke::new(1.2, pal.data),
                    StrokeKind::Outside,
                );
            }
        }

        // Paint ERC diagnostic highlights & grouped pill badges next to named components (#136)
        let mut per_comp: std::collections::BTreeMap<&str, Vec<&CheckFinding>> = std::collections::BTreeMap::new();
        for f in findings {
            if f.severity == CheckSeverity::Info {
                continue;
            }
            for r in &f.components {
                per_comp.entry(r.as_str()).or_default().push(f);
            }
        }
        for (r, comp_findings) in per_comp {
            if editor.groups.is_ref_hidden(&doc.file, r) {
                continue;
            }
            let worst = comp_findings
                .iter()
                .map(|f| f.severity)
                .max()
                .unwrap_or(CheckSeverity::Warning);
            let color = match worst {
                CheckSeverity::Error => pal.fail,
                CheckSeverity::Warning => pal.warn,
                CheckSeverity::Info => continue,
            };
            if let Some(b) = item_world_bounds(&doc.file, cat, r) {
                let r_screen = Rect::from_min_max(to_screen(b[0], b[1]), to_screen(b[2], b[3])).expand(2.5);
                painter.rect_stroke(r_screen, 2.0, Stroke::new(1.4, color), StrokeKind::Outside);
                let badge_text = if comp_findings.len() > 1 {
                    format!("{} {}", worst.badge(), comp_findings.len())
                } else {
                    worst.badge().to_owned()
                };
                let galley = painter.layout_no_wrap(badge_text, FontId::monospace(9.5), pal.panel_fill);
                let badge_pos = pos2(r_screen.right() + 3.0, r_screen.top() - 2.0);
                let badge_rect =
                    Rect::from_min_size(badge_pos, egui::vec2(galley.size().x + 6.0, galley.size().y + 2.0));
                painter.rect_filled(badge_rect, 3.0, color);
                painter.galley(
                    pos2(badge_rect.left() + 3.0, badge_rect.top() + 1.0),
                    galley,
                    pal.panel_fill,
                );
                if response.hover_pos().is_some_and(|p| badge_rect.expand(2.0).contains(p)) {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        ui.layer_id(),
                        ui.make_persistent_id(("erc_canvas_tip", r)),
                        egui::PopupAnchor::Pointer,
                    )
                    .show(|ui| {
                        for cf in &comp_findings {
                            let c_col = if cf.severity == CheckSeverity::Error {
                                pal.fail
                            } else {
                                pal.warn
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(cf.severity.badge())
                                        .monospace()
                                        .strong()
                                        .size(10.0)
                                        .color(c_col),
                                );
                                ui.label(RichText::new(&cf.message).size(11.0));
                            });
                            if let Some(cite) = &cf.citation {
                                ui.label(RichText::new(cite).size(9.5).weak());
                            }
                        }
                    });
                }
            }
        }

        // Paint selection highlights
        let sel_stroke = Stroke::new(1.8, pal.data);
        for r in &doc.selection.refs {
            if editor.groups.is_ref_hidden(&doc.file, r) {
                continue;
            }
            if let Some(b) = item_world_bounds(&doc.file, cat, r) {
                let r_screen = Rect::from_min_max(to_screen(b[0], b[1]), to_screen(b[2], b[3])).expand(4.0);
                painter.rect_stroke(r_screen, 2.0, sel_stroke, StrokeKind::Outside);
            }
        }

        // Paint placement ghost when armed
        if let CanvasTool::PlaceGhost {
            entry_id,
            rot,
            cursor: Some(at),
        } = &editor.tool
        {
            paint_ghost(&painter, &doc.file, entry_id, *at, *rot, to_screen, pal.data, muted);
        }

        // Paint rubber-band box select
        if let CanvasTool::BoxSelect { start, current } = editor.tool {
            let a = to_screen(start[0], start[1]);
            let b = to_screen(current[0], current[1]);
            let box_rect = Rect::from_two_pos(a, b);
            painter.rect_filled(box_rect, 0.0, pal.data.gamma_multiply(0.10));
            painter.rect_stroke(box_rect, 0.0, Stroke::new(1.0, pal.data), StrokeKind::Inside);
        }

        // Paint live orthogonal rubber-band preview while drawing a wire
        if let CanvasTool::WireDraw {
            start,
            waypoints,
            cursor,
        } = &editor.tool
        {
            if let Some(w) = hover_world {
                if let Some(pin_hit) = hit_test_pin(&doc.file, cat, w, PIN_HIT_RADIUS) {
                    painter.circle_stroke(
                        to_screen(pin_hit.pos[0], pin_hit.pos[1]),
                        5.0,
                        Stroke::new(1.6, pal.data),
                    );
                } else if let Some(seg) = hit_test_wire_segment(&board, w, WIRE_HIT_RADIUS) {
                    painter.circle_stroke(
                        to_screen(seg.projected[0], seg.projected[1]),
                        4.5,
                        Stroke::new(1.4, pal.data),
                    );
                }
            }
            if let (Some(s), Some(cur)) = (start, cursor) {
                let poly = wire_preview_polyline(&doc.file, cat, s, waypoints, *cur);
                if poly.len() >= 2 {
                    painter.add(Shape::line(
                        poly.iter().map(|p| to_screen(p[0], p[1])).collect(),
                        Stroke::new(1.6, pal.data),
                    ));
                }
                for wp in waypoints {
                    painter.circle_filled(to_screen(wp[0], wp[1]), 3.0, pal.data);
                }
            }
        }

        // Paint net label placement preview & "Joins net ..." hint
        if let CanvasTool::LabelPlace { net_name, cursor } = &editor.tool
            && let Some(cur) = cursor
        {
            let sp = to_screen(cur[0], cur[1]);
            painter.circle_stroke(sp, 3.5, Stroke::new(1.4, pal.data));
            if let Some(w) = hover_world
                && let Some(hint) = label_preview_hint(&doc.file, &board, cat, w, net_name)
            {
                painter.text(
                    sp + vec2(6.0, -6.0),
                    Align2::LEFT_BOTTOM,
                    hint,
                    FontId::monospace(10.0),
                    pal.data,
                );
            }
        }

        crate::dc_values::paint(&painter, &board, dc_overlay, |p| to_screen(p.x, p.y));

        // Non-blocking editor footer strip
        ui.horizontal(|ui| {
            let tool_text = match &editor.tool {
                CanvasTool::Select => {
                    let n = doc.selection.refs.len() + doc.selection.nets.len() + doc.selection.labels.len();
                    format!("Select ({n} selected)")
                }
                CanvasTool::PlaceGhost { entry_id, rot, .. } => {
                    let name = cat.by_id(entry_id).map_or(entry_id.as_str(), |e| e.name.as_str());
                    format!("Place: {name} · {rot}° (R rotate · Esc cancel)")
                }
                CanvasTool::WireDraw { start: None, .. } => {
                    "Wire: click a pin or wire to start (Esc cancel)".to_owned()
                }
                CanvasTool::WireDraw {
                    start: Some(_),
                    waypoints,
                    ..
                } => format!(
                    "Wire: click pin/wire to finish, grid for waypoint ({} wps · Esc cancel)",
                    waypoints.len()
                ),
                CanvasTool::LabelPlace { net_name, .. } => {
                    if net_name.trim().is_empty() {
                        "Label: click a wire or pin (Esc cancel)".to_owned()
                    } else {
                        format!("Label '{net_name}': click a wire or pin (Esc cancel)")
                    }
                }
                CanvasTool::DragMove { .. } => "Moving selection...".to_owned(),
                CanvasTool::SegmentDrag { hit, .. } => format!("Dragging wire segment on {}...", hit.net),
                CanvasTool::BoxSelect { .. } => "Box select...".to_owned(),
            };
            ui.label(egui::RichText::new(tool_text).small().strong());
            if let Some(w) = hover_world.map(snap_pt) {
                ui.separator();
                ui.monospace(format!("({:.0}, {:.0})", w[0], w[1]));
            }
            if let Some(err) = last_error.as_deref() {
                ui.separator();
                ui.colored_label(crate::theme::EDITOR_ERROR, err);
            } else if let Some(v) = route_violations.first() {
                ui.separator();
                ui.colored_label(crate::theme::EDITOR_WARNING, format!("Routing check: {v}"));
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_ghost(
    painter: &egui::Painter,
    file: &CircuitFile,
    entry_id: &str,
    at: [f32; 2],
    rot: u16,
    to_screen: impl Fn(f32, f32) -> Pos2,
    accent: Color32,
    muted: Color32,
) {
    let cat = catalog();
    let Some(entry) = cat.by_id(entry_id) else {
        return;
    };
    let (body, pin_pts) = match &entry.kind {
        PaletteItemKind::Part(part_id) => {
            let Some(part) = cat.part_file(part_id) else {
                return;
            };
            let sch = synthesize_schematic(part, rot);
            let pts: Vec<[f32; 2]> = sch.pins.iter().map(|p| p.at).collect();
            (sch.body, pts)
        }
        PaletteItemKind::GroundSymbol | PaletteItemKind::PowerSymbol { .. } => {
            let tmp_doc = CircuitDocument::from_file(file.clone(), None);
            let Some(sym) = build_symbol_entry(&tmp_doc, &entry.kind, at, rot) else {
                return;
            };
            let pts: Vec<[f32; 2]> = sym.pins.iter().map(|p| p.at).collect();
            (sym.body, pts)
        }
    };
    let min = to_screen(at[0] + body[0], at[1] + body[1]);
    let max = to_screen(at[0] + body[2], at[1] + body[3]);
    let ghost_rect = Rect::from_min_max(min, max);
    painter.rect_filled(ghost_rect, 2.0, accent.gamma_multiply(0.12));
    painter.rect_stroke(ghost_rect, 2.0, Stroke::new(1.5, accent), StrokeKind::Inside);
    for p in pin_pts {
        painter.circle_filled(to_screen(at[0] + p[0], at[1] + p[1]), 2.8, accent);
    }
    painter.text(
        pos2(ghost_rect.center().x, ghost_rect.min.y - 4.0),
        Align2::CENTER_BOTTOM,
        format!("{} ({rot}°)", entry.name),
        FontId::monospace(10.0),
        muted,
    );
}

#[derive(Clone, Default)]
struct InspectorBuffers {
    key: String,
    revision: u64,
    ref_input: String,
    net_input: String,
    group_input: String,
    param_inputs: std::collections::BTreeMap<String, String>,
    inline_error: Option<String>,
}

/// Non-blocking Properties Inspector panel (E4): inspects and edits the active
/// selection (component, symbol, net, label, or multi-selection) plus the
/// view-only Groups/Layers filter.
pub fn show_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    editor: &mut EditorState,
    last_error: &mut Option<String>,
) {
    let cat = catalog();
    let pal = crate::theme::current(ui.ctx());
    let buf_id = ui.make_persistent_id("editor_inspector_buffers");

    let target_key = format!(
        "{:?}|{:?}|{:?}",
        doc.selection.refs, doc.selection.nets, doc.selection.labels
    );
    let mut buf: InspectorBuffers = ui.data_mut(|d| d.get_temp::<InspectorBuffers>(buf_id).unwrap_or_default());

    if buf.key != target_key || buf.revision != doc.revision {
        buf.key = target_key;
        buf.revision = doc.revision;
        buf.inline_error = None;
        buf.param_inputs.clear();
        buf.group_input.clear();
        match inspect_target(&doc.file, &doc.selection) {
            InspectorTarget::Component(c) => {
                buf.ref_input = c.reference().to_owned();
                let part = cat.part_file(c.part_id());
                for field in component_param_fields(c, part) {
                    let initial = field
                        .value
                        .as_ref()
                        .and_then(|v| v.as_number())
                        .or(field.default)
                        .map(format_si_input)
                        .unwrap_or_default();
                    buf.param_inputs.insert(field.key, initial);
                }
            }
            InspectorTarget::Symbol(y) => {
                buf.ref_input = y.reference().to_owned();
                buf.net_input = y.net.clone().unwrap_or_default();
            }
            InspectorTarget::Net(n) => {
                buf.net_input = n.name().to_owned();
            }
            InspectorTarget::Label(_, l) => {
                buf.net_input = l.net().to_owned();
            }
            InspectorTarget::Empty | InspectorTarget::Multiple { .. } => {
                buf.ref_input.clear();
                buf.net_input.clear();
            }
        }
    }

    crate::kit::Panel::new("Properties").show(ui, |ui| {
        if let Some(err) = &buf.inline_error {
            ui.colored_label(pal.fail, RichText::new(err).monospace().size(11.0));
            ui.add_space(4.0);
        }

        let target_kind = match inspect_target(&doc.file, &doc.selection) {
            InspectorTarget::Empty => 0u8,
            InspectorTarget::Component(_) => 1,
            InspectorTarget::Symbol(_) => 2,
            InspectorTarget::Net(_) => 3,
            InspectorTarget::Label(_, _) => 4,
            InspectorTarget::Multiple { .. } => 5,
        };

        match target_kind {
            1 => show_component_inspector(ui, doc, &mut buf, cat, &pal, last_error),
            2 => show_symbol_inspector(ui, doc, &mut buf, &pal, last_error),
            3 => show_net_inspector(ui, doc, &mut buf, last_error),
            4 => show_label_inspector(ui, doc, &mut buf, last_error),
            5 => show_multi_inspector(ui, doc, &mut buf, last_error),
            _ => show_empty_inspector(ui, doc, editor, &pal),
        }
    });

    ui.data_mut(|d| d.insert_temp(buf_id, buf));
}

fn commit_requested(resp: &egui::Response, ui: &Ui) -> bool {
    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) || resp.lost_focus()
}

fn show_rotation_row(ui: &mut Ui, current_rot: u16, on_select: &mut dyn FnMut(u16)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("ROT:").monospace().size(11.0));
        for deg in [0u16, 90, 180, 270] {
            let selected = current_rot % 360 == deg;
            if ui.selectable_label(selected, format!("{deg}°")).clicked() && !selected {
                on_select(deg);
            }
        }
    });
}

fn show_groups_editor(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    refs: &[String],
    buf: &mut InspectorBuffers,
    last_error: &mut Option<String>,
) {
    ui.separator();
    ui.label(RichText::new("GROUPS").monospace().size(11.0).strong());
    let current_groups: Vec<String> = if refs.len() == 1 {
        ref_groups(&doc.file, &refs[0])
    } else {
        let mut shared: Vec<String> = Vec::new();
        if let Some(first) = refs.first() {
            for g in ref_groups(&doc.file, first) {
                if refs
                    .iter()
                    .skip(1)
                    .all(|r| ref_groups(&doc.file, r).iter().any(|x| x == &g))
                {
                    shared.push(g);
                }
            }
        }
        shared
    };

    if !current_groups.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for g in &current_groups {
                if ui
                    .add(egui::Button::new(RichText::new(format!("{g} ×")).monospace().size(11.0)).small())
                    .on_hover_text("Remove group")
                    .clicked()
                {
                    match remove_group(doc, refs, g) {
                        Ok(()) => {
                            buf.inline_error = None;
                            *last_error = None;
                        }
                        Err(e) => {
                            buf.inline_error = Some(e.clone());
                            *last_error = Some(e);
                        }
                    }
                }
            }
        });
    }

    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut buf.group_input)
                .hint_text("add group (e.g. power)")
                .desired_width(130.0),
        );
        let add_clicked = ui.small_button("Add").clicked();
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (add_clicked || enter) && !buf.group_input.trim().is_empty() {
            let tag = buf.group_input.trim().to_owned();
            match add_group(doc, refs, &tag) {
                Ok(()) => {
                    buf.group_input.clear();
                    buf.inline_error = None;
                    *last_error = None;
                }
                Err(e) => {
                    buf.inline_error = Some(e.clone());
                    *last_error = Some(e);
                }
            }
        }
    });
}

fn show_component_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    buf: &mut InspectorBuffers,
    cat: &super::palette::PaletteCatalog,
    pal: &crate::theme::Theme,
    last_error: &mut Option<String>,
) {
    let Some(sel_ref) = doc.selection.refs.first().cloned() else {
        return;
    };
    let Some(comp) = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(&sel_ref))
        .cloned()
    else {
        return;
    };
    let part = cat.part_file(comp.part_id());

    // Reference designator
    ui.horizontal(|ui| {
        ui.label(RichText::new("REF:").monospace().size(11.0));
        let resp = ui.add(egui::TextEdit::singleline(&mut buf.ref_input).desired_width(110.0));
        if commit_requested(&resp, ui) && buf.ref_input.trim() != comp.reference() {
            match rename_ref(doc, comp.reference(), &buf.ref_input) {
                Ok(new_r) => {
                    buf.ref_input = new_r;
                    buf.inline_error = None;
                    *last_error = None;
                }
                Err(e) => {
                    buf.inline_error = Some(e.clone());
                    *last_error = Some(e);
                }
            }
        }
    });

    // Part identity
    if let Some(p) = part {
        ui.label(RichText::new(&p.part.name).strong());
        ui.label(RichText::new(&p.part.id).monospace().size(11.0).weak());
        if let Some(url) = &p.part.datasheet {
            ui.hyperlink_to(RichText::new("Datasheet ↗").monospace().size(11.0), url);
        }
    } else {
        ui.label(RichText::new(comp.part_id()).monospace().size(11.0));
    }

    // Editable parameters
    let fields = component_param_fields(&comp, part);
    if !fields.is_empty() {
        ui.separator();
        ui.label(RichText::new("PARAMETERS").monospace().size(11.0).strong());
        for field in fields {
            let entry = buf.param_inputs.entry(field.key.clone()).or_insert_with(|| {
                field
                    .value
                    .as_ref()
                    .and_then(|v| v.as_number())
                    .or(field.default)
                    .map(format_si_input)
                    .unwrap_or_default()
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}:", field.key)).monospace().size(11.0));
                let resp = ui.add(egui::TextEdit::singleline(entry).desired_width(90.0));
                if let Some(unit) = &field.unit {
                    ui.label(RichText::new(unit).monospace().size(11.0).weak());
                }
                if commit_requested(&resp, ui) {
                    match set_component_param_from_str(doc, comp.reference(), &field.key, entry) {
                        Ok(val) => {
                            *entry = format_si_input(val);
                            buf.inline_error = None;
                            *last_error = None;
                        }
                        Err(e) => {
                            buf.inline_error = Some(e.clone());
                            *last_error = Some(e);
                        }
                    }
                }
            });
            if let Some(num) = field.value.as_ref().and_then(|v| v.as_number()).or(field.default) {
                let formatted = format_si_value(num, field.unit.as_deref());
                ui.label(RichText::new(format!("= {formatted}")).monospace().size(10.0).weak());
            }
        }
    }

    // Variant & BOM preview
    if let Some(p) = part {
        let variants = part_variants(p);
        if !variants.is_empty() {
            ui.separator();
            ui.label(RichText::new("VARIANT / BOM").monospace().size(11.0).strong());
            let matched = match_component_variant(&comp, p);
            let current_label = match &matched {
                VariantMatch::Matched(v) => format!("{} ({})", v.label, v.mpn),
                VariantMatch::Custom { .. } => "Custom value".to_owned(),
                VariantMatch::NoVariants => "None".to_owned(),
            };
            let mut chosen_idx: Option<usize> = None;
            egui::ComboBox::from_id_salt(("inspector_variant", comp.reference()))
                .selected_text(RichText::new(current_label).monospace().size(11.0))
                .width(190.0)
                .show_ui(ui, |ui| {
                    for v in &variants {
                        let is_cur = matches!(&matched, VariantMatch::Matched(m) if m.index == v.index);
                        let price = v.unit_price_zar_cents.map(format_zar).unwrap_or_else(|| "—".to_owned());
                        let text = format!("{} · {} ({})", v.label, v.mpn, price);
                        if ui
                            .selectable_label(is_cur, RichText::new(text).monospace().size(11.0))
                            .clicked()
                        {
                            chosen_idx = Some(v.index);
                        }
                    }
                });
            if let Some(idx) = chosen_idx {
                match select_component_variant(doc, comp.reference(), p, idx) {
                    Ok(()) => {
                        buf.inline_error = None;
                        *last_error = None;
                    }
                    Err(e) => {
                        buf.inline_error = Some(e.clone());
                        *last_error = Some(e);
                    }
                }
            }

            match matched {
                VariantMatch::Matched(v) => {
                    ui.label(RichText::new(format!("MPN: {}", v.mpn)).monospace().size(11.0));
                    ui.label(
                        RichText::new(format!("Mfr: {}", v.manufacturer))
                            .monospace()
                            .size(11.0)
                            .weak(),
                    );
                    if let Some(fp) = &v.footprint {
                        ui.label(RichText::new(format!("Footprint: {fp}")).monospace().size(11.0).weak());
                    }
                    if let Some(sku) = &v.sku {
                        let sup = v.supplier.as_deref().unwrap_or("Supplier");
                        let price = v
                            .unit_price_zar_cents
                            .map(format_zar)
                            .unwrap_or_else(|| "unpriced".to_owned());
                        ui.label(
                            RichText::new(format!("{sup}: {sku} · {price}"))
                                .monospace()
                                .size(11.0)
                                .color(pal.ok),
                        );
                    }
                }
                VariantMatch::Custom { reason } => {
                    ui.label(RichText::new(reason).monospace().size(11.0).color(pal.warn));
                }
                VariantMatch::NoVariants => {}
            }
        }
    }

    // Firmware file (#171)
    crate::firmware_picker::show_firmware_picker(ui, doc, comp.reference());

    // Rotation
    ui.separator();
    let ref_clone = comp.reference().to_owned();
    show_rotation_row(ui, comp.rot, &mut |deg| {
        if let Err(e) = set_item_rotation(doc, &ref_clone, deg) {
            buf.inline_error = Some(e.clone());
            *last_error = Some(e);
        } else {
            buf.inline_error = None;
            *last_error = None;
        }
    });

    // Groups
    show_groups_editor(ui, doc, std::slice::from_ref(&ref_clone), buf, last_error);
}

fn show_symbol_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    buf: &mut InspectorBuffers,
    _pal: &crate::theme::Theme,
    last_error: &mut Option<String>,
) {
    let Some(sel_ref) = doc.selection.refs.first().cloned() else {
        return;
    };
    let Some(sym) = doc
        .file
        .symbols
        .iter()
        .find(|s| s.reference().eq_ignore_ascii_case(&sel_ref))
        .cloned()
    else {
        return;
    };

    ui.label(
        RichText::new(format!("SYMBOL ({})", sym.kind.get_ref().to_ascii_uppercase()))
            .monospace()
            .size(11.0)
            .strong(),
    );
    ui.horizontal(|ui| {
        ui.label(RichText::new("REF:").monospace().size(11.0));
        let resp = ui.add(egui::TextEdit::singleline(&mut buf.ref_input).desired_width(110.0));
        if commit_requested(&resp, ui) && buf.ref_input.trim() != sym.reference() {
            match rename_ref(doc, sym.reference(), &buf.ref_input) {
                Ok(new_r) => {
                    buf.ref_input = new_r;
                    buf.inline_error = None;
                    *last_error = None;
                }
                Err(e) => {
                    buf.inline_error = Some(e.clone());
                    *last_error = Some(e);
                }
            }
        }
    });

    if sym.kind.get_ref().as_str() == "power" {
        ui.horizontal(|ui| {
            ui.label(RichText::new("NET:").monospace().size(11.0));
            let resp = ui.add(egui::TextEdit::singleline(&mut buf.net_input).desired_width(110.0));
            if commit_requested(&resp, ui) && Some(buf.net_input.trim()) != sym.net.as_deref() {
                match set_symbol_net(doc, sym.reference(), &buf.net_input) {
                    Ok(n) => {
                        buf.net_input = n;
                        buf.inline_error = None;
                        *last_error = None;
                    }
                    Err(e) => {
                        buf.inline_error = Some(e.clone());
                        *last_error = Some(e);
                    }
                }
            }
        });
    } else {
        ui.label(
            RichText::new(format!("Ground net: {}", doc.file.circuit.ground.get_ref()))
                .monospace()
                .size(11.0)
                .weak(),
        );
    }

    ui.separator();
    let ref_clone = sym.reference().to_owned();
    show_rotation_row(ui, sym.rot, &mut |deg| {
        if let Err(e) = set_item_rotation(doc, &ref_clone, deg) {
            buf.inline_error = Some(e.clone());
            *last_error = Some(e);
        } else {
            buf.inline_error = None;
            *last_error = None;
        }
    });

    show_groups_editor(ui, doc, std::slice::from_ref(&ref_clone), buf, last_error);
}

fn show_net_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    buf: &mut InspectorBuffers,
    last_error: &mut Option<String>,
) {
    let Some(sel_net) = doc.selection.nets.first().cloned() else {
        return;
    };
    let Some(net) = doc
        .file
        .nets
        .iter()
        .find(|n| n.name().eq_ignore_ascii_case(&sel_net))
        .cloned()
    else {
        return;
    };

    ui.label(RichText::new("NET").monospace().size(11.0).strong());
    ui.horizontal(|ui| {
        ui.label(RichText::new("NAME:").monospace().size(11.0));
        let resp = ui.add(egui::TextEdit::singleline(&mut buf.net_input).desired_width(120.0));
        if commit_requested(&resp, ui) && buf.net_input.trim() != net.name() {
            match rename_net(doc, net.name(), &buf.net_input, None) {
                Ok(n) => {
                    buf.net_input = n;
                    buf.inline_error = None;
                    *last_error = None;
                }
                Err(e) => {
                    buf.inline_error = Some(e.clone());
                    *last_error = Some(e);
                }
            }
        }
    });

    ui.horizontal(|ui| {
        ui.label(RichText::new("KIND:").monospace().size(11.0));
        for kind in [
            slabvolt_circuit::NetKind::Signal,
            slabvolt_circuit::NetKind::Power,
            slabvolt_circuit::NetKind::Ground,
        ] {
            let active = net.kind == kind;
            if ui.selectable_label(active, kind.as_str()).clicked() && !active {
                match rename_net(doc, net.name(), net.name(), Some(kind)) {
                    Ok(_) => {
                        buf.inline_error = None;
                        *last_error = None;
                    }
                    Err(e) => {
                        buf.inline_error = Some(e.clone());
                        *last_error = Some(e);
                    }
                }
            }
        }
    });

    ui.label(
        RichText::new(format!(
            "{} pin(s) · {} waypoint(s)",
            net.pins.len(),
            net.waypoints.len()
        ))
        .monospace()
        .size(11.0)
        .weak(),
    );

    if ui
        .add_enabled(!net.waypoints.is_empty(), egui::Button::new("Autoroute net"))
        .clicked()
    {
        match autoroute_net(doc, net.name()) {
            Ok(_) => {
                buf.inline_error = None;
                *last_error = None;
            }
            Err(e) => {
                buf.inline_error = Some(e.to_string());
                *last_error = Some(e.to_string());
            }
        }
    }
}

fn show_label_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    buf: &mut InspectorBuffers,
    last_error: &mut Option<String>,
) {
    let Some(&idx) = doc.selection.labels.first() else {
        return;
    };
    let Some(lbl) = doc.file.labels.get(idx).cloned() else {
        return;
    };

    ui.label(RichText::new("NET LABEL").monospace().size(11.0).strong());
    ui.horizontal(|ui| {
        ui.label(RichText::new("NET:").monospace().size(11.0));
        let resp = ui.add(egui::TextEdit::singleline(&mut buf.net_input).desired_width(120.0));
        if commit_requested(&resp, ui) && buf.net_input.trim() != lbl.net() {
            match update_label(doc, idx, &buf.net_input, None) {
                Ok(()) => {
                    buf.inline_error = None;
                    *last_error = None;
                }
                Err(e) => {
                    buf.inline_error = Some(e.clone());
                    *last_error = Some(e);
                }
            }
        }
    });

    ui.horizontal(|ui| {
        ui.label(RichText::new("KIND:").monospace().size(11.0));
        for kind in [
            slabvolt_circuit::LabelKind::Local,
            slabvolt_circuit::LabelKind::Global,
            slabvolt_circuit::LabelKind::OffSheet,
        ] {
            let active = lbl.kind == kind;
            if ui.selectable_label(active, kind.as_str()).clicked() && !active {
                match update_label(doc, idx, lbl.net(), Some(kind)) {
                    Ok(()) => {
                        buf.inline_error = None;
                        *last_error = None;
                    }
                    Err(e) => {
                        buf.inline_error = Some(e.clone());
                        *last_error = Some(e);
                    }
                }
            }
        }
    });

    ui.separator();
    show_rotation_row(ui, lbl.rot, &mut |deg| {
        if let Err(e) = set_label_rotation(doc, idx, deg) {
            buf.inline_error = Some(e.clone());
            *last_error = Some(e);
        } else {
            buf.inline_error = None;
            *last_error = None;
        }
    });
}

fn show_multi_inspector(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    buf: &mut InspectorBuffers,
    last_error: &mut Option<String>,
) {
    let refs = doc.selection.refs.clone();
    let total = refs.len() + doc.selection.nets.len() + doc.selection.labels.len();
    ui.label(
        RichText::new(format!("{total} ITEMS SELECTED"))
            .monospace()
            .size(11.0)
            .strong(),
    );
    ui.label(
        RichText::new(format!(
            "{} ref(s) · {} net(s) · {} label(s)",
            refs.len(),
            doc.selection.nets.len(),
            doc.selection.labels.len()
        ))
        .monospace()
        .size(11.0)
        .weak(),
    );

    ui.horizontal(|ui| {
        if ui.button("Rotate 90°").clicked() {
            if let Err(e) = rotate_selected(doc, 90) {
                buf.inline_error = Some(e.to_string());
                *last_error = Some(e.to_string());
            } else {
                buf.inline_error = None;
                *last_error = None;
            }
        }
        if ui.button("Delete").clicked() {
            if let Err(e) = delete_selected(doc) {
                buf.inline_error = Some(e.to_string());
                *last_error = Some(e.to_string());
            } else {
                buf.inline_error = None;
                *last_error = None;
            }
        }
    });

    if !refs.is_empty() {
        show_groups_editor(ui, doc, &refs, buf, last_error);
    }
}

fn show_empty_inspector(ui: &mut Ui, doc: &CircuitDocument, editor: &mut EditorState, pal: &crate::theme::Theme) {
    ui.label(RichText::new(&doc.file.circuit.name).strong());
    ui.label(
        RichText::new(format!(
            "{} part(s) · {} symbol(s) · {} net(s)",
            doc.file.components.len(),
            doc.file.symbols.len(),
            doc.file.nets.len()
        ))
        .monospace()
        .size(11.0)
        .weak(),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Select a component, symbol, wire, or label to edit its properties.")
            .size(11.0)
            .weak(),
    );

    let all_groups = GroupFilter::all_groups(&doc.file);
    if !all_groups.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("GROUPS / LAYERS").monospace().size(11.0).strong());
            if editor.groups.has_active_filters() && ui.small_button("Show all").clicked() {
                editor.groups.show_all();
            }
        });
        for g in &all_groups {
            let mode = editor.groups.mode(g);
            ui.horizontal(|ui| {
                ui.label(RichText::new(g).monospace().size(11.0));
                let color = match mode {
                    GroupMode::Show => ui.visuals().text_color(),
                    GroupMode::Dim => ui.visuals().weak_text_color(),
                    GroupMode::Hide => pal.warn,
                };
                if ui
                    .add(egui::Button::new(RichText::new(mode.label()).monospace().size(11.0).color(color)).small())
                    .clicked()
                {
                    editor.groups.cycle(g);
                }
            });
        }
    }
}

/// Non-blocking Electrical Rule Checks & live simulation status panel (Editor E5, #168, #136).
///
/// Clicking any finding selects the named component(s) or net(s) on the canvas
/// and reveals them if hidden by the view-only group filter.
pub fn show_checks(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    editor: &mut EditorState,
    findings: &[CheckFinding],
    sim_status: &LiveSimStatus,
    dc_op_requested: &mut bool,
) {
    let pal = crate::theme::current(ui.ctx());
    let err_count = findings.iter().filter(|f| f.severity == CheckSeverity::Error).count();
    let warn_count = findings.iter().filter(|f| f.severity == CheckSeverity::Warning).count();

    let dot = if err_count > 0 || matches!(sim_status, LiveSimStatus::Error { .. }) {
        pal.fail
    } else if warn_count > 0 || matches!(sim_status, LiveSimStatus::Preview { .. } | LiveSimStatus::Pending) {
        pal.warn
    } else if matches!(sim_status, LiveSimStatus::Paused) {
        ui.visuals().weak_text_color()
    } else {
        pal.ok
    };

    crate::kit::Panel::new("Checks").dot(dot).show(ui, |ui| {
        // Status strip: live-sim state + summary counts + optional one-shot DC op
        ui.horizontal_wrapped(|ui| {
            let (badge, color) = match sim_status {
                LiveSimStatus::Live => ("LIVE", pal.ok),
                LiveSimStatus::Pending => ("PENDING", pal.warn),
                LiveSimStatus::Paused => ("PAUSED", ui.visuals().weak_text_color()),
                LiveSimStatus::Preview { .. } => ("PREVIEW (DC)", pal.warn),
                LiveSimStatus::Error { .. } => ("SIM ERR", pal.fail),
            };
            ui.label(RichText::new(badge).monospace().strong().size(10.5).color(color));
            ui.separator();
            if findings.is_empty() {
                ui.label(RichText::new("0 issues").monospace().size(10.5).color(pal.ok));
            } else {
                if err_count > 0 {
                    ui.label(
                        RichText::new(format!("{err_count} ERR"))
                            .monospace()
                            .strong()
                            .size(10.5)
                            .color(pal.fail),
                    );
                }
                if warn_count > 0 {
                    ui.label(
                        RichText::new(format!("{warn_count} WARN"))
                            .monospace()
                            .strong()
                            .size(10.5)
                            .color(pal.warn),
                    );
                }
            }
            if matches!(sim_status, LiveSimStatus::Paused)
                && ui
                    .small_button("DC op")
                    .on_hover_text("Run a one-shot operating point check on the latest edit while paused")
                    .clicked()
            {
                *dc_op_requested = true;
            }
        });

        // Non-blocking worker preview or solver error banner
        match sim_status {
            LiveSimStatus::Preview { reason } => {
                ui.add_space(4.0);
                ui.label(RichText::new(reason).size(11.0).color(pal.warn));
            }
            LiveSimStatus::Error { message } => {
                ui.add_space(4.0);
                ui.label(RichText::new(message).size(11.0).color(pal.fail));
            }
            _ => {}
        }

        if findings.is_empty() {
            ui.add_space(4.0);
            ui.weak("No electrical rule issues found.");
            return;
        }

        ui.add_space(6.0);
        for (idx, f) in findings.iter().enumerate() {
            let sev_color = match f.severity {
                CheckSeverity::Error => pal.fail,
                CheckSeverity::Warning => pal.warn,
                CheckSeverity::Info => pal.data,
            };
            ui.push_id(("erc_finding", idx, f.id), |ui| {
                let row = ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(f.severity.badge())
                            .monospace()
                            .strong()
                            .size(10.0)
                            .color(sev_color),
                    );
                    let resp = ui.add(
                        egui::Button::new(RichText::new(&f.message).size(11.5))
                            .frame(false)
                            .wrap(),
                    );
                    if resp.clicked() {
                        doc.selection.clear();
                        if !f.components.is_empty() {
                            for r in &f.components {
                                editor.groups.reveal_ref(&doc.file, r);
                                doc.selection.refs.push(r.clone());
                            }
                        } else if !f.nets.is_empty() {
                            doc.selection.nets = f.nets.clone();
                        }
                    }
                    resp.on_hover_text("Click to select and reveal on the schematic");
                });
                if let Some(cite) = &f.citation {
                    ui.indent(("erc_cite", idx), |ui| {
                        ui.label(RichText::new(cite).size(10.0).weak());
                    });
                }
                let _ = row;
            });
            if idx + 1 < findings.len() {
                ui.add_space(3.0);
            }
        }
    });
}

/// First-launch welcome and quick-start onboarding window (Editor E7, #170).
///
/// Renders cleanly in both Classic (default) and Cyber-Brutalist themes using
/// the active `theme::palette`: sharp corners, 1 px borders, no shadows or
/// gradients, and `#ff5a14` accent reserved for the primary action.
pub fn show_onboarding(
    ctx: &egui::Context,
    state: &mut super::onboarding::OnboardingState,
) -> super::onboarding::OnboardingAction {
    use super::examples::EXAMPLES;
    use super::onboarding::{OnboardingAction, QUICK_START_STEPS};

    if !state.open {
        return OnboardingAction::None;
    }

    let pal = crate::theme::current(ctx);
    let accent = crate::theme::BRAND_ORANGE;
    let mut action = OnboardingAction::None;
    let mut window_open = state.open;

    let frame = egui::Frame::window(&ctx.global_style())
        .corner_radius(egui::CornerRadius::same(2))
        .shadow(egui::Shadow::NONE)
        .stroke(pal.rule)
        .inner_margin(egui::Margin::same(16));

    egui::Window::new(pal.caps("Welcome to Slabvolt™ 0.2"))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        // 560 pt on wide windows; on a narrow window (the app allows 560 pt)
        // shrink so the panel and its text stay inside the screen.
        .fixed_size([560.0, 0.0])
        .max_width((ctx.viewport_rect().width() - 32.0).max(280.0))
        .frame(frame)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Build analog and logic schematics, inspect real SPICE readings as you edit, and check every connection against datasheet ratings.",
                )
                .size(12.5),
            );
            ui.add_space(10.0);

            // Primary actions row
            ui.horizontal(|ui| {
                let new_btn = egui::Button::new(
                    RichText::new(pal.caps("New blank circuit"))
                        .monospace()
                        .strong()
                        .color(crate::theme::ON_BRAND_INK),
                )
                .fill(accent)
                .corner_radius(egui::CornerRadius::same(2));
                if ui.add(new_btn).clicked() {
                    action = OnboardingAction::NewBlankCircuit;
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Open circuit...").monospace())
                            .corner_radius(egui::CornerRadius::same(2)),
                    )
                    .clicked()
                {
                    action = OnboardingAction::OpenCircuitFile;
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            // Four-step quick-start strip
            ui.label(RichText::new(pal.caps("Quick start")).monospace().size(11.0).strong());
            ui.add_space(4.0);
            for step in &QUICK_START_STEPS {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{}.", step.number))
                            .monospace()
                            .strong()
                            .color(accent),
                    );
                    ui.label(RichText::new(step.title).strong().size(12.0));
                    ui.label(RichText::new("—").weak().size(12.0));
                    ui.label(RichText::new(step.hint).size(11.5).weak());
                });
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            // Five bundled editor examples
            ui.label(
                RichText::new(pal.caps("Starter examples (edits fork an unsaved copy)"))
                    .monospace()
                    .size(11.0)
                    .strong(),
            );
            ui.add_space(6.0);
            for ex in EXAMPLES {
                egui::Frame::NONE
                    .stroke(pal.rule)
                    .corner_radius(egui::CornerRadius::same(2))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(ex.title).strong().size(12.0));
                                    ui.label(
                                        RichText::new(format!("[{}]", ex.difficulty.label()))
                                            .monospace()
                                            .size(10.5)
                                            .color(pal.data),
                                    );
                                });
                                ui.label(RichText::new(ex.summary).size(11.5).weak());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("Open").monospace().size(11.0))
                                            .corner_radius(egui::CornerRadius::same(2)),
                                    )
                                    .clicked()
                                {
                                    action = OnboardingAction::OpenExample(ex);
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.show_on_startup, "Show this welcome panel on startup");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Dismiss").monospace())
                                .corner_radius(egui::CornerRadius::same(2)),
                        )
                        .clicked()
                    {
                        action = OnboardingAction::Dismiss {
                            dont_show_again: !state.show_on_startup,
                        };
                    }
                });
            });
        });

    if !window_open && matches!(action, OnboardingAction::None) {
        action = OnboardingAction::Dismiss {
            dont_show_again: !state.show_on_startup,
        };
    }

    action
}

/// World centre of a reveal target: a component or symbol body, or the
/// middle of a net's routed wires (its label when it has no route).
fn reveal_centre(
    file: &CircuitFile,
    cat: &crate::editor::PaletteCatalog,
    board: &wiring::Schematic,
    target: &crate::editor::canvas::RevealTarget,
) -> Option<[f32; 2]> {
    match target {
        crate::editor::canvas::RevealTarget::Component(r) => {
            let b = item_world_bounds(file, cat, r)?;
            Some([(b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5])
        }
        crate::editor::canvas::RevealTarget::Net(name) => {
            let pts: Vec<[f32; 2]> = board
                .nets
                .iter()
                .filter(|n| n.name.eq_ignore_ascii_case(name))
                .filter_map(|n| n.route.as_ref())
                .flat_map(|route| route.polylines.iter().flatten())
                .map(|p| [p.x, p.y])
                .collect();
            if !pts.is_empty() {
                let n = pts.len() as f32;
                return Some([
                    pts.iter().map(|p| p[0]).sum::<f32>() / n,
                    pts.iter().map(|p| p[1]).sum::<f32>() / n,
                ]);
            }
            file.labels
                .iter()
                .find(|l| l.net().eq_ignore_ascii_case(name))
                .map(|l| l.at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_and_editor_canvas_render_empty_and_populated_documents() {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        editor.palette_open = true;
        let mut err = None;

        // 1. Empty New circuit renders without panic
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_palette(ui, &mut editor);
            show_editor_canvas(
                ui,
                &mut doc,
                &mut editor,
                SupplyStatus::default(),
                &[],
                None,
                None,
                &mut err,
            );
        });
        out.textures_delta.clear();
        assert!(err.is_none(), "unexpected empty canvas error: {err:?}");

        // 2. Place a resistor, 74HC00, ground, and power symbol, arm ghost, and render canvas
        editor.arm_place("generic.resistor");
        editor.place_at(&mut doc, cat, [40.0, 40.0]).expect("R1");
        editor.arm_place("ti.sn74hc00n");
        editor.place_at(&mut doc, cat, [160.0, 40.0]).expect("U1");
        editor.arm_place("symbol.ground");
        editor.place_at(&mut doc, cat, [40.0, 140.0]).expect("GND1");
        editor.arm_place("symbol.power.3v3");
        editor.place_at(&mut doc, cat, [100.0, 140.0]).expect("PWR1");

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_palette(ui, &mut editor);
            show_editor_canvas(
                ui,
                &mut doc,
                &mut editor,
                SupplyStatus::default(),
                &[],
                None,
                None,
                &mut err,
            );
        });
        out.textures_delta.clear();
        assert!(err.is_none(), "unexpected editor canvas error: {err:?}");

        // 3. Wire two parts with a waypoint, place a label, select net, and render in WireDraw & LabelPlace modes
        let p1 =
            crate::editor::wire::pin_world_pos(&doc.file, cat, &crate::editor::doc::PinRef::new("R1", "2")).unwrap();
        let p2 =
            crate::editor::wire::pin_world_pos(&doc.file, cat, &crate::editor::doc::PinRef::new("U1", "1A")).unwrap();
        let board = route_document(&doc.file).unwrap().schematic;
        editor.arm_wire();
        editor.click_wire(&mut doc, &board, cat, p1).unwrap();
        editor.click_wire(&mut doc, &board, cat, [100.0, 96.0]).unwrap();
        editor.click_wire(&mut doc, &board, cat, p2).unwrap();

        let board2 = route_document(&doc.file).unwrap().schematic;
        editor.arm_label("SIG_1");
        editor.click_label(&mut doc, &board2, cat, p1).unwrap();

        // Render with WireDraw preview active
        editor.tool = CanvasTool::WireDraw {
            start: Some(WireStart::Pin(crate::editor::doc::PinRef::new("R1", "1"))),
            waypoints: vec![[20.0, 80.0]],
            cursor: Some([40.0, 120.0]),
        };
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_editor_canvas(
                ui,
                &mut doc,
                &mut editor,
                SupplyStatus::default(),
                &[],
                None,
                None,
                &mut err,
            );
        });
        out.textures_delta.clear();
        assert!(err.is_none(), "unexpected wire preview canvas error: {err:?}");

        // Render with LabelPlace active
        editor.arm_label("SIG_1");
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_editor_canvas(
                ui,
                &mut doc,
                &mut editor,
                SupplyStatus::default(),
                &[],
                None,
                None,
                &mut err,
            );
        });
        out.textures_delta.clear();
        assert!(err.is_none(), "unexpected label canvas error: {err:?}");
    }

    #[test]
    fn inspector_renders_all_selection_states_and_group_filter() {
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        let mut err = None;
        let cat = catalog();

        editor.arm_place("generic.resistor");
        let r1 = editor.place_at(&mut doc, cat, [80.0, 80.0]).unwrap();
        let r2 = editor.place_at(&mut doc, cat, [160.0, 80.0]).unwrap();
        editor.cancel_tool();

        add_group(&mut doc, std::slice::from_ref(&r1), "power").unwrap();
        editor.groups.set_mode("power", GroupMode::Dim);

        let ctx = egui::Context::default();
        // Empty selection
        doc.selection.clear();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_inspector(ui, &mut doc, &mut editor, &mut err);
            show_editor_canvas(
                ui,
                &mut doc,
                &mut editor,
                SupplyStatus::default(),
                &[],
                None,
                None,
                &mut err,
            );
        });
        out.textures_delta.clear();
        // Component selection
        doc.selection.refs = vec![r1.clone()];
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_inspector(ui, &mut doc, &mut editor, &mut err);
        });
        out.textures_delta.clear();
        // Multi-selection
        doc.selection.refs = vec![r1, r2];
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_inspector(ui, &mut doc, &mut editor, &mut err);
        });
        out.textures_delta.clear();
        assert!(err.is_none(), "unexpected inspector error: {err:?}");
    }

    #[test]
    fn checks_panel_and_canvas_render_findings_and_statuses() {
        let mut doc = CircuitDocument::new_empty();
        let mut editor = EditorState::default();
        let mut err = None;
        let cat = catalog();

        editor.arm_place("generic.resistor");
        let r1 = editor.place_at(&mut doc, cat, [80.0, 80.0]).unwrap();
        editor.cancel_tool();

        let findings = crate::editor::run_checks(&doc.file, None);
        assert!(!findings.is_empty(), "empty resistor circuit should have ERC findings");

        let mut dc_op = false;
        let ctx = egui::Context::default();
        for status in [
            LiveSimStatus::Live,
            LiveSimStatus::Pending,
            LiveSimStatus::Paused,
            LiveSimStatus::Preview {
                reason: "DC preview only".into(),
            },
            LiveSimStatus::Error {
                message: format!("{r1}: singular matrix"),
            },
        ] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_checks(ui, &mut doc, &mut editor, &findings, &status, &mut dc_op);
                show_editor_canvas(
                    ui,
                    &mut doc,
                    &mut editor,
                    SupplyStatus::default(),
                    &findings,
                    None,
                    None,
                    &mut err,
                );
            });
            out.textures_delta.clear();
        }
        assert!(err.is_none(), "unexpected canvas error with findings: {err:?}");
    }
}
