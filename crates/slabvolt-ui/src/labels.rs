//! Schematic label placement (#201).
//!
//! Part references, values and net labels on the built-in demos are placed
//! so that no two visible labels overlap and no label overlaps a symbol
//! body or a wire. A label whose own spot is taken moves to a free spot
//! nearby and gets a thin leader line back to where it belongs. The
//! **Hide labels** view preference removes the labels and their leaders.
//! Placement is deterministic: the same drawing always gives the same
//! placement, whether or not the labels are shown.

use egui::layers::ShapeIdx;
use egui::{Pos2, Rect, Shape, Stroke, Vec2, pos2};

use crate::schematic::Fit;
use crate::wiring::Schematic;

/// Gap kept between a label and anything else, in design points.
const GAP: f32 = 0.0;
/// Candidate offsets from a label's own spot, nearest first, in design points.
const STEPS: [f32; 12] = [4.0, 8.0, 12.0, 16.0, 22.0, 28.0, 36.0, 44.0, 54.0, 64.0, 76.0, 90.0];
/// Tallest keepout row that holds a label; taller keepouts are routing blocks.
const LABEL_ROW_MAX: f32 = 16.5;
/// Width of a leader line, in design points.
const LEADER_WIDTH: f32 = 0.75;

/// One schematic label after placement, in design points.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedLabel {
    pub text: String,
    /// Where the label is drawn.
    pub rect: Rect,
    /// Where the painter put it.
    pub origin: Rect,
    /// Leader from the label back to its own spot, when it moved.
    pub leader: Option<[Pos2; 2]>,
}

impl PlacedLabel {
    pub fn moved(&self) -> bool {
        self.leader.is_some()
    }
}

fn hidden_id() -> egui::Id {
    egui::Id::NULL.with("schematic-labels-hidden")
}

/// Set whether schematic labels are hidden for the frames that follow.
pub(crate) fn set_hidden(ctx: &egui::Context, hidden: bool) {
    ctx.data_mut(|d| d.insert_temp(hidden_id(), hidden));
}

/// Whether schematic labels are hidden.
pub(crate) fn hidden(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(hidden_id()).unwrap_or(false))
}

#[cfg(test)]
pub(crate) fn record_id() -> egui::Id {
    egui::Id::NULL.with("schematic-labels-placed")
}

#[cfg(test)]
pub(crate) fn recorded(ctx: &egui::Context) -> Vec<PlacedLabel> {
    ctx.data(|d| d.get_temp::<Vec<PlacedLabel>>(record_id()).unwrap_or_default())
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.min.x < b.max.x && a.max.x > b.min.x && a.min.y < b.max.y && a.max.y > b.min.y
}

fn contains(r: Rect, p: Pos2) -> bool {
    p.x >= r.min.x && p.x <= r.max.x && p.y >= r.min.y && p.y <= r.max.y
}

fn to_rect(r: &crate::wiring::Rect) -> Rect {
    Rect::from_min_max(pos2(r.min.x, r.min.y), pos2(r.max.x, r.max.y))
}

/// Liang-Barsky: does the segment a-b touch r?
fn segment_hits_rect(a: Pos2, b: Pos2, r: Rect) -> bool {
    // A wire that only runs along a label's edge does not cross it.
    let r = r.shrink(0.25);
    if !r.is_positive() {
        return false;
    }
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-d.x, a.x - r.min.x),
        (d.x, r.max.x - a.x),
        (-d.y, a.y - r.min.y),
        (d.y, r.max.y - a.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                t0 = t0.max(t);
            } else {
                if t < t0 {
                    return false;
                }
                t1 = t1.min(t);
            }
        }
    }
    t0 <= t1
}

/// What a label must keep clear of.
#[derive(Clone, Default)]
struct Obstacles {
    rects: Vec<Rect>,
    segments: Vec<(Pos2, Pos2)>,
}

impl Obstacles {
    fn hits(&self, r: Rect) -> bool {
        let r = r.expand(GAP);
        self.rects.iter().any(|o| overlaps(*o, r)) || self.segments.iter().any(|&(a, b)| segment_hits_rect(a, b, r))
    }

    fn hit_count(&self, r: Rect) -> usize {
        let r = r.expand(GAP);
        self.rects.iter().filter(|o| overlaps(**o, r)).count()
            + self
                .segments
                .iter()
                .filter(|&&(a, b)| segment_hits_rect(a, b, r))
                .count()
    }
}

/// A label found on the painter.
struct Found {
    index: usize,
    text: String,
    rect: Rect,
}

