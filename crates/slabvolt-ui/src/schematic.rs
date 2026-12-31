//! Shared hover helpers and PSU / button symbols drawn in the existing style.

use egui::emath::TSTransform;
use egui::layers::ShapeIdx;
use egui::{
    self, Color32, Context, FontId, Id, LayerId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2,
    vec2,
};

/// Invisible hover target with a tooltip, no extra drawing.
pub fn hover_tooltip(ui: &Ui, rect: Rect, id: &'static str, text: &str) {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::hover());
    r.on_hover_text(text);
}

/// Largest scale of a fitted schematic, the smallest (only for panels too
/// narrow to read anyway), the tallest it may get and the padding kept
/// around the drawing (points).
pub const FIT_MIN_SCALE: f32 = 0.2;
pub const FIT_MAX_SCALE: f32 = 1.25;
pub const FIT_MAX_HEIGHT: f32 = 640.0;
pub const FIT_PAD: f32 = 10.0;

/// Scale that fits `content` (design points) inside `avail` points of
/// width and `max_height` of height, at most [`FIT_MAX_SCALE`]. No floor
/// short of [`FIT_MIN_SCALE`]: a narrow panel shrinks the drawing rather
/// than clipping it.
pub fn fit_scale(avail: f32, max_height: f32, content: Vec2) -> f32 {
    let s = (avail / content.x.max(1.0))
        .min(max_height / content.y.max(1.0))
        .min(FIT_MAX_SCALE);
    if s.is_finite() { s.max(FIT_MIN_SCALE) } else { 1.0 }
}

/// What the last fitted schematic drew: its painted extent in design
/// points, that extent on screen, the frame it was given and the clip its
/// shapes carry on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitRecord {
    pub content: Rect,
    pub drawn: Rect,
    pub frame: Rect,
    pub clip: Rect,
    /// Drawing-space origin: design point `d` is drawn at `origin + d`.
    pub origin: Pos2,
    /// Screen translation and scale applied by `finish`.
    pub translation: egui::Vec2,
    pub scale: f32,
}

fn generation_id() -> Id {
    Id::NULL.with("fit-generation")
}

/// The cached extent of drawing `name`, under the current generation (see
/// [`reset_fits`]).
fn content_id(ctx: &Context, name: &str) -> Id {
    let generation = ctx.data(|d| d.get_temp::<u64>(generation_id())).unwrap_or(0);
    Id::NULL.with(("fit-content", generation, name))
}

impl FitRecord {
    /// Where design point (`x`, `y`) of the recorded schematic landed on screen.
    pub fn map(&self, x: f32, y: f32) -> Pos2 {
        let raw = self.origin + egui::vec2(x, y);
        (raw.to_vec2() * self.scale + self.translation).to_pos2()
    }
}

/// Forget every measured schematic extent (on a demo switch): the next
/// frame measures the new drawing afresh and the one after fits it.
pub fn reset_fits(ctx: &Context) {
    ctx.data_mut(|d| {
        let generation = d.get_temp::<u64>(generation_id()).unwrap_or(0);
        d.insert_temp(generation_id(), generation.wrapping_add(1));
        d.remove::<FitRecord>(last_id());
    });
    ctx.request_repaint();
}

fn last_id() -> Id {
    Id::NULL.with("fit-last")
}

/// The record of the schematic fitted last (tests and diagnostics).
#[cfg_attr(not(test), allow(dead_code))]
pub fn last_fit(ctx: &Context) -> Option<FitRecord> {
    ctx.data(|d| d.get_temp(last_id()))
}

/// A schematic drawn at its design size and scaled to fit the panel. The
/// frame follows the drawing's true painted extent (labels, the PSU box,
/// net names, glow and off-grid parts included), measured from what was
/// painted and kept per drawing (`name`), plus [`FIT_PAD`]. Draw with
/// [`Fit::raw`] points on the returned painter, then call [`Fit::finish`];
/// hit targets and meter overlays use [`Fit::screen`] / [`Fit::screen_rect`]
/// and [`Fit::painter`].
pub struct Fit {
    origin: Pos2,
    translation: Vec2,
    scale: f32,
    start: ShapeIdx,
    layer: LayerId,
    screen: Painter,
    key: Id,
    content: Rect,
    frame: Rect,
}

