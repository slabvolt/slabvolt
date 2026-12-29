// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! KiCad 8/9 S-expression schematic (`.kicad_sch`) exporter and shared
//! schematic geometry builder for offline HTML BOMs (#139).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slabvolt_bom::{HtmlPin, HtmlSchematic, HtmlSymbol, HtmlWire};
use slabvolt_circuit_format::{CircuitFile, ComponentEntry, Dir, LabelKind, SymbolEntry};
use slabvolt_parts::{PartFile, Variant};

use crate::{FabError, FabOptions, lcsc_sku, pin_number, placement, quote, value_of};

/// Pin-grid scale: 12 Slabvolt schematic pixels = 2.54 mm (100 mil) in KiCad.
const PX_TO_MM: f64 = 2.54 / 12.0;
/// Top-left page margin in millimetres (exact 10 x 100 mil).
const PAGE_MARGIN_MM: f64 = 25.4;
/// KiCad 8/9 schematic format version.
const KICAD_SCH_VERSION: u32 = 20231120;

#[derive(Debug, Clone)]
struct ResolvedPin {
    name: String,
    number: String,
    local_dx: f64,
    local_dy: f64,
    dir: Dir,
    world_x: f64,
    world_y: f64,
}

#[derive(Debug, Clone)]
struct ResolvedComponent<'a> {
    refdes: String,
    part: &'a PartFile,
    variant: Option<&'a Variant>,
    value: String,
    lib_key: String,
    rot_cw: u16,
    center_x: f64,
    center_y: f64,
    half_w: f64,
    half_h: f64,
    pins: Vec<ResolvedPin>,
    nc_pins: Vec<String>,
}

#[derive(Debug, Clone)]
struct ResolvedPowerSymbol {
    refdes: String,
    net_name: String,
    lib_id: String,
    rot_cw: u16,
    center_x: f64,
    center_y: f64,
}