fn collect_text(shape: &Shape, index: usize, out: &mut Vec<(usize, String, Rect)>) {
    match shape {
        Shape::Vec(v) => v.iter().for_each(|s| collect_text(s, index, out)),
        Shape::Text(_) => out.push((index, shape_text(shape), shape.visual_bounding_rect())),
        _ => {}
    }
}

fn shape_text(shape: &Shape) -> String {
    match shape {
        Shape::Text(t) => t.galley.text().to_owned(),
        _ => String::new(),
    }
}

/// Is text, drawn at rect, a part reference, value or net label of board?
fn is_label(board: &Schematic, text: &str, rect: Rect) -> bool {
    // The bench supply's own caption is part of the supply symbol.
    if text.trim().is_empty() || text == "PSU" {
        return false;
    }
    let c = rect.center();
    let in_keepout = board
        .keepouts
        .iter()
        .any(|k| k.max.y - k.min.y <= LABEL_ROW_MAX && contains(to_rect(k).expand(1.0), c));
    if in_keepout {
        return true;
    }
    // A reference or part title drawn inside its own symbol box.
    board.components.iter().any(|comp| {
        if comp.id == "psu" || comp.reference == "PSU" {
            return false;
        }
        let body = to_rect(&comp.body);
        contains(body, c) && !comp.pins.iter().any(|p| p.name == text || p.id == text)
    })
}

/// Candidate positions for a label around origin, nearest first.
fn candidates(origin: Rect) -> Vec<Rect> {
    const DIRS: [(f32, f32); 8] = [
        (0.0, -1.0),
        (0.0, 1.0),
        (1.0, 0.0),
        (-1.0, 0.0),
        (1.0, -1.0),
        (-1.0, -1.0),
        (1.0, 1.0),
        (-1.0, 1.0),
    ];
    let mut out = Vec::with_capacity(STEPS.len() * DIRS.len());
    for step in STEPS {
        for (dx, dy) in DIRS {
            out.push(origin.translate(Vec2::new(dx * step, dy * step)));
        }
    }
    out
}

/// Where the ray from rect's centre toward toward leaves rect.
fn edge_point(rect: Rect, toward: Pos2) -> Pos2 {
    let c = rect.center();
    let d = toward - c;
    let tx = if d.x.abs() > 1e-6 {
        rect.width() * 0.5 / d.x.abs()
    } else {
        f32::INFINITY
    };
    let ty = if d.y.abs() > 1e-6 {
        rect.height() * 0.5 / d.y.abs()
    } else {
        f32::INFINITY
    };
    let t = tx.min(ty).min(1.0);
    c + d * t
}

fn shift_text(shape: &mut Shape, delta: Vec2) {
    match shape {
        Shape::Vec(v) => v.iter_mut().for_each(|s| shift_text(s, delta)),
        Shape::Text(t) => t.pos += delta,
        _ => {}
    }
}

/// Place labels (in paint order). own[i] lists obstacles for label i while
/// it stays on its own spot (its own body excluded); moved labels avoid
/// every body.
fn place(labels: &[Found], own: &[Obstacles], all: &Obstacles) -> Vec<PlacedLabel> {
    let mut taken: Vec<Rect> = Vec::new();
    let mut result: Vec<Option<PlacedLabel>> = vec![None; labels.len()];
    let mut pending = Vec::new();
    for (i, l) in labels.iter().enumerate() {
        let clash = own[i].hits(l.rect) || taken.iter().any(|t| overlaps(t.expand(GAP), l.rect));
        if clash {
            pending.push(i);
        } else {
            taken.push(l.rect);
            result[i] = Some(PlacedLabel {
                text: l.text.clone(),
                rect: l.rect,
                origin: l.rect,
                leader: None,
            });
        }
    }
    for i in pending {
        let l = &labels[i];
        let free = |r: Rect, taken: &[Rect]| !all.hits(r) && !taken.iter().any(|t| overlaps(t.expand(GAP), r));
        let mut chosen = candidates(l.rect).into_iter().find(|&r| free(r, &taken));
        if chosen.is_none() {
            let mut best: Option<(usize, Rect)> = None;
            for r in candidates(l.rect) {
                let k = all.hit_count(r) + taken.iter().filter(|t| overlaps(t.expand(GAP), r)).count();
                if best.is_none_or(|(m, _)| k < m) {
                    best = Some((k, r));
                }
            }
            chosen = best.map(|(_, r)| r);
        }
        let rect = chosen.unwrap_or(l.rect);
        let moved = rect != l.rect;
        let leader = moved.then(|| {
            let from = rect.center();
            let to = l.rect.center();
            [edge_point(rect, to), edge_point(l.rect, from)]
        });
        taken.push(rect);
        result[i] = Some(PlacedLabel {
            text: l.text.clone(),
            rect,
            origin: l.rect,
            leader,
        });
    }
    result.into_iter().flatten().collect()
}

