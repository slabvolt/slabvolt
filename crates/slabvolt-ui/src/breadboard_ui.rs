//! True 2.54 mm breadboard view rendered alongside the schematic (#134).
//!
//! Reads the exact same [`CircuitFile`] and live [`Snapshot`] as the
//! schematic view: switching between Schematic, Breadboard, and Split never
//! mutates nets, components, or the simulation.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use slabvolt_circuit::breadboard::{
    BreadboardView, FindingSeverity, HoleId, JumperColor, PlacedComponent, RoutedJumper, StripId, TerminalRow,
    UnplacedReason, build_breadboard,
};
use slabvolt_circuit::library::PartsIndex;
use slabvolt_circuit::{BreadboardKind, CircuitFile};
use slabvolt_parts::BreadboardPackage;

use crate::editor::{
    BreadboardDrag, BreadboardTool, CanvasTool, CircuitDocument, EditCommand, EditorState, catalog,
    delete_breadboard_selection, hit_test_breadboard_component, hit_test_breadboard_jumper,
    move_component_on_breadboard, place_existing_on_breadboard, place_palette_on_breadboard,
    rotate_selected_on_breadboard, unplace_selected_from_breadboard, wire_breadboard_holes,
};
use crate::live::Snapshot;
use crate::theme::{self, BRAND_ORANGE, ThemeKind};

/// Active circuit canvas view mode (defaults to [`Self::Schematic`] so Classic
/// starts identically to before).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CircuitViewMode {
    /// Schematic view only (default).
    #[default]
    Schematic,
    /// True 2.54 mm breadboard view only.
    Breadboard,
    /// Side-by-side schematic and breadboard view on the same circuit file.
    Split,
}

impl CircuitViewMode {
    /// All modes in toolbar order.
    pub const ALL: [Self; 3] = [Self::Schematic, Self::Breadboard, Self::Split];

    /// Short toolbar label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Schematic => "Schematic",
            Self::Breadboard => "Breadboard",
            Self::Split => "Split",
        }
    }
}

/// Compact segmented toggle for switching between Schematic, Breadboard, and Split.
pub(crate) fn view_mode_toggle(ui: &mut Ui, mode: &mut CircuitViewMode) -> bool {
    let pal = theme::current(ui.ctx());
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for &m in &CircuitViewMode::ALL {
            let active = *mode == m;
            let text = RichText::new(pal.caps(m.label())).monospace().size(11.5);
            if ui.selectable_label(active, text).clicked() && !active {
                *mode = m;
                changed = true;
            }
        }
    });
    changed
}

/// Mutable editing context passed into the shared breadboard renderer when
/// interactive editing (#172) is enabled.
struct BreadboardEditCtx<'a> {
    doc: &'a mut CircuitDocument,
    editor: &'a mut EditorState,
    last_error: &'a mut Option<String>,
}

const JUMPER_PALETTE: [(Option<JumperColor>, &str); 8] = [
    (None, "Auto"),
    (Some(JumperColor::Red), "Red"),
    (Some(JumperColor::Black), "Blk"),
    (Some(JumperColor::Orange), "Org"),
    (Some(JumperColor::Yellow), "Yel"),
    (Some(JumperColor::Green), "Grn"),
    (Some(JumperColor::Blue), "Blu"),
    (Some(JumperColor::White), "Wht"),
];

/// Render the read-only 2.54 mm breadboard panel for `file` using live `snap` data.
///
/// Returns the built [`BreadboardView`] so callers or tests can inspect
/// placement and physical check counts.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn show_breadboard_panel(
    ui: &mut Ui,
    file: &CircuitFile,
    lib: &PartsIndex,
    snap: &Snapshot,
    led_glow: f32,
) -> BreadboardView {
    render_breadboard_panel(ui, file, None, lib, snap, led_glow)
}

/// Render the interactive 2.54 mm breadboard editor (#172) backed by the
/// shared [`CircuitDocument`] and [`EditorState`].
pub(crate) fn show_breadboard_editor_panel(
    ui: &mut Ui,
    doc: &mut CircuitDocument,
    editor: &mut EditorState,
    lib: &PartsIndex,
    snap: &Snapshot,
    led_glow: f32,
    last_error: &mut Option<String>,
) -> BreadboardView {
    let snapshot_file = doc.file.clone();
    render_breadboard_panel(
        ui,
        &snapshot_file,
        Some(BreadboardEditCtx {
            doc,
            editor,
            last_error,
        }),
        lib,
        snap,
        led_glow,
    )
}

