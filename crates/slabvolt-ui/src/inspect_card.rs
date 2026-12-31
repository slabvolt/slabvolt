//! Click-to-inspect part and net cards with live values (#199).
//!
//! In the run view, clicking a part on the schematic opens a small card
//! with its reference, type, value and live pin voltages and currents;
//! clicking a wire opens a net card with the net name, voltage, current
//! where known and the connected pins. The card is rebuilt from the
//! snapshot being drawn every frame, so it follows the live run and shows
//! the pinned instant in time travel. Esc or a click elsewhere closes it.
//! A pin current that is neither modelled nor fixed by KCL reads
//! "not modelled", never 0 A, as the Current flow hover text does.

use std::collections::BTreeMap;

use slabvolt_circuit::CircuitFile;

use crate::live::Snapshot;
use crate::wiring::{self, Point, Schematic};

/// What a click on the schematic landed on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A placed part or symbol, by its schematic id.
    Part(String),
    /// A net, by its id.
    Net(String),
}

/// A net's current as the net card shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NetCurrent {
    /// Every known pin carries this magnitude.
    Known(f64),
    /// Known pin currents differ (a net with branches has no single current).
    Differs,
    /// No pin current on the net is modelled or fixed by KCL.
    NotModelled,
}

/// A pin current as the card shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Current {
    /// Amps into the pin.
    Known(f64),
    /// Neither modelled nor fixed by KCL.
    NotModelled,
}

/// One pin row on a card.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PinRow {
    /// The pin name on a part card, or REF.pin on a net card.
    pub label: String,
    /// The net the pin sits on (part cards).
    pub net: String,
    pub volts: Option<f64>,
    pub amps: Current,
}

/// The contents of an inspect card.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Card {
    pub title: String,
    /// PART or NET.
    pub kind: &'static str,
    /// Type and value lines (part cards).
    pub details: Vec<String>,
    pub volts: Option<f64>,
    /// Net cards: the current through the net where it is known.
    pub amps: Option<NetCurrent>,
    pub pins: Vec<PinRow>,
}

impl Card {
    /// Every text line the card paints, for tests and accessibility.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("{} {}", self.kind, self.title)];
        out.extend(self.details.iter().cloned());
        if self.kind == "NET" {
            out.push(format!("V  {}", volts_text(self.volts)));
            if let Some(i) = self.amps {
                out.push(format!("I  {}", net_amps_text(i)));
            }
        }
        for p in &self.pins {
            if self.kind == "NET" {
                out.push(format!("{}  {}", p.label, amps_text(p.amps)));
            } else {
                out.push(format!(
                    "{}  {}  V {}  I {}",
                    p.label,
                    p.net,
                    volts_text(p.volts),
                    amps_text(p.amps)
                ));
            }
        }
        out
    }
}

pub(crate) fn volts_text(v: Option<f64>) -> String {
    v.map_or_else(|| "not solved yet".to_owned(), |v| format!("{v:.3} V"))
}

pub(crate) fn amps_text(i: Current) -> String {
    match i {
        // Below 0.5 nA the value rounds to zero: show "0 nA", never "-0 nA".
        Current::Known(i) if i.abs() < 0.5e-9 => "0 nA".to_owned(),
        Current::Known(i) => wiring::format_amps(i),
        Current::NotModelled => "not modelled".to_owned(),
    }
}

/// Net cards: the net current line.
pub(crate) fn net_amps_text(i: NetCurrent) -> String {
    match i {
        NetCurrent::Known(i) => amps_text(Current::Known(i)),
        NetCurrent::Differs => "differs by pin (see below)".to_owned(),
        NetCurrent::NotModelled => "not modelled".to_owned(),
    }
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    };
    p.distance(Point::new(a.x + t * dx, a.y + t * dy))
}

