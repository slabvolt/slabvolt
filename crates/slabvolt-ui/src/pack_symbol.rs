//! Schematic symbols drawn from the parts' packs (`[symbol]` in
//! `part.toml`, see `slabvolt_parts::Symbol`): one painter for every part, with
//! the artwork as data instead of a hand-written function per part.
//!
//! The class of a symbol picks the little behaviour that is not artwork (a
//! box's pin labels, a switch's press target, a pot's wiper, the supply's
//! live face); the painters for those stay with the callers.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use slabvolt_parts::{End, Paint, PartFile, Symbol, SymbolPoint, SymbolShape};

use crate::schematic::LED_ON;
use crate::theme::LED_RED;

/// The embedded library parts by id (the demo packs), parsed once.
fn library() -> &'static BTreeMap<String, PartFile> {
    static PARTS: OnceLock<BTreeMap<String, PartFile>> = OnceLock::new();
    PARTS.get_or_init(|| {
        let mut map = crate::editor::palette::catalog().parts().clone();
        if let Ok(demo_parts) = slabvolt_circuit::demos::part_files() {
            for p in demo_parts {
                map.entry(p.part.id.clone()).or_insert(p);
            }
        }
        map
    })
}

/// The pack of library part `id`.
pub(crate) fn part(id: &str) -> Option<&'static PartFile> {
    library().get(id)
}

/// The schematic symbol of library part `id`.
pub(crate) fn symbol(id: &str) -> Option<&'static Symbol> {
    part(id).and_then(|p| p.symbol.as_ref())
}

/// The colour library LED `id` is drawn in, from its pack's `wavelength`
/// (`None` for a part that is not an LED pack with one).
pub(crate) fn led_colour(id: &str) -> Option<Color32> {
    part(id)?.led_wavelength().map(crate::theme::led_colour)
}

/// The LED symbol every demo draws (the red 0603 pack's).
pub(crate) fn led() -> &'static Symbol {
    symbol("generic.led-red-0603").expect("the red LED pack has a [symbol]")
}

/// Where a symbol sits: the centre, the unit axis and, on a placed board,
/// the two pin ends of the axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub centre: Pos2,
    pub dir: Vec2,
    pub ends: Option<(Pos2, Pos2)>,
    pub vertical: bool,
    /// Added to every point last: a frame laid out in design points,
    /// painted at `origin + design` the way the fixed demo boards are.
    pub origin: Option<Vec2>,
}

impl Frame {
    /// Centred on `centre`, along `dir` (normalised), with no pin ends:
    /// leads are left to the caller's routed wires.
    pub fn at(centre: Pos2, dir: Vec2) -> Self {
        let dir = dir.normalized();
        Self {
            centre,
            dir,
            ends: None,
            vertical: dir.y.abs() >= dir.x.abs(),
            origin: None,
        }
    }

