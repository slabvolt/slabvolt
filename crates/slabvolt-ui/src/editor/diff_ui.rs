//! Visual schematic diff view (Overlay + Side-by-side) and File History panel
//! (git commits + local save snapshots).

use std::path::{Path, PathBuf};

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use slabvolt_circuit::CircuitFile;
use slabvolt_circuit::diff::{BomDeltaKind, CircuitDiff, ComponentDiffKind, NetDiffKind, diff_circuits};
#[cfg(not(target_arch = "wasm32"))]
use slabvolt_circuit::history::{DEFAULT_GIT_LIMIT, RevisionEntry, RevisionSource, is_in_git_repo, list_revisions};

use crate::ne555::{Symbol, box_title, placed, symbol_of};
use crate::pack_symbol::{self, Frame, State};
use crate::wiring::{self, Direction, Point};

use super::diff_overlay::{DiffFocusTarget, DiffOverlayModel, DiffViewMode, DiffVisualStatus};
use super::wire::route_document;

/// High-contrast, accessible palette for schematic diff overlays.
///
/// Always paired with non-color cues (badges `[+]`/`[-]`/`[~]`/`[<>]`
/// and dashed strokes for removals) so changes remain clear without color.
#[derive(Debug, Clone, Copy)]
pub struct DiffPalette {
    /// Color for added components and nets.
    pub added: Color32,
    /// Color for removed components and nets.
    pub removed: Color32,
    /// Color for modified components and nets.
    pub modified: Color32,
    /// Color for moved components and rerouted wires.
    pub moved: Color32,
    /// Highlight ring color for the currently focused item from the change list.
    pub focus: Color32,
}

impl DiffPalette {
    /// Default diff colors tuned for both dark and light Slabvolt themes.
    #[must_use]
    pub fn default_palette() -> Self {
        Self {
            added: crate::theme::DIFF_ADDED,
            removed: crate::theme::DIFF_REMOVED,
            modified: crate::theme::DIFF_MODIFIED,
            moved: crate::theme::DIFF_MOVED,
            focus: crate::theme::DIFF_FOCUS,
        }
    }

    /// Resolve the accent color for a [`DiffVisualStatus`].
    #[must_use]
    pub fn color_for(self, status: DiffVisualStatus, fallback: Color32) -> Color32 {
        match status {
            DiffVisualStatus::Added => self.added,
            DiffVisualStatus::Removed => self.removed,
            DiffVisualStatus::Modified => self.modified,
            DiffVisualStatus::Moved => self.moved,
            DiffVisualStatus::Unchanged => fallback,
        }
    }
}

/// State of the open Visual Schematic Diff window.
#[derive(Debug, Clone)]
pub struct DiffViewState {
    /// Whether the window is currently open.
    pub open: bool,
    /// Label for the baseline ("Before") circuit.
    pub before_label: String,
    /// Label for the comparison ("After") circuit.
    pub after_label: String,
    /// Parsed "Before" circuit.
    pub before: CircuitFile,
    /// Parsed "After" circuit.
    pub after: CircuitFile,
    /// Semantic diff between `before` and `after`.
    pub diff: CircuitDiff,
    /// Visual overlay lookup, mode, and focused change item.
    pub overlay: DiffOverlayModel,
}

impl DiffViewState {
    /// Construct a new visual diff session between two circuits.
    #[must_use]
    pub fn new(
        before_label: impl Into<String>,
        before: CircuitFile,
        after_label: impl Into<String>,
        after: CircuitFile,
    ) -> Self {
        let diff = diff_circuits(&before, &after);
        let overlay = DiffOverlayModel::from_diff(&diff);
        Self {
            open: true,
            before_label: before_label.into(),
            after_label: after_label.into(),
            before,
            after,
            diff,
            overlay,
        }
    }
}

/// Choice of revision endpoint for a history diff.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionChoice {
    /// The currently open working document in the editor.
    WorkingCopy,
    /// A specific historical revision entry.
    Revision(RevisionEntry),
}

/// User action emitted by the File History window.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
pub enum HistoryAction {
    /// Reload git commits and local snapshots from disk.
    Refresh,
    /// Open native file picker to compare the active document against another file.
    CompareFileDialog,
    /// Open the visual schematic diff view comparing `before` vs `after`.
    ComparePair {
        /// Baseline ("Before") revision.
        before: RevisionChoice,
        /// Target ("After") revision.
        after: RevisionChoice,
    },
    /// Restore a historical revision into the active editor document (undoable).
    Restore(RevisionEntry),
}

