use egui::{Align2, FontId, Rect, RichText, Shape, Stroke, Ui, vec2};

use super::{GPIO, LED_REF, R_SERIES, RESISTOR_REF};
use crate::meters_ui::{MeterView, ProbePoint, SchematicHit, meter_layer};
use crate::schematic::{draw_led, draw_psu, fit_canvas, hover_tooltip};
use crate::supply::{self, SupplyStatus};
use crate::wiring::{self, Point};

/// Draw the blink board; `board` is the routed schematic from the
/// circuit file.
pub(crate) fn show(
    ui: &mut Ui,
    board: &wiring::Schematic,
    current_ma: f64,
    brightness: f32,
    supply: SupplyStatus,
    meters: &MeterView<'_>,
) -> SchematicHit {
    let mut hit = SchematicHit::default();
    crate::kit::framed(ui, |ui| {
        crate::wire_flow::title(ui, meters.wires);
        crate::signal_flow::schematic_overlay::title_legend(ui, meters.signal_flow);
        hit = draw(ui, board, brightness, supply, meters);
        ui.horizontal(|ui| {
            let pct = (brightness * 100.0).round() as i32;
            ui.label(
                RichText::new(if pct == 0 {
                    "LED off".into()
                } else if pct >= 99 {
                    "LED on".into()
                } else {
                    format!("LED {pct}%")
                })
                .strong(),
            );
            ui.separator();
            let current = if current_ma.abs() < 0.005 { 0.0 } else { current_ma };
            ui.monospace(format!("{current:.2} mA"));
        });
    });
    hit
}

