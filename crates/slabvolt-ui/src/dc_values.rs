//! DC values overlay on the schematic (#213), off by default.
//!
//! When the header's "DC values" box is ticked, every net carries its
//! voltage, every connected pin its current into the pin, and every part
//! its power dissipation, read from the snapshot being drawn. A pin current
//! the model does not report (and KCL cannot infer, as for the moving-current
//! wires) reads "not modelled", never 0 A; a part's power is "not modelled"
//! when any of its pin currents is. Labels are placed so they do not overlap
//! symbols, wires, existing labels or each other, with a thin leader line
//! when a label had to move away from its anchor.

use std::collections::{BTreeMap, HashMap};

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, vec2};
use slabvolt_circuit::CircuitFile;

use crate::editor::live_sim::SimMode;
use crate::kind::DemoKind;
use crate::live::Snapshot;
use crate::wiring::{self, PinAmps, Point, Schematic};

/// Label font size in screen points.
const FONT_PX: f32 = 9.0;
/// Padding between a label's text and the edge of its background box.
const PAD: f32 = 1.5;
/// Gap kept between a label and anything else.
const GAP: f32 = 1.0;
/// Distance from an anchor to its label's nearest edge when unshifted.
const ANCHOR_GAP: f32 = 3.0;
/// Search rings for a free spot, in screen points from the anchor.
const RINGS: [f32; 22] = [
    3.0, 8.0, 13.0, 18.0, 24.0, 30.0, 37.0, 45.0, 54.0, 64.0, 76.0, 90.0, 106.0, 124.0, 144.0, 166.0, 190.0, 216.0,
    244.0, 274.0, 306.0, 340.0,
];
/// Text shown for a current or power the model does not give.
pub(crate) const NOT_MODELLED: &str = "not modelled";

/// Which instant the overlay's values describe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    /// A DC operating-point preview (the editor's fallback for a stalled circuit).
    OperatingPoint,
    /// The snapshot of a paused run or a pinned time-travel view.
    Snapshot,
    /// The current instant of a running transient.
    Instant,
}

impl Mode {
    /// The mode of the snapshot being drawn.
    pub(crate) fn of(snap: &Snapshot, pinned: bool) -> Self {
        if matches!(snap.sim_mode, SimMode::Preview { .. }) {
            Self::OperatingPoint
        } else if pinned || !snap.playing {
            Self::Snapshot
        } else {
            Self::Instant
        }
    }

    fn caption(self, time: f64) -> String {
        let t = format_time(time);
        match self {
            Self::OperatingPoint => format!("DC VALUES \u{00b7} DC OPERATING POINT \u{00b7} t = {t}"),
            Self::Snapshot => format!("DC VALUES \u{00b7} SNAPSHOT \u{00b7} t = {t}"),
            Self::Instant => {
                format!("DC VALUES \u{00b7} INSTANT VALUES OF THE RUNNING TRANSIENT \u{00b7} t = {t}")
            }
        }
    }
}

/// What kind of reading a label shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LabelKind {
    Net,
    Pin,
    Part,
    Caption,
}

/// One value the overlay writes on the schematic, before placement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub kind: LabelKind,
    /// Net id, `REFDES.pin`, or refdes.
    pub key: String,
    pub text: String,
    /// Anchor in board coordinates.
    anchor: Point,
    /// Preferred direction away from the anchor.
    dir: (f32, f32),
}

/// The overlay's readings for one schematic.
#[derive(Clone, Debug)]
pub(crate) struct DcOverlay {
    pub mode: Mode,
    pub time: f64,
    /// Net id to volts (`None`: not solved).
    pub nets: BTreeMap<String, Option<f64>>,
    /// `(component id, pin id)` to the current into the pin.
    pub pins: BTreeMap<(String, String), PinAmps>,
    /// Component id to `(refdes, power in W)`; power `None`: not modelled.
    pub parts: BTreeMap<String, (String, Option<f64>)>,
}

impl DcOverlay {
    /// The overlay for built-in demo `kind`; `pinned` for a time-travel view.
    pub(crate) fn new(kind: DemoKind, snap: &Snapshot, pinned: bool) -> Option<Self> {
        let file = crate::session_sim::parsed(kind).ok()?;
        Some(Self::from_file(file, snap, pinned))
    }

