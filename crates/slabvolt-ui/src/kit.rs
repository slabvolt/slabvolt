//! A small widget kit on the [`Theme`] tokens: bracketed panels with a
//! title tab, segmented dials and gauges, big-number readouts, status
//! pills, mono tables, `[+]`/`[-]` accordion rows and a static scanline
//! overlay. Every widget reads the active theme, so in Classic it draws in
//! the Classic look. Rules and the view map: `docs/ui/cyber-brutal-style.md`.
//!
//! Widgets never animate on their own (no easing, no marquee) and keep a
//! fixed size for a given input, so live data cannot shift the layout.

use egui::{
    Align2, Color32, FontId, InnerResponse, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, Ui, Vec2,
    pos2, vec2,
};

use crate::theme::{self, Theme};

/// Status as data (a pill's colour).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Neutral: off, idle, no data.
    Idle,
    Ok,
    Warn,
    Fail,
}

impl Status {
    /// The colour `theme` gives this status (`None` for neutral).
    pub(crate) fn colour(self, theme: &Theme) -> Option<Color32> {
        match self {
            Self::Idle => None,
            Self::Ok => Some(theme.ok),
            Self::Warn => Some(theme.warn),
            Self::Fail => Some(theme.fail),
        }
    }
}

/// A panel in the active theme; the Cyber-brutalist theme adds corner
/// brackets over the rule.
pub(crate) fn framed<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let t = theme::current(ui.ctx());
    let r = t.frame().show(ui, add);
    if t.bracket != Stroke::NONE {
        brackets(ui.painter(), r.response.rect, t.bracket, t.bracket_len);
    }
    r
}

/// [`framed`] with a title, full width.
pub(crate) fn panel<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    Panel::new(title).show(ui, add).inner
}

/// A titled panel: an optional status dot, the title (capitals in the
/// Cyber-brutalist theme) and an optional right-aligned action such as
/// `View all ->`.
pub(crate) struct Panel<'a> {
    title: &'a str,
    dot: Option<Color32>,
    action: Option<&'a str>,
}

/// What a [`Panel`] returns: the body's value and whether its action was
/// clicked this frame.
pub(crate) struct PanelResponse<R> {
    pub inner: InnerResponse<R>,
    pub action_clicked: bool,
}

impl<'a> Panel<'a> {
    pub(crate) fn new(title: &'a str) -> Self {
        Self {
            title,
            dot: None,
            action: None,
        }
    }

    /// A status dot before the title (a data colour, for example live or
    /// failed).
    pub(crate) fn dot(mut self, colour: Color32) -> Self {
        self.dot = Some(colour);
        self
    }

    /// A text action on the right of the header.
    pub(crate) fn action(mut self, text: &'a str) -> Self {
        self.action = Some(text);
        self
    }

    pub(crate) fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> PanelResponse<R> {
        let mut action_clicked = false;
        let inner = framed(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(c) = self.dot {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, c);
                }
                ui.label(theme::title(ui, self.title));
                if let Some(a) = self.action {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let t = theme::current(ui.ctx());
                        let text = RichText::new(t.caps(a)).monospace().small().color(t.data);
                        action_clicked = ui
                            .add(egui::Label::new(text).sense(Sense::click()))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked();
                    });
                }
            });
            ui.add_space(4.0);
            add(ui)
        });
        PanelResponse { inner, action_clicked }
    }
}

/// A card with a coloured outline (a channel or supply output colour).
pub(crate) fn channel_card<R>(ui: &mut Ui, colour: Color32, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let t = theme::current(ui.ctx());
    egui::Frame::new()
        .fill(t.panel_fill)
        .stroke(Stroke::new(1.0, colour))
        .corner_radius(t.radius)
        .inner_margin(egui::Margin::same(8))
        .show(ui, add)
}

