//! G2: ESP32-C3 live Chip View block-diagram panel (#74).
//!
//! Generic painter driven by [`ChipDiagram`] TOML data and live
//! [`ChipFlowSnapshot`] register state. Unmodelled blocks stay visible
//! and muted. Clicking any route, pad, or interrupt source focuses that
//! path, dims others, and shows its read-only register field decode.

use std::collections::{HashMap, HashSet};

use egui::{
    Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use slabvolt_soc_esp32c3::signal_flow::{BlockId, ChipFlowSnapshot, RouteKind, SignalRoute};

use crate::signal_flow::diagram::ChipDiagram;
use crate::theme::{
    self, AMBER, BRAND_ORANGE, CHALK, CHALK_DIM, CYAN, DIFF_ADDED, INK, LED_RED, MAGENTA, RULE, RULE_DIM,
};

/// Duration (seconds) of an interrupt flash highlight (WCAG-safe).
const IRQ_FLASH_S: f32 = 0.45;

#[derive(Clone, Default)]
struct IrqFlashState {
    last_wall_t: Option<f64>,
    prev_pending: HashSet<u8>,
    flashes: HashMap<u8, f32>,
}

/// UI state for the G2 Chip View panel.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChipViewState {
    /// Focused route id (or pin focus).
    pub focused_route: Option<String>,
    /// Focused GPIO pin (set by clicking a schematic pin or pad).
    pub focused_pin: Option<u8>,
}

impl ChipViewState {
    /// Focus the first route matching `pin`.
    pub(crate) fn focus_pin(&mut self, pin: u8) {
        self.focused_pin = Some(pin);
        self.focused_route = None;
    }
}

/// Colour for a [`RouteKind`], consistent with the colour legend.
#[must_use]
pub(crate) fn route_color(kind: RouteKind) -> Color32 {
    match kind {
        RouteKind::DigitalOutput => DIFF_ADDED,
        RouteKind::DigitalInput => CYAN,
        RouteKind::AnalogInput => AMBER,
        RouteKind::Interrupt => LED_RED,
        RouteKind::MemoryBus => MAGENTA,
    }
}