fn render_breadboard_panel(
    ui: &mut Ui,
    file: &CircuitFile,
    mut edit: Option<BreadboardEditCtx<'_>>,
    lib: &PartsIndex,
    snap: &Snapshot,
    led_glow: f32,
) -> BreadboardView {
    let view = build_breadboard(file, lib);
    let pal = theme::current(ui.ctx());
    let cyber = pal.kind == ThemeKind::CyberBrutalist;
    let (errs, warns) = view.finding_counts();

    // Header strip: board specs + check status badges.
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(pal.caps("Breadboard"))
                .monospace()
                .strong()
                .color(ui.visuals().text_color()),
        );
        ui.label(
            RichText::new(format!(
                "{} · 2.54 mm pitch · {} placed · {} jumpers",
                view.kind.as_str().trim_start_matches("generic."),
                view.placed.len(),
                view.jumpers.len()
            ))
            .monospace()
            .size(11.0)
            .color(ui.visuals().weak_text_color()),
        );
        if view.is_preview_layout {
            ui.label(
                RichText::new("[PREVIEW LAYOUT]")
                    .monospace()
                    .size(10.5)
                    .color(ui.visuals().weak_text_color()),
            );
        }
        if errs > 0 {
            ui.label(
                RichText::new(format!("{errs} ERR"))
                    .monospace()
                    .strong()
                    .size(11.0)
                    .color(Color32::from_rgb(0xff, 0x3b, 0x3b)),
            );
        } else if warns > 0 {
            ui.label(
                RichText::new(format!("{warns} WARN"))
                    .monospace()
                    .strong()
                    .size(11.0)
                    .color(theme::AMBER),
            );
        } else {
            ui.label(RichText::new("FIT OK").monospace().strong().size(11.0).color(if cyber {
                theme::ACID
            } else {
                theme::TEAL
            }));
        }
    });

    // Interactive breadboard editor toolbar (#172).
    if let Some(ctx) = edit.as_mut() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let is_jumper = matches!(ctx.editor.breadboard.tool, BreadboardTool::JumperWire { .. });
            let is_select = matches!(ctx.editor.breadboard.tool, BreadboardTool::Select)
                && !matches!(ctx.editor.tool, CanvasTool::PlaceGhost { .. });

            if ui
                .selectable_label(is_select, RichText::new("Select").monospace().size(11.0))
                .clicked()
            {
                ctx.editor.breadboard.cancel_tool();
                if matches!(
                    ctx.editor.tool,
                    CanvasTool::PlaceGhost { .. } | CanvasTool::WireDraw { .. }
                ) {
                    ctx.editor.cancel_tool();
                }
            }
            if ui
                .selectable_label(is_jumper, RichText::new("Jumper (W)").monospace().size(11.0))
                .clicked()
            {
                if is_jumper {
                    ctx.editor.breadboard.cancel_tool();
                } else {
                    ctx.editor.cancel_tool();
                    ctx.editor.breadboard.arm_jumper();
                }
            }

            if is_jumper {
                ui.separator();
                for &(col, label) in &JUMPER_PALETTE {
                    let active = ctx.editor.breadboard.jumper_color == col;
                    let text = RichText::new(label).monospace().size(10.5);
                    if ui.selectable_label(active, text).clicked() {
                        ctx.editor.breadboard.jumper_color = col;
                    }
                }
            }

            ui.separator();
            let has_placed_sel = ctx.doc.selection.refs.iter().any(|r| {
                ctx.doc
                    .file
                    .components
                    .iter()
                    .any(|c| c.reference().eq_ignore_ascii_case(r) && c.breadboard.is_some())
            });
            let has_any_sel = !ctx.doc.selection.is_empty() || !ctx.editor.breadboard.selected_jumpers.is_empty();

            if ui
                .add_enabled(
                    has_placed_sel,
                    egui::Button::new(RichText::new("Rotate (R)").monospace().size(11.0)),
                )
                .clicked()
                && let Err(e) = rotate_selected_on_breadboard(ctx.doc, 90)
            {
                *ctx.last_error = Some(e.to_string());
            }
            if ui
                .add_enabled(
                    has_placed_sel,
                    egui::Button::new(RichText::new("Unplace").monospace().size(11.0)),
                )
                .on_hover_text("Remove from breadboard while keeping on the schematic")
                .clicked()
                && let Err(e) = unplace_selected_from_breadboard(ctx.doc)
            {
                *ctx.last_error = Some(e.to_string());
            }
            if ui
                .add_enabled(
                    has_any_sel,
                    egui::Button::new(RichText::new("Delete").monospace().size(11.0)),
                )
                .clicked()
                && let Err(e) = delete_breadboard_selection(ctx.doc, &mut ctx.editor.breadboard)
            {
                *ctx.last_error = Some(e.to_string());
            }

            ui.separator();
            for (kind, label) in [
                (BreadboardKind::Board830, "830-pt"),
                (BreadboardKind::Board400, "400-pt"),
            ] {
                let active = view.kind == kind;
                if ui
                    .selectable_label(active, RichText::new(label).monospace().size(10.5))
                    .clicked()
                    && !active
                    && let Err(e) = ctx.doc.apply(EditCommand::SetBreadboardKind { kind })
                {
                    *ctx.last_error = Some(e.to_string());
                }
            }
        });

        // Contextual status hint for armed placement / jumper tools.
        let hint: Option<String> = match (&ctx.editor.tool, &ctx.editor.breadboard.tool) {
            (CanvasTool::PlaceGhost { entry_id, rot, .. }, _) => {
                let name = catalog().by_id(entry_id).map_or(entry_id.as_str(), |e| e.name.as_str());
                Some(format!(
                    "Click a breadboard hole to place {name} ({rot}°) · R rotate · Esc cancel"
                ))
            }
            (_, BreadboardTool::PlaceExisting { refdes, rot }) => Some(format!(
                "Click a breadboard hole to place {refdes} ({rot}°) · R rotate · Esc cancel"
            )),
            (_, BreadboardTool::JumperWire { start: None }) => {
                Some("Click start hole for jumper · Esc cancel".to_owned())
            }
            (_, BreadboardTool::JumperWire { start: Some(s) }) => {
                Some(format!("Click end hole to wire jumper from {s} · Esc cancel"))
            }
            _ => None,
        };
        if let Some(text) = hint {
            ui.label(RichText::new(text).monospace().size(10.5).color(BRAND_ORANGE));
        }
    }

    ui.add_space(4.0);

    // Reserve uniform 1:1 mm canvas aspect ratio (including optional left dock for off-board PSU).
    let has_off_board = view.placed.iter().any(|c| c.off_board);
    let dock_w_mm = if has_off_board { 30.0 } else { 0.0 };
    let total_w_mm = view.geometry.width_mm + dock_w_mm + 10.0;
    let total_h_mm = view.geometry.height_mm + 12.0;

    let avail_w = ui.available_width().max(320.0);
    let scale = (avail_w / total_w_mm as f32).clamp(2.4, 7.5);
    let canvas_w = (total_w_mm as f32 * scale).min(avail_w);
    let canvas_h = (total_h_mm as f32 * scale).max(170.0);

    let sense = if edit.is_some() {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(canvas_w, canvas_h), sense);
    let painter = ui.painter_at(rect);

    // Flat background frame (no gradients, no drop shadows).
    let bg = if cyber {
        Color32::from_rgb(6, 6, 8)
    } else {
        Color32::from_rgb(16, 19, 24)
    };
    let border_col = if cyber {
        Color32::from_rgb(0x4e, 0x4e, 0x54)
    } else {
        Color32::from_rgb(56, 64, 76)
    };
    painter.rect_filled(rect, CornerRadius::ZERO, bg);
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, border_col),
        StrokeKind::Inside,
    );

    if cyber {
        draw_corner_brackets(&painter, rect, Color32::WHITE, 8.0, 2.0);
    }

    // Mapping from physical millimetres to screen pixels (strict 1:1 X/Y scale).
    let board_origin_x = rect.left() + (5.0 + dock_w_mm as f32) * scale;
    let board_origin_y = rect.top() + 6.0 * scale;
    let to_px = |x_mm: f64, y_mm: f64| -> Pos2 {
        pos2(
            board_origin_x + x_mm as f32 * scale,
            board_origin_y + y_mm as f32 * scale,
        )
    };
    let px_to_mm = |p: Pos2| -> (f64, f64) {
        (
            f64::from(p.x - board_origin_x) / f64::from(scale),
            f64::from(p.y - board_origin_y) / f64::from(scale),
        )
    };

    // Determine hovered hole (for strip highlight, editing, and live tooltip).
    let pointer_pos = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
    let hovered_hole = pointer_pos.and_then(|p| {
        let (x_mm, y_mm) = px_to_mm(p);
        view.geometry.nearest_hole_mm(x_mm, y_mm)
    });
    let hovered_strip = hovered_hole.map(HoleId::strip);

    // Interactive pointer handling (#172).
    if let Some(ctx) = edit.as_mut() {
        // Drag-to-move placed component hole-to-hole (coalesced into one undo step).
        let in_select = matches!(ctx.editor.breadboard.tool, BreadboardTool::Select)
            && !matches!(ctx.editor.tool, CanvasTool::PlaceGhost { .. });
        if in_select
            && resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let (x_mm, y_mm) = px_to_mm(p);
            if let Some(refdes) = hit_test_breadboard_component(&view, x_mm, y_mm)
                && let Some(placed) = view.placed.iter().find(|c| c.reference == refdes && !c.off_board)
            {
                ctx.doc.selection.clear();
                ctx.doc.selection.refs.push(refdes.clone());
                ctx.editor.breadboard.clear_selection();
                let merge_key = ctx.editor.breadboard.next_drag_merge_key();
                ctx.editor.breadboard.drag = Some(BreadboardDrag {
                    refdes,
                    orig_hole: placed.anchor,
                    current_hole: placed.anchor,
                    rot: placed.rot,
                    merge_key,
                    moved: false,
                });
            }
        }
        if resp.dragged()
            && let Some(hole) = hovered_hole
            && let Some(drag) = ctx.editor.breadboard.drag.as_mut()
            && hole != drag.current_hole
        {
            match move_component_on_breadboard(ctx.doc, &drag.refdes, hole, drag.rot, Some(drag.merge_key.clone())) {
                Ok(()) => {
                    drag.current_hole = hole;
                    drag.moved = true;
                }
                Err(e) => *ctx.last_error = Some(e.to_string()),
            }
        }
        if resp.drag_stopped() {
            ctx.editor.breadboard.drag = None;
        }

        // Click actions: place palette part, place existing part, wire jumper, or select.
        if resp.clicked() {
            if matches!(ctx.editor.tool, CanvasTool::PlaceGhost { .. }) {
                if let Some(hole) = hovered_hole
                    && let Err(e) = place_palette_on_breadboard(ctx.doc, ctx.editor, catalog(), hole)
                {
                    *ctx.last_error = Some(e.to_string());
                }
            } else if let BreadboardTool::PlaceExisting { refdes, rot } = ctx.editor.breadboard.tool.clone() {
                if let Some(hole) = hovered_hole {
                    match place_existing_on_breadboard(ctx.doc, &refdes, hole, rot) {
                        Ok(()) => ctx.editor.breadboard.cancel_tool(),
                        Err(e) => *ctx.last_error = Some(e.to_string()),
                    }
                }
            } else if let BreadboardTool::JumperWire { start } = ctx.editor.breadboard.tool {
                if let Some(hole) = hovered_hole {
                    match start {
                        None => {
                            ctx.editor.breadboard.tool = BreadboardTool::JumperWire { start: Some(hole) };
                        }
                        Some(s) if s == hole => {
                            ctx.editor.breadboard.tool = BreadboardTool::JumperWire { start: None };
                        }
                        Some(s) => {
                            let color = ctx.editor.breadboard.jumper_color;
                            if let Err(e) = wire_breadboard_holes(ctx.doc, lib, s, hole, color) {
                                *ctx.last_error = Some(e.to_string());
                            }
                            ctx.editor.breadboard.tool = BreadboardTool::JumperWire { start: None };
                        }
                    }
                }
            } else if let Some(p) = resp.interact_pointer_pos() {
                let (x_mm, y_mm) = px_to_mm(p);
                if let Some(refdes) = hit_test_breadboard_component(&view, x_mm, y_mm) {
                    ctx.doc.selection.clear();
                    ctx.doc.selection.refs.push(refdes);
                    ctx.editor.breadboard.clear_selection();
                } else if let Some(ji) = hit_test_breadboard_jumper(&view, x_mm, y_mm, 1.8) {
                    ctx.doc.selection.clear();
                    ctx.editor.breadboard.selected_jumpers = vec![ji];
                } else {
                    ctx.doc.selection.clear();
                    ctx.editor.breadboard.clear_selection();
                }
            }
        }
    }

    // Collect error and warning holes/jumpers for direct on-board highlighting.
    let mut error_holes: BTreeSet<HoleId> = BTreeSet::new();
    let mut warn_holes: BTreeSet<HoleId> = BTreeSet::new();
    let mut error_jumpers: BTreeSet<usize> = BTreeSet::new();
    for f in &view.findings {
        for &h in &f.holes {
            match f.severity {
                FindingSeverity::Error => {
                    error_holes.insert(h);
                }
                FindingSeverity::Warning => {
                    warn_holes.insert(h);
                }
            }
        }
        if f.severity == FindingSeverity::Error
            && let Some(ji) = f.jumper
        {
            error_jumpers.insert(ji);
        }
    }

    // 1. Breadboard plastic body.
    let board_rect = Rect::from_min_max(to_px(0.0, 0.0), to_px(view.geometry.width_mm, view.geometry.height_mm));
    let board_fill = if cyber {
        Color32::from_rgb(12, 12, 15)
    } else {
        Color32::from_rgb(28, 33, 40)
    };
    let board_stroke = if cyber {
        Color32::from_rgb(0x4e, 0x4e, 0x54)
    } else {
        Color32::from_rgb(72, 82, 96)
    };
    painter.rect_filled(board_rect, CornerRadius::ZERO, board_fill);
    painter.rect_stroke(
        board_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, board_stroke),
        StrokeKind::Inside,
    );

    // 2. Central DIP gutter.
    let gutter_rect = Rect::from_min_max(
        to_px(2.0, view.geometry.gutter_center_y - 2.3),
        to_px(view.geometry.width_mm - 2.0, view.geometry.gutter_center_y + 2.3),
    );
    painter.rect_filled(
        gutter_rect,
        CornerRadius::ZERO,
        if cyber {
            Color32::from_rgb(6, 6, 8)
        } else {
            Color32::from_rgb(19, 22, 28)
        },
    );
    painter.rect_stroke(
        gutter_rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, Color32::from_rgb(0x26, 0x26, 0x2a)),
        StrokeKind::Inside,
    );

    // 3. Power rail polarity hairlines (+ red, - blue/slate).
    let rail_x0 = to_px(4.5, 0.0).x;
    let rail_x1 = to_px(view.geometry.width_mm - 4.5, 0.0).x;
    let plus_col = Color32::from_rgb(210, 68, 68);
    let minus_col = Color32::from_rgb(74, 134, 210);
    for (y_mm, col) in [
        (view.geometry.top_minus_y - 1.5, minus_col),
        (view.geometry.top_plus_y + 1.5, plus_col),
        (view.geometry.bottom_plus_y - 1.5, plus_col),
        (view.geometry.bottom_minus_y + 1.5, minus_col),
    ] {
        let y = to_px(0.0, y_mm).y;
        painter.line_segment([pos2(rail_x0, y), pos2(rail_x1, y)], Stroke::new(1.0, col));
    }

    // 4. Hovered tie-strip highlight band.
    if let Some(strip) = hovered_strip {
        let strip_col = Color32::from_rgba_unmultiplied(0xff, 0x5a, 0x14, 48);
        match strip {
            StripId::Terminal { col, upper } => {
                let r0 = if upper { TerminalRow::A } else { TerminalRow::F };
                let r1 = if upper { TerminalRow::E } else { TerminalRow::J };
                let p0 = view.geometry.hole_pos_mm(HoleId::Terminal { col, row: r0 });
                let p1 = view.geometry.hole_pos_mm(HoleId::Terminal { col, row: r1 });
                let r = Rect::from_min_max(to_px(p0[0] - 1.1, p0[1] - 1.1), to_px(p1[0] + 1.1, p1[1] + 1.1));
                painter.rect_filled(r, CornerRadius::ZERO, strip_col);
            }
            StripId::Rail { side, polarity } => {
                let p0 = view.geometry.hole_pos_mm(HoleId::Rail {
                    side,
                    polarity,
                    index: 1,
                });
                let p1 = view.geometry.hole_pos_mm(HoleId::Rail {
                    side,
                    polarity,
                    index: view.kind.rail_holes(),
                });
                let r = Rect::from_min_max(to_px(p0[0] - 1.1, p0[1] - 1.1), to_px(p1[0] + 1.1, p1[1] + 1.1));
                painter.rect_filled(r, CornerRadius::ZERO, strip_col);
            }
        }
    }

    // 5. Silkscreen row letters (A–J) & column numbers (1, 5, 10, ...).
    let silk = FontId::monospace((scale * 1.45).clamp(7.5, 11.0));
    let silk_col = if cyber {
        Color32::from_rgb(138, 138, 146)
    } else {
        Color32::from_rgb(142, 152, 166)
    };
    for row in TerminalRow::ALL {
        let p = view.geometry.hole_pos_mm(HoleId::Terminal { col: 1, row });
        let left_pt = to_px(1.8, p[1]);
        painter.text(
            left_pt,
            Align2::CENTER_CENTER,
            row.letter().to_string(),
            silk.clone(),
            silk_col,
        );
    }
    for col in 1..=view.kind.columns() {
        if col == 1 || col % 5 == 0 {
            let p = view.geometry.hole_pos_mm(HoleId::Terminal {
                col,
                row: TerminalRow::A,
            });
            painter.text(
                to_px(p[0], view.geometry.gutter_center_y),
                Align2::CENTER_CENTER,
                col.to_string(),
                silk.clone(),
                silk_col,
            );
        }
    }

    // 6. All 830 / 400 recessed holes at true 2.54 mm pitch.
    let hole_half = (0.48 * scale).max(1.4);
    let hole_fill = Color32::from_rgb(8, 9, 12);
    let hole_ring = if cyber {
        Color32::from_rgb(0x3a, 0x3a, 0x42)
    } else {
        Color32::from_rgb(66, 74, 86)
    };
    let jumper_start = edit.as_ref().and_then(|ctx| match ctx.editor.breadboard.tool {
        BreadboardTool::JumperWire { start } => start,
        _ => None,
    });
    for hole in view.geometry.all_holes() {
        let [hx, hy] = view.geometry.hole_pos_mm(hole);
        let c = to_px(hx, hy);
        let hr = Rect::from_center_size(c, vec2(hole_half * 2.0, hole_half * 2.0));
        painter.rect_filled(hr, CornerRadius::ZERO, hole_fill);
        let ring = if error_holes.contains(&hole) {
            Color32::from_rgb(0xff, 0x3b, 0x3b)
        } else if jumper_start == Some(hole) || hovered_hole == Some(hole) {
            BRAND_ORANGE
        } else if warn_holes.contains(&hole) {
            theme::AMBER
        } else {
            hole_ring
        };
        let stroke_w = if error_holes.contains(&hole) || jumper_start == Some(hole) || hovered_hole == Some(hole) {
            1.6
        } else {
            0.8
        };
        painter.rect_stroke(hr, CornerRadius::ZERO, Stroke::new(stroke_w, ring), StrokeKind::Outside);
    }

    // 7. Placed components (on-board bodies + off-board bench PSU dock) + selection frame.
    let node_voltages = live_node_voltages(snap);
    for comp in &view.placed {
        draw_component(&painter, comp, &to_px, scale, snap, led_glow, cyber);
        let is_selected = edit.as_ref().is_some_and(|ctx| {
            ctx.doc
                .selection
                .refs
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&comp.reference))
        });
        if is_selected {
            let sel_rect = Rect::from_min_max(
                to_px(comp.body_rect_mm[0] - 0.6, comp.body_rect_mm[1] - 0.6),
                to_px(comp.body_rect_mm[2] + 0.6, comp.body_rect_mm[3] + 0.6),
            );
            painter.rect_stroke(
                sel_rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, BRAND_ORANGE),
                StrokeKind::Outside,
            );
        }
    }

    // 8. Routed orthogonal jumpers + selection highlight.
    for j in &view.jumpers {
        draw_jumper(&painter, j, &to_px, scale, error_jumpers.contains(&j.index));
        let is_selected = edit
            .as_ref()
            .is_some_and(|ctx| ctx.editor.breadboard.selected_jumpers.contains(&j.index));
        if is_selected {
            let pts: Vec<Pos2> = j.path_mm.iter().map(|p| to_px(p[0], p[1])).collect();
            for seg in pts.windows(2) {
                painter.line_segment(
                    [seg[0], seg[1]],
                    Stroke::new((1.0 * scale).clamp(3.0, 4.8), BRAND_ORANGE),
                );
            }
            if let Some(&first) = pts.first() {
                painter.circle_stroke(first, (0.8 * scale).max(3.0), Stroke::new(1.5, Color32::WHITE));
            }
            if let Some(&last) = pts.last() {
                painter.circle_stroke(last, (0.8 * scale).max(3.0), Stroke::new(1.5, Color32::WHITE));
            }
        }
    }

    // 8b. Live placement ghost & jumper rubber-band preview (#172).
    if let Some(ctx) = edit.as_ref()
        && let Some(hole) = hovered_hole
    {
        let [hx, hy] = view.geometry.hole_pos_mm(hole);
        let pt = to_px(hx, hy);
        if let Some(start) = jumper_start
            && start != hole
        {
            let [sx, sy] = view.geometry.hole_pos_mm(start);
            let p0 = to_px(sx, sy);
            let mid = pos2(pt.x, p0.y);
            let preview_col = ctx.editor.breadboard.jumper_color.map_or(BRAND_ORANGE, jumper_rgb);
            painter.line_segment([p0, mid], Stroke::new(2.0, preview_col));
            painter.line_segment([mid, pt], Stroke::new(2.0, preview_col));
        } else if matches!(ctx.editor.tool, CanvasTool::PlaceGhost { .. })
            || matches!(ctx.editor.breadboard.tool, BreadboardTool::PlaceExisting { .. })
        {
            let ghost_r = Rect::from_center_size(pt, vec2((2.54 * scale).max(8.0), (2.54 * scale).max(8.0)));
            painter.rect_stroke(
                ghost_r,
                CornerRadius::ZERO,
                Stroke::new(1.6, BRAND_ORANGE),
                StrokeKind::Outside,
            );
            painter.text(
                pos2(pt.x, ghost_r.top() - 3.0),
                Align2::CENTER_BOTTOM,
                hole.to_string(),
                FontId::monospace(10.0),
                BRAND_ORANGE,
            );
        }
    }

    // 9. Live hover tooltip (coordinate, tied strip, schematic net, live simulated voltage).
    if let Some(hole) = hovered_hole {
        let strip = hole.strip();
        let net_name = view.net_on_strip(strip);
        let live_v = net_name.and_then(|n| node_voltages.get(&n.to_ascii_lowercase()).copied());
        let mut tip = format!("{hole}  ({strip})");
        if let Some(n) = net_name {
            tip.push_str(&format!("\nNet: {n}"));
        }
        if let Some(v) = live_v {
            tip.push_str(&format!("\nLive: {v:.3} V"));
        }
        for f in &view.findings {
            if f.holes.contains(&hole) {
                let tag = match f.severity {
                    FindingSeverity::Error => "ERR",
                    FindingSeverity::Warning => "WARN",
                };
                tip.push_str(&format!("\n[{tag}] {}", f.message));
            }
        }
        resp.on_hover_text(tip);
    }

    // 10. Compact jumper BOM + interactive unplaced parts tray + findings footer.
    if !view.jumper_bom.is_empty() {
        ui.add_space(4.0);
        let summary: Vec<String> = view
            .jumper_bom
            .iter()
            .map(|l| format!("{}× {} {} mm", l.quantity, l.color.as_str(), l.kit_length_mm))
            .collect();
        ui.label(
            RichText::new(format!("Jumpers (BOM): {}", summary.join(" · ")))
                .monospace()
                .size(11.0)
                .color(ui.visuals().weak_text_color()),
        );
    }

    if !view.unplaced.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("UNPLACED:")
                    .monospace()
                    .strong()
                    .size(11.0)
                    .color(theme::AMBER),
            );
            for u in &view.unplaced {
                if u.reason == UnplacedReason::NotPlacedOnBoard
                    && let Some(ctx) = edit.as_mut()
                {
                    let armed = matches!(&ctx.editor.breadboard.tool, BreadboardTool::PlaceExisting { refdes, .. } if refdes == &u.reference);
                    let chip = RichText::new(format!("Place {} ({})", u.reference, u.name))
                        .monospace()
                        .size(11.0);
                    if ui.selectable_label(armed, chip).clicked() {
                        if armed {
                            ctx.editor.breadboard.cancel_tool();
                        } else {
                            ctx.editor.cancel_tool();
                            ctx.editor.breadboard.arm_place_existing(&u.reference);
                        }
                    }
                } else {
                    let why = match u.reason {
                        UnplacedReason::MissingBreadboardData => "no breadboard dimensions",
                        UnplacedReason::NotPlacedOnBoard => "not placed",
                        UnplacedReason::UnknownPart => "unknown part",
                    };
                    ui.label(
                        RichText::new(format!("{} ({} — {why})", u.reference, u.part_id))
                            .monospace()
                            .size(11.0)
                            .color(ui.visuals().text_color()),
                    );
                }
            }
        });
    }

    for f in &view.findings {
        if f.kind == slabvolt_circuit::breadboard::FindingKind::UnplacedPart {
            continue;
        }
        let (tag, col) = match f.severity {
            FindingSeverity::Error => ("ERR", Color32::from_rgb(0xff, 0x3b, 0x3b)),
            FindingSeverity::Warning => ("WARN", theme::AMBER),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("[{tag}]"))
                    .monospace()
                    .strong()
                    .size(11.0)
                    .color(col),
            );
            ui.label(
                RichText::new(&f.message)
                    .monospace()
                    .size(11.0)
                    .color(ui.visuals().text_color()),
            );
        });
    }

    view
}
fn live_node_voltages(snap: &Snapshot) -> BTreeMap<String, f64> {
    snap.circuit
        .nodes
        .iter()
        .map(|(n, v)| (n.to_ascii_lowercase(), *v))
        .collect()
}