/// A clickable ON/OFF pill: ON is a solid block of the ok colour, OFF a
/// neutral outline. Fixed width, so toggling does not move anything.
pub(crate) fn on_off_pill(ui: &mut Ui, on: bool) -> Response {
    let t = theme::current(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(vec2(44.0, 20.0), Sense::click());
    let painter = ui.painter_at(rect);
    let radius = f32::from(t.radius.min(4));
    let ink = if on {
        painter.rect_filled(rect, radius, t.ok);
        theme::ON_PILL_INK
    } else {
        let w = ui.visuals().widgets.inactive;
        painter.rect_stroke(rect, radius, w.bg_stroke, egui::StrokeKind::Inside);
        ui.visuals().text_color()
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        if on { "ON" } else { "OFF" },
        FontId::monospace(12.0),
        ink,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A key/value parameter column: weak keys (capitals in the
/// Cyber-brutalist theme) and right-aligned monospace values.
pub(crate) fn kv_column(ui: &mut Ui, id_salt: impl egui::AsIdSalt, rows: &[(&str, String)]) {
    let t = theme::current(ui.ctx());
    egui::Grid::new(id_salt)
        .num_columns(2)
        .spacing([12.0, 2.0])
        .striped(false)
        .show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(t.caps(k)).monospace().small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(v);
                });
                ui.end_row();
            }
        });
}

/// A thin one-line status bar: segments joined by a bullet, truncated,
/// never scrolling.
pub(crate) fn status_bar(ui: &mut Ui, segments: &[String]) -> Response {
    let t = theme::current(ui.ctx());
    let text = segments
        .iter()
        .map(|s| t.caps(s))
        .collect::<Vec<_>>()
        .join("  \u{2022}  ");
    ui.add(egui::Label::new(RichText::new(text).monospace().small().weak()).truncate())
}

/// L-shaped brackets on the four corners of `rect`, inside it.
pub(crate) fn brackets(painter: &Painter, rect: Rect, stroke: Stroke, len: f32) {
    let r = rect.shrink(stroke.width * 0.5);
    for (corner, dx, dy) in [
        (r.left_top(), 1.0, 1.0),
        (r.right_top(), -1.0, 1.0),
        (r.left_bottom(), 1.0, -1.0),
        (r.right_bottom(), -1.0, -1.0),
    ] {
        painter.add(Shape::line(
            vec![corner + vec2(len * dx, 0.0), corner, corner + vec2(0.0, len * dy)],
            stroke,
        ));
    }
}

/// How a segmented dial or gauge looks.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SegDial<'a> {
    /// Number of segments.
    pub segments: usize,
    /// The arc, from bottom left, clockwise (degrees).
    pub sweep_deg: f32,
    /// Outer diameter (points).
    pub size: f32,
    /// The value printed in the middle (units keep their case).
    pub text: &'a str,
    /// The caption under it (capitals in the Cyber-brutalist theme).
    pub caption: &'a str,
    /// Fill colour; `None` is the theme's primary data colour.
    pub colour: Option<Color32>,
}

impl Default for SegDial<'_> {
    fn default() -> Self {
        Self {
            segments: 24,
            sweep_deg: 270.0,
            size: 120.0,
            text: "",
            caption: "",
            colour: None,
        }
    }
}

/// Segments lit at `fraction` (0..=1): at least one above zero.
pub(crate) fn lit_segments(fraction: f64, segments: usize) -> usize {
    let f = fraction.clamp(0.0, 1.0);
    let n = (f * segments as f64).round() as usize;
    if f > 0.0 { n.max(1) } else { 0 }
}

/// An interactive dial: drag up/right or scroll to raise `fraction`.
/// The response is marked changed when it moves.
pub(crate) fn seg_dial(ui: &mut Ui, fraction: &mut f64, spec: &SegDial<'_>) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(spec.size, spec.size), Sense::click_and_drag());
    let mut step = 0.0;
    if resp.dragged() {
        let d = resp.drag_delta();
        step += f64::from(d.x - d.y) / 240.0;
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            step += f64::from(scroll) / 600.0;
            // Keep the page from scrolling while the dial turns.
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        }
    }
    if step != 0.0 {
        let new = (*fraction + step).clamp(0.0, 1.0);
        if new != *fraction {
            *fraction = new;
            resp.mark_changed();
        }
    }
    paint_dial(ui, rect, *fraction, spec);
    resp
}