/// The part under p, else the net whose wire runs within tol of it
/// (design points), else nothing.
pub(crate) fn hit_test(board: &Schematic, p: Point, tol: f32) -> Option<Target> {
    let slack = 2.0;
    if let Some(c) = board.components.iter().find(|c| {
        p.x >= c.body.min.x - slack
            && p.x <= c.body.max.x + slack
            && p.y >= c.body.min.y - slack
            && p.y <= c.body.max.y + slack
    }) {
        return Some(Target::Part(c.id.clone()));
    }
    let mut best: Option<(f32, String)> = None;
    let mut consider = |d: f32, net: &str| {
        if d <= tol && best.as_ref().is_none_or(|(b, _)| d < *b) {
            best = Some((d, net.to_owned()));
        }
    };
    for net in &board.nets {
        if let Some(route) = &net.route {
            for poly in &route.polylines {
                for w in poly.windows(2) {
                    consider(distance_to_segment(p, w[0], w[1]), &net.id);
                }
            }
        }
    }
    for s in &board.fixture_strokes {
        if let Some(n) = s.nets.first() {
            for w in s.points.windows(2) {
                consider(distance_to_segment(p, w[0], w[1]), n);
            }
        }
    }
    best.map(|(_, n)| Target::Net(n.to_owned()))
}

/// Pin currents by lowercase (refdes, pin), reported or inferred by KCL.
fn pin_currents(snap: &Snapshot) -> BTreeMap<(String, String), f64> {
    let parts: Vec<(String, Vec<(String, String)>)> =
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
    wiring::infer_pin_currents(&parts, &known)
}

fn net_volts(file: &CircuitFile, snap: &Snapshot, net: &str) -> Option<f64> {
    if snap.circuit.nodes.is_empty() {
        return None;
    }
    let key = net.to_ascii_lowercase();
    if let Some((_, v)) = snap
        .circuit
        .nodes
        .iter()
        .find(|(n, v)| n.to_ascii_lowercase() == key && v.is_finite())
    {
        return Some(*v);
    }
    file.circuit.ground.get_ref().eq_ignore_ascii_case(net).then_some(0.0)
}

/// The part's refdes and the pin name behind a schematic (component id, pin id).
fn resolve_pin(file: &CircuitFile, t: &wiring::PinRef) -> Option<(String, String)> {
    for c in &file.components {
        let Some(s) = &c.schematic else { continue };
        let id = s.id.clone().unwrap_or_else(|| c.reference().to_lowercase());
        if id == t.component {
            let name = s
                .pins
                .iter()
                .find(|sp| sp.id.clone().unwrap_or_else(|| sp.pin.get_ref().clone()) == t.pin)
                .map_or_else(|| t.pin.clone(), |sp| sp.pin.get_ref().clone());
            return Some((c.reference().to_owned(), name));
        }
    }
    for y in &file.symbols {
        let id = y.id.clone().unwrap_or_else(|| y.reference().to_lowercase());
        if id == t.component {
            return Some((y.reference().to_owned(), t.pin.clone()));
        }
    }
    None
}

fn current_at(all: &BTreeMap<(String, String), f64>, refdes: &str, pin: &str) -> Current {
    all.get(&(refdes.to_ascii_lowercase(), pin.to_ascii_lowercase()))
        .map_or(Current::NotModelled, |i| Current::Known(*i))
}

fn value_text(name: &str, v: &slabvolt_circuit::ParamValue) -> String {
    use slabvolt_circuit::ParamValue as P;
    match v {
        P::Number(x) if matches!(name, "resistance" | "series_r" | "capacitance" | "inductance") => {
            let base = match name {
                "capacitance" => "F",
                "inductance" => "H",
                _ => "\u{03a9}",
            };
            let (scaled, prefix) = if x.abs() >= 1e6 {
                (x / 1e6, "M")
            } else if x.abs() >= 1e3 {
                (x / 1e3, "k")
            } else if x.abs() >= 1.0 || *x == 0.0 {
                (*x, "")
            } else if x.abs() >= 1e-3 {
                (x * 1e3, "m")
            } else if x.abs() >= 1e-6 {
                (x * 1e6, "\u{00b5}")
            } else if x.abs() >= 1e-9 {
                (x * 1e9, "n")
            } else {
                (x * 1e12, "p")
            };
            let num = format!("{scaled:.3}");
            let num = num.trim_end_matches('0').trim_end_matches('.');
            format!("{name} = {num} {prefix}{base}")
        }
        P::Number(x) => {
            let unit = match name {
                "resistance" | "series_r" => " \u{03a9}",
                "capacitance" => " F",
                "inductance" => " H",
                "volts" | "voltage" => " V",
                "current_limit" | "quiescent_a" => " A",
                _ => "",
            };
            format!("{name} = {x}{unit}")
        }
        P::Bool(b) => format!("{name} = {b}"),
        P::Text(t) => format!("{name} = {t}"),
        P::List(l) => format!("{name} = [{}]", l.join(", ")),
    }
}