/// State of the File History drawer/window.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub struct FileHistoryState {
    /// Whether the File History window is visible.
    pub open: bool,
    /// Path whose history is currently loaded.
    pub tracked_path: Option<PathBuf>,
    /// True when `tracked_path` is inside a git repository.
    pub in_git_repo: bool,
    /// Revisions newest-first (local snapshots + git commits).
    pub revisions: Vec<RevisionEntry>,
    /// Selected "Before" (A) index in `revisions` (`None` = Working Copy).
    pub selected_a: Option<usize>,
    /// Selected "After" (B) index in `revisions` (`None` = Working Copy).
    pub selected_b: Option<usize>,
    /// Last non-fatal error loading history.
    pub error: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileHistoryState {
    /// Refresh revisions for `path` (or clear when no file is on disk).
    pub fn refresh(&mut self, path: Option<&Path>) {
        self.tracked_path = path.map(Path::to_path_buf);
        self.error = None;
        self.revisions.clear();
        self.in_git_repo = false;
        self.selected_a = None;
        self.selected_b = None;

        let Some(path) = path else {
            return;
        };
        self.in_git_repo = is_in_git_repo(path);
        match list_revisions(path, DEFAULT_GIT_LIMIT) {
            Ok(revs) => {
                if !revs.is_empty() {
                    self.selected_a = Some(0);
                    self.selected_b = None;
                }
                self.revisions = revs;
            }
            Err(e) => {
                self.error = Some(e.to_string());
            }
        }
    }
}

/// Draw the File History window (git commits + local snapshots, revision diff
/// picker, compare-with-file button, and undoable Restore).
#[cfg(not(target_arch = "wasm32"))]
pub fn show_history_window(
    ctx: &egui::Context,
    state: &mut FileHistoryState,
    current_path: Option<&Path>,
) -> Option<HistoryAction> {
    if !state.open {
        return None;
    }
    let mut action = None;
    let mut open = state.open;

    egui::Window::new("File History")
        .open(&mut open)
        .default_width(440.0)
        .default_height(460.0)
        .resizable(true)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let source_text = match current_path {
                    None => "Unsaved circuit",
                    Some(_) if state.in_git_repo => "Git + Local snapshots",
                    Some(_) => "Local snapshots (outside git)",
                };
                ui.strong(source_text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh").clicked() {
                        action = Some(HistoryAction::Refresh);
                    }
                    if ui
                        .button("Compare file...")
                        .on_hover_text("Pick another .circuit.toml file on disk to diff against")
                        .clicked()
                    {
                        action = Some(HistoryAction::CompareFileDialog);
                    }
                });
            });

            if let Some(path) = current_path {
                ui.label(RichText::new(path.display().to_string()).small().weak());
            } else {
                ui.weak("Save this circuit to a .circuit.toml file to record local snapshots or read git history.");
            }

            if let Some(err) = &state.error {
                ui.colored_label(crate::theme::DIFF_REMOVED, err);
            }

            ui.separator();

            ui.horizontal(|ui| {
                let a_label = match state.selected_a.and_then(|i| state.revisions.get(i)) {
                    Some(r) => format!("A: {}", r.short_id),
                    None => "A: Working copy".to_owned(),
                };
                let b_label = match state.selected_b.and_then(|i| state.revisions.get(i)) {
                    Some(r) => format!("B: {}", r.short_id),
                    None => "B: Working copy".to_owned(),
                };
                ui.label(RichText::new(format!("{a_label}  ->  {b_label}")).monospace().small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_compare = state.selected_a != state.selected_b;
                    if ui
                        .add_enabled(can_compare, egui::Button::new("Compare A vs B"))
                        .clicked()
                    {
                        let before = match state.selected_a.and_then(|i| state.revisions.get(i)) {
                            Some(r) => RevisionChoice::Revision(r.clone()),
                            None => RevisionChoice::WorkingCopy,
                        };
                        let after = match state.selected_b.and_then(|i| state.revisions.get(i)) {
                            Some(r) => RevisionChoice::Revision(r.clone()),
                            None => RevisionChoice::WorkingCopy,
                        };
                        action = Some(HistoryAction::ComparePair { before, after });
                    }
                });
            });

            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt("file_history_entries_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(state.selected_a.is_none(), "A").clicked() {
                            state.selected_a = None;
                        }
                        if ui.selectable_label(state.selected_b.is_none(), "B").clicked() {
                            state.selected_b = None;
                        }
                        ui.strong("Working copy");
                        ui.weak("(current editor buffer)");
                    });
                    ui.separator();

                    if state.revisions.is_empty() {
                        ui.weak("No saved snapshots or git commits found for this file yet.");
                        return;
                    }

                    for (idx, rev) in state.revisions.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.selectable_label(state.selected_a == Some(idx), "A").clicked() {
                                state.selected_a = Some(idx);
                            }
                            if ui.selectable_label(state.selected_b == Some(idx), "B").clicked() {
                                state.selected_b = Some(idx);
                            }
                            let tag_color = match rev.source {
                                RevisionSource::Git => crate::theme::DIFF_MOVED,
                                RevisionSource::LocalSnapshot => crate::theme::DIFF_ADDED,
                            };
                            ui.label(
                                RichText::new(format!("[{}] {}", rev.source.label(), rev.short_id))
                                    .monospace()
                                    .small()
                                    .color(tag_color),
                            );
                            ui.label(&rev.summary);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .small_button("Restore")
                                    .on_hover_text(format!(
                                        "Load this revision into the editor (undoable with {})",
                                        crate::theme::shortcut_label("Z")
                                    ))
                                    .clicked()
                                {
                                    action = Some(HistoryAction::Restore(rev.clone()));
                                }
                                if ui
                                    .small_button("Diff")
                                    .on_hover_text("Diff this revision against the working copy")
                                    .clicked()
                                {
                                    action = Some(HistoryAction::ComparePair {
                                        before: RevisionChoice::Revision(rev.clone()),
                                        after: RevisionChoice::WorkingCopy,
                                    });
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(48.0);
                            let meta = match &rev.author {
                                Some(author) => format!("{} · {author}", rev.timestamp),
                                None => rev.timestamp.clone(),
                            };
                            ui.label(RichText::new(meta).small().weak());
                        });
                        ui.add_space(2.0);
                    }
                });
        });

    state.open = open;
    action
}