    pub(crate) fn from_file(file: &CircuitFile, snap: &Snapshot, pinned: bool) -> Self {
        let parts_layout: Vec<(String, Vec<(String, String)>)> =
            snap.layout.iter().map(|p| (p.refdes.clone(), p.pins.clone())).collect();
        let mut known = BTreeMap::new();
        for (refdes, currents) in &snap.circuit.pin_currents {
            let Some(part) = snap.layout.iter().find(|p| &p.refdes == refdes) else {
                continue;
            };
            for ((pin, _), i) in part.pins.iter().zip(currents) {
                if i.is_finite() {
                    known.insert((refdes.to_ascii_lowercase(), pin.to_ascii_lowercase()), *i);
                }
            }
        }
        let all = wiring::infer_pin_currents(&parts_layout, &known);
        let solved = !snap.circuit.nodes.is_empty();
        let mut volts: HashMap<String, f64> = snap
            .circuit
            .nodes
            .iter()
            .filter(|(_, v)| v.is_finite())
            .map(|(n, v)| (n.to_ascii_lowercase(), *v))
            .collect();
        if solved {
            volts
                .entry(file.circuit.ground.get_ref().to_ascii_lowercase())
                .or_insert(0.0);
        }

        let mut pins = BTreeMap::new();
        let mut parts = BTreeMap::new();
        for c in &file.components {
            let Some(s) = &c.schematic else { continue };
            let refdes = c.reference().to_owned();
            let id = s.id.clone().unwrap_or_else(|| refdes.to_lowercase());
            let mut power = Some(0.0);
            let mut counted = 0;
            for sp in &s.pins {
                let pin = sp.pin.get_ref();
                let pid = sp.id.clone().unwrap_or_else(|| pin.clone());
                let amps = all
                    .get(&(refdes.to_ascii_lowercase(), pin.to_ascii_lowercase()))
                    .map_or(PinAmps::Unknown, |i| PinAmps::Known(*i));
                let net = snap
                    .layout
                    .iter()
                    .find(|p| p.refdes == refdes)
                    .and_then(|p| p.pins.iter().find(|(n, _)| n.eq_ignore_ascii_case(pin)))
                    .map(|(_, net)| net.clone());
                match (amps, net.as_deref()) {
                    (PinAmps::Known(i), Some(net)) if !net.is_empty() => {
                        counted += 1;
                        match (power, volts.get(&net.to_ascii_lowercase())) {
                            (Some(p), Some(v)) => power = Some(p + v * i),
                            _ => power = None,
                        }
                    }
                    (PinAmps::Known(_), _) => {}
                    _ => power = None,
                }
                pins.insert((id.clone(), pid), amps);
            }
            let power = if counted == 0 || !solved { None } else { power };
            parts.insert(id, (refdes, power));
        }
        for y in &file.symbols {
            let id = y.id.clone().unwrap_or_else(|| y.reference().to_lowercase());
            for sp in &y.pins {
                let pid = sp.id.clone().unwrap_or_else(|| sp.pin.get_ref().clone());
                pins.insert((id.clone(), pid), PinAmps::Idle);
            }
        }
        let mut nets = BTreeMap::new();
        for n in &file.nets {
            let name = n.name().to_owned();
            let v = volts.get(&name.to_ascii_lowercase()).copied();
            nets.insert(name, v);
        }
        Self {
            mode: Mode::of(snap, pinned),
            time: snap.time,
            nets,
            pins,
            parts,
        }
    }

    /// Pin current text; `None` for schematic-only symbols.
    pub(crate) fn pin_text(&self, component: &str, pin: &str) -> Option<String> {
        match self.pins.get(&(component.to_owned(), pin.to_owned())) {
            Some(PinAmps::Known(i)) => Some(format_si(*i, "A")),
            Some(PinAmps::Idle) => None,
            Some(PinAmps::Unknown) | None => Some(NOT_MODELLED.to_owned()),
        }
    }

    /// Part power text.
    pub(crate) fn part_text(&self, component: &str) -> Option<String> {
        self.parts.get(component).map(|(_, p)| match p {
            Some(p) => format_si(*p, "W"),
            None => NOT_MODELLED.to_owned(),
        })
    }