fn schematic_id(id: Option<&String>, reference: &str) -> String {
    id.cloned().unwrap_or_else(|| reference.to_lowercase())
}

/// The card for the part or symbol with schematic id.
pub(crate) fn part_card(file: &CircuitFile, board: &Schematic, snap: &Snapshot, id: &str) -> Option<Card> {
    let comp = board.component(id)?;
    let all = pin_currents(snap);
    let component = file.components.iter().find(|c| {
        c.schematic
            .as_ref()
            .is_some_and(|s| schematic_id(s.id.as_ref(), c.reference()) == id)
    });
    let symbol = file
        .symbols
        .iter()
        .find(|y| schematic_id(y.id.as_ref(), y.reference()) == id);
    let (title, details, refdes) = if let Some(c) = component {
        let mut d = vec![format!("Type  {}", c.part_id())];
        if c.params.is_empty() {
            d.push("Value  \u{2014}".to_owned());
        } else {
            d.extend(c.params.iter().map(|(k, v)| format!("Value  {}", value_text(k, v))));
        }
        (c.reference().to_owned(), d, c.reference().to_owned())
    } else if let Some(y) = symbol {
        (
            y.reference().to_owned(),
            vec![format!("Type  {} symbol", y.kind.get_ref())],
            y.reference().to_owned(),
        )
    } else {
        (comp.reference.clone(), Vec::new(), comp.reference.clone())
    };
    let pins = comp
        .pins
        .iter()
        .map(|p| {
            let net = p.net.clone().unwrap_or_default();
            let pin_name =
                resolve_pin(file, &wiring::PinRef::new(id, &p.id)).map_or_else(|| p.name.clone(), |(_, n)| n);
            PinRow {
                label: pin_name.clone(),
                volts: if net.is_empty() {
                    None
                } else {
                    net_volts(file, snap, &net)
                },
                net,
                amps: if symbol.is_some() {
                    Current::NotModelled
                } else {
                    current_at(&all, &refdes, &pin_name)
                },
            }
        })
        .collect();
    Some(Card {
        title,
        kind: "PART",
        details,
        volts: None,
        amps: None,
        pins,
    })
}

/// The card for net id.
pub(crate) fn net_card(file: &CircuitFile, board: &Schematic, snap: &Snapshot, id: &str) -> Option<Card> {
    let net = board.net(id)?;
    let all = pin_currents(snap);
    let pins: Vec<PinRow> = net
        .terminals
        .iter()
        .filter_map(|t| {
            let (refdes, pin) = resolve_pin(file, t)?;
            let is_symbol = file.symbols.iter().any(|y| y.reference() == refdes);
            Some(PinRow {
                label: format!("{refdes}.{pin}"),
                net: net.id.clone(),
                volts: None,
                amps: if is_symbol {
                    Current::NotModelled
                } else {
                    current_at(&all, &refdes, &pin)
                },
            })
        })
        .collect();
    // The net's current where every known pin agrees on the magnitude;
    // otherwise the per-pin list carries it.
    let known: Vec<f64> = pins
        .iter()
        .filter_map(|p| match p.amps {
            Current::Known(i) => Some(i.abs()),
            Current::NotModelled => None,
        })
        .collect();
    let amps = match known.split_first() {
        None => NetCurrent::NotModelled,
        Some((first, rest)) if rest.iter().all(|i| (i - first).abs() <= 1e-9 + 0.01 * first.abs()) => {
            NetCurrent::Known(*first)
        }
        Some(_) => NetCurrent::Differs,
    };
    Some(Card {
        title: net.name.clone(),
        kind: "NET",
        details: vec![format!("Net  {}", net.id)],
        volts: net_volts(file, snap, &net.id),
        amps: Some(amps),
        pins,
    })
}