/// A read-only gauge in the dial's style.
pub(crate) fn seg_gauge(ui: &mut Ui, fraction: f64, spec: &SegDial<'_>) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(spec.size, spec.size), Sense::hover());
    paint_dial(ui, rect, fraction, spec);
    resp
}

fn paint_dial(ui: &Ui, rect: Rect, fraction: f64, spec: &SegDial<'_>) {
    let t = theme::current(ui.ctx());
    let painter = ui.painter_at(rect.expand(2.0));
    let c = rect.center();
    let r_out = spec.size * 0.5 - 4.0;
    let r_in = r_out - (spec.size * 0.11).max(8.0);
    let fill = spec.colour.unwrap_or(t.data);
    let idle = t.grid.unwrap_or(ui.visuals().widgets.inactive.bg_fill);
    let lit = lit_segments(fraction, spec.segments);
    let n = spec.segments.max(1);
    let seg = spec.sweep_deg / n as f32;
    let start = 90.0 + (360.0 - spec.sweep_deg) * 0.5;
    for i in 0..n {
        let a0 = (start + seg * i as f32 + 1.2).to_radians();
        let a1 = (start + seg * (i + 1) as f32 - 1.2).to_radians();
        let p = |a: f32, r: f32| c + vec2(a.cos(), a.sin()) * r;
        let quad = vec![p(a0, r_in), p(a0, r_out), p(a1, r_out), p(a1, r_in)];
        if i < lit {
            painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
        } else {
            painter.add(Shape::convex_polygon(
                quad,
                Color32::TRANSPARENT,
                Stroke::new(1.0, idle),
            ));
        }
    }
    let big = (spec.size * 0.12).clamp(11.0, 18.0);
    painter.text(
        c - vec2(0.0, 4.0),
        Align2::CENTER_CENTER,
        spec.text,
        FontId::monospace(big),
        fill,
    );
    painter.text(
        c + vec2(0.0, big),
        Align2::CENTER_CENTER,
        t.caps(spec.caption),
        FontId::monospace(11.0),
        ui.visuals().weak_text_color(),
    );
}

/// A big number with a smaller unit after it (the unit keeps its case:
/// mA is not MA).
pub(crate) fn big_readout(ui: &mut Ui, value: &str, unit: &str, colour: Color32) -> Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(value).monospace().size(26.0).color(colour));
        ui.label(RichText::new(unit).monospace().size(14.0).color(colour));
    })
    .response
}

/// A status pill: a solid block of the status colour with black text
/// (neutral outline when idle).
pub(crate) fn status_pill(ui: &mut Ui, status: Status, text: &str) -> Response {
    let t = theme::current(ui.ctx());
    let font = FontId::monospace(12.0);
    let galley = ui.painter().layout_no_wrap(t.caps(text), font, theme::ON_PILL_INK);
    let size = galley.size() + vec2(12.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let radius = f32::from(t.radius.min(4));
    let ink = match status.colour(&t) {
        Some(c) => {
            painter.rect_filled(rect, radius, c);
            theme::ON_PILL_INK
        }
        None => {
            let w = ui.visuals().widgets.noninteractive;
            painter.rect_stroke(rect, radius, w.bg_stroke, egui::StrokeKind::Inside);
            ui.visuals().text_color()
        }
    };
    painter.galley_with_override_text_color(rect.center() - galley.size() * 0.5, galley, ink);
    resp
}

/// A monospace table without grid lines: a weak header row, then the
/// caller's rows (`ui.end_row()` after each).
pub(crate) fn mono_table<R>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    headers: &[&str],
    rows: impl FnOnce(&mut Ui) -> R,
) -> R {
    let t = theme::current(ui.ctx());
    egui::Grid::new(id_salt)
        .num_columns(headers.len())
        .spacing([10.0, 2.0])
        .striped(false)
        .show(ui, |ui| {
            for h in headers {
                ui.label(RichText::new(t.caps(h)).monospace().weak());
            }
            ui.end_row();
            rows(ui)
        })
        .inner
}