/// Draw the interactive Visual Schematic Diff window (Overlay & Side-by-side
/// modes + clickable change list).
pub fn show_diff_window(ctx: &egui::Context, state: &mut DiffViewState) {
    if !state.open {
        return;
    }
    let dpal = DiffPalette::default_palette();
    let mut open = state.open;

    egui::Window::new("Schematic Diff")
        .open(&mut open)
        .default_size(vec2(980.0, 620.0))
        .resizable(true)
        .show(ctx, |ui| {
            let s = state.diff.summary();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&state.before_label).monospace().strong());
                ui.weak("->");
                ui.label(RichText::new(&state.after_label).monospace().strong());
                ui.separator();
                ui.colored_label(dpal.added, format!("+{} added", s.components_added + s.nets_added));
                ui.colored_label(
                    dpal.removed,
                    format!("-{} removed", s.components_removed + s.nets_removed),
                );
                ui.colored_label(
                    dpal.modified,
                    format!("~{} modified", s.components_modified + s.nets_modified),
                );
                ui.colored_label(dpal.moved, format!("<> {} moved", s.components_moved + s.nets_rerouted));
                ui.separator();
                ui.selectable_value(&mut state.overlay.mode, DiffViewMode::Overlay, "Overlay");
                ui.selectable_value(&mut state.overlay.mode, DiffViewMode::SideBySide, "Side-by-side");
                if state.overlay.focus.is_some() && ui.small_button("Clear focus").clicked() {
                    state.overlay.focus = None;
                }
            });

            ui.separator();

            let avail = ui.available_size();
            let list_w = (avail.x * 0.28).clamp(220.0, 320.0);

            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(list_w);
                    ui.set_min_height(avail.y.max(200.0));
                    show_change_list(ui, &state.diff, &mut state.overlay, dpal);
                });

                ui.separator();

                ui.vertical(|ui| {
                    let canvas_h = (avail.y - 8.0).max(260.0);
                    paint_diff_canvas(
                        ui,
                        &state.before,
                        &state.after,
                        &state.diff,
                        &state.overlay,
                        dpal,
                        canvas_h,
                    );
                });
            });
        });

    state.open = open;
}

