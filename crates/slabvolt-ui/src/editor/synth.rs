//! Synthesise `[component.schematic]` and `[[symbol]]` geometry from
//! `part.toml` `[symbol]` data on the 4-unit grid (E2).

use slabvolt_circuit::{ComponentEntry, ComponentSchematic, Dir, SchematicPin, SymbolEntry, spanned};
use slabvolt_parts::PartFile;

use super::doc::{CircuitDocument, GRID, rotate_geometry, snap, snap_pt};
use super::palette::{PaletteEntry, PaletteItemKind};

fn parse_dir(s: &str) -> Dir {
    match s {
        "N" | "n" => Dir::N,
        "E" | "e" => Dir::E,
        "S" | "s" => Dir::S,
        _ => Dir::W,
    }
}

fn snap_body(b: [f32; 4]) -> [f32; 4] {
    let x0 = snap(b[0].min(b[2]));
    let y0 = snap(b[1].min(b[3]));
    let x1 = snap(b[0].max(b[2])).max(x0 + GRID);
    let y1 = snap(b[1].max(b[3])).max(y0 + GRID);
    [x0, y0, x1, y1]
}

fn make_pin(pin: &str, name: Option<&str>, at: [f32; 2], dir: Dir) -> SchematicPin {
    let display = name.filter(|n| !n.is_empty() && *n != pin).map(str::to_owned);
    SchematicPin {
        pin: spanned(pin.to_owned()),
        id: None,
        name: display,
        at: snap_pt(at),
        dir,
        stub: false,
        slide: None,
    }
}

/// Synthesise a grid-snapped `[component.schematic]` block from a library
/// `part.toml`'s `[symbol]`, rotated clockwise by `rot` degrees (`0 | 90 | 180 | 270`).
pub fn synthesize_schematic(part: &PartFile, rot: u16) -> ComponentSchematic {
    let mut body = part
        .symbol
        .as_ref()
        .map(|s| snap_body(s.body))
        .unwrap_or([0.0, 0.0, 80.0, 48.0]);

    let mut pins: Vec<SchematicPin> = if let Some(sym) = &part.symbol
        && !sym.anchors.is_empty()
    {
        sym.anchors
            .iter()
            .map(|a| {
                let pin_name = part
                    .pins
                    .iter()
                    .find(|p| p.number == a.pin || p.name == a.pin)
                    .map(|p| p.name.as_str());
                make_pin(&a.pin, pin_name, a.at, parse_dir(&a.dir))
            })
            .collect()
    } else {
        // Box symbol without explicit anchors: lay out [[pin]] entries evenly
        // on the West (left) and East (right) edges, spaced on GRID multiples.
        let n = part.pins.len();
        let left_count = n.div_ceil(2);
        let right_count = n.saturating_sub(left_count);
        let max_side = left_count.max(right_count);
        let pitch = 4.0 * GRID; // 16.0 schematic units between adjacent IC pins
        let top_pad = 5.0 * GRID; // 20.0 units for box title
        let bot_pad = 3.0 * GRID;
        let needed_h = if max_side == 0 {
            body[3] - body[1]
        } else {
            top_pad + ((max_side.saturating_sub(1)) as f32) * pitch + bot_pad
        };
        let min_w = (body[2] - body[0]).max(20.0 * GRID);
        body[2] = snap(body[0] + min_w);
        if body[3] - body[1] < needed_h {
            body[3] = snap(body[1] + needed_h);
        }

        let mut out = Vec::with_capacity(n);
        for (i, p) in part.pins.iter().enumerate() {
            // Circuit files name pins (`U1.GPIO8`), and pin numbers do not
            // resolve (`library::pin_named`), so synthesised pins use names.
            let pin_id = if p.name.is_empty() { &p.number } else { &p.name };
            if i < left_count {
                let y = snap(body[1] + top_pad + (i as f32) * pitch);
                out.push(make_pin(pin_id, Some(&p.name), [body[0], y], Dir::W));
            } else {
                let j = i - left_count;
                // DIP-style: right side runs bottom-to-top or top-to-bottom cleanly spaced
                let y = snap(body[1] + top_pad + (j as f32) * pitch);
                out.push(make_pin(pin_id, Some(&p.name), [body[2], y], Dir::E));
            }
        }
        out
    };

    let steps = (rot / 90) % 4;
    if steps != 0 {
        rotate_geometry(&mut body, &mut pins, steps);
    }

    ComponentSchematic {
        id: None,
        label: None,
        groups: Vec::new(),
        body,
        pins,
    }
}