/// Place, and optionally hide, the schematic labels drawn on fit's drawing
/// since fit_canvas. Call before Fit::finish, while the drawing is still in
/// design points.
pub(crate) fn arrange(fit: &Fit, painter: &egui::Painter, board: &Schematic) {
    let hide = hidden(painter.ctx());
    let (start, layer) = fit.range_start();
    let ctx = painter.ctx();
    let entries: Vec<(usize, Shape)> = ctx.graphics(|g| {
        g.get(layer)
            .map(|list| {
                list.all_entries()
                    .enumerate()
                    .skip(start.0)
                    .map(|(i, c)| (i, c.shape.clone()))
                    .collect()
            })
            .unwrap_or_default()
    });
    let mut texts = Vec::new();
    for (i, s) in &entries {
        collect_text(s, *i, &mut texts);
    }
    let mut labels = Vec::new();
    let mut all = Obstacles::default();
    let bodies: Vec<Rect> = board.components.iter().map(|c| to_rect(&c.body)).collect();
    all.rects.extend(bodies.iter().copied());
    for net in &board.nets {
        let Some(route) = &net.route else { continue };
        for line in &route.polylines {
            for w in line.windows(2) {
                all.segments.push((pos2(w[0].x, w[0].y), pos2(w[1].x, w[1].y)));
            }
        }
    }
    // Shapes are in drawing space: design point d is at origin + d.
    let origin = fit.raw_origin().to_vec2();
    let texts: Vec<(usize, String, Rect)> = texts
        .into_iter()
        .map(|(i, t, r)| (i, t, r.translate(-origin)))
        .collect();
    for (index, text, rect) in texts {
        if is_label(board, &text, rect) {
            labels.push(Found { index, text, rect });
        } else {
            all.rects.push(rect);
        }
    }
    let own: Vec<Obstacles> = labels
        .iter()
        .map(|l| {
            let c = l.rect.center();
            let mut o = all.clone();
            // Bodies are the first bodies.len() rects; a label centred in a
            // body is that part's own text and may stay on it.
            let mut idx = 0;
            o.rects.retain(|r| {
                let keep = !(idx < bodies.len() && contains(*r, c));
                idx += 1;
                keep
            });
            o
        })
        .collect();
    let placed = place(&labels, &own, &all);

    let rule = ctx.global_style().visuals.widgets.noninteractive.bg_stroke.color;
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for (l, p) in labels.iter().zip(&placed) {
            if hide {
                list.mutate_shape(ShapeIdx(l.index), |c| c.shape = Shape::Noop);
            } else if p.rect != p.origin {
                let delta = p.rect.min - p.origin.min;
                list.mutate_shape(ShapeIdx(l.index), |c| shift_text(&mut c.shape, delta));
            }
        }
    });
    if !hide {
        for p in placed.iter().filter(|p| p.moved()) {
            if let Some([a, b]) = p.leader {
                painter.line_segment([a + origin, b + origin], Stroke::new(LEADER_WIDTH, rule));
            }
        }
    }
    #[cfg(test)]
    ctx.data_mut(|d| d.insert_temp(record_id(), placed));
    #[cfg(not(test))]
    let _ = placed;
}

#[cfg(test)]
mod tests {
    use egui::{CentralPanel, Context, Pos2, RawInput, Rect, Shape, vec2};

    use super::*;
    use crate::kind::{DemoKind, PICKER};
    use crate::meters_ui::MeterView;
    use crate::prefs::ThemeKind;
    use crate::supply::{SupplyMode, SupplyStatus};

    fn supply() -> SupplyStatus {
        SupplyStatus {
            volts: 3.3,
            amps: 4.123e-3,
            amps_avg: None,
            mode: SupplyMode::Cv,
            outside_rated: false,
        }
    }