#[derive(Debug, Clone)]
struct RoutedSegment {
    net: String,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

struct ResolvedScene<'a> {
    components: Vec<ResolvedComponent<'a>>,
    power_symbols: Vec<ResolvedPowerSymbol>,
    segments: Vec<RoutedSegment>,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

/// Export a KiCad 8/9 S-expression schematic (`.kicad_sch`) for `file`.
///
/// Components whose part has `bom = false` (bench gear such as the PSU) are
/// excluded so the schematic matches the netlist from
/// [`crate::export_fabrication`].
///
/// # Errors
///
/// Returns [`FabError`] when a component names an unknown part or a net names
/// an unknown component or pin.
pub fn export_schematic(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    options: &FabOptions,
) -> Result<String, FabError> {
    let scene = resolve_scene(file, parts, true)?;
    Ok(emit_kicad_sch(file, &scene, options))
}

/// Build an [`HtmlSchematic`] from a circuit file and parts map using the same
/// component placements and orthogonal wire routing as [`export_schematic`].
#[must_use]
pub fn html_schematic_for_circuit(file: &CircuitFile, parts: &BTreeMap<String, PartFile>) -> HtmlSchematic {
    let Ok(scene) = resolve_scene(file, parts, false) else {
        return HtmlSchematic::default();
    };
    let pad = 24.0;
    let ox = scene.min_x - pad;
    let oy = scene.min_y - pad;
    let width = ((scene.max_x - scene.min_x) + pad * 2.0).max(160.0) as f32;
    let height = ((scene.max_y - scene.min_y) + pad * 2.0).max(100.0) as f32;

    let mut symbols = Vec::with_capacity(scene.components.len());
    for comp in &scene.components {
        let (bw, bh) = if comp.rot_cw % 180 == 90 {
            (comp.half_h * 2.0, comp.half_w * 2.0)
        } else {
            (comp.half_w * 2.0, comp.half_h * 2.0)
        };
        let x = (comp.center_x - bw * 0.5 - ox) as f32;
        let y = (comp.center_y - bh * 0.5 - oy) as f32;
        let pins = comp
            .pins
            .iter()
            .map(|p| HtmlPin {
                name: p.name.clone(),
                x: (p.world_x - ox) as f32,
                y: (p.world_y - oy) as f32,
            })
            .collect();
        symbols.push(HtmlSymbol {
            refdes: comp.refdes.clone(),
            label: comp.value.clone(),
            x,
            y,
            w: bw as f32,
            h: bh as f32,
            pins,
        });
    }

    let wires = scene
        .segments
        .iter()
        .map(|s| HtmlWire {
            net: s.net.clone(),
            points: vec![
                [(s.x1 - ox) as f32, (s.y1 - oy) as f32],
                [(s.x2 - ox) as f32, (s.y2 - oy) as f32],
            ],
        })
        .collect();

    HtmlSchematic {
        width,
        height,
        symbols,
        wires,
    }
}

fn resolve_scene<'a>(
    file: &CircuitFile,
    parts: &'a BTreeMap<String, PartFile>,
    strict: bool,
) -> Result<ResolvedScene<'a>, FabError> {
    let mut components = Vec::new();
    let mut excluded: BTreeSet<String> = BTreeSet::new();
    let mut fallback_col: usize = 0;

    let mut max_placed_x: f64 = 48.0;
    for c in &file.components {
        if let Some([x, _]) = c.at {
            max_placed_x = max_placed_x.max(f64::from(x) + 120.0);
        }
    }

    for c in &file.components {
        let refdes = c.reference().to_owned();
        let Some(part) = parts.get(c.part_id()) else {
            if strict {
                return Err(FabError::UnknownPart {
                    refdes,
                    part: c.part_id().to_owned(),
                });
            }
            continue;
        };
        if !part.in_bom() {
            excluded.insert(refdes);
            continue;
        }
        let variant = slabvolt_bom::variant_for_placement(part, &placement(c)).ok();
        let value = value_of(c, part, variant);
        let resolved = resolve_component(c, part, variant, value, &mut fallback_col, max_placed_x);
        components.push(resolved);
    }

    let mut power_symbols = Vec::new();
    for (idx, sym) in file.symbols.iter().enumerate() {
        power_symbols.push(resolve_power_symbol(sym, idx + 1, file.circuit.ground.get_ref()));
    }

    let mut pin_coords: BTreeMap<(String, String), (f64, f64, Dir)> = BTreeMap::new();
    for comp in &components {
        for p in &comp.pins {
            let wdir = rotate_dir_cw(p.dir, comp.rot_cw);
            pin_coords.insert((comp.refdes.clone(), p.name.clone()), (p.world_x, p.world_y, wdir));
            pin_coords.insert((comp.refdes.clone(), p.number.clone()), (p.world_x, p.world_y, wdir));
        }
    }
    for sym in &file.symbols {
        let (px, py, wdir) = symbol_pin_world(sym);
        for p in &sym.pins {
            pin_coords.insert((sym.reference().to_owned(), p.pin.get_ref().clone()), (px, py, wdir));
        }
        if sym.pins.is_empty() {
            pin_coords.insert((sym.reference().to_owned(), "1".to_owned()), (px, py, wdir));
        }
    }

    let known_board: BTreeMap<&str, &PartFile> = components.iter().map(|c| (c.refdes.as_str(), c.part)).collect();
    let sym_refs: BTreeSet<&str> = file.symbols.iter().map(SymbolEntry::reference).collect();
    let mut segments = Vec::new();

    for net in &file.nets {
        let mut pts: Vec<(f64, f64)> = Vec::new();
        for term in net.pins() {
            let Some((refdes, pin)) = term.split_once('.') else {
                if strict {
                    return Err(FabError::UnknownTerminal {
                        net: net.name().to_owned(),
                        terminal: term.to_owned(),
                    });
                }
                continue;
            };
            if excluded.contains(refdes) {
                continue;
            }
            if sym_refs.contains(refdes) {
                if let Some(&(x, y, _)) = pin_coords.get(&(refdes.to_owned(), pin.to_owned())) {
                    pts.push((x, y));
                }
                continue;
            }
            if let Some(part) = known_board.get(refdes) {
                if pin_number(part, pin).is_none() {
                    if strict {
                        return Err(FabError::UnknownPin {
                            refdes: refdes.to_owned(),
                            net: net.name().to_owned(),
                            pin: pin.to_owned(),
                            part: part.part.id.clone(),
                        });
                    }
                    continue;
                }
                if let Some(&(x, y, _)) = pin_coords.get(&(refdes.to_owned(), pin.to_owned())) {
                    pts.push((x, y));
                }
            } else if strict {
                return Err(FabError::UnknownTerminal {
                    net: net.name().to_owned(),
                    terminal: term.to_owned(),
                });
            }
        }

        if pts.len() < 2 {
            continue;
        }
        route_net_orthogonal(net.name(), &pts, &net.waypoints, &mut segments);
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut expand = |x: f64, y: f64| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    for c in &components {
        let (hw, hh) = if c.rot_cw % 180 == 90 {
            (c.half_h, c.half_w)
        } else {
            (c.half_w, c.half_h)
        };
        expand(c.center_x - hw, c.center_y - hh);
        expand(c.center_x + hw, c.center_y + hh);
        for p in &c.pins {
            expand(p.world_x, p.world_y);
        }
    }
    for s in &power_symbols {
        expand(s.center_x - 12.0, s.center_y - 12.0);
        expand(s.center_x + 12.0, s.center_y + 12.0);
    }
    for seg in &segments {
        expand(seg.x1, seg.y1);
        expand(seg.x2, seg.y2);
    }
    for lbl in &file.labels {
        expand(f64::from(lbl.at[0]), f64::from(lbl.at[1]));
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 120.0;
        max_y = 80.0;
    }

    Ok(ResolvedScene {
        components,
        power_symbols,
        segments,
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

fn resolve_component<'a>(
    c: &ComponentEntry,
    part: &'a PartFile,
    variant: Option<&'a Variant>,
    value: String,
    fallback_col: &mut usize,
    max_placed_x: f64,
) -> ResolvedComponent<'a> {
    let origin = c.at.map(|[x, y]| (f64::from(x), f64::from(y))).unwrap_or_else(|| {
        let col = *fallback_col;
        *fallback_col += 1;
        (max_placed_x + (col as f64) * 96.0, 48.0)
    });
    let rot_cw = c.rot % 360;

    struct RawPin {
        name: String,
        x: f64,
        y: f64,
        dir: Dir,
    }

    let (body, raw_pins) = if let Some(sch) = &c.schematic {
        let b = [
            f64::from(sch.body[0]),
            f64::from(sch.body[1]),
            f64::from(sch.body[2]),
            f64::from(sch.body[3]),
        ];
        let mut pins: Vec<RawPin> = sch
            .pins
            .iter()
            .map(|p| RawPin {
                name: p.pin.get_ref().clone(),
                x: f64::from(p.at[0]),
                y: f64::from(p.at[1]),
                dir: p.dir,
            })
            .collect();
        let existing: BTreeSet<String> = pins.iter().map(|p| p.name.clone()).collect();
        let mut extra_idx = 0usize;
        for nc in &c.nc {
            let name = nc.get_ref();
            if !existing.contains(name) {
                let py = b[1] + 12.0 + (extra_idx as f64) * 12.0;
                extra_idx += 1;
                pins.push(RawPin {
                    name: name.clone(),
                    x: b[2],
                    y: py.min(b[3]),
                    dir: Dir::E,
                });
            }
        }
        (b, pins)
    } else {
        let left_count = part.pins.len().div_ceil(2);
        let h = ((left_count.max(2) as f64) * 24.0).max(48.0);
        let w = 48.0;
        let mut pins = Vec::with_capacity(part.pins.len());
        for (i, pin) in part.pins.iter().enumerate() {
            if i < left_count {
                let y = 12.0 + (i as f64) * 24.0;
                pins.push(RawPin {
                    name: pin.name.clone(),
                    x: 0.0,
                    y,
                    dir: Dir::W,
                });
            } else {
                let y = 12.0 + ((i - left_count) as f64) * 24.0;
                pins.push(RawPin {
                    name: pin.name.clone(),
                    x: w,
                    y,
                    dir: Dir::E,
                });
            }
        }
        ([0.0, 0.0, w, h], pins)
    };

    let cx_local = (body[0] + body[2]) * 0.5;
    let cy_local = (body[1] + body[3]) * 0.5;
    let half_w = ((body[2] - body[0]).abs() * 0.5).max(6.0);
    let half_h = ((body[3] - body[1]).abs() * 0.5).max(6.0);

    let (rcx, rcy) = rotate_cw(cx_local, cy_local, rot_cw);
    let center_x = origin.0 + rcx;
    let center_y = origin.1 + rcy;

    let mut pins = Vec::with_capacity(raw_pins.len());
    for RawPin {
        name,
        x: px,
        y: py,
        dir,
    } in raw_pins
    {
        let dx = px - cx_local;
        let dy = py - cy_local;
        let (rdx, rdy) = rotate_cw(dx, dy, rot_cw);
        let number = pin_number(part, &name).unwrap_or_else(|| name.clone());
        pins.push(ResolvedPin {
            name,
            number,
            local_dx: dx,
            local_dy: dy,
            dir,
            world_x: center_x + rdx,
            world_y: center_y + rdy,
        });
    }

    let mut sig = format!("{}:{:.0}x{:.0}:", part.part.id, half_w * 2.0, half_h * 2.0);
    for p in &pins {
        let _ = write!(sig, "{},", p.number);
    }
    let lib_key = format!("Slabvolt:{}_{}", sanitize_ident(&part.part.id), fnv1a_32_hex(&sig));

    ResolvedComponent {
        refdes: c.reference().to_owned(),
        part,
        variant,
        value,
        lib_key,
        rot_cw,
        center_x,
        center_y,
        half_w,
        half_h,
        pins,
        nc_pins: c.nc.iter().map(|s| s.get_ref().clone()).collect(),
    }
}

fn symbol_pin_world(sym: &SymbolEntry) -> (f64, f64, Dir) {
    let origin = (f64::from(sym.at[0]), f64::from(sym.at[1]));
    let rot_cw = sym.rot % 360;
    if let Some(p) = sym.pins.first() {
        let (rx, ry) = rotate_cw(f64::from(p.at[0]), f64::from(p.at[1]), rot_cw);
        (origin.0 + rx, origin.1 + ry, rotate_dir_cw(p.dir, rot_cw))
    } else {
        (origin.0, origin.1, Dir::N)
    }
}

fn resolve_power_symbol(sym: &SymbolEntry, idx: usize, default_ground: &str) -> ResolvedPowerSymbol {
    let (px, py, _) = symbol_pin_world(sym);
    let is_ground = sym.kind.get_ref().eq_ignore_ascii_case("ground");
    let net_name = if is_ground {
        default_ground.to_ascii_uppercase()
    } else {
        sym.net
            .clone()
            .unwrap_or_else(|| sym.reference().to_owned())
            .to_ascii_uppercase()
    };
    let lib_id = if is_ground {
        "power:GND".to_owned()
    } else {
        format!("power:{}", sanitize_ident(&net_name))
    };
    ResolvedPowerSymbol {
        refdes: format!("#PWR{idx:02}"),
        net_name,
        lib_id,
        rot_cw: sym.rot % 360,
        center_x: px,
        center_y: py,
    }
}

fn route_net_orthogonal(net_name: &str, pts: &[(f64, f64)], waypoints: &[[f32; 2]], out: &mut Vec<RoutedSegment>) {
    if !waypoints.is_empty() {
        let mut prev = pts[0];
        for wp in waypoints {
            let next = (f64::from(wp[0]), f64::from(wp[1]));
            push_manhattan(net_name, prev, next, out);
            prev = next;
        }
        for &target in &pts[1..] {
            push_manhattan(net_name, prev, target, out);
            prev = target;
        }
        return;
    }

    if pts.len() == 2 {
        push_manhattan(net_name, pts[0], pts[1], out);
        return;
    }

    // For 3+ pins, route a horizontal trunk through the first pin's Y and tap
    // every pin orthogonally onto the trunk, splitting trunk spans at each tap
    // so KiCad sees explicit T-junction vertices.
    let trunk_y = pts[0].1;
    let mut xs: Vec<f64> = pts.iter().map(|(x, _)| *x).collect();
    xs.sort_by(|a, b| a.total_cmp(b));
    xs.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    for pair in xs.windows(2) {
        push_manhattan(net_name, (pair[0], trunk_y), (pair[1], trunk_y), out);
    }
    for &(x, y) in pts {
        if (y - trunk_y).abs() >= 1e-4 {
            push_manhattan(net_name, (x, trunk_y), (x, y), out);
        }
    }
}

fn push_manhattan(net_name: &str, a: (f64, f64), b: (f64, f64), out: &mut Vec<RoutedSegment>) {
    const EPS: f64 = 1e-4;
    if (a.0 - b.0).abs() < EPS && (a.1 - b.1).abs() < EPS {
        return;
    }
    if (a.0 - b.0).abs() < EPS || (a.1 - b.1).abs() < EPS {
        out.push(RoutedSegment {
            net: net_name.to_owned(),
            x1: a.0,
            y1: a.1,
            x2: b.0,
            y2: b.1,
        });
    } else {
        let elbow = (b.0, a.1);
        out.push(RoutedSegment {
            net: net_name.to_owned(),
            x1: a.0,
            y1: a.1,
            x2: elbow.0,
            y2: elbow.1,
        });
        out.push(RoutedSegment {
            net: net_name.to_owned(),
            x1: elbow.0,
            y1: elbow.1,
            x2: b.0,
            y2: b.1,
        });
    }
}

fn emit_kicad_sch(file: &CircuitFile, scene: &ResolvedScene<'_>, options: &FabOptions) -> String {
    let to_mm = |px: f64, origin: f64| PAGE_MARGIN_MM + (px - origin) * PX_TO_MM;
    let width_mm = (scene.max_x - scene.min_x) * PX_TO_MM + PAGE_MARGIN_MM * 2.0;
    let height_mm = (scene.max_y - scene.min_y) * PX_TO_MM + PAGE_MARGIN_MM * 2.0;
    let paper = if width_mm > 297.0 || height_mm > 210.0 {
        "A3"
    } else {
        "A4"
    };

    let project_name = options
        .source
        .as_deref()
        .unwrap_or(&file.circuit.name)
        .trim_end_matches(".circuit.toml");
    let root_uuid = det_uuid(&format!("root:{}", file.circuit.name));

    let mut out = String::with_capacity(8192);
    out.push_str("(kicad_sch\n");
    let _ = writeln!(out, "  (version {KICAD_SCH_VERSION})");
    out.push_str("  (generator \"slabvolt\")\n");
    let _ = writeln!(out, "  (generator_version {})", quote(env!("CARGO_PKG_VERSION")));
    let _ = writeln!(out, "  (uuid {})", quote(&root_uuid));
    let _ = writeln!(out, "  (paper {paper:?})");

    out.push_str("  (title_block\n");
    let _ = writeln!(out, "    (title {})", quote(&file.circuit.name));
    if let Some(src) = &options.source {
        let _ = writeln!(out, "    (comment 1 {})", quote(src));
    }
    if let Some(desc) = &file.circuit.description {
        let _ = writeln!(out, "    (comment 2 {})", quote(desc));
    }
    out.push_str("  )\n");

    out.push_str("  (lib_symbols\n");
    let mut emitted_libs: BTreeMap<&str, &ResolvedComponent<'_>> = BTreeMap::new();
    for c in &scene.components {
        emitted_libs.entry(c.lib_key.as_str()).or_insert(c);
    }
    for (lib_id, comp) in emitted_libs {
        emit_lib_symbol(&mut out, lib_id, comp);
    }
    let mut emitted_pwr: BTreeMap<&str, &str> = BTreeMap::new();
    for p in &scene.power_symbols {
        emitted_pwr.entry(p.lib_id.as_str()).or_insert(p.net_name.as_str());
    }
    for (lib_id, net_name) in emitted_pwr {
        emit_power_lib_symbol(&mut out, lib_id, net_name);
    }
    out.push_str("  )\n");

    let mut endpoint_counts: BTreeMap<(String, i64, i64), usize> = BTreeMap::new();
    for seg in &scene.segments {
        let x1 = to_mm(seg.x1, scene.min_x);
        let y1 = to_mm(seg.y1, scene.min_y);
        let x2 = to_mm(seg.x2, scene.min_x);
        let y2 = to_mm(seg.y2, scene.min_y);
        *endpoint_counts
            .entry((seg.net.clone(), quant(x1), quant(y1)))
            .or_insert(0) += 1;
        *endpoint_counts
            .entry((seg.net.clone(), quant(x2), quant(y2)))
            .or_insert(0) += 1;
    }
    for ((net, qx, qy), count) in &endpoint_counts {
        if *count >= 3 {
            let x = *qx as f64 / 100.0;
            let y = *qy as f64 / 100.0;
            let uuid = det_uuid(&format!("junc:{net}:{qx}:{qy}"));
            let _ = writeln!(
                out,
                "  (junction (at {x:.2} {y:.2}) (diameter 0) (color 0 0 0 0) (uuid {}))",
                quote(&uuid)
            );
        }
    }

    for comp in &scene.components {
        for nc_pin in &comp.nc_pins {
            if let Some(pin) = comp.pins.iter().find(|p| p.name == *nc_pin || p.number == *nc_pin) {
                let x = to_mm(pin.world_x, scene.min_x);
                let y = to_mm(pin.world_y, scene.min_y);
                let uuid = det_uuid(&format!("nc:{}:{nc_pin}", comp.refdes));
                let _ = writeln!(out, "  (no_connect (at {x:.2} {y:.2}) (uuid {}))", quote(&uuid));
            }
        }
    }

    for (idx, seg) in scene.segments.iter().enumerate() {
        let x1 = to_mm(seg.x1, scene.min_x);
        let y1 = to_mm(seg.y1, scene.min_y);
        let x2 = to_mm(seg.x2, scene.min_x);
        let y2 = to_mm(seg.y2, scene.min_y);
        let uuid = det_uuid(&format!("wire:{idx}:{}:{x1:.2}:{y1:.2}:{x2:.2}:{y2:.2}", seg.net));
        let _ = writeln!(
            out,
            "  (wire (pts (xy {x1:.2} {y1:.2}) (xy {x2:.2} {y2:.2})) (stroke (width 0) (type default)) (uuid {}))",
            quote(&uuid)
        );
    }

    for (idx, lbl) in file.labels.iter().enumerate() {
        let x = to_mm(f64::from(lbl.at[0]), scene.min_x);
        let y = to_mm(f64::from(lbl.at[1]), scene.min_y);
        let krot = (360 - (lbl.rot % 360)) % 360;
        let uuid = det_uuid(&format!("lbl:{idx}:{}:{x:.2}:{y:.2}", lbl.net()));
        match lbl.kind {
            LabelKind::Local => {
                let _ = writeln!(
                    out,
                    "  (label {} (at {x:.2} {y:.2} {krot}) (fields_autoplaced yes) (effects (font (size 1.27 1.27)) (justify left bottom)) (uuid {}))",
                    quote(lbl.net()),
                    quote(&uuid)
                );
            }
            LabelKind::Global | LabelKind::OffSheet => {
                let _ = writeln!(
                    out,
                    "  (global_label {} (shape bidirectional) (at {x:.2} {y:.2} {krot}) (fields_autoplaced yes) (effects (font (size 1.27 1.27)) (justify left bottom)) (uuid {}))",
                    quote(lbl.net()),
                    quote(&uuid)
                );
            }
        }
    }

    for comp in &scene.components {
        let sx = to_mm(comp.center_x, scene.min_x);
        let sy = to_mm(comp.center_y, scene.min_y);
        let krot = (360 - (comp.rot_cw % 360)) % 360;
        let uuid = det_uuid(&format!("sym:{}", comp.refdes));
        let footprint = comp.variant.and_then(|v| v.footprint.as_deref()).unwrap_or("");
        let mpn = comp.variant.map_or("", |v| v.mpn.as_str());
        let manufacturer = comp.variant.map_or("", |v| v.manufacturer.as_str());
        let lcsc = comp.variant.and_then(lcsc_sku).unwrap_or("");
        let label_y = sy - comp.half_h * PX_TO_MM - 2.0;

        let _ = writeln!(
            out,
            "  (symbol (lib_id {}) (at {sx:.2} {sy:.2} {krot}) (unit 1)",
            quote(&comp.lib_key)
        );
        out.push_str("    (exclude_from_sim no) (in_bom yes) (on_board yes) (dnp no)\n");
        let _ = writeln!(out, "    (uuid {})", quote(&uuid));
        let _ = writeln!(
            out,
            "    (property \"Reference\" {} (at {sx:.2} {label_y:.2} 0) (effects (font (size 1.27 1.27))))",
            quote(&comp.refdes)
        );
        let _ = writeln!(
            out,
            "    (property \"Value\" {} (at {sx:.2} {:.2} 0) (effects (font (size 1.27 1.27))))",
            quote(&comp.value),
            sy + comp.half_h * PX_TO_MM + 2.0
        );
        let _ = writeln!(
            out,
            "    (property \"Footprint\" {} (at {sx:.2} {sy:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))",
            quote(footprint)
        );
        let _ = writeln!(
            out,
            "    (property \"Datasheet\" \"~\" (at {sx:.2} {sy:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))"
        );
        let _ = writeln!(
            out,
            "    (property \"MPN\" {} (at {sx:.2} {sy:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))",
            quote(mpn)
        );
        let _ = writeln!(
            out,
            "    (property \"Manufacturer\" {} (at {sx:.2} {sy:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))",
            quote(manufacturer)
        );
        let _ = writeln!(
            out,
            "    (property \"LCSC\" {} (at {sx:.2} {sy:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))",
            quote(lcsc)
        );
        for p in &comp.pins {
            let puuid = det_uuid(&format!("pin:{}:{}", comp.refdes, p.number));
            let _ = writeln!(out, "    (pin {} (uuid {}))", quote(&p.number), quote(&puuid));
        }
        out.push_str("    (instances\n");
        let _ = writeln!(out, "      (project {}", quote(project_name));
        let _ = writeln!(
            out,
            "        (path {} (reference {}) (unit 1))",
            quote(&format!("/{root_uuid}")),
            quote(&comp.refdes)
        );
        out.push_str("      )\n    )\n  )\n");
    }

    for pwr in &scene.power_symbols {
        let sx = to_mm(pwr.center_x, scene.min_x);
        let sy = to_mm(pwr.center_y, scene.min_y);
        let krot = (360 - (pwr.rot_cw % 360)) % 360;
        let uuid = det_uuid(&format!("pwr:{}", pwr.refdes));
        let puuid = det_uuid(&format!("pwrpin:{}", pwr.refdes));
        let _ = writeln!(
            out,
            "  (symbol (lib_id {}) (at {sx:.2} {sy:.2} {krot}) (unit 1)",
            quote(&pwr.lib_id)
        );
        out.push_str("    (exclude_from_sim no) (in_bom no) (on_board no) (dnp no)\n");
        let _ = writeln!(out, "    (uuid {})", quote(&uuid));
        let _ = writeln!(
            out,
            "    (property \"Reference\" {} (at {sx:.2} {:.2} 0) (effects (font (size 1.27 1.27)) (hide yes)))",
            quote(&pwr.refdes),
            sy + 3.81
        );
        let _ = writeln!(
            out,
            "    (property \"Value\" {} (at {sx:.2} {:.2} 0) (effects (font (size 1.27 1.27))))",
            quote(&pwr.net_name),
            sy + 3.81
        );
        let _ = writeln!(out, "    (pin \"1\" (uuid {}))", quote(&puuid));
        out.push_str("    (instances\n");
        let _ = writeln!(out, "      (project {}", quote(project_name));
        let _ = writeln!(
            out,
            "        (path {} (reference {}) (unit 1))",
            quote(&format!("/{root_uuid}")),
            quote(&pwr.refdes)
        );
        out.push_str("      )\n    )\n  )\n");
    }

    out.push_str("  (sheet_instances\n    (path \"/\" (page \"1\"))\n  )\n)\n");
    out
}

fn emit_lib_symbol(out: &mut String, lib_id: &str, comp: &ResolvedComponent<'_>) {
    let hw = comp.half_w * PX_TO_MM;
    let hh = comp.half_h * PX_TO_MM;
    let ref_prefix = comp
        .refdes
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect::<String>();
    let ref_prefix = if ref_prefix.is_empty() {
        "U"
    } else {
        ref_prefix.as_str()
    };

    let _ = writeln!(
        out,
        "    (symbol {} (pin_names (offset 1.016)) (exclude_from_sim no) (in_bom yes) (on_board yes)",
        quote(lib_id)
    );
    let _ = writeln!(
        out,
        "      (property \"Reference\" {} (at 0 {:.2} 0) (effects (font (size 1.27 1.27))))",
        quote(ref_prefix),
        hh + 1.5
    );
    let _ = writeln!(
        out,
        "      (property \"Value\" {} (at 0 {:.2} 0) (effects (font (size 1.27 1.27))))",
        quote(&comp.part.part.name),
        -(hh + 1.5)
    );
    out.push_str("      (property \"Footprint\" \"\" (at 0 0 0) (effects (font (size 1.27 1.27)) (hide yes)))\n");
    out.push_str("      (property \"Datasheet\" \"~\" (at 0 0 0) (effects (font (size 1.27 1.27)) (hide yes)))\n");

    let short = lib_id.split_once(':').map_or(lib_id, |(_, s)| s);
    let _ = writeln!(out, "      (symbol {}", quote(&format!("{short}_0_1")));
    let _ = writeln!(
        out,
        "        (rectangle (start {:.2} {:.2}) (end {:.2} {:.2}) (stroke (width 0.254) (type default)) (fill (type background)))",
        -hw, hh, hw, -hh
    );
    out.push_str("      )\n");

    let _ = writeln!(out, "      (symbol {}", quote(&format!("{short}_1_1")));
    for p in &comp.pins {
        let lx = p.local_dx * PX_TO_MM;
        let ly = -p.local_dy * PX_TO_MM;
        let angle = match p.dir {
            Dir::W => 0,
            Dir::S => 90,
            Dir::E => 180,
            Dir::N => 270,
        };
        let _ = writeln!(
            out,
            "        (pin passive line (at {lx:.2} {ly:.2} {angle}) (length 0) (name {} (effects (font (size 1.27 1.27)))) (number {} (effects (font (size 1.27 1.27)))))",
            quote(&p.name),
            quote(&p.number)
        );
    }
    out.push_str("      )\n    )\n");
}

fn emit_power_lib_symbol(out: &mut String, lib_id: &str, net_name: &str) {
    let short = lib_id.split_once(':').map_or(lib_id, |(_, s)| s);
    let _ = writeln!(
        out,
        "    (symbol {} (power) (pin_numbers hide) (pin_names (offset 0) hide) (exclude_from_sim no) (in_bom no) (on_board no)",
        quote(lib_id)
    );
    out.push_str(
        "      (property \"Reference\" \"#PWR\" (at 0 -3.81 0) (effects (font (size 1.27 1.27)) (hide yes)))\n",
    );
    let _ = writeln!(
        out,
        "      (property \"Value\" {} (at 0 -3.81 0) (effects (font (size 1.27 1.27))))",
        quote(net_name)
    );
    let _ = writeln!(out, "      (symbol {}", quote(&format!("{short}_0_1")));
    out.push_str("        (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0) (type default)) (fill (type none)))\n");
    out.push_str("      )\n");
    let _ = writeln!(out, "      (symbol {}", quote(&format!("{short}_1_1")));
    let _ = writeln!(
        out,
        "        (pin power_in line (at 0 0 270) (length 0) (name {} (effects (font (size 1.27 1.27)))) (number \"1\" (effects (font (size 1.27 1.27)))))",
        quote(net_name)
    );
    out.push_str("      )\n    )\n");
}

fn rotate_cw(x: f64, y: f64, rot_cw: u16) -> (f64, f64) {
    match rot_cw % 360 {
        90 => (-y, x),
        180 => (-x, -y),
        270 => (y, -x),
        _ => (x, y),
    }
}

fn rotate_dir_cw(dir: Dir, rot_cw: u16) -> Dir {
    let steps = (rot_cw / 90) % 4;
    let mut d = dir;
    for _ in 0..steps {
        d = match d {
            Dir::N => Dir::E,
            Dir::E => Dir::S,
            Dir::S => Dir::W,
            Dir::W => Dir::N,
        };
    }
    d
}

fn quant(mm: f64) -> i64 {
    (mm * 100.0).round() as i64
}

fn sanitize_ident(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn fnv1a_32_hex(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
}

fn det_uuid(key: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_dc4c_8601_ec8c;
    for b in key.bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(b.wrapping_add(0x5a));
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
    }
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&h1.to_be_bytes());
    b[8..].copy_from_slice(&h2.to_be_bytes());
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}
