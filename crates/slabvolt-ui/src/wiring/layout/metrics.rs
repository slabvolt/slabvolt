//! L1 layout metrics and best-practice lint checks.

use std::collections::BTreeMap;

use slabvolt_circuit::{CircuitFile, NetKind as FileNetKind, validate};

use crate::wiring::invariants::{self, foreign_crossing_count};
use crate::wiring::model::{GRID, NetKind, Point, Rect, Schematic};

use super::{LayoutMetrics, LayoutReport, LintConfig, LintViolation, PartLookup};

const EPS: f32 = 1e-3;

fn fmt_pt(p: Point) -> String {
    format!("({}, {})", p.x, p.y)
}

fn on_grid(val: f32, step: f32) -> bool {
    if !val.is_finite() || step <= 0.0 {
        return false;
    }
    let rem = (val / step).fract().abs();
    rem <= EPS || (1.0 - rem).abs() <= EPS
}

fn point_on_grid(p: Point, step: f32) -> bool {
    on_grid(p.x, step) && on_grid(p.y, step)
}

/// Choose the grid step when no explicit step was requested: `GRID` (4.0) for
/// grid-aligned schematics, or `1.0` for legacy hand-placed boards on integer
/// coordinates.
fn effective_grid_step(schematic: &Schematic, file: Option<&CircuitFile>) -> f32 {
    let mut saw_any = false;
    if let Some(f) = file {
        for c in &f.components {
            if let Some(at) = c.at {
                saw_any = true;
                if !on_grid(at[0], GRID) || !on_grid(at[1], GRID) {
                    return 1.0;
                }
            }
        }
        for s in &f.symbols {
            saw_any = true;
            if !on_grid(s.at[0], GRID) || !on_grid(s.at[1], GRID) {
                return 1.0;
            }
        }
    }
    if !saw_any {
        for c in &schematic.components {
            saw_any = true;
            if !point_on_grid(c.body.min, GRID) {
                return 1.0;
            }
        }
    }
    if saw_any { GRID } else { 1.0 }
}

fn polyline_bends(poly: &[Point]) -> usize {
    if poly.len() < 3 {
        return 0;
    }
    let mut bends = 0usize;
    for w in poly.windows(3) {
        let dx1 = w[1].x - w[0].x;
        let dy1 = w[1].y - w[0].y;
        let dx2 = w[2].x - w[1].x;
        let dy2 = w[2].y - w[1].y;
        let len1 = dx1.hypot(dy1);
        let len2 = dx2.hypot(dy2);
        if len1 <= EPS || len2 <= EPS {
            continue;
        }
        let cross = (dx1 * dy2 - dy1 * dx2).abs() / (len1 * len2);
        let dot = (dx1 * dx2 + dy1 * dy2) / (len1 * len2);
        if cross > 0.05 || dot < -0.5 {
            bends += 1;
        }
    }
    bends
}