fn show_change_list(ui: &mut Ui, diff: &CircuitDiff, overlay: &mut DiffOverlayModel, dpal: DiffPalette) {
    ui.strong("Changes");
    if diff.is_empty() {
        ui.weak("No semantic differences.");
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("schematic_diff_change_list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !diff.components.is_empty() {
                ui.label(RichText::new("Components").small().strong());
                for c in &diff.components {
                    let status = match c.kind {
                        ComponentDiffKind::Added => DiffVisualStatus::Added,
                        ComponentDiffKind::Removed => DiffVisualStatus::Removed,
                        ComponentDiffKind::Moved => DiffVisualStatus::Moved,
                        ComponentDiffKind::Modified => DiffVisualStatus::Modified,
                    };
                    let color = dpal.color_for(status, ui.visuals().text_color());
                    let focused = overlay.is_component_focused(&c.reference);
                    let heading = format!("{} {}", status.badge(), c.reference);
                    if ui
                        .selectable_label(focused, RichText::new(heading).monospace().color(color))
                        .clicked()
                    {
                        overlay.focus = if focused {
                            None
                        } else {
                            Some(DiffFocusTarget::Component(c.reference.clone()))
                        };
                    }
                    if c.part_before != c.part_after {
                        let b = c.part_before.as_deref().unwrap_or("-");
                        let a = c.part_after.as_deref().unwrap_or("-");
                        ui.label(RichText::new(format!("   part: {b} -> {a}")).small().weak());
                    }
                    for p in &c.param_changes {
                        let line = match (&p.before, &p.after) {
                            (Some(b), Some(a)) => format!("   {}: {b} -> {a}", p.key),
                            (None, Some(a)) => format!("   +{} = {a}", p.key),
                            (Some(b), None) => format!("   -{} (was {b})", p.key),
                            (None, None) => continue,
                        };
                        ui.label(RichText::new(line).small().monospace());
                    }
                    if c.kind == ComponentDiffKind::Moved {
                        ui.label(RichText::new("   position/rotation changed").small().weak());
                    }
                }
                ui.add_space(6.0);
            }

            if !diff.nets.is_empty() {
                ui.label(RichText::new("Nets & Wires").small().strong());
                for n in &diff.nets {
                    let status = match n.kind {
                        NetDiffKind::Added => DiffVisualStatus::Added,
                        NetDiffKind::Removed => DiffVisualStatus::Removed,
                        NetDiffKind::Rerouted => DiffVisualStatus::Moved,
                        NetDiffKind::Modified => DiffVisualStatus::Modified,
                    };
                    let color = dpal.color_for(status, ui.visuals().text_color());
                    let focused = overlay.is_net_focused(&n.name);
                    let heading = format!("{} {}", status.badge(), n.name);
                    if ui
                        .selectable_label(focused, RichText::new(heading).monospace().color(color))
                        .clicked()
                    {
                        overlay.focus = if focused {
                            None
                        } else {
                            Some(DiffFocusTarget::Net(n.name.clone()))
                        };
                    }
                    if !n.pins_added.is_empty() {
                        ui.label(RichText::new(format!("   + {}", n.pins_added.join(", "))).small());
                    }
                    if !n.pins_removed.is_empty() {
                        ui.label(RichText::new(format!("   - {}", n.pins_removed.join(", "))).small());
                    }
                    if n.waypoints_changed && n.pins_added.is_empty() && n.pins_removed.is_empty() {
                        ui.label(RichText::new("   rerouted").small().weak());
                    }
                }
                ui.add_space(6.0);
            }

            if !diff.bom_delta.is_empty() {
                ui.label(RichText::new("BOM Delta").small().strong());
                for b in &diff.bom_delta {
                    let color = match b.kind {
                        BomDeltaKind::Added => dpal.added,
                        BomDeltaKind::Removed => dpal.removed,
                        BomDeltaKind::QuantityChanged => dpal.modified,
                    };
                    let sign = if b.delta > 0 { "+" } else { "" };
                    let val = if b.value.is_empty() {
                        b.part.clone()
                    } else {
                        format!("{} ({})", b.part, b.value)
                    };
                    ui.label(
                        RichText::new(format!(
                            "{sign}{} {val}  [{} -> {}]",
                            b.delta, b.quantity_before, b.quantity_after
                        ))
                        .small()
                        .monospace()
                        .color(color),
                    );
                }
            }
        });
}