/// Allocate a fitted canvas for drawing `name`, `design` points at scale 1
/// until its painted extent is known.
pub fn fit_canvas(ui: &mut Ui, name: &str, design: Vec2) -> (Response, Painter, Fit) {
    let key = content_id(ui.ctx(), name);
    let content = ui
        .ctx()
        .data(|d| d.get_temp::<Rect>(key))
        .unwrap_or_else(|| Rect::from_min_size(Pos2::ZERO, design));
    let padded = content.expand(FIT_PAD);
    let avail = ui.available_width();
    let scale = fit_scale(avail, FIT_MAX_HEIGHT, padded.size());
    let (response, screen) = ui.allocate_painter(vec2(avail, padded.height() * scale), Sense::hover());
    let frame = response.rect;
    // A custom schematic theme paints its own canvas background (#144);
    // the default theme leaves the panel as it is.
    crate::canvas_theme::paint_background(&screen, frame);
    // Design point d draws at raw `origin + d` and lands on screen at
    // `p0 + (d - padded.min) * scale`.
    let origin = pos2(
        (frame.center().x - padded.width() * scale * 0.5).max(frame.left()),
        frame.top(),
    );
    let translation = origin.to_vec2() * (1.0 - scale) - padded.min.to_vec2() * scale;
    let t = TSTransform::new(translation, scale);
    // Nothing is clipped in design space; `finish` sets the screen clip.
    let raw = screen.with_clip_rect(Rect::EVERYTHING);
    let _ = t;
    let start = raw.add(Shape::Noop);
    let layer = raw.layer_id();
    (
        response,
        raw,
        Fit {
            origin,
            translation,
            scale,
            start,
            layer,
            screen,
            key,
            content,
            frame,
        },
    )
}

impl Fit {
    fn transform(&self) -> TSTransform {
        TSTransform::new(self.translation, self.scale)
    }

    /// A design point on the drawing painter (before [`Self::finish`]).
    pub fn raw(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.origin.x + x, self.origin.y + y)
    }

    /// A design point where it lands on screen.
    pub fn screen(&self, x: f32, y: f32) -> Pos2 {
        self.transform() * self.raw(x, y)
    }

    /// A drawing-painter rect where it lands on screen.
    pub fn screen_rect(&self, rect: Rect) -> Rect {
        self.transform().mul_rect(rect)
    }

    /// Scale everything drawn on `painter` since [`fit_canvas`] into place,
    /// and keep its painted extent for the next frame's fit (asking for
    /// that frame when the extent moved).
    pub fn finish(&self, painter: &Painter) {
        let end = painter.add(Shape::Noop);
        let t = self.transform();
        // The panel's clip on screen. Every scaled shape gets exactly this
        // clip, rather than the drawing painter's clip carried through the
        // transform, so the clip can never sit off the frame.
        let clip = self.screen.clip_rect();
        let ctx = painter.ctx();
        let painted = ctx.graphics_mut(|g| {
            let list = g.entry(self.layer);
            let bbox = list
                .all_entries()
                .skip(self.start.0)
                .take(end.0.saturating_sub(self.start.0))
                .fold(Rect::NOTHING, |r, c| r.union(c.shape.visual_bounding_rect()));
            list.transform_range(self.start, end, t);
            for i in self.start.0..end.0 {
                list.mutate_shape(ShapeIdx(i), |c| c.clip_rect = clip);
            }
            bbox
        });
        if !painted.is_positive() {
            return;
        }
        let content = painted.translate(-self.origin.to_vec2());
        let record = FitRecord {
            content,
            drawn: t.mul_rect(painted),
            frame: self.frame,
            clip,
            origin: self.origin,
            translation: self.translation,
            scale: self.scale,
        };
        ctx.data_mut(|d| {
            d.insert_temp(self.key, content);
            d.insert_temp(last_id(), record);
        });
        if (content.min - self.content.min).length() > 0.5 || (content.max - self.content.max).length() > 0.5 {
            ctx.request_repaint();
        }
    }

    /// The first shape of this drawing and its layer, before [`Self::finish`].
    pub(crate) fn range_start(&self) -> (ShapeIdx, LayerId) {
        (self.start, self.layer)
    }

    /// Drawing-space origin: design point `d` is drawn at `origin + d`.
    pub(crate) fn raw_origin(&self) -> Pos2 {
        self.origin
    }

    /// A painter in screen points, clipped to the canvas (meter overlays).
    pub fn painter(&self) -> Painter {
        self.screen.clone()
    }
}