/// Build a ready-to-place `ComponentEntry` for `entry` at world position `at`
/// and clockwise rotation `rot`, with auto-numbered refdes and default params.
pub fn build_component_entry(
    doc: &CircuitDocument,
    entry: &PaletteEntry,
    part: &PartFile,
    at: [f32; 2],
    rot: u16,
) -> ComponentEntry {
    let rot = (rot / 90 % 4) * 90;
    let refdes = doc.allocate_ref(&entry.ref_prefix);
    let schematic = synthesize_schematic(part, rot);
    ComponentEntry {
        reference: spanned(refdes),
        part: spanned(part.part.id.clone()),
        at: Some(snap_pt(at)),
        rot,
        seed: None,
        firmware: None,
        nc: Vec::new(),
        params: entry.default_params.clone(),
        schematic: Some(schematic),
        breadboard: None,
    }
}

/// Build a ready-to-place `SymbolEntry` (ground or power) at world position `at`
/// and clockwise rotation `rot`, with auto-numbered refdes.
pub fn build_symbol_entry(
    doc: &CircuitDocument,
    kind: &PaletteItemKind,
    at: [f32; 2],
    rot: u16,
) -> Option<SymbolEntry> {
    let rot = (rot / 90 % 4) * 90;
    let steps = (rot / 90) % 4;
    match kind {
        PaletteItemKind::GroundSymbol => {
            let refdes = doc.allocate_ref("GND");
            let mut body = [0.0, 0.0, 24.0, 12.0];
            let mut pins = vec![make_pin("1", None, [12.0, 0.0], Dir::N)];
            if steps != 0 {
                rotate_geometry(&mut body, &mut pins, steps);
            }
            Some(SymbolEntry {
                kind: spanned("ground".to_owned()),
                reference: spanned(refdes),
                id: None,
                net: None,
                groups: Vec::new(),
                at: snap_pt(at),
                rot,
                body,
                pins,
            })
        }
        PaletteItemKind::PowerSymbol { ref_prefix, net } => {
            let refdes = doc.allocate_ref(ref_prefix);
            let mut body = [0.0, 0.0, 24.0, 12.0];
            let mut pins = vec![make_pin("1", None, [12.0, 12.0], Dir::S)];
            if steps != 0 {
                rotate_geometry(&mut body, &mut pins, steps);
            }
            Some(SymbolEntry {
                kind: spanned("power".to_owned()),
                reference: spanned(refdes),
                id: None,
                net: Some(net.clone()),
                groups: Vec::new(),
                at: snap_pt(at),
                rot,
                body,
                pins,
            })
        }
        PaletteItemKind::Part(_) => None,
    }
}