/// Render the G2 Chip View panel.
pub(crate) fn ui(ui: &mut Ui, snap: Option<&ChipFlowSnapshot>, state: &mut ChipViewState, reduce_motion: bool) {
    let pal = theme::current(ui.ctx());
    let Some(snap) = snap else {
        ui.weak("No ESP32-C3 SoC in this circuit (chip view applies to ESP32-C3 demos and circuits).");
        return;
    };

    // Update WCAG-safe interrupt flash state.
    let flash_id = Id::NULL.with("chip_view_irq_flash");
    let now_wall = ui.input(|i| i.time);
    let mut flash_st: IrqFlashState = ui.data_mut(|d| d.get_temp(flash_id)).unwrap_or_default();
    let dt = flash_st
        .last_wall_t
        .map_or(1.0 / 60.0, |prev| (now_wall - prev).clamp(1.0 / 240.0, 0.1)) as f32;
    flash_st.last_wall_t = Some(now_wall);

    let mut cur_pending = HashSet::new();
    for irq in &snap.interrupts {
        if irq.pending {
            cur_pending.insert(irq.source);
            if !flash_st.prev_pending.contains(&irq.source) && !reduce_motion {
                flash_st.flashes.insert(irq.source, 1.0);
            }
        }
    }
    flash_st.prev_pending = cur_pending;
    let mut any_flash = false;
    if reduce_motion {
        flash_st.flashes.clear();
    } else {
        flash_st.flashes.retain(|_, v| {
            *v = (*v - dt / IRQ_FLASH_S).max(0.0);
            if *v > 0.0 {
                any_flash = true;
                true
            } else {
                false
            }
        });
    }
    let irq_flashes = flash_st.flashes.clone();
    ui.data_mut(|d| d.insert_temp(flash_id, flash_st));
    if any_flash {
        ui.ctx().request_repaint();
    }

    // Resolve currently focused route.
    let focused_idx: Option<usize> = if let Some(ref rid) = state.focused_route {
        snap.routes.iter().position(|r| &r.id == rid)
    } else if let Some(pin) = state.focused_pin {
        snap.routes.iter().position(|r| r.pin == Some(pin))
    } else {
        None
    };

    // Colour-coded legend (required for state/activity readability).
    ui.horizontal_wrapped(|ui| {
        legend_chip(ui, route_color(RouteKind::DigitalOutput), "Digital Out");
        legend_chip(ui, route_color(RouteKind::DigitalInput), "Digital In");
        legend_chip(ui, route_color(RouteKind::AnalogInput), "Analog ADC");
        legend_chip(ui, route_color(RouteKind::Interrupt), "Interrupt");
        legend_chip(ui, BRAND_ORANGE, "Focused / Active");
        legend_chip(ui, CHALK_DIM, "Unmodelled (muted)");
        if focused_idx.is_some() && ui.small_button("Clear focus").clicked() {
            state.focused_route = None;
            state.focused_pin = None;
        }
    });
    ui.add_space(4.0);

    // Generic block-diagram canvas driven by esp32c3-chip.toml.
    let diagram = ChipDiagram::esp32c3();
    ui.weak(
        RichText::new(format!("Diagram: {}", diagram.chip))
            .monospace()
            .size(9.5),
    );
    let avail_w = ui.available_width().max(320.0);
    let aspect = diagram.height / diagram.width;
    let canvas_h = (avail_w * aspect).clamp(180.0, 290.0);
    let (rect, _resp) = ui.allocate_exact_size(vec2(avail_w, canvas_h), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, INK);
    painter.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, RULE_DIM), StrokeKind::Inside);

    let sx = rect.width() / diagram.width;
    let sy = rect.height() / diagram.height;
    let to_screen = |x: f32, y: f32| -> Pos2 { pos2(rect.min.x + x * sx, rect.min.y + y * sy) };

    let active_set: HashSet<BlockId> = snap.active_blocks.iter().copied().collect();
    let focused_blocks: HashSet<BlockId> = focused_idx
        .and_then(|i| snap.routes.get(i))
        .map(|r| r.hops.iter().map(|h| h.block).collect())
        .unwrap_or_default();
    let any_irq_pending = snap.interrupts.iter().any(|i| i.pending);
    let any_irq_flash = !irq_flashes.is_empty();

    // Draw blocks.
    for block in &diagram.blocks {
        let r = Rect::from_min_max(
            to_screen(block.x, block.y),
            to_screen(block.x + block.w, block.y + block.h),
        );
        let bid = block.block_id();
        let is_active = bid.is_some_and(|id| active_set.contains(&id));
        let is_focused = bid.is_some_and(|id| focused_blocks.contains(&id));
        let is_irq_lit = matches!(bid, Some(BlockId::IntMatrix | BlockId::Cpu)) && (any_irq_pending || any_irq_flash);

        let (fill, border, text_col) = if !block.modelled {
            // Unmodelled blocks stay visible but muted.
            (
                INK,
                RULE_DIM,
                Color32::from_rgba_unmultiplied(CHALK_DIM.r(), CHALK_DIM.g(), CHALK_DIM.b(), 140),
            )
        } else if is_focused {
            (pal.panel_fill, BRAND_ORANGE, CHALK)
        } else if is_irq_lit {
            (pal.panel_fill, LED_RED, CHALK)
        } else if is_active {
            (pal.panel_fill, RULE, CHALK)
        } else {
            (INK, RULE_DIM, CHALK_DIM)
        };

        painter.rect_filled(r, CornerRadius::ZERO, fill);
        let stroke_w = if is_focused || is_irq_lit { 1.8 } else { 1.0 };
        painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(stroke_w, border), StrokeKind::Inside);

        // 2px white corner brackets on focused block (Slabvolt brand rule).
        if is_focused {
            paint_corner_brackets(&painter, r, 5.0, Color32::WHITE);
        }

        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            &block.label,
            FontId::monospace((10.5 * sx.min(sy).clamp(0.75, 1.15)).max(8.5)),
            text_col,
        );
    }

    // Draw live signal routes between block centres.
    for (idx, route) in snap.routes.iter().enumerate() {
        let is_focused = focused_idx == Some(idx);
        let dimmed = focused_idx.is_some() && !is_focused;
        let mut col = route_color(route.kind);
        if dimmed {
            col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 55);
        }
        let width = if is_focused { 2.6 } else { 1.6 };
        let y_jitter = ((idx % 5) as f32 - 2.0) * 4.5;

        for pair in route.hops.windows(2) {
            let Some(a_blk) = diagram.block(pair[0].block) else {
                continue;
            };
            let Some(b_blk) = diagram.block(pair[1].block) else {
                continue;
            };
            let (ax, ay) = a_blk.center();
            let (bx, by) = b_blk.center();
            let p0 = to_screen(ax, ay + y_jitter);
            let p1 = to_screen(bx, by + y_jitter);
            painter.line_segment([p0, p1], Stroke::new(width, col));
            painter.circle_filled(p1, if is_focused { 3.2 } else { 2.2 }, col);
        }
    }

    ui.add_space(6.0);

    // Interactive route list + interrupt sources + read-only register field decode.
    ui.columns(2, |cols| {
        cols[0].label(RichText::new("Live Routes").strong().monospace());
        egui::ScrollArea::vertical()
            .id_salt("chip_view_routes")
            .max_height(155.0)
            .show(&mut cols[0], |ui| {
                if snap.routes.is_empty() {
                    ui.weak("No active GPIO/peripheral routes yet.");
                }
                for (idx, route) in snap.routes.iter().enumerate() {
                    let selected = focused_idx == Some(idx);
                    let col = route_color(route.kind);
                    let level_tag = route_level_tag(route);
                    let text = format!("{}  [{level_tag}]", route.summary);
                    let resp = ui.selectable_label(selected, RichText::new(text).monospace().size(11.0).color(col));
                    if resp.clicked() {
                        if selected {
                            state.focused_route = None;
                            state.focused_pin = None;
                        } else {
                            state.focused_route = Some(route.id.clone());
                            state.focused_pin = route.pin;
                        }
                    }
                }

                if !snap.interrupts.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Interrupt Matrix").strong().monospace());
                    for irq in &snap.interrupts {
                        let flashing = irq_flashes.contains_key(&irq.source);
                        let col = if irq.pending || flashing {
                            LED_RED
                        } else if irq.enabled {
                            CHALK
                        } else {
                            CHALK_DIM
                        };
                        let status = if irq.pending {
                            "PENDING"
                        } else if irq.enabled {
                            "enabled"
                        } else {
                            "masked"
                        };
                        ui.label(
                            RichText::new(format!(
                                "src {:>2} {:<14} -> line {:>2} (pri {}) [{status}]",
                                irq.source, irq.name, irq.cpu_line, irq.priority
                            ))
                            .monospace()
                            .size(10.5)
                            .color(col),
                        );
                    }
                }
            });

        cols[1].label(RichText::new("Register Field Decode (read-only)").strong().monospace());
        egui::ScrollArea::vertical()
            .id_salt("chip_view_decode")
            .max_height(155.0)
            .show(&mut cols[1], |ui| {
                if let Some(route) = focused_idx.and_then(|i| snap.routes.get(i)) {
                    ui.label(RichText::new(&route.summary).monospace().size(11.0).color(BRAND_ORANGE));
                    ui.add_space(4.0);
                    for hop in &route.hops {
                        ui.label(
                            RichText::new(format!("  -> {} ({})", hop.label, hop.detail))
                                .monospace()
                                .size(10.5),
                        );
                    }
                    ui.add_space(4.0);
                    for f in &route.fields {
                        ui.label(
                            RichText::new(format!("{:<12} = {}  // {}", f.name, f.value, f.note))
                                .monospace()
                                .size(10.5),
                        );
                    }
                } else {
                    ui.weak("Click a route or schematic pin to inspect its live register fields.");
                }
                if snap.unmodelled_accesses > 0 {
                    ui.add_space(4.0);
                    ui.weak(
                        RichText::new(format!(
                            "{} unmodelled peripheral register(s) stored-only (SocBus::unmodelled).",
                            snap.unmodelled_accesses
                        ))
                        .monospace()
                        .size(10.0),
                    );
                }
            });
    });
}