fn polyline_length(poly: &[Point]) -> f32 {
    poly.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Measure crossings, hops, bends, wire length, and stub counts on `schematic`.
#[must_use]
pub fn measure(schematic: &Schematic) -> LayoutMetrics {
    let crossings = foreign_crossing_count(schematic);
    let mut hops = 0usize;
    let mut bends = 0usize;
    let mut wire_length_units = 0.0f32;

    if !schematic.fixture_strokes.is_empty() {
        for s in &schematic.fixture_strokes {
            bends += polyline_bends(&s.points);
            wire_length_units += polyline_length(&s.points);
        }
    } else {
        for net in &schematic.nets {
            if let Some(route) = &net.route {
                hops += route.hops.len();
                for poly in &route.polylines {
                    bends += polyline_bends(poly);
                    wire_length_units += polyline_length(poly);
                }
            }
        }
    }

    let stub_pins = schematic
        .components
        .iter()
        .flat_map(|c| c.pins.iter())
        .filter(|p| !p.routed && p.net.is_some())
        .count();

    LayoutMetrics {
        crossings,
        hops,
        bends,
        wire_length_units,
        wire_length_grid: wire_length_units / GRID,
        label_count: stub_pins,
        net_label_count: 0,
        power_symbol_count: 0,
        ground_symbol_count: 0,
        violation_count: 0,
    }
}

/// Run L1 layout metrics and best-practice lint checks on `schematic`.
#[must_use]
pub fn lint(
    schematic: &Schematic,
    file: Option<&CircuitFile>,
    parts: Option<&dyn PartLookup>,
    config: &LintConfig,
) -> LayoutReport {
    let mut metrics = measure(schematic);
    let mut violations: Vec<LintViolation> = invariants::check(schematic)
        .into_iter()
        .map(|v| LintViolation::new(v.code, v.detail))
        .collect();

    let step = config.grid_step.unwrap_or_else(|| effective_grid_step(schematic, file));
    check_same_net_four_way(schematic, &mut violations);
    check_off_grid(schematic, file, step, &mut violations);
    check_overlapping_bodies(schematic, &mut violations);
    check_ground_above_supply(schematic, file, &mut violations);

    if let Some(f) = file {
        metrics.net_label_count = f.labels.len();
        metrics.power_symbol_count = f.symbols.iter().filter(|s| s.kind.get_ref() == "power").count();
        metrics.ground_symbol_count = f.symbols.iter().filter(|s| s.kind.get_ref() == "ground").count();
        metrics.label_count += metrics.net_label_count + metrics.power_symbol_count + metrics.ground_symbol_count;

        check_upside_down_text(f, &mut violations);
        if let Some(lookup) = parts {
            check_signal_flow(schematic, f, lookup, &mut violations);
        }
    }

    violations.sort_by(|a, b| a.code.cmp(&b.code).then(a.detail.cmp(&b.detail)));
    violations.dedup();
    metrics.violation_count = violations.len();

    LayoutReport { metrics, violations }
}

fn check_off_grid(schematic: &Schematic, file: Option<&CircuitFile>, step: f32, out: &mut Vec<LintViolation>) {
    for net in &schematic.nets {
        let Some(route) = &net.route else { continue };
        for (pi, poly) in route.polylines.iter().enumerate() {
            for &pt in poly {
                if !point_on_grid(pt, step) {
                    out.push(LintViolation::new(
                        "off-grid",
                        format!(
                            "net {} polyline {pi} vertex {} is off grid ({step})",
                            net.id,
                            fmt_pt(pt)
                        ),
                    ));
                }
            }
        }
        for &j in &route.junctions {
            if !point_on_grid(j, step) {
                out.push(LintViolation::new(
                    "off-grid",
                    format!("net {} junction {} is off grid ({step})", net.id, fmt_pt(j)),
                ));
            }
        }
    }
    if let Some(f) = file {
        for c in &f.components {
            if let Some(at) = c.at
                && (!on_grid(at[0], step) || !on_grid(at[1], step))
            {
                out.push(LintViolation::new(
                    "off-grid",
                    format!(
                        "component {} origin ({}, {}) is off grid ({step})",
                        c.reference(),
                        at[0],
                        at[1]
                    ),
                ));
            }
        }
        for s in &f.symbols {
            if !on_grid(s.at[0], step) || !on_grid(s.at[1], step) {
                out.push(LintViolation::new(
                    "off-grid",
                    format!(
                        "symbol {} origin ({}, {}) is off grid ({step})",
                        s.reference(),
                        s.at[0],
                        s.at[1]
                    ),
                ));
            }
        }
        for (idx, l) in f.labels.iter().enumerate() {
            if !on_grid(l.at[0], step) || !on_grid(l.at[1], step) {
                out.push(LintViolation::new(
                    "off-grid",
                    format!(
                        "label #{idx} ({}) at ({}, {}) is off grid ({step})",
                        l.net(),
                        l.at[0],
                        l.at[1]
                    ),
                ));
            }
        }
    }
}

fn rects_overlap_interior(a: Rect, b: Rect) -> bool {
    let ow = a.max.x.min(b.max.x) - a.min.x.max(b.min.x);
    let oh = a.max.y.min(b.max.y) - a.min.y.max(b.min.y);
    ow > EPS && oh > EPS
}

fn check_overlapping_bodies(schematic: &Schematic, out: &mut Vec<LintViolation>) {
    for i in 0..schematic.components.len() {
        for j in (i + 1)..schematic.components.len() {
            let a = &schematic.components[i];
            let b = &schematic.components[j];
            if rects_overlap_interior(a.body, b.body) {
                out.push(LintViolation::new(
                    "overlapping-bodies",
                    format!("components {} and {} bodies overlap", a.reference, b.reference),
                ));
            }
        }
    }
}

fn check_upside_down_text(file: &CircuitFile, out: &mut Vec<LintViolation>) {
    for (idx, label) in file.labels.iter().enumerate() {
        if label.rot % 360 == 180 {
            out.push(LintViolation::new(
                "upside-down-text",
                format!(
                    "label #{idx} ({}) at ({}, {}) is rotated 180 deg",
                    label.net(),
                    label.at[0],
                    label.at[1]
                ),
            ));
        }
    }
}

fn check_ground_above_supply(schematic: &Schematic, file: Option<&CircuitFile>, out: &mut Vec<LintViolation>) {
    let net_kinds: BTreeMap<&str, NetKind> = schematic.nets.iter().map(|n| (n.id.as_str(), n.kind)).collect();

    for comp in &schematic.components {
        let mut min_pwr_y: Option<f32> = None;
        let mut min_gnd_y: Option<f32> = None;
        for pin in &comp.pins {
            let Some(net_id) = pin.net.as_deref() else { continue };
            match net_kinds.get(net_id).copied() {
                Some(NetKind::Power) => {
                    min_pwr_y = Some(min_pwr_y.map_or(pin.position.y, |v| v.min(pin.position.y)));
                }
                Some(NetKind::Ground) => {
                    min_gnd_y = Some(min_gnd_y.map_or(pin.position.y, |v| v.min(pin.position.y)));
                }
                _ => {}
            }
        }
        if let (Some(pwr_y), Some(gnd_y)) = (min_pwr_y, min_gnd_y)
            && gnd_y + EPS < pwr_y
        {
            out.push(LintViolation::new(
                "ground-above-supply",
                format!(
                    "component {} has ground pin (y={gnd_y}) above supply pin (y={pwr_y})",
                    comp.reference
                ),
            ));
        }
    }

    if let Some(f) = file {
        let power_syms: Vec<&slabvolt_circuit::SymbolEntry> =
            f.symbols.iter().filter(|s| s.kind.get_ref() == "power").collect();
        let ground_syms: Vec<&slabvolt_circuit::SymbolEntry> =
            f.symbols.iter().filter(|s| s.kind.get_ref() == "ground").collect();
        if let Some(max_pwr) = power_syms.iter().max_by(|a, b| a.at[1].total_cmp(&b.at[1])) {
            for g in &ground_syms {
                if g.at[1] + EPS < max_pwr.at[1] {
                    out.push(LintViolation::new(
                        "ground-above-supply",
                        format!(
                            "ground symbol {} (y={}) is above power symbol {} (y={})",
                            g.reference(),
                            g.at[1],
                            max_pwr.reference(),
                            max_pwr.at[1]
                        ),
                    ));
                }
            }
        }
    }
}

fn check_signal_flow(schematic: &Schematic, file: &CircuitFile, parts: &dyn PartLookup, out: &mut Vec<LintViolation>) {
    // Map lowercase ref -> (part_id, schematic center x)
    let mut comp_info: BTreeMap<String, (&str, f32)> = BTreeMap::new();
    for c in &file.components {
        let sch_id = c
            .schematic
            .as_ref()
            .and_then(|s| s.id.as_deref())
            .map(str::to_lowercase)
            .unwrap_or_else(|| c.reference().to_lowercase());
        if let Some(sc) = schematic
            .components
            .iter()
            .find(|sc| sc.id.eq_ignore_ascii_case(&sch_id))
        {
            let cx = 0.5 * (sc.body.min.x + sc.body.max.x);
            comp_info.insert(c.reference().to_lowercase(), (c.part_id(), cx));
        }
    }

    for net in &file.nets {
        if net.kind != FileNetKind::Signal {
            continue;
        }
        let mut drivers: Vec<(&str, f32)> = Vec::new();
        let mut receivers: Vec<(&str, f32)> = Vec::new();
        for term in net.pins() {
            let Some((refdes, pin_name)) = validate::split_pin(term) else {
                continue;
            };
            let Some(&(part_id, cx)) = comp_info.get(&refdes.to_lowercase()) else {
                continue;
            };
            let Some(part) = parts.part_file(part_id) else {
                continue;
            };
            let Some(pin) = part
                .pins
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(pin_name) || p.number.eq_ignore_ascii_case(pin_name))
            else {
                continue;
            };
            match pin.kind.as_deref() {
                Some("output") => drivers.push((refdes, cx)),
                Some("input") => receivers.push((refdes, cx)),
                _ => {}
            }
        }
        if drivers.len() == 1 {
            let (drv_ref, drv_x) = drivers[0];
            for (rcv_ref, rcv_x) in receivers {
                if !drv_ref.eq_ignore_ascii_case(rcv_ref) && rcv_x + EPS < drv_x {
                    out.push(LintViolation::new(
                        "signal-flow-reversed",
                        format!(
                            "net {}: input {} (x={rcv_x}) is left of output driver {} (x={drv_x})",
                            net.name(),
                            rcv_ref,
                            drv_ref
                        ),
                    ));
                }
            }
        }
    }
}