fn draw_corner_brackets(painter: &egui::Painter, rect: Rect, color: Color32, len: f32, width: f32) {
    let s = Stroke::new(width, color);
    let l = rect.left();
    let r = rect.right();
    let t = rect.top();
    let b = rect.bottom();
    // Top-left
    painter.line_segment([pos2(l, t + len), pos2(l, t)], s);
    painter.line_segment([pos2(l, t), pos2(l + len, t)], s);
    // Top-right
    painter.line_segment([pos2(r - len, t), pos2(r, t)], s);
    painter.line_segment([pos2(r, t), pos2(r, t + len)], s);
    // Bottom-left
    painter.line_segment([pos2(l, b - len), pos2(l, b)], s);
    painter.line_segment([pos2(l, b), pos2(l + len, b)], s);
    // Bottom-right
    painter.line_segment([pos2(r - len, b), pos2(r, b)], s);
    painter.line_segment([pos2(r, b), pos2(r, b - len)], s);
}

fn draw_component(
    painter: &egui::Painter,
    comp: &PlacedComponent,
    to_px: &impl Fn(f64, f64) -> Pos2,
    scale: f32,
    snap: &Snapshot,
    led_glow: f32,
    cyber: bool,
) {
    let body = Rect::from_min_max(
        to_px(comp.body_rect_mm[0], comp.body_rect_mm[1]),
        to_px(comp.body_rect_mm[2], comp.body_rect_mm[3]),
    );
    let label_font = FontId::monospace((scale * 1.9).clamp(9.0, 13.0));
    let sub_font = FontId::monospace((scale * 1.45).clamp(8.0, 10.5));
    let lead_col = Color32::from_rgb(196, 204, 214);

    if comp.off_board {
        // Off-board bench PSU dock on left margin + leads to power rails.
        let fill = if cyber {
            Color32::from_rgb(14, 14, 18)
        } else {
            Color32::from_rgb(24, 30, 38)
        };
        painter.rect_filled(body, CornerRadius::ZERO, fill);
        painter.rect_stroke(
            body,
            CornerRadius::ZERO,
            Stroke::new(1.2, BRAND_ORANGE),
            StrokeKind::Inside,
        );
        painter.text(
            pos2(body.center().x, body.top() + 8.0),
            Align2::CENTER_TOP,
            &comp.reference,
            label_font,
            Color32::WHITE,
        );
        let readout = if snap.supply.on {
            format!("{:.2} V", snap.supply.volts)
        } else {
            "OFF".to_owned()
        };
        painter.text(
            pos2(body.center().x, body.bottom() - 8.0),
            Align2::CENTER_BOTTOM,
            readout,
            sub_font,
            if snap.supply.on { BRAND_ORANGE } else { Color32::GRAY },
        );
        for pin in &comp.pins {
            let p_end = to_px(pin.pos_mm[0], pin.pos_mm[1]);
            let start_y = if pin.pin == "+" {
                body.top() + body.height() * 0.35
            } else {
                body.top() + body.height() * 0.7
            };
            let p_start = pos2(body.right(), start_y);
            let col = if pin.pin == "+" {
                Color32::from_rgb(225, 68, 68)
            } else {
                Color32::from_rgb(100, 112, 128)
            };
            let mid_x = p_start.x + 8.0;
            painter.line_segment([p_start, pos2(mid_x, p_start.y)], Stroke::new(1.8, col));
            painter.line_segment([pos2(mid_x, p_start.y), pos2(mid_x, p_end.y)], Stroke::new(1.8, col));
            painter.line_segment([pos2(mid_x, p_end.y), p_end], Stroke::new(1.8, col));
            painter.circle_filled(p_end, (0.45 * scale).max(1.8), lead_col);
        }
        return;
    }

    match comp.style {
        BreadboardPackage::Axial => {
            // Draw leads from both holes to the resistor body.
            if comp.pins.len() == 2 {
                let p0 = to_px(comp.pins[0].pos_mm[0], comp.pins[0].pos_mm[1]);
                let p1 = to_px(comp.pins[1].pos_mm[0], comp.pins[1].pos_mm[1]);
                painter.line_segment([p0, p1], Stroke::new((0.45 * scale).max(1.6), lead_col));
            }
            painter.rect_filled(body, CornerRadius::ZERO, Color32::from_rgb(184, 152, 108));
            painter.rect_stroke(
                body,
                CornerRadius::ZERO,
                Stroke::new(1.0, Color32::from_rgb(76, 62, 42)),
                StrokeKind::Inside,
            );
            let text = comp
                .value_label
                .as_deref()
                .map_or_else(|| comp.reference.clone(), |v| format!("{} {v}", comp.reference));
            painter.text(
                pos2(body.center().x, body.top() - 3.0),
                Align2::CENTER_BOTTOM,
                text,
                sub_font,
                Color32::WHITE,
            );
        }
        BreadboardPackage::Radial if comp.wavelength_m.is_some() => {
            // LED: flat cathode bevel + real simulated brightness from snap.
            let wl = comp.wavelength_m.unwrap_or(625e-9);
            let base = theme::led_colour(wl);
            let glow = snap
                .led_glow
                .iter()
                .find(|(r, _)| r.eq_ignore_ascii_case(&comp.reference))
                .map_or(led_glow, |(_, g)| *g as f32)
                .clamp(0.0, 1.0);
            let dim = Color32::from_rgb(base.r() / 3, base.g() / 3, base.b() / 3);
            let fill = Color32::from_rgb(
                (f32::from(dim.r()) + f32::from(base.r() - dim.r()) * glow) as u8,
                (f32::from(dim.g()) + f32::from(base.g() - dim.g()) * glow) as u8,
                (f32::from(dim.b()) + f32::from(base.b() - dim.b()) * glow) as u8,
            );
            let r = (body.width().min(body.height()) * 0.48).max(4.0);
            painter.circle_filled(body.center(), r, fill);
            painter.circle_stroke(body.center(), r, Stroke::new(1.2, base));
            painter.text(
                pos2(body.center().x, body.top() - 3.0),
                Align2::CENTER_BOTTOM,
                &comp.reference,
                sub_font,
                Color32::WHITE,
            );
        }
        _ => {
            // Module / DIP IC / tactile switch / potentiometer / capacitor.
            let fill = if comp.style == BreadboardPackage::Module {
                Color32::from_rgb(20, 36, 44)
            } else {
                Color32::from_rgb(32, 34, 40)
            };
            let stroke = if cyber {
                Color32::from_rgb(0x9a, 0x9a, 0xa6)
            } else {
                Color32::from_rgb(112, 124, 140)
            };
            painter.rect_filled(body, CornerRadius::ZERO, fill);
            painter.rect_stroke(body, CornerRadius::ZERO, Stroke::new(1.2, stroke), StrokeKind::Inside);
            // Pin-1 notch on left edge for DIP / module.
            let notch = Rect::from_center_size(
                pos2(body.left() + 3.0, body.center().y),
                vec2(4.0, (body.height() * 0.28).clamp(4.0, 10.0)),
            );
            painter.rect_filled(notch, CornerRadius::ZERO, stroke);
            painter.text(
                body.center(),
                Align2::CENTER_CENTER,
                format!("{} · {}", comp.reference, comp.name),
                sub_font,
                Color32::WHITE,
            );
        }
    }

    // Draw metallic pin dots at every occupied hole.
    let pin_r = (0.42 * scale).max(1.5);
    for pin in &comp.pins {
        let pt = to_px(pin.pos_mm[0], pin.pos_mm[1]);
        painter.circle_filled(pt, pin_r, lead_col);
    }
}