    /// The `box` frame: left to right across the body, from its top-left
    /// corner (start) to its bottom-right one (far).
    pub fn boxed(min: Pos2, max: Pos2) -> Self {
        Self {
            centre: pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5),
            dir: vec2(1.0, 0.0),
            ends: Some((min, max)),
            vertical: false,
            origin: None,
        }
    }

    /// This frame in design points, painted at `origin + design`.
    pub fn at_origin(self, origin: Pos2) -> Self {
        Self {
            origin: Some(origin.to_vec2()),
            ..self
        }
    }

    /// The `body` frame: along the longer side of the body (top to bottom
    /// when it is square or taller), from edge to edge through the centre;
    /// `body-y` is always top to bottom.
    pub fn body(min: Pos2, max: Pos2, always_vertical: bool) -> Self {
        let centre = pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
        let vertical = always_vertical || (max.y - min.y) >= (max.x - min.x);
        let (a, z, dir) = if vertical {
            (pos2(centre.x, min.y), pos2(centre.x, max.y), vec2(0.0, 1.0))
        } else {
            (pos2(min.x, centre.y), pos2(max.x, centre.y), vec2(1.0, 0.0))
        };
        Self {
            centre,
            dir,
            ends: Some((a, z)),
            vertical,
            origin: None,
        }
    }

    /// The `pins` frame: centred on the body, from pin `a` to pin `z`.
    pub fn pins(centre: Pos2, a: Pos2, z: Pos2) -> Self {
        let dir = (z - a).normalized();
        Self {
            centre,
            dir,
            ends: Some((a, z)),
            vertical: dir.y.abs() >= dir.x.abs(),
            origin: None,
        }
    }

    /// The frame a symbol declares for a body (`min`, `max`) with pin
    /// positions `pin` (by name), or `None` when a pin it needs is absent.
    pub fn for_symbol(symbol: &Symbol, min: Pos2, max: Pos2, pin: impl Fn(&str) -> Option<Pos2>) -> Option<Self> {
        let centre = pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
        match symbol.frame.as_deref() {
            Some("pins") => {
                let [a, z] = symbol.axis.as_ref()?;
                Some(Self::pins(centre, pin(a)?, pin(z)?))
            }
            Some("body-y") => Some(Self::body(min, max, true)),
            Some("box") => Some(Self::boxed(min, max)),
            _ => Some(Self::body(min, max, false)),
        }
    }

    fn up(&self) -> Vec2 {
        vec2(self.dir.y, -self.dir.x)
    }

    fn end(&self, end: End) -> Option<Pos2> {
        match (end, self.ends) {
            (End::Centre, _) => Some(self.centre),
            (End::Start, Some((a, _))) => Some(a),
            (End::Far, Some((_, z))) => Some(z),
            _ => None,
        }
    }

    /// Where a symbol point lands; `None` for an end the frame lacks. The
    /// offsets are added one at a time (`u`, then `u2`, `v`, `v2`), then
    /// the origin, so a point matches the hand-written sums it replaces.
    fn point(&self, p: SymbolPoint) -> Option<Pos2> {
        let mut base = self.end(p.end)?;
        if let Some(ev) = p.end_v {
            let bv = self.end(ev)?;
            let up = self.up();
            base = if self.dir.y == 0.0 {
                pos2(base.x, bv.y)
            } else if self.dir.x == 0.0 {
                pos2(bv.x, base.y)
            } else {
                base + up * (bv - base).dot(up)
            };
        }
        let mut q = base + self.dir * p.u;
        if let Some(u2) = p.u2 {
            q += self.dir * u2;
        }
        q += self.up() * p.v;
        if let Some(v2) = p.v2 {
            q += self.up() * v2;
        }
        Some(match self.origin {
            Some(o) => pos2(o.x + q.x, o.y + q.y),
            None => q,
        })
    }
}

/// The live state a symbol shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct State {
    /// LED light, 0..=1 (clamped).
    pub brightness: f32,
    /// A switch is closed.
    pub closed: bool,
    /// Drawn mirrored (the supply with its terminals on the left).
    pub mirrored: bool,
    /// An LED's own colour (from its pack's wavelength, see
    /// [`led_colour`]); `None` draws the theme's LED red.
    pub led: Option<Color32>,
}

/// The theme's strokes and colours for the paint roles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Style {
    pub wire: Stroke,
    pub lit: Stroke,
    pub muted: Color32,
    pub text: Color32,
}

fn colour(paint: &Paint, style: &Style, brightness: f32, led: Color32) -> (Color32, f32) {
    let (c, w) = match paint.role.as_str() {
        "lit" => (style.lit.color, style.lit.width),
        "led" => (led, style.wire.width),
        "muted" => (style.muted, style.wire.width),
        "text" => (style.text, style.wire.width),
        _ => (style.wire.color, style.wire.width),
    };
    let c = match paint.alpha {
        Some([a, b]) => c.gamma_multiply(a + b * brightness),
        None => c,
    };
    (c, paint.width.unwrap_or(w))
}

fn stroke(paint: &Paint, style: &Style, brightness: f32, led: Color32) -> Stroke {
    let (c, w) = colour(paint, style, brightness, led);
    Stroke::new(w, c)
}