/// Extract the alphabetic prefix from a reference designator (e.g. `"R12"` -> `"R"`,
/// `"GND1"` -> `"GND"`). Falls back to `"U"` when no leading ASCII letters exist.
pub fn ref_prefix_from_ref(refdes: &str) -> &str {
    let end = refdes.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(refdes.len());
    if end == 0 { "U" } else { &refdes[..end] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{EditCommand, catalog};

    #[test]
    fn synthesize_anchored_resistor_snaps_and_rotates() {
        let cat = catalog();
        let part = cat.part_file("generic.resistor").expect("resistor part");

        let s0 = synthesize_schematic(part, 0);
        assert_eq!(s0.body, [0.0, 0.0, 24.0, 48.0]);
        assert_eq!(s0.pins.len(), 2);
        assert_eq!(s0.pins[0].pin.get_ref(), "1");
        assert_eq!(s0.pins[0].at, [12.0, 0.0]);
        assert_eq!(s0.pins[0].dir, Dir::N);
        assert_eq!(s0.pins[1].pin.get_ref(), "2");
        assert_eq!(s0.pins[1].at, [12.0, 48.0]);
        assert_eq!(s0.pins[1].dir, Dir::S);

        // 90 deg CW: vertical resistor becomes horizontal (width 48, height 24), pins point E and W
        let s90 = synthesize_schematic(part, 90);
        let w90 = s90.body[2] - s90.body[0];
        let h90 = s90.body[3] - s90.body[1];
        assert!((w90 - 48.0).abs() < 1e-4, "expected width 48, got {w90}");
        assert!((h90 - 24.0).abs() < 1e-4, "expected height 24, got {h90}");
        assert_eq!(s90.pins[0].dir, Dir::E);
        assert_eq!(s90.pins[1].dir, Dir::W);
        for p in &s90.pins {
            assert_eq!(p.at, snap_pt(p.at), "pin {} not on GRID", p.pin.get_ref());
        }
    }

    #[test]
    fn synthesize_box_logic_ic_lays_out_all_pins_on_grid() {
        let cat = catalog();
        let part = cat.part_file("ti.sn74hc00n").expect("74HC00 part");

        let s = synthesize_schematic(part, 0);
        assert_eq!(s.pins.len(), part.pins.len());
        assert_eq!(s.pins.len(), 14);
        assert!(s.body[2] > s.body[0] && s.body[3] > s.body[1]);
        // Every pin is snapped to GRID and lies on a body edge with outward dir
        for p in &s.pins {
            assert_eq!(p.at, snap_pt(p.at));
            assert!(matches!(p.dir, Dir::W | Dir::E | Dir::N | Dir::S));
        }
        // No two pins occupy the same coordinates
        for i in 0..s.pins.len() {
            for j in (i + 1)..s.pins.len() {
                assert_ne!(s.pins[i].at, s.pins[j].at, "overlapping pins {} and {}", i, j);
            }
        }
    }

    #[test]
    fn every_catalog_part_synthesizes_and_places_with_valid_canonical_toml() {
        let cat = catalog();
        for entry in cat.entries() {
            let mut doc = CircuitDocument::new_empty();
            match &entry.kind {
                PaletteItemKind::Part(part_id) => {
                    let part = cat.part_file(part_id).expect("part file");
                    let comp = build_component_entry(&doc, entry, part, [103.0, 57.0], 0);
                    assert_eq!(comp.at, Some([104.0, 56.0]), "position must snap to GRID");
                    assert!(comp.reference().starts_with(&entry.ref_prefix));
                    doc.apply(EditCommand::PlaceComponent { entry: Box::new(comp) })
                        .unwrap_or_else(|e| panic!("failed to place {part_id}: {e}"));
                }
                PaletteItemKind::GroundSymbol | PaletteItemKind::PowerSymbol { .. } => {
                    let sym = build_symbol_entry(&doc, &entry.kind, [103.0, 57.0], 0).expect("symbol entry");
                    assert_eq!(sym.at, [104.0, 56.0]);
                    let net = sym.net.clone();
                    doc.apply(EditCommand::PlaceSymbol {
                        entry: Box::new(sym),
                        net,
                    })
                    .unwrap_or_else(|e| panic!("failed to place {}: {e}", entry.id));
                }
            }
            // Canonical save must round-trip cleanly through parser & validator
            let text = doc.save_canonical();
            slabvolt_circuit::parse(&text).unwrap_or_else(|e| panic!("{} failed canonical parse: {e}", entry.id));
        }
    }

    #[test]
    fn ref_prefix_from_ref_splits_letters_and_digits() {
        assert_eq!(ref_prefix_from_ref("R1"), "R");
        assert_eq!(ref_prefix_from_ref("RV12"), "RV");
        assert_eq!(ref_prefix_from_ref("GND3"), "GND");
        assert_eq!(ref_prefix_from_ref("PSU1"), "PSU");
        assert_eq!(ref_prefix_from_ref("123"), "U");
    }

    #[test]
    fn from_circuit_synthesizes_when_inline_schematic_is_absent() {
        let cat = catalog();
        let entry = cat.by_id("generic.resistor").expect("resistor");
        let part = cat.part_file("generic.resistor").expect("resistor part");
        let mut doc = CircuitDocument::new_empty();
        let mut comp = build_component_entry(&doc, entry, part, [120.0, 80.0], 90);
        // Strip inline schematic to verify from_circuit fallback
        comp.schematic = None;
        doc.file.components.push(comp);

        let sch = crate::wiring::from_circuit(&doc.file, &|_, _| None)
            .expect("from_circuit should synthesize missing schematic");
        assert_eq!(sch.components.len(), 1);
        assert_eq!(sch.components[0].pins.len(), 2);
        assert_eq!(sch.components[0].pins[0].direction, crate::wiring::Direction::East);
    }
}