/// Brightness below which an LED draws unlit.
pub const LED_ON: f32 = 0.02;

/// The LED symbol and its light, the same on every demo: the red LED
/// pack's `[symbol]` (`parts/leds/red-0603/part.toml`), a triangle from
/// anode to cathode along `dir` with the cathode bar and two emission
/// arrows, 24 points long and centred on `centre`, and a two-ring glow
/// whose strength follows `brightness` (0..=1, from the simulated LED
/// current). Unlit, it draws in the `wire` stroke.
pub fn draw_led(painter: &Painter, centre: Pos2, dir: Vec2, brightness: f32, wire: Stroke) {
    let style = crate::pack_symbol::Style {
        wire,
        lit: wire,
        muted: wire.color,
        text: wire.color,
    };
    // The fixed boards place the red 0603 LED: drawn in its own colour.
    let state = crate::pack_symbol::State {
        brightness,
        closed: false,
        mirrored: false,
        led: crate::pack_symbol::led_colour("generic.led-red-0603"),
    };
    let frame = crate::pack_symbol::Frame::at(centre, dir);
    crate::pack_symbol::paint(painter, crate::pack_symbol::led(), &frame, state, &style);
}

/// Hold-to-press hit target. Returns whether the pointer is down on the rect.
pub fn hold_press(ui: &Ui, rect: Rect, id: &'static str, tooltip: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag());
    r.on_hover_text(tooltip).is_pointer_button_down_on()
}

/// The stroke roles of the fixed demo boards' symbols: wires in the theme's
/// wire colour (1.7), lit parts in the data colour (2.0).
pub fn board_style(painter: &Painter, muted: Color32) -> crate::pack_symbol::Style {
    let pal = crate::theme::current(painter.ctx());
    crate::pack_symbol::Style {
        wire: Stroke::new(
            crate::canvas_theme::wire_width(painter.ctx(), 1.7),
            crate::canvas_theme::wire(painter.ctx(), pal.wire.unwrap_or(muted)),
        ),
        lit: Stroke::new(
            crate::canvas_theme::live_width(painter.ctx(), 2.0),
            crate::canvas_theme::live(painter.ctx(), pal.data),
        ),
        muted,
        text: muted,
    }
}

/// View `view` of library part `part`'s symbol on the design-point body
/// `min`..`max` of a fixed demo board painted at `origin + design`, in the
/// `box` frame.
pub fn paint_board_symbol(
    painter: &Painter,
    part: &str,
    view: Option<&str>,
    (min, max): (Pos2, Pos2),
    origin: Pos2,
    state: crate::pack_symbol::State,
    style: &crate::pack_symbol::Style,
) {
    use crate::pack_symbol::{Frame, paint_view, symbol};
    if let Some(sym) = symbol(part) {
        let frame = Frame::boxed(min, max).at_origin(origin);
        paint_view(painter, sym, view, &frame, state, style, &mut |_, _| {});
    }
}