/// The fold marker of an accordion heading.
pub(crate) fn fold_marker(open: bool) -> &'static str {
    if open { "[-]" } else { "[+]" }
}

/// A full-width list row; hovering inverts it to a solid block (white with
/// black text in the Cyber-brutalist theme), with no easing. Headings take
/// a pointer cursor.
pub(crate) fn accordion_row(ui: &mut Ui, text: &str, heading: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::click());
    let painter = ui.painter_at(rect);
    let colour = if resp.hovered() {
        let w = ui.visuals().widgets.hovered;
        painter.rect_filled(rect, 0.0, w.bg_fill);
        w.fg_stroke.color
    } else if heading {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().text_color()
    };
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::monospace(12.0), colour);
    painter.galley(rect.left_center() + vec2(4.0, -galley.size().y * 0.5), galley, colour);
    if heading {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Static, faint scanlines over `rect` when the theme has them. Never
/// animated, so it cannot stutter; faint enough not to cost readability.
pub(crate) fn scanlines(painter: &Painter, rect: Rect, theme: &Theme) {
    if !theme.scanlines {
        return;
    }
    let stroke = Stroke::new(1.0, Color32::from_white_alpha(5));
    let mut y = rect.top() + 1.5;
    while y < rect.bottom() {
        painter.hline(rect.x_range(), y, stroke);
        y += 3.0;
    }
}

/// Width (points) of the Dashboard's left nav rail.
pub(crate) const NAV_RAIL_W: f32 = 76.0;

/// A left nav rail (#144): a vertical strip of entries in a bracketed frame.
/// The selected entry is an inverted block with a 2 px data-coloured marker
/// on its left edge. Returns the entry clicked this frame, if any. Every
/// entry keeps its size whether selected or not.
pub(crate) fn nav_rail(ui: &mut Ui, entries: &[&str], selected: usize) -> Option<usize> {
    let t = theme::current(ui.ctx());
    let mut clicked = None;
    framed(ui, |ui| {
        ui.set_min_size(ui.available_size());
        ui.spacing_mut().item_spacing.y = 2.0;
        for (i, entry) in entries.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
            let on = i == selected;
            let visuals = ui.style().interact(&resp);
            let (fill, ink) = if on {
                (ui.visuals().selection.bg_fill, ui.visuals().selection.stroke.color)
            } else if resp.hovered() {
                (visuals.bg_fill, visuals.fg_stroke.color)
            } else {
                (Color32::TRANSPARENT, ui.visuals().text_color())
            };
            let painter = ui.painter();
            painter.rect_filled(rect, f32::from(t.radius.min(2)), fill);
            if on {
                let mark = Rect::from_min_max(rect.left_top(), pos2(rect.left() + 2.0, rect.bottom()));
                painter.rect_filled(mark, 0.0, t.data);
            }
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                t.caps(entry),
                egui::FontId::monospace(11.0),
                ink,
            );
            let resp = resp.on_hover_text(*entry);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, *entry));
            if resp.clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// A sparkline (#144): `values` as a polyline in `colour`, scaled to their
/// own range, in a fixed `size`. Fewer than two values draws the frame only.
pub(crate) fn sparkline(ui: &mut Ui, values: &[f64], colour: Color32, size: Vec2) -> Response {
    let t = theme::current(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_stroke(rect, f32::from(t.radius.min(2)), t.rule, egui::StrokeKind::Inside);
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() >= 2 {
        let (lo, hi) = finite
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| (a.min(v), b.max(v)));
        let span = (hi - lo).max(1e-12);
        let inner = rect.shrink(3.0);
        let n = (finite.len() - 1) as f32;
        let pts: Vec<Pos2> = finite
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                pos2(
                    inner.left() + inner.width() * i as f32 / n,
                    inner.bottom() - inner.height() * ((v - lo) / span) as f32,
                )
            })
            .collect();
        painter.add(Shape::line(pts, Stroke::new(1.5, colour)));
    }
    resp
}