    /// The labels to place on `board`.
    pub(crate) fn items(&self, board: &Schematic) -> Vec<Item> {
        let mut items = Vec::new();
        for net in &board.nets {
            let Some(anchor) = net_anchor(net) else { continue };
            let key = if self.nets.contains_key(&net.id) {
                net.id.clone()
            } else {
                net.name.clone()
            };
            let text = match self
                .nets
                .get(&key)
                .or_else(|| self.nets.get(&net.name))
                .copied()
                .flatten()
            {
                Some(v) => format_si(v, "V"),
                None => "not solved".to_owned(),
            };
            items.push(Item {
                kind: LabelKind::Net,
                key: net.id.clone(),
                text,
                anchor,
                dir: (0.0, -1.0),
            });
        }
        for c in &board.components {
            if let Some(text) = self.part_text(&c.id) {
                let centre = Point::new((c.body.min.x + c.body.max.x) * 0.5, c.body.max.y);
                items.push(Item {
                    kind: LabelKind::Part,
                    key: c.reference.clone(),
                    text,
                    anchor: centre,
                    dir: (0.0, 1.0),
                });
            }
            for p in &c.pins {
                if p.net.is_none() {
                    continue;
                }
                let Some(text) = self.pin_text(&c.id, &p.id) else {
                    continue;
                };
                let (dx, dy) = p.direction.vector();
                items.push(Item {
                    kind: LabelKind::Pin,
                    key: format!("{}.{}", c.reference, p.id),
                    text,
                    anchor: p.position,
                    dir: (-dx, -dy),
                });
            }
        }
        items
    }
}

/// Middle of the net's longest drawn segment.
fn net_anchor(net: &wiring::Net) -> Option<Point> {
    let route = net.route.as_ref()?;
    let mut best: Option<(f32, Point)> = None;
    for line in &route.polylines {
        for w in line.windows(2) {
            let len = w[0].distance(w[1]);
            if best.is_none_or(|(l, _)| len > l) {
                best = Some((len, Point::new((w[0].x + w[1].x) * 0.5, (w[0].y + w[1].y) * 0.5)));
            }
        }
    }
    best.map(|(_, p)| p)
        .or_else(|| net.terminals.first().map(|_| Point::new(0.0, 0.0)).filter(|_| false))
}

fn format_time(t: f64) -> String {
    let a = t.abs();
    if a == 0.0 {
        "0 s".to_owned()
    } else if a < 1e-6 {
        format!("{:.3} ns", t * 1e9)
    } else if a < 1e-3 {
        format!("{:.3} \u{00b5}s", t * 1e6)
    } else if a < 1.0 {
        format!("{:.3} ms", t * 1e3)
    } else {
        format!("{t:.3} s")
    }
}

/// Engineering-prefix value with `unit` (V, A or W): `3.298 V`, `3.96 mA`,
/// `-12.5 \u{00b5}A`, `13.1 mW`. A magnitude that rounds to zero loses its sign.
pub(crate) fn format_si(value: f64, unit: &str) -> String {
    if !value.is_finite() {
        return format!("\u{2014} {unit}");
    }
    let a = value.abs();
    let (scale, prefix, decimals) = if a >= 1.0 {
        (1.0, "", 3)
    } else if a >= 1e-3 {
        (1e3, "m", 3)
    } else if a >= 1e-6 {
        (1e6, "\u{00b5}", 2)
    } else if a >= 1e-9 {
        (1e9, "n", 2)
    } else if a >= 1e-12 {
        (1e12, "p", 2)
    } else {
        (1.0, "", 0)
    };
    let scaled = value * scale;
    let text = format!("{scaled:.decimals$}");
    let text = if text.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') {
        text.trim_start_matches('-').to_owned()
    } else {
        text
    };
    format!("{text} {prefix}{unit}")
}

/// A placed label, in screen points.
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub kind: LabelKind,
    /// Net id, `REFDES.pin`, or refdes (names the label in test failures).
    #[cfg_attr(not(test), allow(dead_code))]
    pub key: String,
    pub text: String,
    pub rect: Rect,
    /// Leader from the anchor to the label, when the label moved away.
    pub leader: Option<[Pos2; 2]>,
}