/// The ground mark (`parts/symbols/ground/symbol.toml`).
pub fn ground_symbol() -> &'static slabvolt_parts::Symbol {
    static GROUND: std::sync::OnceLock<slabvolt_parts::Symbol> = std::sync::OnceLock::new();
    GROUND.get_or_init(|| {
        slabvolt_parts::parse_symbol(include_str!("../../../parts/symbols/ground/symbol.toml"))
            .expect("the ground symbol parses")
            .symbol
    })
}

/// The ground mark on body `min`..`max`: `inline` on the fixed demo boards
/// (design points at `origin + design`), the default view elsewhere.
pub fn draw_ground(painter: &Painter, view: Option<&str>, frame: crate::pack_symbol::Frame, wire: Stroke) {
    let style = crate::pack_symbol::Style {
        wire,
        lit: wire,
        muted: wire.color,
        text: wire.color,
    };
    crate::pack_symbol::paint_view(
        painter,
        ground_symbol(),
        view,
        &frame,
        crate::pack_symbol::State::default(),
        &style,
        &mut |_, _| {},
    );
}

/// Paint the IEC 60617 rectangle of a fixed demo board's inline series
/// resistor on `body`, filled with the canvas behind it so the straight lead
/// through the body does not show inside. Pins stay where the zigzag had them.
pub fn paint_inline_iec(
    painter: &Painter,
    body: crate::wiring::Rect,
    stroke: Stroke,
    point: &dyn Fn(f32, f32) -> Pos2,
) {
    let (x0, x1) = (body.min.x, body.max.x);
    let cy = (body.min.y + body.max.y) * 0.5;
    let lead = (x1 - x0) * 0.1;
    let half = 8.0;
    let rect = Rect::from_min_max(point(x0 + lead, cy - half), point(x1 - lead, cy + half));
    let fill = crate::canvas_theme::background(painter.ctx())
        .unwrap_or_else(|| crate::theme::current(painter.ctx()).panel_fill);
    painter.rect_filled(rect, 0.0, fill);
    painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Middle);
}

/// The series resistor's zigzag in design points, from pin 1 to pin 2 of
/// the body `body` (the resistor pack's `inline` view), for the caller to
/// splice into the signal wire.
pub fn inline_zigzag(body: crate::wiring::Rect) -> Vec<crate::wiring::Point> {
    let frame = crate::pack_symbol::Frame::boxed(pos2(body.min.x, body.min.y), pos2(body.max.x, body.max.y));
    crate::pack_symbol::symbol("generic.resistor")
        .and_then(|s| crate::pack_symbol::joined(s, Some("inline"), &frame))
        .unwrap_or_default()
        .into_iter()
        .map(|p| crate::wiring::Point::new(p.x, p.y))
        .collect()
}