fn drawn(shape: &SymbolShape, frame: &Frame, lit: bool, state: State) -> bool {
    if shape.lead && frame.ends.is_none() || shape.join {
        return false;
    }
    match shape.when.as_deref() {
        Some("lit") => lit,
        Some("unlit") => !lit,
        Some("closed") => state.closed,
        Some("open") => !state.closed,
        Some("mirrored") => state.mirrored,
        Some("unmirrored") => !state.mirrored,
        Some("vertical") => frame.vertical,
        Some("horizontal") => !frame.vertical,
        _ => true,
    }
}

/// Paint `symbol` in `frame`, in shape order.
pub(crate) fn paint(painter: &Painter, symbol: &Symbol, frame: &Frame, state: State, style: &Style) {
    paint_shapes(painter, &symbol.shapes, frame, state, style, &mut |_, _| {});
}

/// Paint view `view` of `symbol` (nothing when the pack has no such view),
/// calling `slot` with each `slot` shape's name where it falls in the order.
pub(crate) fn paint_view(
    painter: &Painter,
    symbol: &Symbol,
    view: Option<&str>,
    frame: &Frame,
    state: State,
    style: &Style,
    slot: &mut dyn FnMut(&str, &Frame),
) {
    if let Some(shapes) = symbol.view_shapes(view) {
        paint_shapes(painter, shapes, frame, state, style, slot);
    }
}

/// The points of view `view`'s wire-joining `line` (`join = true`), for the
/// caller to splice into the wire through the symbol's pins.
pub(crate) fn joined(symbol: &Symbol, view: Option<&str>, frame: &Frame) -> Option<Vec<Pos2>> {
    let shape = symbol.view_shapes(view)?.iter().find(|s| s.join)?;
    shape.points().into_iter().map(|p| frame.point(p)).collect()
}

fn align(name: Option<&str>) -> Align2 {
    match name {
        Some("left-top") => Align2::LEFT_TOP,
        Some("left-center") => Align2::LEFT_CENTER,
        Some("left-bottom") => Align2::LEFT_BOTTOM,
        Some("center-top") => Align2::CENTER_TOP,
        Some("center-bottom") => Align2::CENTER_BOTTOM,
        Some("right-top") => Align2::RIGHT_TOP,
        Some("right-center") => Align2::RIGHT_CENTER,
        Some("right-bottom") => Align2::RIGHT_BOTTOM,
        _ => Align2::CENTER_CENTER,
    }
}

