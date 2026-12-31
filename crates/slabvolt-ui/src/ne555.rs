//! The 555 demos' schematic painter: every part of the routed file
//! schematic drawn from its body and pins (no part is looked up by a fixed
//! id, so a file without one still paints), the label rows from the file's
//! label keepouts, and the LED lit with the output.

use egui::{Align2, FontId, Pos2, RichText, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use slabvolt_circuit::CircuitFile;

use crate::meters::ProbeRef;
use crate::meters_ui::{MeterView, ProbePoint, SchematicHit, meter_layer};
use crate::pack_symbol::{self, Frame, State};
use crate::schematic::draw_psu;
use crate::schematic::fit_canvas;
use crate::supply::{self, SupplyStatus};
use crate::wiring::{self, Component, Direction, Point};

/// What a body draws as: the class of its part's pack symbol
/// (`[symbol] class` in `part.toml`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Symbol {
    /// A labelled box (timer, MCU, regulator, ...): the pack's `title`
    /// under the reference, the placed pins' names inside.
    Box,
    Resistor,
    Pot,
    Capacitor,
    Inductor,
    Led,
    Diode,
    /// An n- or p-channel MOSFET, drawn from its pins like the diode.
    Mos,
    /// An NPN or PNP bipolar transistor, drawn from its pins like the MOSFET.
    Bjt,
    /// A brushed DC motor, drawn from its pins.
    Motor,
    /// A photodiode: the diode with its light arrows.
    Photodiode,
    Switch,
    Supply,
    Ground,
    Power,
    /// A part with no pack symbol (or a class this painter does not
    /// know): drawn as an untitled box so the file still paints.
    Unknown,
}

/// The file component drawn as `comp`.
pub(crate) fn placed<'a>(file: &'a CircuitFile, comp: &Component) -> Option<&'a slabvolt_circuit::ComponentEntry> {
    file.components.iter().find(|c| {
        c.schematic
            .as_ref()
            .and_then(|s| s.id.clone())
            .unwrap_or_else(|| c.reference().to_lowercase())
            == comp.id
    })
}

/// The pack symbol of the part drawn as `comp`.
fn pack_of(file: &CircuitFile, comp: &Component) -> Option<&'static slabvolt_parts::Symbol> {
    pack_symbol::symbol(placed(file, comp)?.part_id())
}

/// The symbol for a component of `file` drawn as `id` (a symbol table's
/// ground is [`Symbol::Ground`]).
pub(crate) fn symbol_of(file: &CircuitFile, comp: &Component) -> Symbol {
    if placed(file, comp).is_none() {
        return match file.symbols.iter().find(|y| y.reference() == comp.reference) {
            Some(y) if y.kind.get_ref() == "power" => Symbol::Power,
            Some(_) => Symbol::Ground,
            None => Symbol::Unknown,
        };
    }
    class_symbol(pack_of(file, comp).map(|s| s.class.as_str()))
}

/// The symbol a pack `class` draws as.
fn class_symbol(class: Option<&str>) -> Symbol {
    match class {
        Some("box") => Symbol::Box,
        Some("resistor") => Symbol::Resistor,
        Some("potentiometer") => Symbol::Pot,
        Some("capacitor") => Symbol::Capacitor,
        Some("inductor") => Symbol::Inductor,
        Some("led") => Symbol::Led,
        Some("diode") => Symbol::Diode,
        Some("nmos" | "pmos") => Symbol::Mos,
        Some("npn" | "pnp") => Symbol::Bjt,
        Some("motor") => Symbol::Motor,
        Some("photodiode") => Symbol::Photodiode,
        Some("switch") => Symbol::Switch,
        Some("supply") => Symbol::Supply,
        Some("ground") => Symbol::Ground,
        Some("power") => Symbol::Power,
        _ => Symbol::Unknown,
    }
}

/// The subtitle a box prints under its reference (the pack's `title`).
pub(crate) fn box_title(file: &CircuitFile, comp: &Component) -> &'static str {
    pack_of(file, comp).and_then(|s| s.title.as_deref()).unwrap_or("")
}