/// A compact bench-supply rectangle in the existing muted/teal schematic language:
/// the bench PSU pack's `[symbol]`, with the live readout in its `readout` slot.
///
/// `origin` is the top-left of the box. Returns the positive-terminal point,
/// the negative-terminal point, and the body rect (for tooltips).
#[allow(clippy::too_many_arguments)]
pub fn draw_psu(
    painter: &egui::Painter,
    origin: Pos2,
    volts: f64,
    amps: f64,
    on: bool,
    mode: &str,
    plus_left: bool,
    muted: Color32,
) -> (Pos2, Pos2, Rect) {
    let box_r = Rect::from_min_size(origin, egui::vec2(78.0, 52.0));
    let pal = crate::theme::current(painter.ctx());
    let style = board_style(painter, muted);
    let font = FontId::monospace(12.0);
    let readout = |_: &str, _: &crate::pack_symbol::Frame| {
        let label = if on {
            format!("{volts:.2} V  {mode}")
        } else {
            "OFF".into()
        };
        painter.text(
            Pos2::new(box_r.center().x, box_r.top() + 26.0),
            egui::Align2::CENTER_CENTER,
            label,
            font.clone(),
            if on {
                crate::canvas_theme::live(painter.ctx(), pal.data)
            } else {
                crate::canvas_theme::muted(painter.ctx(), muted)
            },
        );
        if on {
            let ma = amps * 1e3;
            let i_label = if ma.abs() >= 100.0 {
                format!("{ma:.0} mA")
            } else {
                format!("{ma:.2} mA")
            };
            // The minus terminal shares this row: keep the readout clear of it.
            let toward_far_side = if plus_left { 7.0 } else { -7.0 };
            painter.text(
                Pos2::new(box_r.center().x + toward_far_side, box_r.top() + 40.0),
                egui::Align2::CENTER_CENTER,
                i_label,
                font.clone(),
                crate::canvas_theme::live(painter.ctx(), pal.data),
            );
        }
    };
    let mut readout = readout;
    if let Some(sym) = crate::pack_symbol::symbol("bench.psu") {
        crate::pack_symbol::paint_view(
            painter,
            sym,
            None,
            &crate::pack_symbol::Frame::boxed(box_r.min, box_r.max),
            crate::pack_symbol::State {
                mirrored: plus_left,
                led: None,
                ..Default::default()
            },
            &style,
            &mut readout,
        );
    }
    let (plus, minus) = if plus_left {
        (
            Pos2::new(box_r.left(), box_r.top() + 14.0),
            Pos2::new(box_r.left(), box_r.bottom() - 10.0),
        )
    } else {
        (
            Pos2::new(box_r.right(), box_r.top() + 14.0),
            Pos2::new(box_r.right(), box_r.bottom() - 10.0),
        )
    };
    (plus, minus, box_r)
}

/// A 6 mm tactile switch, open or closed, in the same stroke language: the
/// pushbutton pack's `inline` view, under its reference.
///
/// Returns the body rect (for hit testing) and the two terminal points
/// (left = GPIO side, right = ground side).
pub fn draw_switch(painter: &egui::Painter, origin: Pos2, closed: bool, muted: Color32) -> (Rect, Pos2, Pos2) {
    let body = Rect::from_min_size(origin, egui::vec2(56.0, 36.0));
    painter.text(
        Pos2::new(body.center().x, body.top() + 2.0),
        egui::Align2::CENTER_TOP,
        "SW1",
        FontId::monospace(12.0),
        muted,
    );
    if let Some(sym) = crate::pack_symbol::symbol("generic.pushbutton") {
        crate::pack_symbol::paint_view(
            painter,
            sym,
            Some("inline"),
            &crate::pack_symbol::Frame::boxed(body.min, body.max),
            crate::pack_symbol::State {
                closed,
                ..Default::default()
            },
            &board_style(painter, muted),
            &mut |_, _| {},
        );
    }
    let mid_y = body.center().y + 4.0;
    (body, Pos2::new(body.left(), mid_y), Pos2::new(body.right(), mid_y))
}

#[cfg(test)]
mod fit_tests {
    use super::{FIT_MAX_SCALE, FIT_MIN_SCALE, fit_scale};
    use egui::vec2;

    /// The scale fits both the width and the height, up to the cap; narrow
    /// panels shrink the drawing (no 0.55 floor that would clip it).
    #[test]
    fn fit_scale_fits_width_and_height() {
        let d = vec2(400.0, 268.0);
        assert_eq!(fit_scale(400.0, 1000.0, d), 1.0);
        assert_eq!(fit_scale(4000.0, 1000.0, d), FIT_MAX_SCALE);
        assert!((fit_scale(100.0, 1000.0, d) - 0.25).abs() < 1e-6);
        assert_eq!(fit_scale(10.0, 1000.0, d), FIT_MIN_SCALE);
        assert!((fit_scale(800.0, 400.0, vec2(400.0, 800.0)) - 0.5).abs() < 1e-6);
        assert!((FIT_MIN_SCALE..=FIT_MAX_SCALE).contains(&fit_scale(f32::NAN, 1000.0, d)));
    }
}