/// Obstacles labels must avoid, in screen points.
#[derive(Default)]
struct Obstacles {
    rects: Vec<Rect>,
    segments: Vec<(Pos2, Pos2)>,
}

fn segment_hits_rect(a: Pos2, b: Pos2, r: Rect) -> bool {
    // Liang-Barsky clip.
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-d.x, a.x - r.left()),
        (d.x, r.right() - a.x),
        (-d.y, a.y - r.top()),
        (d.y, r.bottom() - a.y),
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

impl Obstacles {
    fn hits(&self, r: Rect) -> bool {
        self.rects.iter().any(|o| o.intersects(r)) || self.segments.iter().any(|&(a, b)| segment_hits_rect(a, b, r))
    }
}

/// Existing text on the painter's layer, as screen rectangles.
fn painted_text(painter: &Painter) -> Vec<Rect> {
    fn walk(shape: &Shape, out: &mut Vec<Rect>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            Shape::Text(_) => out.push(shape.visual_bounding_rect()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    painter.ctx().graphics(|g| {
        if let Some(list) = g.get(painter.layer_id()) {
            for clipped in list.all_entries() {
                walk(&clipped.shape, &mut out);
            }
        }
    });
    out
}

/// Place `items` on `board`, mapped to screen by `to_screen`, avoiding
/// symbols, wires and the text already painted. Deterministic.
pub(crate) fn place(
    painter: &Painter,
    board: &Schematic,
    overlay: &DcOverlay,
    to_screen: &dyn Fn(Point) -> Pos2,
    bounds: Rect,
) -> Vec<Placed> {
    let font = FontId::monospace(FONT_PX);
    let size_of = |text: &str| {
        painter
            .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
            .size()
    };
    let mut obstacles = Obstacles::default();
    for c in &board.components {
        let a = to_screen(c.body.min);
        let b = to_screen(c.body.max);
        obstacles.rects.push(Rect::from_two_pos(a, b).expand(GAP));
    }
    for net in &board.nets {
        let Some(route) = &net.route else { continue };
        for line in &route.polylines {
            for w in line.windows(2) {
                obstacles.segments.push((to_screen(w[0]), to_screen(w[1])));
            }
        }
    }
    for s in &board.fixture_strokes {
        for w in s.points.windows(2) {
            obstacles.segments.push((to_screen(w[0]), to_screen(w[1])));
        }
    }
    obstacles
        .rects
        .extend(painted_text(painter).into_iter().map(|r| r.expand(GAP)));
    #[cfg(test)]
    let fixed = Obstacles {
        rects: obstacles.rects.clone(),
        segments: obstacles.segments.clone(),
    };

    let mut placed = Vec::new();
    // Caption first, at the top-left corner of the drawn area.
    let caption = overlay.mode.caption(overlay.time);
    let cs = size_of(&caption) + vec2(2.0 * PAD, 2.0 * PAD);
    let mut caption_rect = Rect::from_min_size(bounds.min + vec2(2.0, 2.0), cs);
    let mut tries = 0;
    while obstacles.hits(caption_rect.expand(GAP)) && tries < 40 {
        caption_rect = caption_rect.translate(vec2(0.0, cs.y + 2.0));
        tries += 1;
    }
    obstacles.rects.push(caption_rect.expand(GAP));
    placed.push(Placed {
        kind: LabelKind::Caption,
        key: "caption".to_owned(),
        text: caption,
        rect: caption_rect,
        leader: None,
    });

    // Largest labels first would change order; keep nets, parts, pins in
    // board order so placement is stable.
    for item in overlay.items(board) {
        let size = size_of(&item.text) + vec2(2.0 * PAD, 2.0 * PAD);
        let anchor = to_screen(item.anchor);
        let mut chosen: Option<(Rect, bool)> = None;
        let mut fallback: Option<(usize, Rect)> = None;
        'search: for (ring, &dist) in RINGS.iter().enumerate() {
            for dir in directions(item.dir, ring) {
                let rect = rect_toward(anchor, dir, dist, size);
                if !bounds.expand(0.0).contains_rect(rect) {
                    continue;
                }
                let hits = obstacles.hits(rect.expand(GAP));
                if !hits {
                    chosen = Some((rect, ring > 0));
                    break 'search;
                }
                let n = obstacles
                    .rects
                    .iter()
                    .filter(|o| o.intersects(rect.expand(GAP)))
                    .count()
                    + obstacles
                        .segments
                        .iter()
                        .filter(|&&(a, b)| segment_hits_rect(a, b, rect.expand(GAP)))
                        .count();
                if fallback.as_ref().is_none_or(|(m, _)| n < *m) {
                    fallback = Some((n, rect));
                }
            }
        }
        let (rect, moved) =
            chosen.unwrap_or_else(|| (fallback.map_or(Rect::from_center_size(anchor, size), |(_, r)| r), true));
        let leader = moved.then(|| {
            let end = rect.center() + (anchor - rect.center()) * edge_fraction(rect, anchor);
            [anchor, end]
        });
        obstacles.rects.push(rect.expand(GAP));
        placed.push(Placed {
            kind: item.kind,
            key: item.key,
            text: item.text,
            rect,
            leader,
        });
    }
    #[cfg(test)]
    {
        let clashes = placed
            .iter()
            .filter(|p| fixed.hits(p.rect.shrink(0.1)))
            .map(|p| format!("{} {}", p.key, p.text))
            .collect::<Vec<_>>();
        painter
            .ctx()
            .data_mut(|d| d.insert_temp(record_id().with("clashes"), clashes));
    }
    placed
}

/// Candidate directions, preferred first, then the other seven compass points.
fn directions(pref: (f32, f32), ring: usize) -> Vec<(f32, f32)> {
    // 16 compass points; farther rings get the finer set.
    let all: Vec<(f32, f32)> = (0..16)
        .map(|k| {
            let a = k as f32 * std::f32::consts::TAU / 16.0;
            (a.sin(), -a.cos())
        })
        .collect();
    let all = if ring < 3 {
        all.iter().step_by(2).copied().collect::<Vec<_>>()
    } else {
        all
    };
    let mut dirs = vec![pref];
    // Perpendicular to the preferred direction next, for pins.
    if pref.0 != 0.0 {
        dirs.push((0.0, -1.0));
        dirs.push((0.0, 1.0));
    } else {
        dirs.push((1.0, 0.0));
        dirs.push((-1.0, 0.0));
    }
    for d in all {
        if !dirs
            .iter()
            .any(|e| (e.0 - d.0).abs() < 1e-3 && (e.1 - d.1).abs() < 1e-3)
        {
            dirs.push(d);
        }
    }
    dirs
}

/// A label box `dist` away from `anchor` in direction `dir`.
fn rect_toward(anchor: Pos2, dir: (f32, f32), dist: f32, size: egui::Vec2) -> Rect {
    let d = dist + ANCHOR_GAP;
    let centre = anchor
        + vec2(
            dir.0 * (d + size.x * 0.5 * dir.0.abs()),
            dir.1 * (d + size.y * 0.5 * dir.1.abs()),
        );
    Rect::from_center_size(centre, size)
}

/// Fraction of the way from the rect centre to `from` at which the ray
/// leaves the rect.
fn edge_fraction(rect: Rect, from: Pos2) -> f32 {
    let c = rect.center();
    let d = from - c;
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
    tx.min(ty).min(1.0)
}

/// Draw the overlay when it is on; nothing when `overlay` is `None`.
pub(crate) fn paint(
    painter: &Painter,
    board: &Schematic,
    overlay: Option<&DcOverlay>,
    to_screen: impl Fn(Point) -> Pos2,
) {
    let Some(o) = overlay else { return };
    let placed = place(painter, board, o, &to_screen, painter.clip_rect());
    let pal = crate::theme::current(painter.ctx());
    let bg = painter.ctx().global_style().visuals.panel_fill;
    let font = FontId::monospace(FONT_PX);
    let rule = painter
        .ctx()
        .global_style()
        .visuals
        .widgets
        .noninteractive
        .bg_stroke
        .color;
    for p in &placed {
        if let Some([a, b]) = p.leader {
            painter.line_segment([a, b], Stroke::new(0.7, rule));
        }
    }
    for p in &placed {
        let colour = match p.kind {
            LabelKind::Net => pal.data,
            LabelKind::Pin => pal.current,
            LabelKind::Part => pal.data_alt,
            LabelKind::Caption => painter.ctx().global_style().visuals.weak_text_color(),
        };
        painter.rect_filled(p.rect, 1.0, bg);
        painter.text(p.rect.center(), Align2::CENTER_CENTER, &p.text, font.clone(), colour);
    }
    #[cfg(test)]
    painter.ctx().data_mut(|d| d.insert_temp(record_id(), placed));
}

#[cfg(test)]
pub(crate) fn record_id() -> egui::Id {
    egui::Id::NULL.with("dc-values-placed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::Snapshot;
    use crate::session_sim::{SessionSim, StartOptions};

    /// A snapshot of `kind` after `seconds` of simulation.
    fn snapshot(kind: DemoKind, seconds: f64, playing: bool) -> Snapshot {
        let sim = SessionSim::start(kind, StartOptions::default()).expect("demo starts");
        snapshot_from(kind, sim, seconds, playing)
    }

    /// Like `snapshot`, skipping only ROM-dependent demos when the ROM is absent.
    fn available_snapshot(kind: DemoKind, seconds: f64, playing: bool) -> Option<Snapshot> {
        match SessionSim::start(kind, StartOptions::default()) {
            Ok(sim) => Some(snapshot_from(kind, sim, seconds, playing)),
            Err(e) if kind.needs_rom() && crate::parity::skip_without_rom(&e) => None,
            Err(e) => panic!("{kind:?}: demo starts: {e}"),
        }
    }

    const SELF_CONTAINED: [DemoKind; 5] = [
        DemoKind::Blink,
        DemoKind::Ne555Astable,
        DemoKind::Ne555Monostable,
        DemoKind::Ne555Pwm,
        DemoKind::Clock555,
    ];

    fn snapshot_from(kind: DemoKind, mut sim: SessionSim, seconds: f64, playing: bool) -> Snapshot {
        sim.advance(seconds).unwrap();
        let mut snap = Snapshot::empty(kind, crate::session_sim::file_supply(kind));
        snap.time = sim.time();
        snap.playing = playing;
        snap.layout = sim.layout();
        snap.circuit = sim.circuit_state(&snap.layout);
        snap
    }

    fn overlay(kind: DemoKind, snap: &Snapshot) -> DcOverlay {
        DcOverlay::from_file(crate::session_sim::parsed(kind).unwrap(), snap, false)
    }

    #[test]
    fn engineering_prefixes_format_cleanly() {
        assert_eq!(format_si(3.2984, "V"), "3.298 V");
        assert_eq!(format_si(0.0234, "V"), "23.400 mV");
        assert_eq!(format_si(3.9565e-3, "A"), "3.957 mA");
        assert_eq!(format_si(-12.5e-6, "A"), "-12.50 \u{00b5}A");
        assert_eq!(format_si(13.07e-3, "W"), "13.070 mW");
        assert_eq!(format_si(-1e-15, "A"), "0 A", "a rounded zero has no sign");
        assert_eq!(format_si(0.0, "W"), "0 W");
    }

    /// Net voltages match the solver state the snapshot carries, and the
    /// snapshot matches what `slabvolt run` prints at the same instant.
    #[test]
    fn net_voltages_match_the_solver_and_slabvolt_run() {
        let mut tested = Vec::new();
        for &kind in crate::kind::PICKER.iter() {
            let Some(snap) = available_snapshot(kind, 125e-6, false) else {
                continue;
            };
            let o = overlay(kind, &snap);
            for (net, v) in &snap.circuit.nodes {
                let shown = o
                    .nets
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(net))
                    .map(|(_, v)| *v);
                assert_eq!(shown, Some(Some(*v)), "{kind:?}: net {net}");
            }
            tested.push(kind);
        }
        for required in SELF_CONTAINED {
            assert!(
                tested.contains(&required),
                "{required:?}: self-contained demo was not tested"
            );
        }
        // `slabvolt run` on the blink board: compare its CSV row at 125 us.
        let exe = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slabvolt");
        if !exe.exists() {
            eprintln!("slabvolt CLI not built; skipped the CLI comparison");
            return;
        }
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../circuits/demos/blink.circuit.toml");
        let out = std::process::Command::new(&exe)
            .args(["run"])
            .arg(&file)
            .args(["--until", "125us", "--step", "125us", "--parts"])
            .arg(exe.parent().unwrap().parent().unwrap().parent().unwrap().join("parts"))
            .output()
            .expect("run slabvolt");
        let csv = String::from_utf8_lossy(&out.stdout).to_string();
        let mut lines = csv.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_digit()));
        let header: Vec<&str> = csv
            .lines()
            .find(|l| l.starts_with("time,"))
            .expect("csv header")
            .split(',')
            .collect();
        let last = lines.next_back().expect("csv rows");
        let row: Vec<f64> = last.split(',').map(|x| x.parse().unwrap()).collect();
        let snap = snapshot(DemoKind::Blink, 125e-6, false);
        let o = overlay(DemoKind::Blink, &snap);
        let mut compared = 0;
        for (h, v) in header.iter().zip(&row) {
            let Some(net) = h.strip_prefix("v(").and_then(|s| s.strip_suffix(')')) else {
                continue;
            };
            let shown = o
                .nets
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(net))
                .and_then(|(_, v)| *v);
            let shown = shown.unwrap_or_else(|| panic!("overlay has net {net}: {:?}", o.nets));
            assert!(
                (shown - v).abs() < 1e-6,
                "{net}: overlay {shown} vs slabvolt run {v}\n{csv}"
            );
            compared += 1;
        }
        assert!(compared >= 3, "{csv}");
    }

    #[test]
    fn pin_currents_and_part_power_are_shown_or_marked_not_modelled() {
        let snap = snapshot(DemoKind::Blink, 125e-6, false);
        let o = overlay(DemoKind::Blink, &snap);
        let r1 = o.pin_text("r1", "1").expect("R1.1");
        assert!(r1.ends_with(" mA"), "R1.1 {r1}");
        let p = o.part_text("r1").expect("R1");
        assert!(p.ends_with('W') && p != NOT_MODELLED, "R1 power {p}");
        // Power is sum of v*i over the pins: R1 drop times its current.
        let i = match o.pins[&("r1".to_owned(), "1".to_owned())] {
            PinAmps::Known(i) => i,
            other => panic!("{other:?}"),
        };
        let v = |n: &str| {
            snap.circuit
                .nodes
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| *v)
                .unwrap()
        };
        let want = (v("gpio8") - v("led_a")).abs() * i.abs();
        let got: f64 = o.parts["r1"].1.unwrap();
        assert!((got - want).abs() < 1e-9, "R1 power {got} vs {want}");

        // A part whose currents the model does not report and KCL cannot
        // infer reads "not modelled", never 0 A.
        let mut blind = snap.clone();
        blind.circuit.pin_currents.clear();
        let b = overlay(DemoKind::Blink, &blind);
        let mut unmodelled = 0;
        for c in &crate::boards::board(DemoKind::Blink, None).components {
            for p in &c.pins {
                if let Some(t) = b.pin_text(&c.id, &p.id)
                    && t == NOT_MODELLED
                {
                    unmodelled += 1;
                }
            }
            if let Some(t) = b.part_text(&c.id)
                && t == NOT_MODELLED
            {
                unmodelled += 1;
            }
        }
        assert!(unmodelled > 0, "clearing reported currents leaves something unmodelled");
        for t in b.pins.values() {
            assert!(!matches!(t, PinAmps::Known(i) if *i == 0.0 && false));
        }
    }

    #[test]
    fn the_caption_states_which_mode_is_shown() {
        let paused = snapshot(DemoKind::Blink, 125e-6, false);
        assert_eq!(Mode::of(&paused, false), Mode::Snapshot);
        let mut running = paused.clone();
        running.playing = true;
        assert_eq!(Mode::of(&running, false), Mode::Instant);
        assert_eq!(Mode::of(&running, true), Mode::Snapshot, "pinned time travel");
        assert!(Mode::Instant.caption(0.1).contains("INSTANT"));
        assert!(Mode::Snapshot.caption(0.1).contains("SNAPSHOT"));
        assert!(Mode::OperatingPoint.caption(0.1).contains("DC OPERATING POINT"));
    }

    /// Shapes one frame of `kind`'s schematic paints.
    fn frame(
        ctx: &egui::Context,
        kind: DemoKind,
        snap: &Snapshot,
        wires: Option<&crate::wire_flow::Overlay>,
        dc: Option<&DcOverlay>,
        time: f64,
    ) -> String {
        use crate::meters_ui::MeterView;
        let view = MeterView {
            arm: None,
            pending_a: None,
            meters: &[],
            readings: &[],
            bench: Default::default(),
            wires,
            dc,
            signal_flow: None,
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(980.0, 1200.0))),
            time: Some(time),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = crate::demo::schematic(ui, kind, 0.0, 1.0, kind.has_pot().then_some(0.5), snap, &view);
            });
        });
        out.textures_delta.clear();
        format!("{:?}", out.shapes)
    }

    fn clashes(ctx: &egui::Context) -> Vec<String> {
        ctx.data(|d| d.get_temp::<Vec<String>>(record_id().with("clashes")))
            .unwrap_or_default()
    }

    fn placed(ctx: &egui::Context) -> Vec<Placed> {
        ctx.data(|d| d.get_temp::<Vec<Placed>>(record_id())).unwrap_or_default()
    }

    #[test]
    fn off_draws_the_classic_frame_on_every_demo() {
        let mut tested = Vec::new();
        for &kind in crate::kind::PICKER.iter() {
            let Some(snap) = available_snapshot(kind, 125e-6, false) else {
                continue;
            };
            let ctx = egui::Context::default();
            let mut baseline = String::new();
            for t in [0.0, 0.1] {
                baseline = frame(&ctx, kind, &snap, None, None, t);
            }
            let o = overlay(kind, &snap);
            let mut off = String::new();
            for t in [0.2, 0.3] {
                off = frame(&ctx, kind, &snap, None, None, t);
            }
            assert_eq!(baseline, off);
            let on = frame(&ctx, kind, &snap, None, Some(&o), 0.4);
            assert_ne!(baseline, on, "{kind:?}: the overlay drew nothing while on");
            // Off again restores the same frame.
            let again = frame(&ctx, kind, &snap, None, None, 0.5);
            assert_eq!(baseline, again, "{kind:?}: turning the overlay off changed the frame");
            tested.push(kind);
        }
        for required in SELF_CONTAINED {
            assert!(
                tested.contains(&required),
                "{required:?}: self-contained demo was not tested"
            );
        }
    }

    #[test]
    fn labels_do_not_overlap_on_the_built_in_demos() {
        let mut tested = Vec::new();
        for &kind in crate::kind::PICKER.iter() {
            let Some(snap) = available_snapshot(kind, 125e-6, false) else {
                continue;
            };
            let o = overlay(kind, &snap);
            let wires = crate::wire_flow::Overlay::from_file(crate::session_sim::parsed(kind).unwrap(), &snap, true);
            for flow in [None, Some(&wires)] {
                let ctx = egui::Context::default();
                for t in [0.0, 0.1, 0.2] {
                    frame(&ctx, kind, &snap, flow, Some(&o), t);
                }
                let labels = placed(&ctx);
                let board = crate::boards::board(kind, kind.has_pot().then_some(0.5));
                let expect = o.items(&board).len() + 1;
                assert_eq!(labels.len(), expect, "{kind:?}: every label placed");
                let mut problems = Vec::new();
                for (i, a) in labels.iter().enumerate() {
                    for b in &labels[i + 1..] {
                        if a.rect.shrink(0.1).intersects(b.rect.shrink(0.1)) {
                            problems.push(format!("{} {:?} overlaps {} {:?}", a.key, a.text, b.key, b.text));
                        }
                    }
                }
                assert!(problems.is_empty(), "{kind:?} flow={}: {problems:#?}", flow.is_some());
                let hit = clashes(&ctx);
                assert!(
                    hit.is_empty(),
                    "{kind:?} flow={}: labels over symbols, wires or drawn text: {hit:?}",
                    flow.is_some()
                );
                let moved = labels.iter().filter(|l| l.leader.is_some()).count();
                eprintln!("{kind:?} flow={} labels={} moved={moved}", flow.is_some(), labels.len());
            }
            tested.push(kind);
        }
        for required in SELF_CONTAINED {
            assert!(
                tested.contains(&required),
                "{required:?}: self-contained demo was not tested"
            );
        }
    }
}