/// Draw a 555 board; `board` is the routed schematic of `file`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut Ui,
    file: &CircuitFile,
    board: &wiring::Schematic,
    current_ma: f64,
    brightness: f32,
    led: LedState,
    glows: &[(String, f64)],
    closed: bool,
    supply: SupplyStatus,
    meters: &MeterView<'_>,
) -> SchematicHit {
    let mut hit = SchematicHit::default();
    let switch = board
        .components
        .iter()
        .find(|c| symbol_of(file, c) == Symbol::Switch)
        .map(|c| c.reference.clone());
    crate::kit::framed(ui, |ui| {
        crate::wire_flow::title(ui, meters.wires);
        crate::signal_flow::schematic_overlay::title_legend(ui, meters.signal_flow);
        let (probe, pressed) = draw(ui, file, board, brightness, glows, closed, supply, meters);
        hit.probe = probe;
        hit.button = pressed;
        ui.horizontal(|ui| {
            ui.label(RichText::new(led_label(led, load_noun(file))).strong());
            ui.separator();
            let current = if current_ma.abs() < 0.005 { 0.0 } else { current_ma };
            ui.monospace(format!("{current:.2} mA avg"));
            if let Some(sw) = &switch {
                ui.separator();
                ui.label(if closed {
                    format!("{sw} held")
                } else {
                    format!("Hold {sw} to trigger")
                });
            }
        });
    });
    hit
}

/// What the LED is doing, from the simulation: its measured on-time for a
/// switching output, otherwise whether it conducts now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LedState {
    /// Measured PWM duty (%), when the output switches.
    pub duty: Option<f64>,
    /// Instantaneous LED current (mA).
    pub instant_ma: f64,
}

/// The footer's load label: the duty when the output switches (the same
/// number as the PWM readout), else on/off, for `load` (the part the file's
/// load-current probe measures: "LED", "Motor", see [`load_noun`]). Never
/// the averaged current scaled to a fake brightness.
pub(crate) fn led_label(led: LedState, load: &str) -> String {
    match led.duty {
        Some(d) => format!("{load} on {d:.1}% of the time"),
        None if led.instant_ma.abs() > 0.05 => format!("{load} on"),
        None => format!("{load} off"),
    }
}

/// The probe names a file's load current may go by.
pub(crate) const LOAD_PROBES: [&str; 2] = ["LED current", "Load current"];

/// What `file`'s load-current probe measures, as the header names it: the
/// probed part itself when it is an LED or a motor, else (a series
/// resistor) the LED or motor on a net it shares, else "Load". A file
/// without the probe is a hand-wired LED demo.
pub(crate) fn load_noun(file: &CircuitFile) -> &'static str {
    load_noun_by(file, |id| pack_symbol::symbol(id).map(|s| s.class.as_str()))
}

/// [`load_noun`] with each part id's symbol class from `class`.
fn load_noun_by<'a>(file: &CircuitFile, class: impl Fn(&str) -> Option<&'a str>) -> &'static str {
    let Some(signal) = file
        .probes
        .iter()
        .find(|p| LOAD_PROBES.contains(&p.name()))
        .map(|p| p.signal().trim())
    else {
        return "LED";
    };
    let Some(inner) = signal.strip_prefix("i(").and_then(|s| s.strip_suffix(')')) else {
        return "Load";
    };
    let probed = inner.split('.').next().unwrap_or(inner);
    let noun = |reference: &str| {
        let c = file.components.iter().find(|c| c.reference() == reference)?;
        match class(c.part_id())? {
            "led" => Some("LED"),
            "motor" => Some("Motor"),
            _ => None,
        }
    };
    if let Some(n) = noun(probed) {
        return n;
    }
    let on = |pin: &str| pin.split('.').next() == Some(probed);
    file.nets
        .iter()
        .filter(|net| net.pins.iter().any(|p| on(p.get_ref())))
        .flat_map(|net| net.pins.iter())
        .filter_map(|p| p.get_ref().split('.').next())
        .filter(|r| *r != probed)
        .find_map(noun)
        .unwrap_or("Load")
}

/// The hit target of switch `reference` on a 555 board.
pub(crate) fn switch_id(reference: &str) -> egui::Id {
    egui::Id::NULL.with(("ne555-switch", reference))
}

/// A meter probe point: one per routed pin, on its net's solver node (the
/// ground net is node `0`, as on the other demos).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Probe {
    pub id: String,
    pub node: String,
    pub label: String,
    pub at: Point,
}