/// Reusable visual schematic diff renderer supporting both Overlay and
/// Side-by-side modes. Structured so #209 can reuse this renderer for
/// automated schematic edit previews.
pub fn paint_diff_canvas(
    ui: &mut Ui,
    before: &CircuitFile,
    after: &CircuitFile,
    diff: &CircuitDiff,
    overlay: &DiffOverlayModel,
    dpal: DiffPalette,
    height: f32,
) {
    let board_before = route_document(before).map(|r| r.schematic).unwrap_or_default();
    let board_after = route_document(after).map(|r| r.schematic).unwrap_or_default();
    let bounds = combined_world_bounds(&board_before, &board_after);

    match overlay.mode {
        DiffViewMode::Overlay => {
            let size = vec2(ui.available_width().max(260.0), height);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            paint_overlay_pane(
                ui,
                rect,
                bounds,
                &board_before,
                after,
                &board_after,
                diff,
                overlay,
                dpal,
            );
        }
        DiffViewMode::SideBySide => {
            let total_w = ui.available_width().max(320.0);
            let gap = 8.0;
            let pane_w = ((total_w - gap) * 0.5).max(140.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Before").small().strong());
                    let (rect, _) = ui.allocate_exact_size(vec2(pane_w, (height - 20.0).max(200.0)), Sense::hover());
                    paint_single_pane(ui, rect, bounds, before, &board_before, overlay, dpal, PaneSide::Before);
                });
                ui.add_space(gap);
                ui.vertical(|ui| {
                    ui.label(RichText::new("After").small().strong());
                    let (rect, _) = ui.allocate_exact_size(vec2(pane_w, (height - 20.0).max(200.0)), Sense::hover());
                    paint_single_pane(ui, rect, bounds, after, &board_after, overlay, dpal, PaneSide::After);
                });
            });
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneSide {
    Before,
    After,
}

fn combined_world_bounds(a: &wiring::Schematic, b: &wiring::Schematic) -> (Point, Point) {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for board in [a, b] {
        for c in &board.components {
            min_x = min_x.min(c.body.min.x);
            min_y = min_y.min(c.body.min.y);
            max_x = max_x.max(c.body.max.x);
            max_y = max_y.max(c.body.max.y);
        }
        for n in &board.nets {
            if let Some(route) = &n.route {
                for poly in &route.polylines {
                    for p in poly {
                        min_x = min_x.min(p.x);
                        min_y = min_y.min(p.y);
                        max_x = max_x.max(p.x);
                        max_y = max_y.max(p.y);
                    }
                }
            }
        }
    }

    if !min_x.is_finite() {
        return (Point { x: 0.0, y: 0.0 }, Point { x: 400.0, y: 260.0 });
    }
    let pad = 36.0;
    (
        Point {
            x: min_x - pad,
            y: min_y - pad,
        },
        Point {
            x: max_x + pad,
            y: max_y + pad,
        },
    )
}

fn world_to_screen(bounds: (Point, Point), rect: Rect) -> impl Fn(Point) -> Pos2 {
    let w = (bounds.1.x - bounds.0.x).max(1.0);
    let h = (bounds.1.y - bounds.0.y).max(1.0);
    let scale = (rect.width() / w).min(rect.height() / h);
    let ox = rect.left() + (rect.width() - w * scale) * 0.5 - bounds.0.x * scale;
    let oy = rect.top() + (rect.height() - h * scale) * 0.5 - bounds.0.y * scale;
    move |p: Point| pos2(ox + p.x * scale, oy + p.y * scale)
}