/// A hex view (#144): 16 bytes per row, with offset, hex bytes and ASCII.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn hex_view(ui: &mut Ui, bytes: &[u8]) {
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02X}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| {
                if b.is_ascii_graphic() || b == b' ' {
                    b as char
                } else {
                    '.'
                }
            })
            .collect();
        ui.monospace(format!("{:08X}  {:<47}  {ascii}", row * 16, hex.join(" ")));
    }
}

/// A code view with a line-number gutter (#144). Read-only.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn code_view(ui: &mut Ui, lines: &[&str]) {
    let width = lines.len().max(1).to_string().len();
    egui::Grid::new(ui.scope_id().with("code-view"))
        .num_columns(2)
        .spacing(vec2(12.0, 1.0))
        .show(ui, |ui| {
            for (i, line) in lines.iter().enumerate() {
                ui.monospace(RichText::new(format!("{:>width$}", i + 1)).weak());
                ui.monospace(*line);
                ui.end_row();
            }
        });
}

/// One block of a [`block_diagram`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Block<'a> {
    /// Label inside the block.
    pub label: &'a str,
    /// Column in the diagram grid.
    pub col: usize,
    /// Row in the diagram grid.
    pub row: usize,
}

/// A block diagram (#144): labelled boxes on a grid, with arrows between
/// linked blocks (index pairs into `blocks`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn block_diagram(ui: &mut Ui, blocks: &[Block<'_>], links: &[(usize, usize)], size: Vec2) -> Response {
    let t = theme::current(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let cols = blocks.iter().map(|b| b.col).max().map_or(1, |c| c + 1) as f32;
    let rows = blocks.iter().map(|b| b.row).max().map_or(1, |r| r + 1) as f32;
    let cell = vec2(rect.width() / cols, rect.height() / rows);
    let box_of = |b: &Block<'_>| {
        let c = rect.min + vec2((b.col as f32 + 0.5) * cell.x, (b.row as f32 + 0.5) * cell.y);
        Rect::from_center_size(c, vec2(cell.x * 0.76, cell.y * 0.6))
    };
    let stroke = if t.rule == Stroke::NONE {
        Stroke::new(1.0, ui.visuals().text_color())
    } else {
        t.rule
    };
    for &(a, b) in links {
        let (Some(a), Some(b)) = (blocks.get(a), blocks.get(b)) else {
            continue;
        };
        let (ra, rb) = (box_of(a), box_of(b));
        let (from, to) = if a.col == b.col {
            if rb.center().y >= ra.center().y {
                (ra.center_bottom(), rb.center_top())
            } else {
                (ra.center_top(), rb.center_bottom())
            }
        } else if rb.center().x >= ra.center().x {
            (ra.right_center(), rb.left_center())
        } else {
            (ra.left_center(), rb.right_center())
        };
        painter.line_segment([from, to], Stroke::new(1.0, t.data));
        let dir = (to - from).normalized();
        let n = vec2(-dir.y, dir.x);
        painter.add(Shape::convex_polygon(
            vec![to, to - dir * 6.0 + n * 3.0, to - dir * 6.0 - n * 3.0],
            t.data,
            Stroke::NONE,
        ));
    }
    for b in blocks {
        let r = box_of(b);
        painter.rect_filled(r, f32::from(t.radius.min(2)), t.panel_fill);
        painter.rect_stroke(r, f32::from(t.radius.min(2)), stroke, egui::StrokeKind::Inside);
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            t.caps(b.label),
            egui::FontId::monospace(11.0),
            ui.visuals().text_color(),
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_light_in_proportion_and_one_shows_any_value() {
        assert_eq!(lit_segments(0.0, 24), 0);
        assert_eq!(lit_segments(1.0, 24), 24);
        assert_eq!(lit_segments(2.0, 24), 24);
        assert_eq!(lit_segments(0.5, 24), 12);
        assert_eq!(lit_segments(0.001, 24), 1);
        assert_eq!(fold_marker(true), "[-]");
        assert_eq!(fold_marker(false), "[+]");
    }

    #[test]
    fn status_colours_are_data_and_idle_is_neutral() {
        let t = Theme::cyber_brutalist();
        assert_eq!(Status::Ok.colour(&t), Some(theme::ACID));
        assert_eq!(Status::Warn.colour(&t), Some(theme::ACID_YELLOW));
        assert_eq!(Status::Fail.colour(&t), Some(theme::SIGNAL_RED));
        assert_eq!(Status::Idle.colour(&t), None);
        let c = Theme::classic();
        assert_eq!(Status::Warn.colour(&c), Some(theme::AMBER));
    }

    #[test]
    fn panels_report_their_action_and_keep_size() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        let mut clicked = true;
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                clicked = Panel::new("BOM")
                    .dot(theme::ACID)
                    .action("Copy CSV")
                    .show(ui, |_| ())
                    .action_clicked;
                kv_column(ui, "kv", &[("Set", "5.00 V".to_owned())]);
                status_bar(ui, &["a".to_owned(), "b".to_owned()]);
                let off = on_off_pill(ui, false).rect.size();
                let on = on_off_pill(ui, true).rect.size();
                assert_eq!(off, on);
                channel_card(ui, theme::CYAN, |ui| ui.label("CH1"));
            });
        });
        out.textures_delta.clear();
        assert!(!clicked, "no click without input");
    }

    /// The #144 kit widgets paint without panicking in Classic and Cyber-brutalist.
    #[test]
    fn the_new_kit_widgets_paint_in_both_themes() {
        use crate::prefs::ThemeKind;
        for kind in ThemeKind::ALL {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx, kind);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(nav_rail(ui, &["Parts", "Scope"], 1).is_none());
                sparkline(
                    ui,
                    &[0.0, 1.0, 0.5, f64::NAN, 0.2],
                    crate::theme::CYAN,
                    vec2(80.0, 20.0),
                );
                sparkline(ui, &[], crate::theme::CYAN, vec2(80.0, 20.0));
                hex_view(ui, b"Slabvolt\x00\xff theme");
                code_view(ui, &["fn main() {}", ""]);
                let blocks = [
                    Block {
                        label: "MCU",
                        col: 0,
                        row: 0,
                    },
                    Block {
                        label: "R1",
                        col: 1,
                        row: 0,
                    },
                    Block {
                        label: "LED",
                        col: 1,
                        row: 1,
                    },
                ];
                block_diagram(ui, &blocks, &[(0, 1), (1, 2), (5, 0)], vec2(240.0, 120.0));
            });
            out.textures_delta.clear();
            assert!(out.shapes.len() > 10, "{kind:?} painted too little");
        }
    }

    /// Widgets keep their size whatever the value, so live data cannot
    /// shift the layout.
    #[test]
    fn widgets_keep_their_size_as_values_change() {
        let ctx = egui::Context::default();
        let mut sizes = Vec::new();
        for (f, text) in [(0.0, "0.10 mA"), (0.7, "1.00 A")] {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
                ..Default::default()
            };
            let mut rects = Vec::new();
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let spec = SegDial {
                        text,
                        caption: "limit",
                        ..SegDial::default()
                    };
                    let mut frac = f;
                    rects.push(seg_dial(ui, &mut frac, &spec).rect.size());
                    rects.push(seg_gauge(ui, f, &spec).rect.size());
                    rects.push(panel(ui, "Bench PSU", |ui| ui.label("x")).response.rect.size());
                });
            });
            out.textures_delta.clear();
            sizes.push(rects);
        }
        assert_eq!(sizes[0], sizes[1]);
    }
}