/// The probe points of `board` (the routed schematic of `file`), in net order.
pub(crate) fn probe_points(file: &CircuitFile, board: &wiring::Schematic) -> Vec<Probe> {
    let ground = file.circuit.ground.get_ref().as_str();
    let mut out = Vec::new();
    for net in &board.nets {
        let node = if net.kind == wiring::NetKind::Ground || net.id.eq_ignore_ascii_case(ground) {
            "0".to_owned()
        } else {
            net.id.clone()
        };
        for t in &net.terminals {
            let Some(c) = board.component(&t.component) else {
                continue;
            };
            let Some(p) = c.pins.iter().find(|p| p.id == t.pin) else {
                continue;
            };
            out.push(Probe {
                id: format!("{}.{}", c.id, p.id),
                node: node.clone(),
                label: format!("{} {} \u{00b7} {}", c.reference, p.name, net.name),
                at: p.position,
            });
        }
    }
    out
}

fn draw(
    ui: &mut Ui,
    file: &CircuitFile,
    board: &wiring::Schematic,
    brightness: f32,
    glows: &[(String, f64)],
    closed: bool,
    supply: SupplyStatus,
    meters: &MeterView<'_>,
) -> (Option<ProbeRef>, bool) {
    let extent = board
        .components
        .iter()
        .fold((0.0f32, 0.0f32), |(w, h), c| (w.max(c.body.max.x), h.max(c.body.max.y)));
    let (response, painter, fit) = fit_canvas(ui, file.circuit.name.as_str(), vec2(extent.0 + 20.0, extent.1 + 40.0));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, file.circuit.name.as_str()));
    // Drawn at design size, then scaled to fit the panel (`fit_canvas`).
    let pt = |p: Point| fit.raw(p.x, p.y + 4.0);
    let xy = |x: f32, y: f32| fit.raw(x, y + 4.0);
    let mut switches: Vec<(&str, egui::Rect)> = Vec::new();
    let text = crate::canvas_theme::label(ui.ctx(), ui.visuals().text_color());
    let muted = crate::canvas_theme::muted(ui.ctx(), ui.visuals().weak_text_color());
    let pal = crate::theme::current(ui.ctx());
    let wire = Stroke::new(
        crate::canvas_theme::wire_width(ui.ctx(), 1.7),
        crate::canvas_theme::wire(ui.ctx(), pal.wire.unwrap_or(muted)),
    );
    let on = brightness > 0.02;
    let lit = Stroke::new(
        crate::canvas_theme::live_width(ui.ctx(), 2.0),
        crate::canvas_theme::live(ui.ctx(), pal.data),
    );
    let style = pack_symbol::Style { wire, lit, muted, text };

    // Nets: the supply rail teal, the output path teal while the LED is lit.
    for net in &board.nets {
        let Some(route) = &net.route else { continue };
        let stroke = match net.id.as_str() {
            "vcc" => lit,
            "out" | "led_a" if on => lit,
            _ => wire,
        };
        for poly in &route.polylines {
            for piece in wiring::poly_with_hops(poly, &route.hops) {
                if piece.len() >= 2 {
                    painter.add(Shape::line(piece.iter().map(|p| pt(*p)).collect(), stroke));
                }
            }
        }
        for j in &route.junctions {
            painter.circle_filled(
                pt(*j),
                3.0,
                if stroke == lit {
                    crate::canvas_theme::live(ui.ctx(), pal.data)
                } else {
                    crate::canvas_theme::wire(ui.ctx(), pal.wire.unwrap_or(muted))
                },
            );
        }
    }

    for comp in &board.components {
        let b = comp.body;
        let (min, max) = (pt(b.min), pt(b.max));
        let centre = pos2((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);

        let symbol = symbol_of(file, comp);
        let pack = pack_of(file, comp);
        let paint_pack = |frame: &Frame, state: State| {
            if let Some(sym) = pack {
                pack_symbol::paint(&painter, sym, frame, state, &style);
            }
        };
        match symbol {
            Symbol::Box | Symbol::Unknown => {
                painter.rect_stroke(egui::Rect::from_min_max(min, max), 4.0, wire, StrokeKind::Inside);
                painter.text(
                    centre - vec2(0.0, 8.0),
                    Align2::CENTER_CENTER,
                    &comp.reference,
                    FontId::monospace(13.0),
                    text,
                );
                // A regulator's pack has an empty title: its body is short
                // and its GND pin label sits where a subtitle would.
                painter.text(
                    centre + vec2(0.0, 8.0),
                    Align2::CENTER_CENTER,
                    box_title(file, comp),
                    FontId::monospace(12.0),
                    muted,
                );
                for p in &comp.pins {
                    let (off, align) = match p.direction {
                        Direction::West => (vec2(5.0, 0.0), Align2::LEFT_CENTER),
                        Direction::East => (vec2(-5.0, 0.0), Align2::RIGHT_CENTER),
                        Direction::North => (vec2(0.0, 8.0), Align2::CENTER_CENTER),
                        Direction::South => (vec2(0.0, -8.0), Align2::CENTER_CENTER),
                    };
                    painter.text(pt(p.position) + off, align, &p.name, FontId::monospace(10.0), muted);
                }
            }
            Symbol::Resistor | Symbol::Pot | Symbol::Capacitor | Symbol::Inductor => {
                paint_pack(&Frame::body(min, max, false), State::default());
                if let Some(w) = comp
                    .pins
                    .iter()
                    .find(|p| p.id == "wiper")
                    .filter(|_| symbol == Symbol::Pot)
                {
                    // The wiper arrow points at the track from the slider.
                    let amp = pack.and_then(pack_symbol::zigzag_amplitude).unwrap_or(6.0);
                    let tip = pos2(centre.x + amp + 2.0, pt(w.position).y);
                    painter.line_segment([pt(w.position), tip], wire);
                    painter.add(Shape::line(
                        vec![tip + vec2(6.0, -4.0), tip, tip + vec2(6.0, 4.0)],
                        wire,
                    ));
                }
            }
            Symbol::Led | Symbol::Diode | Symbol::Mos | Symbol::Bjt | Symbol::Motor | Symbol::Photodiode => {
                // Along the pack's axis (anode to cathode, drain to source,
                // collector to emitter),
                // from the placed pins.
                let pin = |name: &str| {
                    comp.pins
                        .iter()
                        .find(|p| p.name == name || p.id == name)
                        .map(|p| pt(p.position))
                };
                let Some(frame) = pack.and_then(|sym| Frame::for_symbol(sym, min, max, pin)) else {
                    continue;
                };
                // An LED shows its own colour (its pack's wavelength) and
                // glows by its own current when the snapshot has it.
                let (brightness, led) = if symbol == Symbol::Led {
                    let own = glows
                        .iter()
                        .find(|(r, _)| *r == comp.reference)
                        .map_or(brightness, |(_, ma)| crate::demo::brightness(*ma));
                    (
                        own,
                        placed(file, comp).and_then(|e| pack_symbol::led_colour(e.part_id())),
                    )
                } else {
                    (brightness, None)
                };
                paint_pack(
                    &frame,
                    State {
                        brightness,
                        closed: false,
                        mirrored: false,
                        led,
                    },
                );
            }
            Symbol::Switch => {
                switches.push((comp.reference.as_str(), egui::Rect::from_min_max(min, max)));
                if let Some(frame) = pack.and_then(|sym| Frame::for_symbol(sym, min, max, |_| None)) {
                    paint_pack(
                        &frame,
                        State {
                            brightness: 0.0,
                            closed,
                            mirrored: false,
                            led: None,
                        },
                    );
                }
            }
            Symbol::Supply => {
                let _ = draw_psu(
                    &painter,
                    min,
                    supply.volts,
                    supply.display_amps(),
                    supply.mode != supply::SupplyMode::Off,
                    supply::mode_label(supply.mode),
                    false,
                    muted,
                );
            }
            Symbol::Ground => {
                // The ground mark (`parts/symbols/ground/symbol.toml`).
                crate::schematic::draw_ground(&painter, None, Frame::boxed(min, max), wire);
            }
            Symbol::Power => {
                // Power rail symbol: vertical stem + horizontal bar + upright net/ref label.
                let bar_y = min.y + (max.y - min.y) * 0.45;
                painter.line_segment([pos2(centre.x, max.y), pos2(centre.x, bar_y)], wire);
                painter.line_segment([pos2(min.x + 2.0, bar_y), pos2(max.x - 2.0, bar_y)], lit);
                let label = file
                    .symbols
                    .iter()
                    .find(|y| y.reference() == comp.reference)
                    .and_then(|y| y.net.as_deref())
                    .unwrap_or(&comp.reference);
                painter.text(
                    pos2(centre.x, bar_y - 3.0),
                    Align2::CENTER_BOTTOM,
                    label.to_uppercase(),
                    FontId::monospace(10.0),
                    text,
                );
            }
        }
    }

    // Label rows: the file's short keepouts carry the text drawn in them.
    for k in &file.schematic.keepouts {
        if k.rect[3] - k.rect[1] > 16.0 {
            continue;
        }
        let Some(note) = k.note.as_deref() else { continue };
        let is_ref = board.components.iter().any(|c| c.reference == note);
        painter.text(
            xy((k.rect[0] + k.rect[2]) * 0.5, (k.rect[1] + k.rect[3]) * 0.5),
            Align2::CENTER_CENTER,
            note,
            FontId::monospace(12.0),
            if is_ref { text } else { muted },
        );
    }
    let probes = probe_points(file, board);
    let points: Vec<ProbePoint<'_>> = probes
        .iter()
        .map(|p| ProbePoint {
            id: &p.id,
            node: &p.node,
            label: &p.label,
            xy: (p.at.x, p.at.y),
        })
        .collect();
    // Scale the drawing into place; the switch targets and meters use screen points.
    crate::labels::arrange(&fit, &painter, board);
    fit.finish(&painter);
    let painter = fit.painter();
    let xy = |x: f32, y: f32| fit.screen(x, y + 4.0);
    let mut pressed = false;
    for (reference, body) in switches {
        let r = ui
            .interact(
                fit.screen_rect(body).expand(6.0),
                switch_id(reference),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("{reference} \u{00b7} hold to press"));
        pressed |= r.is_pointer_button_down_on();
    }
    let _: Pos2 = xy(0.0, 0.0);
    crate::wire_flow::paint(ui, &painter, file.circuit.name.as_str(), board, meters.wires, |p| {
        fit.screen(p.x, p.y + 4.0)
    });
    let _ = crate::signal_flow::schematic_overlay::paint(
        ui,
        &painter,
        file.circuit.name.as_str(),
        board,
        meters.signal_flow,
        |p| fit.screen(p.x, p.y + 4.0),
    );
    crate::dc_values::paint(&painter, board, meters.dc, |p| fit.screen(p.x, p.y + 4.0));
    (meter_layer(ui, xy, &painter, &points, meters, muted), pressed)
}