/// Screen points within which a click counts as on a wire.
const WIRE_TOL_PX: f32 = 6.0;
/// Card width (points).
const CARD_WIDTH: f32 = 270.0;

/// Where the run-view schematic landed on screen this frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CanvasMap {
    pub content: egui::Rect,
    pub drawn: egui::Rect,
    pub frame: egui::Rect,
    /// Design-space y offset the painter adds to board coordinates.
    pub dy: f32,
}

impl CanvasMap {
    fn scale(&self) -> f32 {
        if self.content.width() > 0.0 {
            self.drawn.width() / self.content.width()
        } else {
            1.0
        }
    }

    /// A board point on screen.
    #[cfg(test)]
    pub(crate) fn to_screen(self, p: Point) -> egui::Pos2 {
        let s = self.scale();
        egui::pos2(
            self.drawn.min.x + (p.x - self.content.min.x) * s,
            self.drawn.min.y + (p.y + self.dy - self.content.min.y) * s,
        )
    }

    /// A screen point in board coordinates.
    pub(crate) fn to_board(self, p: egui::Pos2) -> Point {
        let s = self.scale();
        Point::new(
            self.content.min.x + (p.x - self.drawn.min.x) / s,
            self.content.min.y + (p.y - self.drawn.min.y) / s - self.dy,
        )
    }
}

/// The open inspect card.
#[derive(Clone, Debug, Default)]
pub(crate) struct Inspect {
    pub target: Option<(crate::kind::DemoKind, Target)>,
    anchor: egui::Pos2,
    /// The card's rectangle last frame, so a click on it keeps it open.
    card_rect: Option<egui::Rect>,
}

impl Inspect {
    pub(crate) fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.target = None;
        self.card_rect = None;
    }
}

/// The y offset a demo's painter adds to board coordinates.
pub(crate) fn design_dy(kind: crate::kind::DemoKind) -> f32 {
    use crate::kind::DemoKind as K;
    match kind {
        K::Blink | K::Dimmer | K::Fade | K::ButtonPoll | K::ButtonIrq => 0.0,
        K::Ne555Astable | K::Ne555Monostable | K::Ne555Pwm | K::Clock555 | K::Open => 4.0,
    }
}

/// Handle this frame's clicks and keys for the run-view schematic, then
/// paint the open card from view_snap (the live snapshot, or the pinned
/// one in time travel). editor is true while the editor canvas is shown:
/// there clicks select for editing, so no card opens and any open card closes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_and_show(
    ui: &egui::Ui,
    state: &mut Inspect,
    kind: crate::kind::DemoKind,
    board: &Schematic,
    view_snap: &Snapshot,
    pinned: bool,
    editor: bool,
    placing_meter: bool,
    probe_clicked: bool,
) {
    let ctx = ui.ctx();
    if editor || state.target.as_ref().is_some_and(|(k, _)| *k != kind) {
        state.close();
        return;
    }
    let map = crate::schematic::last_fit(ctx).map(|f| CanvasMap {
        content: f.content,
        drawn: f.drawn,
        frame: f.frame,
        dy: design_dy(kind),
    });
    let click = ctx.input(|i| {
        i.pointer
            .button_clicked(egui::PointerButton::Primary)
            .then(|| i.pointer.interact_pos())
            .flatten()
    });
    if let Some(pos) = click {
        let on_card = state.card_rect.is_some_and(|r| r.contains(pos));
        if !on_card {
            let hit = map.filter(|m| m.frame.contains(pos)).and_then(|m| {
                let tol = WIRE_TOL_PX / m.scale().max(0.05);
                hit_test(board, m.to_board(pos), tol)
            });
            match hit {
                Some(t) if !placing_meter && !probe_clicked => {
                    state.target = Some((kind, t));
                    state.anchor = pos;
                }
                _ => state.close(),
            }
        }
    }
    let Some((_, target)) = state.target.clone() else {
        return;
    };
    let Ok(file) = crate::session_sim::parsed(kind) else {
        state.close();
        return;
    };
    let card = match &target {
        Target::Part(id) => part_card(file, board, view_snap, id),
        Target::Net(id) => net_card(file, board, view_snap, id),
    };
    let Some(card) = card else {
        state.close();
        return;
    };
    let caption = format!(
        "{} t = {:.6} s",
        if pinned {
            "PINNED"
        } else if view_snap.playing {
            "LIVE"
        } else {
            "PAUSED"
        },
        view_snap.time
    );
    state.card_rect = Some(show_card(ctx, state.anchor, &card, &caption));
}