fn paint_shapes(
    painter: &Painter,
    shapes: &[SymbolShape],
    frame: &Frame,
    state: State,
    style: &Style,
    slot: &mut dyn FnMut(&str, &Frame),
) {
    let brightness = state.brightness.clamp(0.0, 1.0);
    let lit = brightness > LED_ON;
    let led = crate::canvas_theme::led(painter.ctx(), state.led.unwrap_or(LED_RED));
    for shape in shapes {
        if !drawn(shape, frame, lit, state) {
            continue;
        }
        let outline = match (&shape.lit, &shape.stroke) {
            (Some(p), _) if lit => Some(stroke(p, style, brightness, led)),
            (_, Some(p)) => Some(stroke(p, style, brightness, led)),
            _ => None,
        };
        let fill = shape.fill.as_ref().map(|p| colour(p, style, brightness, led).0);
        let points: Option<Vec<Pos2>> = shape.points().into_iter().map(|p| frame.point(p)).collect();
        let Some(points) = points else { continue };
        match shape.kind.as_str() {
            "line" => {
                painter.add(Shape::line(points, outline.unwrap_or(Stroke::NONE)));
            }
            "segment" if points.len() == 2 => {
                painter.line_segment([points[0], points[1]], outline.unwrap_or(Stroke::NONE));
            }
            "polygon" => {
                painter.add(Shape::convex_polygon(
                    points,
                    fill.unwrap_or(Color32::TRANSPARENT),
                    outline.unwrap_or(Stroke::NONE),
                ));
            }
            "circle" => {
                let (Some(c), Some(r)) = (shape.centre().and_then(|c| frame.point(c)), shape.radius) else {
                    continue;
                };
                match (fill, outline) {
                    (Some(f), None) => {
                        painter.circle_filled(c, r, f);
                    }
                    (None, Some(s)) => {
                        painter.circle_stroke(c, r, s);
                    }
                    (Some(f), Some(s)) => {
                        painter.circle(c, r, f, s);
                    }
                    (None, None) => {}
                }
            }
            "rect" if points.len() == 2 => {
                let r = Rect::from_min_max(points[0], points[1]);
                let radius = shape.radius.unwrap_or(0.0);
                let kind = if shape.outside {
                    StrokeKind::Outside
                } else {
                    StrokeKind::Inside
                };
                match (fill, outline) {
                    (Some(f), None) => {
                        painter.rect_filled(r, radius, f);
                    }
                    (None, Some(s)) => {
                        painter.rect_stroke(r, radius, s, kind);
                    }
                    (Some(f), Some(s)) => {
                        painter.rect(r, radius, f, s, kind);
                    }
                    (None, None) => {}
                }
            }
            "text" => {
                let (Some(at), Some(text)) = (shape.centre().and_then(|c| frame.point(c)), shape.text.as_deref())
                else {
                    continue;
                };
                let colour = shape
                    .fill
                    .as_ref()
                    .or(shape.stroke.as_ref())
                    .map_or(style.text, |p| colour(p, style, brightness, led).0);
                painter.text(
                    at,
                    align(shape.align.as_deref()),
                    text,
                    FontId::monospace(shape.size.unwrap_or(12.0)),
                    colour,
                );
            }
            "slot" => {
                if let Some(name) = shape.name.as_deref() {
                    slot(name, frame);
                }
            }
            "zigzag" => {
                let (Some((a, z)), Some(n), Some(amp)) = (frame.ends, shape.segments, shape.amplitude) else {
                    continue;
                };
                if crate::canvas_theme::iec_symbols(painter.ctx()) {
                    // IEC 60617: a rectangle between the same two ends, so the
                    // pins and the routed wires stay where they are.
                    iec_resistor(painter, a, z, amp, outline.unwrap_or(Stroke::NONE));
                    continue;
                }
                painter.add(Shape::line(
                    zigzag(a, z, n, amp, frame.vertical),
                    outline.unwrap_or(Stroke::NONE),
                ));
            }
            _ => {}
        }
    }
}

/// `n` peaks of `amp` from `a` to `z`, the first one to the right of a
/// vertical axis or below a horizontal one.
fn zigzag(a: Pos2, z: Pos2, n: u32, amp: f32, vertical: bool) -> Vec<Pos2> {
    let mut pts = vec![a];
    for k in 0..n {
        let f = (k as f32 + 0.5) / n as f32;
        let s = if k % 2 == 0 { amp } else { -amp };
        let m = a + (z - a) * f;
        pts.push(if vertical { m + vec2(s, 0.0) } else { m + vec2(0.0, s) });
    }
    pts.push(z);
    pts
}

/// The IEC 60617 resistor: leads from `a` and `z` to a rectangle along the
/// axis, 60 % of its length and `2 * amp` wide.
fn iec_resistor(painter: &Painter, a: Pos2, z: Pos2, amp: f32, stroke: Stroke) {
    let axis = z - a;
    let len = axis.length();
    if len <= 0.0 {
        return;
    }
    let u = axis / len;
    let n = vec2(-u.y, u.x);
    let (b0, b1) = (a + u * (len * 0.2), a + u * (len * 0.8));
    let w = amp.max(1.0);
    painter.line_segment([a, b0], stroke);
    painter.line_segment([b1, z], stroke);
    painter.add(Shape::closed_line(
        vec![b0 + n * w, b1 + n * w, b1 - n * w, b0 - n * w],
        stroke,
    ));
}