#[allow(clippy::too_many_arguments)]
fn paint_overlay_pane(
    ui: &Ui,
    rect: Rect,
    bounds: (Point, Point),
    board_before: &wiring::Schematic,
    after_file: &CircuitFile,
    board_after: &wiring::Schematic,
    diff: &CircuitDiff,
    overlay: &DiffOverlayModel,
    dpal: DiffPalette,
) {
    let pal = crate::theme::current(ui.ctx());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.panel_fill);
    painter.rect_stroke(rect, 4.0, pal.rule, StrokeKind::Inside);

    let pt = world_to_screen(bounds, rect);
    let muted = ui.visuals().weak_text_color();

    // 1. Ghosted removed nets from before (dashed)
    for net in &board_before.nets {
        let status = overlay.net_status(&net.id);
        if status != DiffVisualStatus::Removed {
            continue;
        }
        let Some(route) = &net.route else { continue };
        let focused = overlay.is_net_focused(&net.id);
        let width = if focused { 3.2 } else { 2.0 };
        for poly in &route.polylines {
            paint_dashed_polyline(&painter, poly, &pt, Stroke::new(width, dpal.removed));
        }
    }

    // 2. Ghosted removed components and previous positions of moved components
    for comp in &board_before.components {
        let status = overlay.component_status(&comp.reference);
        if !matches!(status, DiffVisualStatus::Removed | DiffVisualStatus::Moved) {
            continue;
        }
        let min = pt(comp.body.min);
        let max = pt(comp.body.max);
        let body = Rect::from_min_max(min, max);
        let color = if status == DiffVisualStatus::Removed {
            dpal.removed
        } else {
            dpal.moved.gamma_multiply(0.6)
        };
        paint_dashed_rect(&painter, body, Stroke::new(1.8, color));
        if status == DiffVisualStatus::Removed {
            paint_badge(&painter, body.left_top(), status.badge(), dpal.removed);
            painter.text(
                body.center(),
                Align2::CENTER_CENTER,
                &comp.reference,
                FontId::monospace(11.0),
                dpal.removed,
            );
            if overlay.is_component_focused(&comp.reference) {
                painter.rect_stroke(body.expand(5.0), 4.0, Stroke::new(2.5, dpal.focus), StrokeKind::Outside);
            }
        }
    }

    // 3. Draw motion arrows for moved components
    for c in &diff.components {
        if c.kind != ComponentDiffKind::Moved {
            continue;
        }
        let old = board_before
            .components
            .iter()
            .find(|x| x.reference.eq_ignore_ascii_case(&c.reference));
        let new = board_after
            .components
            .iter()
            .find(|x| x.reference.eq_ignore_ascii_case(&c.reference));
        if let (Some(o), Some(n)) = (old, new) {
            let from = pt(Point {
                x: (o.body.min.x + o.body.max.x) * 0.5,
                y: (o.body.min.y + o.body.max.y) * 0.5,
            });
            let to = pt(Point {
                x: (n.body.min.x + n.body.max.x) * 0.5,
                y: (n.body.min.y + n.body.max.y) * 0.5,
            });
            painter.line_segment([from, to], Stroke::new(1.5, dpal.moved));
            painter.circle_filled(to, 3.0, dpal.moved);
        }
    }

    // 4. Current (after) nets with diff coloring
    for net in &board_after.nets {
        let Some(route) = &net.route else { continue };
        let status = overlay.net_status(&net.id);
        let focused = overlay.is_net_focused(&net.id);
        let base_color = if status == DiffVisualStatus::Unchanged {
            muted.gamma_multiply(0.45)
        } else {
            dpal.color_for(status, muted)
        };
        let stroke = Stroke::new(
            if focused {
                3.4
            } else if status == DiffVisualStatus::Unchanged {
                1.3
            } else {
                2.2
            },
            if focused { dpal.focus } else { base_color },
        );
        for poly in &route.polylines {
            for piece in wiring::poly_with_hops(poly, &route.hops) {
                if piece.len() >= 2 {
                    painter.add(Shape::line(piece.iter().map(|p| pt(*p)).collect(), stroke));
                }
            }
        }
        for j in &route.junctions {
            painter.circle_filled(pt(*j), 2.8, stroke.color);
        }
    }

    // 5. Current (after) components with diff badges and focus rings
    paint_board_components(
        &painter,
        after_file,
        board_after,
        &pt,
        overlay,
        dpal,
        muted,
        ui.visuals().text_color(),
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_single_pane(
    ui: &Ui,
    rect: Rect,
    bounds: (Point, Point),
    file: &CircuitFile,
    board: &wiring::Schematic,
    overlay: &DiffOverlayModel,
    dpal: DiffPalette,
    side: PaneSide,
) {
    let pal = crate::theme::current(ui.ctx());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.panel_fill);
    painter.rect_stroke(rect, 4.0, pal.rule, StrokeKind::Inside);

    let pt = world_to_screen(bounds, rect);
    let muted = ui.visuals().weak_text_color();

    for net in &board.nets {
        let Some(route) = &net.route else { continue };
        let status = overlay.net_status(&net.id);
        let focused = overlay.is_net_focused(&net.id);
        let highlight = match side {
            PaneSide::Before => matches!(
                status,
                DiffVisualStatus::Removed | DiffVisualStatus::Modified | DiffVisualStatus::Moved
            ),
            PaneSide::After => matches!(
                status,
                DiffVisualStatus::Added | DiffVisualStatus::Modified | DiffVisualStatus::Moved
            ),
        };
        let color = if focused {
            dpal.focus
        } else if highlight {
            dpal.color_for(status, muted)
        } else {
            muted.gamma_multiply(0.45)
        };
        let width = if focused {
            3.2
        } else if highlight {
            2.2
        } else {
            1.3
        };
        if status.is_dashed() && side == PaneSide::Before {
            for poly in &route.polylines {
                paint_dashed_polyline(&painter, poly, &pt, Stroke::new(width, color));
            }
        } else {
            for poly in &route.polylines {
                for piece in wiring::poly_with_hops(poly, &route.hops) {
                    if piece.len() >= 2 {
                        painter.add(Shape::line(
                            piece.iter().map(|p| pt(*p)).collect(),
                            Stroke::new(width, color),
                        ));
                    }
                }
            }
        }
    }

    paint_board_components(
        &painter,
        file,
        board,
        &pt,
        overlay,
        dpal,
        muted,
        ui.visuals().text_color(),
        side == PaneSide::Before,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_board_components(
    painter: &egui::Painter,
    file: &CircuitFile,
    board: &wiring::Schematic,
    pt: &impl Fn(Point) -> Pos2,
    overlay: &DiffOverlayModel,
    dpal: DiffPalette,
    muted: Color32,
    text: Color32,
    is_before_pane: bool,
) {
    for comp in &board.components {
        let status = overlay.component_status(&comp.reference);
        let changed = status != DiffVisualStatus::Unchanged;
        let focused = overlay.is_component_focused(&comp.reference);
        let color = if changed {
            dpal.color_for(status, muted)
        } else {
            muted.gamma_multiply(0.55)
        };
        let wire_stroke = Stroke::new(if changed { 2.0 } else { 1.3 }, color);
        let c_text = if changed { text } else { text.gamma_multiply(0.55) };
        let c_style = pack_symbol::Style {
            wire: wire_stroke,
            lit: Stroke::new(2.2, color),
            muted: color,
            text: c_text,
        };

        let min = pt(comp.body.min);
        let max = pt(comp.body.max);
        let body = Rect::from_min_max(min, max);
        let centre = body.center();
        let symbol = symbol_of(file, comp);
        let pack = placed(file, comp).and_then(|c| pack_symbol::symbol(c.part_id()));

        match symbol {
            Symbol::Box | Symbol::Unknown => {
                if status.is_dashed() && is_before_pane {
                    paint_dashed_rect(painter, body, wire_stroke);
                } else {
                    painter.rect_stroke(body, 3.0, wire_stroke, StrokeKind::Inside);
                }
                painter.text(
                    centre - vec2(0.0, 6.0),
                    Align2::CENTER_CENTER,
                    &comp.reference,
                    FontId::monospace(11.0),
                    c_text,
                );
                painter.text(
                    centre + vec2(0.0, 6.0),
                    Align2::CENTER_CENTER,
                    box_title(file, comp),
                    FontId::monospace(9.5),
                    color,
                );
                for p in &comp.pins {
                    let (off, align) = match p.direction {
                        Direction::West => (vec2(3.0, 0.0), Align2::LEFT_CENTER),
                        Direction::East => (vec2(-3.0, 0.0), Align2::RIGHT_CENTER),
                        Direction::North => (vec2(0.0, 6.0), Align2::CENTER_CENTER),
                        Direction::South => (vec2(0.0, -6.0), Align2::CENTER_CENTER),
                    };
                    painter.text(pt(p.position) + off, align, &p.name, FontId::monospace(8.5), color);
                }
            }
            _ => {
                if let Some(sym) = pack {
                    let pin = |name: &str| {
                        comp.pins
                            .iter()
                            .find(|p| p.name == name || p.id == name)
                            .map(|p| pt(p.position))
                    };
                    let frame = Frame::for_symbol(sym, min, max, pin).unwrap_or_else(|| Frame::body(min, max, false));
                    pack_symbol::paint(painter, sym, &frame, State::default(), &c_style);
                } else {
                    painter.rect_stroke(body, 2.0, wire_stroke, StrokeKind::Inside);
                }
                painter.text(
                    pos2(centre.x, body.bottom() + 9.0),
                    Align2::CENTER_CENTER,
                    &comp.reference,
                    FontId::monospace(10.0),
                    c_text,
                );
            }
        }

        if changed {
            if status.is_dashed() && is_before_pane {
                paint_dashed_rect(painter, body.expand(3.0), Stroke::new(1.5, color));
            } else {
                painter.rect_stroke(body.expand(3.0), 3.0, Stroke::new(1.5, color), StrokeKind::Outside);
            }
            paint_badge(painter, body.left_top(), status.badge(), color);
        }

        if focused {
            painter.rect_stroke(body.expand(6.0), 4.0, Stroke::new(2.5, dpal.focus), StrokeKind::Outside);
        }
    }
}

fn paint_badge(painter: &egui::Painter, anchor: Pos2, text: &str, color: Color32) {
    if text.is_empty() {
        return;
    }
    let pos = anchor - vec2(0.0, 10.0);
    let bg = Rect::from_min_size(pos - vec2(2.0, 7.0), vec2((text.len() as f32) * 6.5 + 4.0, 13.0));
    painter.rect_filled(bg, 2.0, crate::theme::diff_label_bg());
    painter.rect_stroke(bg, 2.0, Stroke::new(1.0, color), StrokeKind::Inside);
    painter.text(pos, Align2::LEFT_CENTER, text, FontId::monospace(9.5), color);
}

fn paint_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    for i in 0..4 {
        paint_dashed_segment(painter, corners[i], corners[(i + 1) % 4], stroke);
    }
}

fn paint_dashed_polyline(painter: &egui::Painter, poly: &[Point], pt: &impl Fn(Point) -> Pos2, stroke: Stroke) {
    for seg in poly.windows(2) {
        paint_dashed_segment(painter, pt(seg[0]), pt(seg[1]), stroke);
    }
}

fn paint_dashed_segment(painter: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let delta = b - a;
    let len = delta.length();
    if len < 0.5 {
        return;
    }
    let dir = delta / len;
    let dash = 6.0;
    let gap = 4.0;
    let mut t = 0.0;
    while t < len {
        let end = (t + dash).min(len);
        painter.line_segment([a + dir * t, a + dir * end], stroke);
        t += dash + gap;
    }
}

#[cfg(test)]
mod tests {
    use slabvolt_circuit::parse_unchecked;

    use super::*;

    const BEFORE: &str = r#"
format = 1
[circuit]
name = "Before"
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

    const AFTER: &str = r#"
format = 1
[circuit]
name = "After"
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
    fn diff_window_renders_overlay_and_side_by_side_headlessly() {
        let before = parse_unchecked(BEFORE).expect("parse before");
        let after = parse_unchecked(AFTER).expect("parse after");
        let mut state = DiffViewState::new("before.circuit.toml", before, "after.circuit.toml", after);
        state.overlay.focus = Some(DiffFocusTarget::Component("R1".to_owned()));

        let ctx = egui::Context::default();
        // Overlay pass
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_diff_window(ui.ctx(), &mut state);
        });
        out.textures_delta.clear();
        assert!(state.open);

        // Side-by-side pass
        state.overlay.mode = DiffViewMode::SideBySide;
        state.overlay.focus = Some(DiffFocusTarget::Net("n1".to_owned()));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_diff_window(ui.ctx(), &mut state);
        });
        out.textures_delta.clear();
        assert!(state.open);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn history_window_renders_headlessly() {
        let mut state = FileHistoryState {
            open: true,
            tracked_path: Some(PathBuf::from("demo.circuit.toml")),
            in_git_repo: true,
            revisions: vec![RevisionEntry {
                id: "0123456789abcdef0123456789abcdef01234567".to_owned(),
                short_id: "0123456".to_owned(),
                source: RevisionSource::Git,
                timestamp: "2026-12-26T12:00:00Z".to_owned(),
                summary: "Update divider resistor".to_owned(),
                author: Some("Test".to_owned()),
                git_path: Some("demo.circuit.toml".to_owned()),
            }],
            selected_a: Some(0),
            selected_b: None,
            error: None,
        };
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show_history_window(ui.ctx(), &mut state, Some(Path::new("demo.circuit.toml")));
        });
        out.textures_delta.clear();
        assert!(state.open);
    }
}