fn show_card(ctx: &egui::Context, anchor: egui::Pos2, card: &Card, caption: &str) -> egui::Rect {
    use egui::{Color32, FontId, Stroke};
    let bg = Color32::from_rgb(0x06, 0x06, 0x08);
    let rule = crate::theme::RULE;
    let accent = Color32::from_rgb(0xff, 0x5a, 0x14);
    let text = crate::theme::CHALK;
    let dim = crate::theme::CHALK_DIM;
    let screen = ctx.content_rect();
    let mut pos = anchor + egui::vec2(14.0, 14.0);
    pos.x = pos.x.min(screen.right() - CARD_WIDTH - 8.0).max(screen.left() + 8.0);
    let lines = card.lines();
    let est_h = 40.0 + 16.0 * lines.len() as f32;
    pos.y = pos.y.min(screen.bottom() - est_h - 8.0).max(screen.top() + 8.0);
    let resp = egui::Area::new(egui::Id::unique("slabvolt-inspect-card"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(bg)
                .stroke(Stroke::new(1.0, rule))
                .corner_radius(2)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(CARD_WIDTH - 20.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let mono = |size: f32| FontId::monospace(size);
                    ui.label(
                        egui::RichText::new(format!("{}  {}", card.kind, card.title))
                            .font(mono(13.0))
                            .color(accent)
                            .strong(),
                    );
                    ui.label(egui::RichText::new(caption).font(mono(10.0)).color(dim));
                    for d in &card.details {
                        ui.label(egui::RichText::new(d).font(mono(11.0)).color(text));
                    }
                    if card.kind == "NET" {
                        ui.label(
                            egui::RichText::new(format!("V  {}", volts_text(card.volts)))
                                .font(mono(11.0))
                                .color(text),
                        );
                        if let Some(i) = card.amps {
                            ui.label(
                                egui::RichText::new(format!("I  {}", net_amps_text(i)))
                                    .font(mono(11.0))
                                    .color(text),
                            );
                        }
                        ui.label(egui::RichText::new("CONNECTED PINS").font(mono(10.0)).color(dim));
                    } else {
                        ui.label(egui::RichText::new("PINS").font(mono(10.0)).color(dim));
                    }
                    for p in &card.pins {
                        let line = if card.kind == "NET" {
                            format!("{}   I {}", p.label, amps_text(p.amps))
                        } else {
                            format!(
                                "{}  {}   V {}   I {}",
                                p.label,
                                p.net,
                                volts_text(p.volts),
                                amps_text(p.amps)
                            )
                        };
                        ui.label(egui::RichText::new(line).font(mono(11.0)).color(text));
                    }
                    ui.label(
                        egui::RichText::new("Esc or click elsewhere to close")
                            .font(mono(9.0))
                            .color(dim),
                    );
                });
        });
    let rect = resp.response.rect;
    let painter = ctx.layer_painter(resp.response.layer_id);
    crate::kit::brackets(&painter, rect, Stroke::new(2.0, Color32::WHITE), 6.0);
    rect
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards;
    use crate::kind::DemoKind;
    use crate::live::Snapshot;
    use crate::session_sim::{SessionSim, StartOptions};
    use crate::wiring::Point;

    fn blink_snapshot() -> Snapshot {
        let mut sim = SessionSim::start(DemoKind::Blink, StartOptions::default()).expect("blink needs no ROM");
        sim.advance(125e-6).unwrap();
        let mut snap = Snapshot::empty(DemoKind::Blink, crate::session_sim::file_supply(DemoKind::Blink));
        snap.time = sim.time();
        snap.playing = true;
        snap.layout = sim.layout();
        snap.circuit = sim.circuit_state(&snap.layout);
        snap
    }

    #[test]
    fn hit_testing_finds_blink_parts_and_nets() {
        let board = boards::board(DemoKind::Blink, None);
        let r1 = board.components.iter().find(|c| c.reference == "R1").expect("R1");
        let centre = Point::new(
            (r1.body.min.x + r1.body.max.x) * 0.5,
            (r1.body.min.y + r1.body.max.y) * 0.5,
        );
        assert_eq!(hit_test(&board, centre, 6.0), Some(Target::Part("r1".to_owned())));
        let d1 = board.components.iter().find(|c| c.reference == "D1").expect("D1");
        let centre = Point::new(
            (d1.body.min.x + d1.body.max.x) * 0.5,
            (d1.body.min.y + d1.body.max.y) * 0.5,
        );
        assert_eq!(hit_test(&board, centre, 6.0), Some(Target::Part(d1.id.clone())));
        // A point on the middle of a gpio8 wire segment, away from any part.
        let route = board.net("gpio8").and_then(|n| n.route.as_ref()).expect("gpio8 route");
        let poly = &route.polylines[0];
        let (a, b) = (poly[0], poly[poly.len() - 1]);
        let mid = Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5 + 2.0);
        assert_eq!(
            hit_test(&board, mid, 6.0),
            Some(Target::Net("gpio8".to_owned())),
            "mid {mid:?} poly {poly:?}"
        );
        assert_eq!(hit_test(&board, Point::new(-500.0, -500.0), 6.0), None);
    }

    #[test]
    fn blink_part_card_lists_reference_type_value_and_pin_readings() {
        let board = boards::board(DemoKind::Blink, None);
        let snap = blink_snapshot();
        let file = crate::session_sim::parsed(DemoKind::Blink).unwrap();
        let card = part_card(file, &board, &snap, "r1").expect("R1 card");
        assert_eq!(card.title, "R1");
        let text = card.lines().join("\n");
        assert!(text.contains("generic.resistor"), "{text}");
        assert!(text.contains("330"), "{text}");
        assert_eq!(card.pins.len(), 2, "{text}");
        assert!(card.pins.iter().all(|p| p.volts.is_some()), "{text}");
        assert!(card.pins.iter().all(|p| matches!(p.amps, Current::Known(_))), "{text}");
        assert!(!text.contains("not modelled"), "{text}");
    }

    #[test]
    fn unmodelled_pin_currents_read_not_modelled_never_zero() {
        let board = boards::board(DemoKind::Blink, None);
        let mut snap = blink_snapshot();
        // Drop every reported current and make KCL unable to infer: no pins at all known.
        snap.circuit.pin_currents.clear();
        snap.layout.clear();
        let file = crate::session_sim::parsed(DemoKind::Blink).unwrap();
        let card = part_card(file, &board, &snap, "d1").expect("D1 card");
        assert!(card.pins.iter().all(|p| p.amps == Current::NotModelled));
        let text = card.lines().join("\n");
        assert!(text.contains("not modelled"), "{text}");
        assert!(!text.contains("0 nA") && !text.contains("0 A"), "{text}");
    }

    #[test]
    fn blink_net_card_lists_name_voltage_and_connected_pins() {
        let board = boards::board(DemoKind::Blink, None);
        let snap = blink_snapshot();
        let file = crate::session_sim::parsed(DemoKind::Blink).unwrap();
        let card = net_card(file, &board, &snap, "led_a").expect("led_a card");
        assert_eq!(card.title, "LED anode");
        assert!(card.volts.is_some());
        let pins: Vec<String> = card.pins.iter().map(|p| p.label.clone()).collect();
        assert!(pins.iter().any(|p| p == "R1.2"), "{pins:?}");
        assert!(pins.iter().any(|p| p == "D1.A"), "{pins:?}");
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::boards;
    use crate::demo::SlabvoltDemo;
    use crate::kind::DemoKind;
    use egui::{Context, Pos2, Rect, vec2};

    fn painted(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    struct Harness {
        app: SlabvoltDemo,
        ctx: Context,
        t: f64,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                app: SlabvoltDemo::new(),
                ctx: Context::default(),
                t: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<String> {
            self.t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted(&out.shapes)
        }

        fn settle(&mut self) {
            for _ in 0..4 {
                self.frame(Vec::new());
            }
        }

        fn click(&mut self, pos: Pos2) -> Vec<String> {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(pos), button(true)]);
            self.frame(vec![egui::Event::PointerMoved(pos), button(false)]);
            self.frame(Vec::new())
        }

        fn map(&self) -> CanvasMap {
            let f = crate::schematic::last_fit(&self.ctx).expect("a fitted schematic");
            CanvasMap {
                content: f.content,
                drawn: f.drawn,
                frame: f.frame,
                dy: design_dy(self.app.kind_for_test()),
            }
        }

        fn part_centre(&self, reference: &str) -> Pos2 {
            let board = boards::board(DemoKind::Blink, None);
            let c = board
                .components
                .iter()
                .find(|c| c.reference == reference)
                .expect("part");
            self.map().to_screen(Point::new(
                (c.body.min.x + c.body.max.x) * 0.5,
                (c.body.min.y + c.body.max.y) * 0.5,
            ))
        }
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn card_lines(text: &[String]) -> Vec<String> {
        text.iter()
            .filter(|s| s.starts_with("PART ") || s.starts_with("NET "))
            .cloned()
            .collect()
    }

    #[test]
    fn clicking_a_blink_part_opens_a_live_card_that_updates_and_esc_closes_it() {
        let mut h = Harness::new();
        h.settle();
        let started = std::time::Instant::now();
        while h.app.session_snapshot_time() < 0.05 {
            h.frame(Vec::new());
            assert!(started.elapsed().as_secs() < 30, "simulation did not start");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pos = h.part_centre("R1");
        let text = h.click(pos);
        assert_eq!(card_lines(&text), vec!["PART  R1".to_owned()], "{text:?}");
        assert!(text.iter().any(|s| s.contains("generic.resistor")), "{text:?}");
        assert!(text.iter().any(|s| s.starts_with("LIVE t = ")), "{text:?}");
        let pin_lines = |t: &[String]| -> Vec<String> {
            t.iter()
                .filter(|s| s.contains("V ") && s.contains("I "))
                .cloned()
                .collect()
        };
        let before = pin_lines(&text);
        assert_eq!(before.len(), 2, "{text:?}");
        // The card follows the running simulation: R1's pin voltages change
        // between the LED being on and off within one blink period.
        let mut changed = false;
        while started.elapsed().as_secs() < 30 {
            let t = h.frame(Vec::new());
            if pin_lines(&t) != before {
                changed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(changed, "card values did not update while running: {before:?}");
        let t = h.frame(vec![key(egui::Key::Escape)]);
        let t = if card_lines(&t).is_empty() {
            t
        } else {
            h.frame(Vec::new())
        };
        assert!(card_lines(&t).is_empty(), "Esc did not close the card: {t:?}");
    }

    #[test]
    fn clicking_a_blink_wire_opens_a_net_card_and_a_click_elsewhere_closes_it() {
        let mut h = Harness::new();
        h.settle();
        let board = boards::board(DemoKind::Blink, None);
        let route = board.net("led_a").and_then(|n| n.route.as_ref()).expect("route");
        let poly = &route.polylines[0];
        let (a, b) = (poly[0], poly[poly.len() - 1]);
        let mid = h.map().to_screen(Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5));
        let text = h.click(mid);
        assert_eq!(card_lines(&text), vec!["NET  LED anode".to_owned()], "{text:?}");
        assert!(text.iter().any(|s| s == "CONNECTED PINS"), "{text:?}");
        assert!(text.iter().any(|s| s.starts_with("R1.2")), "{text:?}");
        assert!(text.iter().any(|s| s.starts_with("D1.A")), "{text:?}");
        assert!(text.iter().any(|s| s.starts_with("V  ")), "{text:?}");
        // Click on empty space inside the schematic frame closes it.
        let empty = h.map().frame.left_top() + vec2(3.0, 3.0);
        let text = h.click(empty);
        assert!(card_lines(&text).is_empty(), "{text:?}");
    }

    #[test]
    fn a_pinned_time_travel_view_shows_the_pinned_instant_on_the_card() {
        let mut h = Harness::new();
        h.settle();
        let started = std::time::Instant::now();
        while h.app.snapshot_count() < 3 {
            h.frame(Vec::new());
            assert!(started.elapsed().as_secs() < 30, "no snapshots taken");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.app.pin_latest_for_test();
        h.frame(Vec::new());
        let at = h.app.pinned_time_for_test().expect("pinned");
        let pos = h.part_centre("D1");
        h.click(pos);
        let mut text = Vec::new();
        for _ in 0..5 {
            text = h.frame(Vec::new());
        }
        assert_eq!(card_lines(&text), vec!["PART  D1".to_owned()], "{text:?}");
        let want = format!("PINNED t = {at:.6} s");
        assert!(text.contains(&want), "want {want}: {text:?}");
        assert!(h.app.pinned_time_for_test().is_some(), "opening the card keeps the pin");
        // Esc closes the card first and leaves the pinned view alone.
        h.frame(vec![key(egui::Key::Escape)]);
        let text = h.frame(Vec::new());
        assert!(card_lines(&text).is_empty(), "{text:?}");
        assert!(
            h.app.pinned_time_for_test().is_some(),
            "Esc closed the card, not the pin"
        );
    }

    #[test]
    fn clicking_in_the_editor_selects_for_editing_and_opens_no_card() {
        let mut h = Harness::new();
        h.settle();
        h.app.open_editor_for_test();
        h.settle();
        // Click where R1/D1/U1 sits on the editor canvas; a click there must
        // select for editing, not open an inspect card.
        let (origin, scale) = crate::editor::ui::last_editor_transform(&h.ctx).expect("editor transform");
        let board = boards::board(DemoKind::Blink, None);
        let mut selected = Vec::new();
        let mut text = Vec::new();
        for reference in ["R1", "D1", "U1"] {
            let c = board
                .components
                .iter()
                .find(|c| c.reference == reference)
                .expect("part");
            let cx = (c.body.min.x + c.body.max.x) * 0.5;
            let cy = (c.body.min.y + c.body.max.y) * 0.5;
            let pos = egui::pos2(origin.x + cx * scale, origin.y + cy * scale);
            text = h.click(pos);
            selected = h.app.editor_selection_for_test();
            if !selected.is_empty() {
                break;
            }
        }
        assert!(!selected.is_empty(), "editor click did not select a part");
        assert!(card_lines(&text).is_empty(), "editor click opened a card: {text:?}");
        assert!(!h.app.inspect_open_for_test());
    }

    #[test]
    fn clicking_a_part_on_a_555_board_opens_its_card() {
        let mut h = Harness::new();
        h.app.select_for_test(DemoKind::Ne555Astable);
        h.settle();
        let board = boards::board(DemoKind::Ne555Astable, None);
        let c = board.components.iter().find(|c| c.reference == "R2").expect("R2");
        let pos = h.map().to_screen(Point::new(
            (c.body.min.x + c.body.max.x) * 0.5,
            (c.body.min.y + c.body.max.y) * 0.5,
        ));
        let text = h.click(pos);
        assert_eq!(card_lines(&text), vec!["PART  R2".to_owned()], "{text:?}");
        assert!(text.iter().any(|s| s.contains("resistance = 10 k")), "{text:?}");
    }
}