#[cfg(test)]
mod tests {
    use super::probe_points;
    use crate::kind::DemoKind;
    use crate::session_sim::{SessionSim, StartOptions};
    use slabvolt_instruments::{Multimeter, Reading};

    /// SW1 on the monostable board is a hold-to-press target: a press on it
    /// reports the button down (the worker then closes the switch), a
    /// release lets it go.
    #[test]
    fn the_monostable_switch_takes_a_press() {
        use crate::meters_ui::{MeterView, SchematicHit};
        use crate::supply::SupplyStatus;
        use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};

        let kind = DemoKind::Ne555Monostable;
        let file = crate::session_sim::parsed(kind).unwrap();
        let board = crate::boards::board(kind, None);
        let switch = board
            .components
            .iter()
            .find(|c| super::symbol_of(file, c) == super::Symbol::Switch)
            .expect("the monostable has a switch");
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 900.0));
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
        let led = super::LedState {
            duty: None,
            instant_ma: 0.0,
        };
        let frame = |events: Vec<Event>| {
            let mut hit = SchematicHit::default();
            let raw = RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    hit = super::show(
                        ui,
                        file,
                        &board,
                        0.0,
                        0.0,
                        led,
                        &[],
                        false,
                        SupplyStatus::default(),
                        &view,
                    );
                });
            });
            output.textures_delta.clear();
            hit
        };
        // The first frame measures the drawing; later ones fit it in place.
        for _ in 0..3 {
            assert!(!frame(vec![]).button);
        }
        let target = ctx
            .read_response(super::switch_id(&switch.reference))
            .expect("the switch has a hit target")
            .rect;
        let at = target.center();
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        };
        frame(vec![Event::PointerMoved(at)]);
        let down = frame(vec![press(true)]).button;
        let held = frame(vec![]).button;
        assert!(down || held, "a press on {} holds the button", switch.reference);
        frame(vec![press(false)]);
        assert!(!frame(vec![]).button, "released");
    }

    /// The name matching the painter used before the packs, verbatim: the
    /// pack classes must pick the same drawing for every library part.
    fn legacy_symbol(part: &str) -> (&'static str, &'static str) {
        match part {
            p if p.contains("ne555") => ("box", "NE555"),
            p if p.contains("esp32") => ("box", "ESP32-C3"),
            p if p.contains("ams1117") || p.contains("regulator") => ("box", ""),
            p if p.contains("led") => ("led", ""),
            p if p.contains("1n4148") || p.contains("diode") => ("diode", ""),
            p if p.contains("ptv") || p.contains("pot") => ("pot", ""),
            p if p.contains("resistor") => ("resistor", ""),
            p if p.contains("capacitor") => ("capacitor", ""),
            p if p.contains("pushbutton") || p.contains("switch") => ("switch", ""),
            p if p.contains("psu") => ("supply", ""),
            _ => ("box", ""),
        }
    }

    /// Every part the 555 boards place draws as the same symbol, with the
    /// same box title, from its pack as it did from its part id.
    #[test]
    fn the_pack_classes_draw_what_the_part_names_drew() {
        use super::Symbol;
        for kind in crate::kind::PICKER {
            let file = crate::session_sim::parsed(kind).unwrap();
            let board = crate::boards::board(kind, Some(0.5));
            for c in &board.components {
                let Some(placed) = super::placed(file, c) else { continue };
                let (want, title) = legacy_symbol(placed.part_id());
                let got = match super::symbol_of(file, c) {
                    Symbol::Box => "box",
                    Symbol::Resistor => "resistor",
                    Symbol::Pot => "pot",
                    Symbol::Capacitor => "capacitor",
                    Symbol::Inductor => "inductor",
                    Symbol::Led => "led",
                    Symbol::Diode => "diode",
                    Symbol::Switch => "switch",
                    Symbol::Supply => "supply",
                    s => panic!("{kind:?} {} draws as {s:?}", c.reference),
                };
                assert_eq!(got, want, "{kind:?} {}", c.reference);
                assert_eq!(super::box_title(file, c), title, "{kind:?} {}", c.reference);
            }
        }
    }

    /// Each pack class draws as its symbol; the MOSFET and photodiode
    /// classes are pin-framed pack art like the diode, not unknown boxes.
    #[test]
    fn every_pack_class_has_a_symbol() {
        use super::{Symbol, class_symbol};
        for class in slabvolt_parts::SYMBOL_CLASSES {
            assert_ne!(class_symbol(Some(class)), Symbol::Unknown, "{class}");
        }
        assert_eq!(class_symbol(Some("nmos")), Symbol::Mos);
        assert_eq!(class_symbol(Some("pmos")), Symbol::Mos);
        assert_eq!(class_symbol(Some("npn")), Symbol::Bjt);
        assert_eq!(class_symbol(Some("pnp")), Symbol::Bjt);
        assert_eq!(class_symbol(Some("motor")), Symbol::Motor);
        assert_eq!(class_symbol(Some("photodiode")), Symbol::Photodiode);
        assert_eq!(class_symbol(Some("thermistor")), Symbol::Unknown);
        assert_eq!(class_symbol(None), Symbol::Unknown);
    }

    /// The footer's LED label agrees with the PWM readout (the duty), and is
    /// plain on/off without one.
    #[test]
    fn the_led_label_follows_the_duty() {
        let l = |duty, instant_ma| super::led_label(super::LedState { duty, instant_ma }, "LED");
        assert_eq!(l(Some(52.8), 9.4), "LED on 52.8% of the time");
        assert_eq!(l(None, 9.4), "LED on");
        assert_eq!(l(None, 0.0), "LED off");
        let m = super::led_label(
            super::LedState {
                duty: None,
                instant_ma: -201.0,
            },
            "Motor",
        );
        assert_eq!(m, "Motor on", "a motor running in reverse is on");
    }

    /// The load is named from what the probe measures: the LED or motor
    /// itself, or the one in series with a probed resistor; never "LED"
    /// for a motor.
    #[test]
    fn the_load_is_named_from_the_probed_part() {
        let file = |probe: &str| {
            let text = format!(
                r#"format = 1
[circuit]
name = "t"
ground = "gnd"
[[component]]
ref = "R1"
part = "generic.resistor"
params = {{ resistance = 220 }}
[[component]]
ref = "D1"
part = "generic.led-red-0603"
[[component]]
ref = "M1"
part = "mabuchi.fa-130ra-2270"
[[component]]
ref = "R2"
part = "generic.resistor"
params = {{ resistance = 10 }}
[[net]]
name = "a"
pins = ["R1.2", "D1.A"]
[[net]]
name = "m"
pins = ["R2.2", "M1.+"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["D1.K", "M1.-", "R1.1", "R2.1"]
[[probe]]
name = "Load current"
signal = "{probe}"
"#
            );
            slabvolt_circuit::parse(&text).unwrap()
        };
        // The motor's pack class (the desktop embeds only the demo packs).
        let class = |id: &str| match id {
            "mabuchi.fa-130ra-2270" => Some("motor"),
            id => crate::pack_symbol::symbol(id).map(|s| s.class.as_str()),
        };
        let noun = |probe: &str| super::load_noun_by(&file(probe), class);
        assert_eq!(noun("i(D1)"), "LED");
        assert_eq!(noun("i(R1)"), "LED");
        assert_eq!(noun("i(M1)"), "Motor");
        assert_eq!(noun("i(R2)"), "Motor");
        assert_eq!(noun("v(a)"), "Load");
        for kind in crate::kind::PICKER {
            let f = crate::session_sim::parsed(kind).unwrap();
            assert_eq!(super::load_noun(f), "LED", "{kind:?}");
        }
    }

    /// The picker lists every demo once, the 555 ones included, and the
    /// painter has a symbol for every part of the 555 boards.
    #[test]
    fn the_picker_offers_the_555_demos_and_they_paint() {
        let picker = crate::kind::PICKER;
        for (i, k) in picker.iter().enumerate() {
            assert!(!picker[..i].contains(k), "{k:?} listed twice");
        }
        for kind in [
            DemoKind::Ne555Astable,
            DemoKind::Ne555Monostable,
            DemoKind::Ne555Pwm,
            DemoKind::Clock555,
        ] {
            assert!(picker.contains(&kind), "{kind:?} is not in the picker");
            let file = crate::session_sim::parsed(kind).unwrap();
            let board = crate::boards::board(kind, Some(0.5));
            for c in &board.components {
                assert_ne!(
                    super::symbol_of(file, c),
                    super::Symbol::Unknown,
                    "{kind:?} {}",
                    c.reference
                );
            }
        }
    }

    /// Every routed pin of the three 555 files is a probe point: unique ids,
    /// each on a vertex of its own net's route, and a voltmeter from it to
    /// ground reads a finite voltage.
    #[test]
    fn every_555_pin_is_a_probe_point_that_reads() {
        for kind in [
            DemoKind::Ne555Astable,
            DemoKind::Ne555Monostable,
            DemoKind::Ne555Pwm,
            DemoKind::Clock555,
        ] {
            let file = crate::session_sim::parsed(kind).unwrap();
            let board = crate::boards::board(kind, Some(0.5));
            let probes = probe_points(file, &board);
            let mut ids: Vec<&str> = probes.iter().map(|p| p.id.as_str()).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), probes.len(), "{kind:?} probe ids repeat");
            let terminals: usize = board.nets.iter().map(|n| n.terminals.len()).sum();
            assert_eq!(probes.len(), terminals, "{kind:?}");
            for p in &probes {
                let net = board
                    .nets
                    .iter()
                    .find(|n| n.terminals.iter().any(|t| format!("{}.{}", t.component, t.pin) == p.id))
                    .unwrap();
                let route = net.route.as_ref().unwrap();
                assert!(
                    route.polylines.iter().flatten().any(|v| *v == p.at),
                    "{kind:?} {} is off its route",
                    p.id
                );
            }
            assert!(probes.iter().any(|p| p.node == "0"), "{kind:?} has a ground probe");
            let mut s = SessionSim::start(kind, StartOptions::default()).unwrap();
            s.advance(2e-3).unwrap();
            for p in &probes {
                let r = s.read_meter(&Multimeter::voltmeter(&p.node, "0"));
                assert!(
                    matches!(r, Reading::Volts(v) if v.is_finite()),
                    "{kind:?} {} ({}) reads {r:?}",
                    p.id,
                    p.node
                );
            }
        }
    }
}