/// The amplitude of a symbol's zigzag (a pot's wiper arrow sits past it).
pub(crate) fn zigzag_amplitude(symbol: &Symbol) -> Option<f32> {
    symbol
        .shapes
        .iter()
        .find(|s| s.kind == "zigzag")
        .and_then(|s| s.amplitude)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, LayerId, Rect};

    /// The shapes `f` paints in one frame.
    fn shapes(f: impl Fn(&Painter)) -> Vec<egui::epaint::ClippedShape> {
        let ctx = Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = Painter::new(ui.ctx().clone(), LayerId::background(), Rect::EVERYTHING);
            f(&painter);
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty(), "nothing painted");
        out.shapes
    }

    fn style() -> Style {
        Style {
            wire: Stroke::new(1.7, crate::theme::SYMBOL_PREVIEW_MUTED),
            lit: Stroke::new(2.0, crate::theme::TEAL),
            muted: crate::theme::SYMBOL_PREVIEW_MUTED,
            text: crate::theme::SYMBOL_PREVIEW_TEXT,
        }
    }

    /// The LED painter from before the packs, verbatim.
    fn legacy_led(painter: &Painter, centre: Pos2, dir: Vec2, brightness: f32, wire: Stroke) {
        let brightness = brightness.clamp(0.0, 1.0);
        let on = brightness > LED_ON;
        let stroke = if on {
            Stroke::new(2.4, LED_RED.gamma_multiply(0.45 + 0.55 * brightness))
        } else {
            wire
        };
        if on {
            painter.circle_filled(centre, 29.0, LED_RED.gamma_multiply(0.08 + 0.22 * brightness));
            painter.circle_filled(centre, 22.0, LED_RED.gamma_multiply(0.10 + 0.28 * brightness));
        }
        let dir = dir.normalized();
        let up = vec2(dir.y, -dir.x);
        let p = |u: f32, v: f32| centre + dir * u + up * v;
        let line = |pts: Vec<Pos2>| {
            painter.add(Shape::line(pts, stroke));
        };
        line(vec![p(-12.0, 12.0), p(12.0, 0.0), p(-12.0, -12.0), p(-12.0, 12.0)]);
        line(vec![p(12.0, 13.0), p(12.0, -13.0)]);
        for (u, v) in [(1.0, 15.0), (12.0, 12.0)] {
            line(vec![p(u, v), p(u + 11.0, v + 11.0), p(u + 5.0, v + 10.0)]);
            line(vec![p(u + 10.0, v + 5.0), p(u + 11.0, v + 11.0)]);
        }
    }

    const DIRS: [Vec2; 5] = [
        vec2(1.0, 0.0),
        vec2(-1.0, 0.0),
        vec2(0.0, 1.0),
        vec2(0.0, -1.0),
        vec2(3.0, 4.0),
    ];

    /// The LED pack draws exactly what the hand-written LED painter drew,
    /// lit and unlit, in every direction.
    #[test]
    fn the_led_pack_paints_the_old_led() {
        let s = style();
        for dir in DIRS {
            for b in [0.0, 0.01, 0.02, 0.021, 0.4, 1.0, 3.0, -1.0] {
                let c = pos2(279.0, 82.0);
                let old = shapes(|p| legacy_led(p, c, dir, b, s.wire));
                let new = shapes(|p| {
                    paint(
                        p,
                        led(),
                        &Frame::at(c, dir),
                        State {
                            brightness: b,
                            closed: false,
                            mirrored: false,
                            led: None,
                        },
                        &s,
                    );
                });
                assert_eq!(old, new, "dir {dir:?} brightness {b}");
            }
        }
    }

    /// An LED draws in its own colour: a green one's lit symbol and glow
    /// carry no red, and the red pack's own colour is the theme red, so
    /// the red LEDs draw exactly as before.
    #[test]
    fn an_led_paints_in_its_own_colour() {
        let s = style();
        let c = pos2(279.0, 82.0);
        let paint_in = |led: Option<Color32>| {
            format!(
                "{:?}",
                shapes(|p| {
                    paint(
                        p,
                        super::led(),
                        &Frame::at(c, vec2(1.0, 0.0)),
                        State {
                            brightness: 1.0,
                            led,
                            ..State::default()
                        },
                        &s,
                    );
                })
            )
        };
        let red = paint_in(None);
        assert_eq!(paint_in(super::led_colour("generic.led-red-0603")), red);
        let green = crate::theme::led_colour(568e-9);
        let g = paint_in(Some(green));
        assert_ne!(g, red);
        let hex = |c: Color32| format!("{:?}", c.gamma_multiply(1.0));
        assert!(!g.contains(&hex(LED_RED)), "a green LED painted the stock red");
        assert!(red.contains(&hex(LED_RED)));
    }

    /// Bodies the old 555 painter drew, in several shapes.
    fn bodies() -> Vec<(Pos2, Pos2)> {
        vec![
            (pos2(10.0, 20.0), pos2(34.0, 68.0)),
            (pos2(10.0, 20.0), pos2(58.0, 44.0)),
            (pos2(5.0, 5.0), pos2(29.0, 29.0)),
            (pos2(100.5, 40.25), pos2(120.5, 100.25)),
        ]
    }

    /// Resistor, pot, capacitor and switch packs draw what the old 555
    /// painter drew for those parts (copied verbatim below).
    #[test]
    fn the_passive_and_switch_packs_paint_the_old_symbols() {
        let s = style();
        let (wire, lit) = (s.wire, s.lit);
        for (min, max) in bodies() {
            let centre = pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
            let vertical = (max.y - min.y) >= (max.x - min.x);
            let body = Frame::body(min, max, false);
            // Resistor and pot track.
            let old = shapes(|painter| {
                let (a, z) = if vertical {
                    (pos2(centre.x, min.y), pos2(centre.x, max.y))
                } else {
                    (pos2(min.x, centre.y), pos2(max.x, centre.y))
                };
                let n = 6;
                let amp = 6.0;
                let mut pts = vec![a];
                for k in 0..n {
                    let f = (k as f32 + 0.5) / n as f32;
                    let s = if k % 2 == 0 { amp } else { -amp };
                    let m = a + (z - a) * f;
                    pts.push(if vertical { m + vec2(s, 0.0) } else { m + vec2(0.0, s) });
                }
                pts.push(z);
                painter.add(Shape::line(pts, wire));
            });
            for id in ["generic.resistor", "bourns.ptv09a-b103"] {
                let new = shapes(|p| paint(p, symbol(id).unwrap(), &body, State::default(), &s));
                assert_eq!(old, new, "{id} {min:?} {max:?}");
            }
            // Capacitor.
            let old = shapes(|painter| {
                let (gap, half) = (4.0, 10.0);
                if vertical {
                    painter.line_segment([pos2(centre.x, min.y), pos2(centre.x, centre.y - gap)], wire);
                    painter.line_segment([pos2(centre.x, centre.y + gap), pos2(centre.x, max.y)], wire);
                    for dy in [-gap, gap] {
                        painter.line_segment(
                            [
                                pos2(centre.x - half, centre.y + dy),
                                pos2(centre.x + half, centre.y + dy),
                            ],
                            wire,
                        );
                    }
                } else {
                    for dx in [-gap, gap] {
                        painter.line_segment(
                            [
                                pos2(centre.x + dx, centre.y - half),
                                pos2(centre.x + dx, centre.y + half),
                            ],
                            wire,
                        );
                    }
                }
            });
            for id in ["generic.capacitor-mlcc", "generic.capacitor-tantalum"] {
                let new = shapes(|p| paint(p, symbol(id).unwrap(), &body, State::default(), &s));
                assert_eq!(old, new, "{id} {min:?} {max:?}");
            }
            // Switch, open and closed.
            for closed in [false, true] {
                let old = shapes(|painter| {
                    let (a, z) = (pos2(centre.x, min.y), pos2(centre.x, max.y));
                    painter.line_segment([a, a + vec2(0.0, 10.0)], wire);
                    painter.line_segment([z - vec2(0.0, 10.0), z], wire);
                    painter.circle_stroke(a + vec2(0.0, 12.0), 2.0, wire);
                    painter.circle_stroke(z - vec2(0.0, 12.0), 2.0, wire);
                    let x = if closed { centre.x - 4.0 } else { centre.x - 12.0 };
                    let stroke = if closed { lit } else { wire };
                    painter.line_segment([pos2(x, a.y + 8.0), pos2(x, z.y - 8.0)], stroke);
                    painter.line_segment([pos2(x, centre.y), pos2(x - 6.0, centre.y)], stroke);
                });
                let sym = symbol("generic.pushbutton").unwrap();
                let frame = Frame::for_symbol(sym, min, max, |_| None).unwrap();
                let new = shapes(|p| {
                    paint(
                        p,
                        sym,
                        &frame,
                        State {
                            brightness: 0.0,
                            closed,
                            mirrored: false,
                            led: None,
                        },
                        &s,
                    )
                });
                assert_eq!(old, new, "switch closed={closed} {min:?} {max:?}");
            }
        }
    }

    /// The diode and LED packs draw, between placed pins, what the old 555
    /// painter drew: leads, then the body.
    #[test]
    fn the_diode_and_led_packs_paint_the_old_placed_symbols() {
        let s = style();
        let wire = s.wire;
        let centre = pos2(50.0, 50.0);
        for (an, ka) in [
            (pos2(50.0, 34.0), pos2(50.0, 66.0)),
            (pos2(50.0, 66.0), pos2(50.0, 34.0)),
            (pos2(38.0, 50.0), pos2(62.0, 50.0)),
            (pos2(62.0, 50.0), pos2(38.0, 50.0)),
        ] {
            let dir = (ka - an).normalized();
            let old = shapes(|painter| {
                let side = vec2(-dir.y, dir.x);
                let (base, tip) = (centre - dir * 7.0, centre + dir * 7.0);
                painter.line_segment([an, base], wire);
                painter.line_segment([tip, ka], wire);
                painter.add(Shape::convex_polygon(
                    vec![base + side * 8.0, tip, base - side * 8.0],
                    Color32::TRANSPARENT,
                    wire,
                ));
                painter.line_segment([tip + side * 8.0, tip - side * 8.0], wire);
            });
            let new = shapes(|p| {
                paint(
                    p,
                    symbol("onsemi.1n4148").unwrap(),
                    &Frame::pins(centre, an, ka),
                    State::default(),
                    &s,
                );
            });
            assert_eq!(old, new, "diode {an:?} -> {ka:?}");
            for b in [0.0, 0.5, 1.0] {
                let old = shapes(|painter| {
                    painter.line_segment([an, centre - dir * 12.0], wire);
                    painter.line_segment([centre + dir * 12.0, ka], wire);
                    legacy_led(painter, centre, dir, b, wire);
                });
                let new = shapes(|p| {
                    let st = State {
                        brightness: b,
                        closed: false,
                        mirrored: false,
                        led: None,
                    };
                    paint(p, led(), &Frame::pins(centre, an, ka), st, &s);
                });
                assert_eq!(old, new, "led {an:?} -> {ka:?} at {b}");
            }
        }
    }

    /// Every pack with shapes has a frame the painter can build from its
    /// own anchors, and the LED colour packs share the red artwork.
    #[test]
    fn every_embedded_symbol_has_a_usable_frame() {
        for p in library().values() {
            let Some(sym) = &p.symbol else { continue };
            if sym.shapes.is_empty() {
                continue;
            }
            let [x0, y0, x1, y1] = sym.body;
            let anchor = |name: &str| {
                sym.anchors
                    .iter()
                    .find(|a| a.pin.eq_ignore_ascii_case(name) || p.pin(&a.pin).is_some_and(|q| q.name == name))
                    .map(|a| pos2(a.at[0], a.at[1]))
            };
            assert!(
                Frame::for_symbol(sym, pos2(x0, y0), pos2(x1, y1), anchor).is_some(),
                "{}",
                p.part.id
            );
        }
    }

    /// The packs no demo places yet (MOSFET, photodiode) paint from their
    /// own anchors in every orientation, and the photodiode is the diode
    /// artwork plus its light arrows.
    #[test]
    fn the_mosfet_and_photodiode_packs_paint_between_their_pins() {
        let s = style();
        let parse = |t: &str| slabvolt_parts::parse_part(t).unwrap();
        let mos = parse(include_str!("../../../parts/discretes/2n7002/part.toml"));
        let pd = parse(include_str!("../../../parts/optoelectronic/photodiode-bpw34/part.toml"));
        let centre = pos2(50.0, 50.0);
        for (a, z) in [
            (pos2(50.0, 26.0), pos2(50.0, 74.0)),
            (pos2(50.0, 74.0), pos2(50.0, 26.0)),
            (pos2(26.0, 50.0), pos2(74.0, 50.0)),
        ] {
            for p in [&mos, &pd] {
                let sym = p.symbol.as_ref().unwrap();
                let frame = Frame::pins(centre, a, z);
                let n = shapes(|pt| paint(pt, sym, &frame, State::default(), &s)).len();
                assert!(n >= 3, "{} paints {n} shapes", p.part.id);
            }
            let diode = shapes(|pt| {
                let f = Frame::pins(centre, a, z);
                paint(pt, symbol("onsemi.1n4148").unwrap(), &f, State::default(), &s);
            });
            let photo = shapes(|pt| {
                let f = Frame::pins(centre, a, z);
                paint(pt, pd.symbol.as_ref().unwrap(), &f, State::default(), &s);
            });
            assert_eq!(photo[..diode.len()], diode[..], "the BPW34 starts as the diode");
            assert!(photo.len() > diode.len(), "and adds its arrows");
        }
    }

    /// The NPN packs share one artwork between collector and emitter in every
    /// orientation: envelope, base bar and lead, the two diagonals and the
    /// emitter arrow, which sits on the emitter side.
    #[test]
    fn the_bjt_packs_paint_between_collector_and_emitter() {
        let s = style();
        let parse = |t: &str| slabvolt_parts::parse_part(t).unwrap();
        let packs = [
            parse(include_str!("../../../parts/discretes/2n3904/part.toml")),
            parse(include_str!("../../../parts/discretes/p2n2222a/part.toml")),
            parse(include_str!("../../../parts/discretes/bc547b/part.toml")),
        ];
        let centre = pos2(50.0, 50.0);
        for (c, e) in [
            (pos2(58.0, 26.0), pos2(58.0, 74.0)),
            (pos2(58.0, 74.0), pos2(58.0, 26.0)),
            (pos2(26.0, 42.0), pos2(74.0, 42.0)),
        ] {
            let frame = Frame::pins(centre, c, e);
            let draw = |p: &slabvolt_parts::PartFile| {
                shapes(|pt| paint(pt, p.symbol.as_ref().unwrap(), &frame, State::default(), &s))
            };
            let first = draw(&packs[0]);
            assert_eq!(first.len(), 6, "circle, bar, base lead, two diagonals, arrow");
            for p in &packs[1..] {
                assert_eq!(draw(p), first, "{} draws the shared NPN symbol", p.part.id);
            }
            let egui::Shape::Path(arrow) = &first[5].shape else {
                panic!("the arrow is a filled path: {:?}", first[5].shape)
            };
            let mid = arrow.points.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / arrow.points.len() as f32;
            let mid = mid.to_pos2();
            assert!(
                (mid - e).length() < (mid - c).length(),
                "the arrow is on the emitter side"
            );
        }
    }

    /// The motor pack paints its circle, M and + mark between the pins in
    /// every orientation, with the + mark nearer the + pin.
    #[test]
    fn the_motor_pack_paints_between_its_pins() {
        let s = style();
        let m = slabvolt_parts::parse_part(include_str!("../../../parts/motors/mabuchi-fa-130ra/part.toml")).unwrap();
        let sym = m.symbol.as_ref().unwrap();
        let centre = pos2(50.0, 50.0);
        for (a, z) in [
            (pos2(50.0, 26.0), pos2(50.0, 74.0)),
            (pos2(50.0, 74.0), pos2(50.0, 26.0)),
            (pos2(26.0, 50.0), pos2(74.0, 50.0)),
        ] {
            let frame = Frame::pins(centre, a, z);
            let drawn = shapes(|pt| paint(pt, sym, &frame, State::default(), &s));
            assert_eq!(drawn.len(), 6, "two leads, circle, M, and the + mark");
            let egui::Shape::LineSegment { points, .. } = &drawn[4].shape else {
                panic!("the + mark is a segment: {:?}", drawn[4].shape)
            };
            let mid = ((points[0].to_vec2() + points[1].to_vec2()) / 2.0).to_pos2();
            assert!((mid - a).length() < (mid - z).length(), "the + mark is by the + pin");
        }
    }
}