fn check_same_net_four_way(schematic: &Schematic, out: &mut Vec<LintViolation>) {
    for net in &schematic.nets {
        let Some(route) = &net.route else { continue };
        let mut segs: Vec<(Point, Point)> = Vec::new();
        for poly in &route.polylines {
            for w in poly.windows(2) {
                segs.push((w[0], w[1]));
            }
        }
        let mut seen: Vec<Point> = Vec::new();
        for i in 0..segs.len() {
            for j in (i + 1)..segs.len() {
                let (a0, a1) = segs[i];
                let (b0, b1) = segs[j];
                let ah = (a0.y - a1.y).abs() <= EPS;
                let av = (a0.x - a1.x).abs() <= EPS;
                let bh = (b0.y - b1.y).abs() <= EPS;
                let bv = (b0.x - b1.x).abs() <= EPS;
                let pt = if ah && bv {
                    Point::new(b0.x, a0.y)
                } else if av && bh {
                    Point::new(a0.x, b0.y)
                } else {
                    continue;
                };
                if crate::wiring::hops::on_open_segment(pt, a0, a1)
                    && crate::wiring::hops::on_open_segment(pt, b0, b1)
                    && !seen.iter().any(|p| p.distance(pt) <= EPS)
                {
                    seen.push(pt);
                    out.push(LintViolation::new(
                        "junction-four-way",
                        format!("net {} crosses itself at {} (4-way junction)", net.id, fmt_pt(pt)),
                    ));
                }
            }
        }
    }
}