    /// Paint the schematic of kind and return its shapes and the labels placed.
    fn frame(kind: DemoKind, hide: bool) -> (Vec<egui::epaint::ClippedShape>, Vec<PlacedLabel>) {
        let ctx = Context::default();
        crate::theme::apply(&ctx, ThemeKind::Classic);
        set_hidden(&ctx, hide);
        let position = kind.has_pot().then_some(0.37);
        let board = crate::boards::board(kind, position);
        let view = MeterView {
            arm: None,
            pending_a: None,
            meters: &[],
            readings: &[],
            bench: Default::default(),
            wires: None,
            dc: None,
            signal_flow: None,
        };
        let mut shapes = Vec::new();
        for _ in 0..4 {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 900.0))),
                time: Some(0.0),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                CentralPanel::default().show(ui, |ui| match kind {
                    DemoKind::Blink => {
                        crate::blink::show_schematic(ui, &board, 0.0, 0.0, supply(), &view);
                    }
                    DemoKind::Dimmer | DemoKind::Fade => {
                        crate::adc_pwm::show_schematic(ui, &board, 0.0, 0.0, position, supply(), &view);
                    }
                    DemoKind::ButtonPoll | DemoKind::ButtonIrq => {
                        crate::button::show_schematic(ui, &board, 0.0, 0.0, false, supply(), &view);
                    }
                    _ => {
                        let file = crate::session_sim::parsed(kind).expect("the demo file parses");
                        let led = crate::ne555::LedState {
                            duty: None,
                            instant_ma: 0.0,
                        };
                        crate::ne555::show(ui, file, &board, 0.0, 0.0, led, &[], false, supply(), &view);
                    }
                });
            });
            out.textures_delta.clear();
            shapes = out.shapes;
        }
        (shapes, recorded(&ctx))
    }

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &Shape, out: &mut Vec<String>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.min.x < b.max.x - 0.01 && a.max.x > b.min.x + 0.01 && a.min.y < b.max.y - 0.01 && a.max.y > b.min.y + 0.01
    }

    #[test]
    fn labels_do_not_overlap_on_the_built_in_demos() {
        for kind in PICKER {
            let (_, placed) = frame(kind, false);
            assert!(!placed.is_empty(), "{kind:?}: no labels found");
            let board = crate::boards::board(kind, kind.has_pot().then_some(0.37));
            for (i, a) in placed.iter().enumerate() {
                for b in &placed[i + 1..] {
                    assert!(
                        !overlaps(a.rect, b.rect),
                        "{kind:?}: labels {:?} {:?} and {:?} {:?} overlap",
                        a.text,
                        a.rect,
                        b.text,
                        b.rect
                    );
                }
                let c = a.rect.center();
                for comp in &board.components {
                    let body = to_rect(&comp.body);
                    let own = c.x >= body.min.x && c.x <= body.max.x && c.y >= body.min.y && c.y <= body.max.y;
                    assert!(
                        own || !overlaps(a.rect, body),
                        "{kind:?}: label {:?} {:?} overlaps {} body {:?}",
                        a.text,
                        a.rect,
                        comp.id,
                        body
                    );
                }
            }
        }
    }

    fn found(index: usize, text: &str, r: [f32; 4]) -> Found {
        Found {
            index,
            text: text.to_owned(),
            rect: Rect::from_min_max(Pos2::new(r[0], r[1]), Pos2::new(r[2], r[3])),
        }
    }

    #[test]
    fn a_label_on_a_taken_spot_moves_and_gets_a_leader() {
        let none = Obstacles::default();
        let labels = || {
            vec![
                found(0, "R1", [0.0, 0.0, 20.0, 8.0]),
                found(1, "330 ohm", [4.0, 2.0, 30.0, 10.0]),
            ]
        };
        let placed = place(&labels(), &[none.clone(), none.clone()], &none);
        assert_eq!(placed.len(), 2);
        assert!(!placed[0].moved(), "the first label keeps its spot");
        assert!(placed[1].moved(), "the overlapping label moves");
        assert!(placed[1].leader.is_some(), "a moved label has a leader");
        assert!(!overlaps(placed[0].rect, placed[1].rect));
        let again = place(&labels(), &[none.clone(), none.clone()], &none);
        assert_eq!(placed, again, "placement is deterministic");
    }

    #[test]
    fn hide_labels_removes_labels_and_showing_them_restores_the_placement() {
        for kind in PICKER {
            let (shown, placed) = frame(kind, false);
            let (hidden_shapes, hidden_placed) = frame(kind, true);
            let shown_texts = texts(&shown);
            let hidden_texts = texts(&hidden_shapes);
            for p in &placed {
                let before = shown_texts.iter().filter(|t| **t == p.text).count();
                let after = hidden_texts.iter().filter(|t| **t == p.text).count();
                assert!(before > 0, "{kind:?}: {} shown", p.text);
                assert!(
                    after < before,
                    "{kind:?}: {} still drawn when labels are hidden",
                    p.text
                );
            }
            assert_eq!(placed, hidden_placed, "{kind:?}: placement is the same while hidden");
            let (_, again) = frame(kind, false);
            assert_eq!(placed, again, "{kind:?}: showing labels restores the placement");
        }
    }
}
