//! Time travel on the desktop: what a state snapshot holds, and the banner
//! that says the view is pinned. Snapshots are taken in [crate::SlabvoltDemo]
//! every snapshot interval and on every warning or error; clicking a log
//! entry pins the whole circuit view (schematic, meters, PSU, scope, clock,
//! serial and logic) to its snapshot while the simulation carries on (or
//! stays paused) underneath.

use std::mem::{size_of, size_of_val};

use egui::{Align2, Area, Context, Frame, Id, Margin, Order, RichText, Stroke, vec2};
use slabvolt_instruments::profile::Readback;

use crate::console::snapshots::Footprint;
use crate::console::traces::{self, TraceArchive, TraceSeg};
use crate::live::Snapshot;
use crate::theme::{ON_ACCENT_INK, TEAL};

/// What the pinned view draws: the frame's snapshot after the bench
/// profiles (so readings are those the live view showed) and its PSU band.
/// Scope traces live in shared chunks ([TraceSeg]), not in snap.
#[derive(Clone)]
pub(crate) struct ViewFrame {
    pub snap: Snapshot,
    pub psu_band: Option<Readback>,
    led: TraceSeg,
    file_scopes: Vec<(String, Vec<(String, TraceSeg)>)>,
}

impl ViewFrame {
    /// Keep what the instruments draw from snap (taken this frame).
    pub(crate) fn capture(snap: &Snapshot, psu_band: Option<Readback>, traces: &mut TraceArchive) -> Self {
        let led = traces.capture_led(&snap.led_trace);
        let file_scopes = traces.capture_file_scopes(&snap.file_scopes);
        let mut snap = snap.clone();
        snap.led_trace = Vec::new();
        snap.file_scopes = Vec::new();
        Self {
            snap,
            psu_band,
            led,
            file_scopes,
        }
    }

    /// The snapshot with its scope traces filled in, for drawing or checks.
    pub(crate) fn display_snap(&self) -> Snapshot {
        let mut s = self.snap.clone();
        s.led_trace = self.led.materialize();
        s.file_scopes = traces::materialize_file_scopes(&self.file_scopes);
        s
    }
}

fn str_bytes(s: &str) -> usize {
    size_of::<String>() + s.len()
}

impl Footprint for ViewFrame {
    fn footprint(&self) -> usize {
        let s = &self.snap;
        size_of::<Self>()
            + s.error.as_deref().map_or(0, str_bytes)
            + s.scope_warning.as_deref().map_or(0, str_bytes)
            + s.layout
                .iter()
                .map(|p| str_bytes(&p.refdes) + p.pins.iter().map(|(a, b)| str_bytes(a) + str_bytes(b)).sum::<usize>())
                .sum::<usize>()
            + s.meter_readings.len() * size_of::<(u64, slabvolt_instruments::Reading)>()
            + s.file_meters
                .iter()
                .map(|(a, b, c)| str_bytes(a) + str_bytes(b) + str_bytes(c))
                .sum::<usize>()
            + s.circuit
                .nodes
                .iter()
                .map(|(n, _)| str_bytes(n) + size_of::<f64>())
                .sum::<usize>()
            + s.circuit
                .pin_currents
                .iter()
                .map(|(r, c)| str_bytes(r) + size_of::<Vec<f64>>() + c.len() * size_of::<f64>())
                .sum::<usize>()
            + s.uart.len() * size_of::<slabvolt_soc_esp32c3::UartByte>()
            + s.consoles
                .iter()
                .map(|c| str_bytes(&c.title) + str_bytes(&c.text) + size_of::<usize>())
                .sum::<usize>()
            + s.logic
                .iter()
                .map(|(title, la)| {
                    str_bytes(title)
                        + la.channels
                            .iter()
                            .map(|ch| size_of_val(ch) + ch.edges.len() * size_of::<(f64, bool)>())
                            .sum::<usize>()
                })
                .sum::<usize>()
    }

    fn shared_parts(&self) -> Vec<(usize, usize)> {
        let mut parts = self.led.shared_parts();
        parts.extend(traces::file_scope_parts(&self.file_scopes));
        parts
    }
}
/// A teal frame round the window and a banner at the top while the view is
/// pinned (drawn over the page, so nothing moves). Returns `true` when Live
/// is clicked.
pub(crate) fn banner(ctx: &Context, sim_time: f64, entry: u64, text: &str) -> bool {
    let screen = ctx.content_rect();
    ctx.layer_painter(egui::LayerId::new(
        Order::Foreground,
        Id::unique("of-time-travel-frame"),
    ))
    .rect_stroke(
        screen.shrink(1.0),
        0.0,
        Stroke::new(2.0, TEAL),
        egui::StrokeKind::Inside,
    );
    let mut live = false;
    Area::new(Id::unique("of-time-travel-banner"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 6.0))
        .interactable(true)
        .show(ctx, |ui| {
            Frame::new()
                .fill(ON_ACCENT_INK)
                .stroke(Stroke::new(1.0, TEAL))
                .corner_radius(6)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Viewing t = {sim_time:.6} s (entry #{entry})"))
                                .color(TEAL)
                                .strong(),
                        );
                        let short: String = text.chars().take(60).collect();
                        let more = if text.chars().count() > 60 { "\u{2026}" } else { "" };
                        ui.weak(format!("{short}{more}")).on_hover_text(text);
                        let b = egui::Button::new(RichText::new("Live").strong().color(ON_ACCENT_INK)).fill(TEAL);
                        if ui
                            .add(b)
                            .on_hover_text("Back to the running simulation (Esc)")
                            .clicked()
                        {
                            live = true;
                        }
                    });
                });
        });
    live
}