fn draw_jumper(
    painter: &egui::Painter,
    j: &RoutedJumper,
    to_px: &impl Fn(f64, f64) -> Pos2,
    scale: f32,
    is_error: bool,
) {
    let col = if is_error {
        Color32::from_rgb(0xff, 0x3b, 0x3b)
    } else {
        jumper_rgb(j.color)
    };
    let width = if is_error {
        (0.85 * scale).clamp(2.4, 4.2)
    } else {
        (0.62 * scale).clamp(1.8, 3.2)
    };
    let pts: Vec<Pos2> = j.path_mm.iter().map(|p| to_px(p[0], p[1])).collect();
    for seg in pts.windows(2) {
        painter.line_segment([seg[0], seg[1]], Stroke::new(width, col));
    }
    let lead_r = (0.42 * scale).max(1.6);
    if let Some(&first) = pts.first() {
        painter.circle_filled(first, lead_r, Color32::from_rgb(220, 226, 232));
    }
    if let Some(&last) = pts.last() {
        painter.circle_filled(last, lead_r, Color32::from_rgb(220, 226, 232));
    }
}

fn jumper_rgb(c: JumperColor) -> Color32 {
    match c {
        JumperColor::Red => Color32::from_rgb(232, 72, 72),
        JumperColor::Black => Color32::from_rgb(96, 104, 116),
        JumperColor::Orange => BRAND_ORANGE,
        JumperColor::Yellow => Color32::from_rgb(238, 198, 56),
        JumperColor::Green => Color32::from_rgb(72, 196, 120),
        JumperColor::Blue => Color32::from_rgb(78, 154, 236),
        JumperColor::White => Color32::from_rgb(226, 230, 236),
        JumperColor::Purple => Color32::from_rgb(176, 112, 232),
        JumperColor::Gray => Color32::from_rgb(148, 154, 164),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::DemoKind;
    use crate::live::Snapshot;
    use slabvolt_circuit::parse;

    #[test]
    fn default_view_mode_is_schematic() {
        assert_eq!(CircuitViewMode::default(), CircuitViewMode::Schematic);
    }

    #[test]
    fn breadboard_panel_renders_blink_cleanly_in_classic_and_cyber() {
        let file = crate::session_sim::parsed(DemoKind::Blink).expect("blink circuit");
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");
        let snap = Snapshot::empty(DemoKind::Blink, crate::supply::SupplySettings::default());
        let before = slabvolt_circuit::save(file);

        for kind in [ThemeKind::Classic, ThemeKind::CyberBrutalist] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, kind);
            let mut rendered = None;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    rendered = Some(show_breadboard_panel(ui, file, lib, &snap, 0.8));
                });
            });
            out.textures_delta.clear();
            let view = rendered.expect("panel rendered");
            assert_eq!(view.placed.len(), 4, "U1, R1, D1, PSU");
            assert!(view.unplaced.is_empty());
            assert_eq!(view.finding_counts(), (0, 0));
        }

        // Rendering the breadboard view never mutates the circuit file.
        assert_eq!(slabvolt_circuit::save(file), before);
    }

    #[test]
    fn breadboard_panel_surfaces_rail_short_error() {
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");
        let src = r#"format = 1

[circuit]
name = "Rail short UI test"
ground = "gnd"

[[net]]
name = "gnd"
kind = "ground"
pins = []

[breadboard]
board = "generic.breadboard-830"

[[breadboard.jumper]]
from = "T+2"
to = "T-2"
"#;
        let file = parse(src).expect("parse");
        let snap = Snapshot::empty(DemoKind::Blink, crate::supply::SupplySettings::default());
        let ctx = egui::Context::default();
        let mut rendered = None;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                rendered = Some(show_breadboard_panel(ui, &file, lib, &snap, 0.0));
            });
        });
        out.textures_delta.clear();
        let view = rendered.expect("panel rendered");
        let (errs, _) = view.finding_counts();
        assert!(errs >= 1, "expected rail short error, got {errs}");
    }

    #[test]
    fn breadboard_editor_panel_renders_both_themes_with_doc() {
        let lib = crate::session_sim::parts_index(DemoKind::Blink).expect("parts index");
        let mut doc =
            CircuitDocument::from_demo(parse(crate::session_sim::demo_file(DemoKind::Blink).text).expect("blink"));
        let mut editor = EditorState::default();
        let mut last_error = None;
        let snap = Snapshot::empty(DemoKind::Blink, crate::supply::SupplySettings::default());
        let before = doc.save_canonical();

        for kind in [ThemeKind::Classic, ThemeKind::CyberBrutalist] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, kind);
            let mut rendered = None;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    rendered = Some(show_breadboard_editor_panel(
                        ui,
                        &mut doc,
                        &mut editor,
                        lib,
                        &snap,
                        0.5,
                        &mut last_error,
                    ));
                });
            });
            out.textures_delta.clear();
            let view = rendered.expect("editor panel rendered");
            assert_eq!(view.placed.len(), 4);
            assert!(last_error.is_none());
        }
        assert_eq!(doc.save_canonical(), before);
    }
}