fn draw(
    ui: &mut Ui,
    board: &wiring::Schematic,
    brightness: f32,
    supply: SupplyStatus,
    meters: &MeterView<'_>,
) -> SchematicHit {
    let (response, painter, fit) = fit_canvas(ui, "blink", vec2(400.0, 268.0));
    let description = format!(
        "ESP32-C3 GPIO{GPIO} connects through {RESISTOR_REF} ({R_SERIES:.0} ohms) to the {LED_REF} anode. The cathode returns to ESP32-C3 ground."
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &description));

    // Drawn at design size, then scaled to fit the panel (`fit_canvas`).
    let point = |x, y| fit.raw(x, y);
    let text = crate::canvas_theme::label(ui.ctx(), ui.visuals().text_color());
    let muted = crate::canvas_theme::muted(ui.ctx(), ui.visuals().weak_text_color());
    let pal = crate::theme::current(ui.ctx());
    let wire = Stroke::new(
        crate::canvas_theme::wire_width(ui.ctx(), 1.7),
        crate::canvas_theme::wire(ui.ctx(), pal.wire.unwrap_or(muted)),
    );
    let on = brightness > 0.02;
    let signal = if on {
        Stroke::new(
            crate::canvas_theme::live_width(ui.ctx(), 2.0),
            crate::canvas_theme::live(ui.ctx(), pal.data),
        )
    } else {
        wire
    };
    let label = |x, y, align, name: &str, color| {
        painter.text(point(x, y), align, name, FontId::monospace(12.0), color);
    };

    let paint_poly = |pts: &[Point], stroke: Stroke| {
        if pts.len() < 2 {
            return;
        }
        let screen: Vec<_> = pts.iter().map(|p| point(p.x, p.y)).collect();
        if screen.len() == 2 {
            painter.line_segment([screen[0], screen[1]], stroke);
        } else {
            painter.add(Shape::line(screen, stroke));
        }
    };
    let orient = |pts: &[Point], start: Point| -> Vec<Point> {
        if pts.first().is_some_and(|p| p.distance(start) <= 1e-4) {
            pts.to_vec()
        } else if pts.last().is_some_and(|p| p.distance(start) <= 1e-4) {
            pts.iter().copied().rev().collect()
        } else {
            pts.to_vec()
        }
    };

    let u1 = board.component("u1").expect("u1");
    let chip = Rect::from_min_max(point(u1.body.min.x, u1.body.min.y), point(u1.body.max.x, u1.body.max.y));
    crate::schematic::paint_board_symbol(
        &painter,
        "espressif.esp32-c3",
        Some("inline"),
        (
            egui::pos2(u1.body.min.x, u1.body.min.y),
            egui::pos2(u1.body.max.x, u1.body.max.y),
        ),
        point(0.0, 0.0),
        Default::default(),
        &crate::schematic::board_style(&painter, muted),
    );
    label(18.0, 34.0, Align2::LEFT_CENTER, "U1 / ESP32-C3", text);
    label(111.0, 82.0, Align2::RIGHT_CENTER, &format!("GPIO{GPIO}"), text);
    label(111.0, 133.0, Align2::RIGHT_CENTER, "GND", muted);

    // GPIO output to the resistor, the R1 symbol zigzag, then the LED anode.
    // Painted as one Shape::line so the historical caps and joins stay put.
    let gpio8_pin = Point::new(120.0, 82.0);
    let r1_p1 = Point::new(157.0, 82.0);
    let r1_p2 = Point::new(207.0, 82.0);
    let mut signal_pts: Vec<Point> = Vec::new();
    if let Some(route) = board.net("gpio8").and_then(|n| n.route.as_ref())
        && let Some(poly) = route.polylines.first()
    {
        signal_pts.extend(orient(poly, gpio8_pin));
    }
    // The resistor pack's `inline` zigzag across the resistor's body.
    let zigzag = board
        .components
        .iter()
        .find(|c| c.reference == RESISTOR_REF)
        .map(|c| c.body)
        .map(crate::schematic::inline_zigzag)
        .unwrap_or_default();
    // IEC 60617: a straight lead through the body; the rectangle is painted below.
    let iec = crate::canvas_theme::iec_symbols(ui.ctx());
    let zigzag = if iec && zigzag.len() >= 2 {
        vec![zigzag[0], zigzag[zigzag.len() - 1]]
    } else {
        zigzag
    };
    if signal_pts.last().is_some_and(|p| p.distance(r1_p1) <= 1e-4) {
        signal_pts.extend(zigzag.iter().copied().skip(1));
    } else {
        signal_pts.extend(zigzag.iter().copied());
    }
    if let Some(route) = board.net("led_a").and_then(|n| n.route.as_ref())
        && let Some(poly) = route.polylines.first()
    {
        let led = orient(poly, r1_p2);
        if signal_pts.last().is_some_and(|p| p.distance(r1_p2) <= 1e-4) {
            signal_pts.extend(led.into_iter().skip(1));
        } else {
            signal_pts.extend(led);
        }
    }
    paint_poly(&signal_pts, signal);
    if iec
        && let Some(body) = board
            .components
            .iter()
            .find(|c| c.reference == RESISTOR_REF)
            .map(|c| c.body)
    {
        crate::schematic::paint_inline_iec(&painter, body, signal, &point);
    }
    label(182.0, 34.0, Align2::CENTER_CENTER, RESISTOR_REF, text);
    label(
        182.0,
        53.0,
        Align2::CENTER_CENTER,
        &format!("{R_SERIES:.0} \u{03a9}"),
        muted,
    );

    // The shared LED symbol and glow (`schematic::draw_led`).
    draw_led(&painter, point(279.0, 82.0), vec2(1.0, 0.0), brightness, wire);
    label(276.0, 34.0, Align2::CENTER_CENTER, LED_REF, text);
    label(258.0, 106.0, Align2::CENTER_CENTER, "A", muted);
    label(301.0, 106.0, Align2::CENTER_CENTER, "K", muted);
    label(279.0, 125.0, Align2::CENTER_CENTER, "Red LED", text);

    // The cathode and MCU ground pin share the return net. The PSU minus stub
    // is painted later, after the supply symbol, so it sits on top of the box.
    let minus = Point::new(96.0, 252.0);
    let gnd_route = board.net("gnd").and_then(|n| n.route.as_ref());
    if let Some(route) = gnd_route {
        for poly in &route.polylines {
            let is_minus_stub = poly.iter().any(|p| p.distance(minus) <= 1e-4);
            if !is_minus_stub {
                for piece in wiring::poly_with_hops(poly, &route.hops) {
                    paint_poly(&piece, wire);
                }
            }
        }
        for p in &route.junctions {
            painter.circle_filled(
                point(p.x, p.y),
                3.0,
                crate::canvas_theme::wire(ui.ctx(), pal.wire.unwrap_or(muted)),
            );
        }
    }
    // The ground mark's `inline` view on the GND symbol's body.
    if let Some(g) = board.components.iter().find(|c| c.reference == "GND") {
        let frame = crate::pack_symbol::Frame::boxed(
            egui::pos2(g.body.min.x, g.body.min.y),
            egui::pos2(g.body.max.x, g.body.max.y),
        )
        .at_origin(point(0.0, 0.0));
        crate::schematic::draw_ground(&painter, Some("inline"), frame, wire);
    }
    label(222.0, 201.0, Align2::CENTER_CENTER, "GND", muted);

    // VDD pin on the left of the chip; existing pin labels stay put.
    label(27.0, 64.0, Align2::LEFT_CENTER, "VDD", text);
    let psu = board.component("psu").expect("psu");
    let (plus, minus_pt, psu_rect) = draw_psu(
        &painter,
        point(psu.body.min.x, psu.body.min.y),
        supply.volts,
        supply.display_amps(),
        supply.mode != supply::SupplyMode::Off,
        supply::mode_label(supply.mode),
        false,
        muted,
    );
    if let Some(route) = board.net("vdd").and_then(|n| n.route.as_ref()) {
        for poly in &route.polylines {
            for piece in wiring::poly_with_hops(poly, &route.hops) {
                paint_poly(
                    &piece,
                    Stroke::new(
                        crate::canvas_theme::wire_width(ui.ctx(), 1.7),
                        crate::canvas_theme::live(ui.ctx(), pal.data),
                    ),
                );
            }
        }
    }
    if let Some(route) = gnd_route {
        for poly in &route.polylines {
            if poly.iter().any(|p| p.distance(minus) <= 1e-4) {
                for piece in wiring::poly_with_hops(poly, &route.hops) {
                    paint_poly(&piece, wire);
                }
            }
        }
    }
    label(116.0, 262.0, Align2::CENTER_CENTER, "GND", muted);
    let _ = (plus, minus_pt);

    // Scale the drawing into place; hit targets and meters use screen points.
    crate::labels::arrange(&fit, &painter, board);
    fit.finish(&painter);
    let painter = fit.painter();
    let point = |x, y| fit.screen(x, y);
    let chip = fit.screen_rect(chip);
    let psu_rect = fit.screen_rect(psu_rect);
    hover_tooltip(ui, chip, "u1", "U1 \u{00b7} ESP32-C3");
    hover_tooltip(
        ui,
        Rect::from_min_max(point(157.0, 70.0), point(207.0, 94.0)),
        "r1",
        "R1 \u{00b7} 330 \u{03a9}",
    );
    hover_tooltip(
        ui,
        Rect::from_min_max(point(255.0, 60.0), point(310.0, 130.0)),
        "d1",
        "D1 \u{00b7} red LED 0603",
    );
    hover_tooltip(ui, psu_rect, "psu", "Bench supply feeding the VDD rail");

    let probes = [
        ProbePoint {
            id: "gpio8",
            node: "gpio8",
            label: "GPIO8",
            xy: (120.0, 82.0),
        },
        ProbePoint {
            id: "led_a",
            node: "led_a",
            label: "LED anode",
            xy: (267.0, 82.0),
        },
        ProbePoint {
            id: "led_k",
            node: "0",
            label: "LED cathode",
            xy: (291.0, 82.0),
        },
        ProbePoint {
            id: "gnd",
            node: "0",
            label: "GND",
            xy: (120.0, 133.0),
        },
        ProbePoint {
            id: "gnd_sym",
            node: "0",
            label: "GND",
            xy: (222.0, 154.0),
        },
        ProbePoint {
            id: "vdd",
            node: "vdd",
            label: "VDD",
            xy: (18.0, 64.0),
        },
        ProbePoint {
            id: "psu_plus",
            node: "vdd",
            label: "PSU +",
            xy: (96.0, 224.0),
        },
        ProbePoint {
            id: "psu_minus",
            node: "0",
            label: "PSU -",
            xy: (96.0, 252.0),
        },
    ];
    crate::wire_flow::paint(ui, &painter, "blink", board, meters.wires, |p| fit.screen(p.x, p.y));
    let focused_pin =
        crate::signal_flow::schematic_overlay::paint(ui, &painter, "blink", board, meters.signal_flow, |p| {
            fit.screen(p.x, p.y)
        });
    crate::dc_values::paint(&painter, board, meters.dc, |p| fit.screen(p.x, p.y));
    let probe = meter_layer(ui, point, &painter, &probes, meters, muted);
    SchematicHit {
        button: false,
        probe,
        focused_pin,
    }
}