fn route_level_tag(route: &SignalRoute) -> String {
    if let Some(v) = route.analog_v {
        format!("{v:.2} V")
    } else if let Some(lvl) = route.level {
        if lvl { "HIGH" } else { "LOW" }.to_owned()
    } else {
        "Hi-Z".to_owned()
    }
}

fn legend_chip(ui: &mut Ui, color: Color32, label: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
    ui.label(RichText::new(label).monospace().size(10.0));
}

fn paint_corner_brackets(painter: &egui::Painter, r: Rect, len: f32, color: Color32) {
    let s = Stroke::new(2.0, color);
    painter.line_segment([r.left_top(), r.left_top() + vec2(len, 0.0)], s);
    painter.line_segment([r.left_top(), r.left_top() + vec2(0.0, len)], s);
    painter.line_segment([r.right_top(), r.right_top() - vec2(len, 0.0)], s);
    painter.line_segment([r.right_top(), r.right_top() + vec2(0.0, len)], s);
    painter.line_segment([r.left_bottom(), r.left_bottom() + vec2(len, 0.0)], s);
    painter.line_segment([r.left_bottom(), r.left_bottom() - vec2(0.0, len)], s);
    painter.line_segment([r.right_bottom(), r.right_bottom() - vec2(len, 0.0)], s);
    painter.line_segment([r.right_bottom(), r.right_bottom() - vec2(0.0, len)], s);
}
