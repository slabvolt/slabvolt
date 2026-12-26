//! Headless interactive wiring, waypoint re-editing, net labels, and routing
//! verification (E3).

use slabvolt_circuit::{CircuitFile, LabelEntry, LabelKind, spanned, validate};

use crate::wiring::{self, Point, Schematic};

use super::doc::{CircuitDocument, DocError, EditCommand, PinRef, snap, snap_pt};
use super::palette::PaletteCatalog;
use super::synth::synthesize_schematic;

/// Default world-unit hit radius for pins.
pub const PIN_HIT_RADIUS: f32 = 6.0;
/// Default world-unit hit radius for orthogonal wire segments.
pub const WIRE_HIT_RADIUS: f32 = 5.0;
/// Default world-unit hit radius for placed `[[label]]` markers.
pub const LABEL_HIT_RADIUS: f32 = 12.0;
/// Default world-unit hit radius for waypoint handles.
pub const WAYPOINT_HIT_RADIUS: f32 = 6.0;

/// Hit-test match on a component or symbol pin.
#[derive(Debug, Clone, PartialEq)]
pub struct PinHit {
    /// Terminal reference (`REF.PIN`).
    pub pin: PinRef,
    /// Pin position in world coordinates.
    pub pos: [f32; 2],
    /// Name of the net currently holding this pin, if any.
    pub net: Option<String>,
}

/// Hit-test match on an orthogonal routed wire segment.
#[derive(Debug, Clone, PartialEq)]
pub struct WireSegmentHit {
    /// Net id owning the segment.
    pub net: String,
    /// Segment start in world coordinates.
    pub a: [f32; 2],
    /// Segment end in world coordinates.
    pub b: [f32; 2],
    /// True when the segment is horizontal (`a.y == b.y`).
    pub horizontal: bool,
    /// Closest point on the segment to the pointer.
    pub projected: [f32; 2],
}

/// Anchor where an interactive wire draw began.
#[derive(Debug, Clone, PartialEq)]
pub enum WireStart {
    /// Started directly on a component or symbol pin.
    Pin(PinRef),
    /// Branched off an existing routed net segment (T-junction).
    Net {
        /// Net id being branched from.
        net: String,
        /// Grid-snapped anchor point on the net segment.
        anchor: [f32; 2],
    },
}

/// Outcome of a single canvas click while the Wire tool is active.
#[derive(Debug, Clone, PartialEq)]
pub enum WireClickOutcome {
    /// Click did not hit a valid start target (empty canvas before starting).
    Ignored,
    /// Wire draw started from a pin or existing wire segment.
    Started(WireStart),
    /// Clicked empty grid while drawing: added an intermediate waypoint.
    WaypointAdded([f32; 2]),
    /// Completed the connection onto a target pin or wire.
    Connected {
        /// Surviving net name after the connection/merge.
        net: String,
    },
}

/// Result of placing a `[[label]]` on a wire or pin.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelPlaceOutcome {
    /// Final net name the label attaches to.
    pub net: String,
    /// Previous net name if placing the label merged two nets.
    pub merged_from: Option<String>,
    /// Grid-snapped anchor point of the placed label.
    pub at: [f32; 2],
}

/// Result of routing a document and verifying `wiring::check` invariants.
#[derive(Debug, Clone)]
pub struct RouteReport {
    /// Routed schematic ready for rendering and hit-testing.
    pub schematic: Schematic,
    /// Non-blocking human-readable invariant violation summaries (empty when clean).
    pub violations: Vec<String>,
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn net_of_pin(file: &CircuitFile, reference: &str, pin: &str) -> Option<String> {
    let want = format!("{reference}.{pin}").to_lowercase();
    file.nets
        .iter()
        .find(|n| n.pins().any(|p| p.to_lowercase() == want))
        .map(|n| n.name().to_owned())
}

fn first_pin_of_net(file: &CircuitFile, net_name: &str) -> Option<PinRef> {
    let net = file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(net_name))?;
    let term = net.pins.first()?.get_ref();
    let (r, p) = validate::split_pin(term)?;
    Some(PinRef::new(r, p))
}

fn collect_all_pins(file: &CircuitFile, catalog: &PaletteCatalog) -> Vec<PinHit> {
    let mut out = Vec::new();
    for c in &file.components {
        let origin = c.at.unwrap_or([0.0, 0.0]);
        let synthesized;
        let pins = match &c.schematic {
            Some(sch) => &sch.pins,
            None => {
                let Some(part) = catalog.part_file(c.part_id()) else {
                    continue;
                };
                synthesized = synthesize_schematic(part, c.rot);
                &synthesized.pins
            }
        };
        for p in pins {
            let pos = [origin[0] + p.at[0], origin[1] + p.at[1]];
            let pin_name = p.pin.get_ref();
            out.push(PinHit {
                pin: PinRef::new(c.reference(), pin_name),
                pos,
                net: net_of_pin(file, c.reference(), pin_name),
            });
        }
    }
    for y in &file.symbols {
        for p in &y.pins {
            let pos = [y.at[0] + p.at[0], y.at[1] + p.at[1]];
            let pin_name = p.pin.get_ref();
            out.push(PinHit {
                pin: PinRef::new(y.reference(), pin_name),
                pos,
                net: net_of_pin(file, y.reference(), pin_name),
            });
        }
    }
    out
}

/// Resolve `pin` (`REF.PIN`) to its world-space coordinates.
pub fn pin_world_pos(file: &CircuitFile, catalog: &PaletteCatalog, pin: &PinRef) -> Option<[f32; 2]> {
    collect_all_pins(file, catalog)
        .into_iter()
        .find(|h| h.pin.reference.eq_ignore_ascii_case(&pin.reference) && h.pin.pin.eq_ignore_ascii_case(&pin.pin))
        .map(|h| h.pos)
}

/// Return the closest component or symbol pin within `radius` world units.
pub fn hit_test_pin(file: &CircuitFile, catalog: &PaletteCatalog, world_pt: [f32; 2], radius: f32) -> Option<PinHit> {
    let max_d2 = radius * radius;
    let mut best: Option<(f32, PinHit)> = None;
    for h in collect_all_pins(file, catalog) {
        let d2 = dist2(world_pt, h.pos);
        if d2 <= max_d2 && best.as_ref().is_none_or(|(bd2, _)| d2 < *bd2) {
            best = Some((d2, h));
        }
    }
    best.map(|(_, h)| h)
}

fn project_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> ([f32; 2], f32) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-6 {
        return (a, dist2(p, a));
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    let proj = [a[0] + dx * t, a[1] + dy * t];
    (proj, dist2(p, proj))
}

/// Return the closest orthogonal routed wire segment within `radius` world units.
pub fn hit_test_wire_segment(board: &Schematic, world_pt: [f32; 2], radius: f32) -> Option<WireSegmentHit> {
    let max_d2 = radius * radius;
    let mut best: Option<(f32, WireSegmentHit)> = None;
    for net in &board.nets {
        let Some(route) = &net.route else { continue };
        for poly in &route.polylines {
            for w in poly.windows(2) {
                let a = [w[0].x, w[0].y];
                let b = [w[1].x, w[1].y];
                if dist2(a, b) <= 1e-4 {
                    continue;
                }
                let horizontal = (a[1] - b[1]).abs() <= 1e-3;
                let vertical = (a[0] - b[0]).abs() <= 1e-3;
                if !horizontal && !vertical {
                    continue;
                }
                let (projected, d2) = project_to_segment(world_pt, a, b);
                if d2 <= max_d2 && best.as_ref().is_none_or(|(bd2, _)| d2 < *bd2) {
                    best = Some((
                        d2,
                        WireSegmentHit {
                            net: net.id.clone(),
                            a,
                            b,
                            horizontal,
                            projected,
                        },
                    ));
                }
            }
        }
    }
    best.map(|(_, hit)| hit)
}

/// Return the index of the closest placed `[[label]]` within `radius` world units.
pub fn hit_test_label(file: &CircuitFile, world_pt: [f32; 2], radius: f32) -> Option<usize> {
    let max_d2 = radius * radius;
    let mut best: Option<(f32, usize)> = None;
    for (idx, l) in file.labels.iter().enumerate() {
        let text_w = (l.net().len().max(2) as f32) * 6.0;
        let clamped_x = world_pt[0].clamp(l.at[0], l.at[0] + text_w);
        let clamped_y = world_pt[1].clamp(l.at[1] - 10.0, l.at[1] + 2.0);
        let d2 = dist2(world_pt, [clamped_x, clamped_y]).min(dist2(world_pt, l.at));
        if d2 <= max_d2 && best.as_ref().is_none_or(|(bd2, _)| d2 < *bd2) {
            best = Some((d2, idx));
        }
    }
    best.map(|(_, idx)| idx)
}

/// Return the index of the closest waypoint on `net` within `radius` world units.
pub fn hit_test_waypoint(file: &CircuitFile, net: &str, world_pt: [f32; 2], radius: f32) -> Option<usize> {
    let n = file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(net))?;
    let max_d2 = radius * radius;
    let mut best: Option<(f32, usize)> = None;
    for (idx, &wp) in n.waypoints.iter().enumerate() {
        let d2 = dist2(world_pt, wp);
        if d2 <= max_d2 && best.as_ref().is_none_or(|(bd2, _)| d2 < *bd2) {
            best = Some((d2, idx));
        }
    }
    best.map(|(_, idx)| idx)
}

/// Build an orthogonal rubber-band preview polyline from `start` through
/// `waypoints` to snapped `cursor`.
pub fn wire_preview_polyline(
    file: &CircuitFile,
    catalog: &PaletteCatalog,
    start: &WireStart,
    waypoints: &[[f32; 2]],
    cursor: [f32; 2],
) -> Vec<[f32; 2]> {
    let first = match start {
        WireStart::Pin(pin) => match pin_world_pos(file, catalog, pin) {
            Some(p) => p,
            None => return Vec::new(),
        },
        WireStart::Net { anchor, .. } => *anchor,
    };
    let mut anchors = Vec::with_capacity(waypoints.len() + 2);
    anchors.push(first);
    anchors.extend_from_slice(waypoints);
    anchors.push(snap_pt(cursor));

    let mut poly = vec![anchors[0]];
    for &next in &anchors[1..] {
        let prev = *poly.last().unwrap();
        if dist2(prev, next) <= 1e-4 {
            continue;
        }
        let horiz = (prev[1] - next[1]).abs() <= 1e-4;
        let vert = (prev[0] - next[0]).abs() <= 1e-4;
        if !horiz && !vert {
            poly.push([next[0], prev[1]]);
        }
        poly.push(next);
    }
    poly
}

/// Handle a left-click at `world_pt` while in Wire draw mode.
pub fn wire_click(
    doc: &mut CircuitDocument,
    board: &Schematic,
    catalog: &PaletteCatalog,
    start: &mut Option<WireStart>,
    waypoints: &mut Vec<[f32; 2]>,
    world_pt: [f32; 2],
) -> Result<WireClickOutcome, DocError> {
    if start.is_none() {
        if let Some(pin_hit) = hit_test_pin(&doc.file, catalog, world_pt, PIN_HIT_RADIUS) {
            let s = WireStart::Pin(pin_hit.pin);
            *start = Some(s.clone());
            waypoints.clear();
            return Ok(WireClickOutcome::Started(s));
        }
        if let Some(seg_hit) = hit_test_wire_segment(board, world_pt, WIRE_HIT_RADIUS) {
            let s = WireStart::Net {
                net: seg_hit.net,
                anchor: snap_pt(seg_hit.projected),
            };
            *start = Some(s.clone());
            waypoints.clear();
            return Ok(WireClickOutcome::Started(s));
        }
        return Ok(WireClickOutcome::Ignored);
    }

    let target_pin: Option<PinRef> = if let Some(pin_hit) = hit_test_pin(&doc.file, catalog, world_pt, PIN_HIT_RADIUS) {
        Some(pin_hit.pin)
    } else if let Some(seg_hit) = hit_test_wire_segment(board, world_pt, WIRE_HIT_RADIUS) {
        first_pin_of_net(&doc.file, &seg_hit.net)
    } else {
        None
    };

    if let Some(to_pin) = target_pin {
        let from_pin = match start.as_ref().unwrap() {
            WireStart::Pin(p) => p.clone(),
            WireStart::Net { net, .. } => match first_pin_of_net(&doc.file, net) {
                Some(p) => p,
                None => {
                    *start = None;
                    waypoints.clear();
                    return Ok(WireClickOutcome::Ignored);
                }
            },
        };
        if from_pin.reference.eq_ignore_ascii_case(&to_pin.reference) && from_pin.pin.eq_ignore_ascii_case(&to_pin.pin)
        {
            *start = None;
            waypoints.clear();
            return Ok(WireClickOutcome::Ignored);
        }
        let wps = std::mem::take(waypoints);
        doc.apply(EditCommand::ConnectPins {
            from: from_pin,
            to: to_pin.clone(),
            waypoints: wps,
        })?;
        *start = None;
        let net = net_of_pin(&doc.file, &to_pin.reference, &to_pin.pin).unwrap_or_default();
        return Ok(WireClickOutcome::Connected { net });
    }

    // Clicked empty grid: drop a clamped grid-snapped intermediate waypoint.
    let clamped = wiring::clamp_waypoint(board, Point::new(world_pt[0], world_pt[1]));
    let wp = [clamped.x, clamped.y];
    if !waypoints.last().is_some_and(|p| dist2(*p, wp) <= 1e-4) {
        waypoints.push(wp);
    }
    Ok(WireClickOutcome::WaypointAdded(wp))
}

/// Compute replacement waypoints for dragging an orthogonal segment
/// perpendicular to its axis to `current_world`, clamped out of obstacles.
pub fn segment_drag_waypoints(board: &Schematic, hit: &WireSegmentHit, current_world: [f32; 2]) -> Vec<[f32; 2]> {
    let raw = if hit.horizontal {
        let y = snap(current_world[1]);
        vec![[snap(hit.a[0]), y], [snap(hit.b[0]), y]]
    } else {
        let x = snap(current_world[0]);
        vec![[x, snap(hit.a[1])], [x, snap(hit.b[1])]]
    };
    let mut out: Vec<[f32; 2]> = Vec::with_capacity(2);
    for p in raw {
        let c = wiring::clamp_waypoint(board, Point::new(p[0], p[1]));
        let pt = [c.x, c.y];
        if !out.last().is_some_and(|q| dist2(*q, pt) <= 1e-4) {
            out.push(pt);
        }
    }
    out
}

/// Clear manual waypoints on `net` so it returns to automatic routing (undoable).
pub fn autoroute_net(doc: &mut CircuitDocument, net: &str) -> Result<bool, DocError> {
    let Some(existing) = doc.file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(net)) else {
        return Err(DocError::NotFound(format!("unknown net '{net}'")));
    };
    if existing.waypoints.is_empty() {
        return Ok(false);
    }
    let canonical = existing.name().to_owned();
    doc.apply(EditCommand::EditWaypoints {
        net: canonical,
        waypoints: Vec::new(),
    })?;
    Ok(true)
}

fn target_net_at(
    file: &CircuitFile,
    board: &Schematic,
    catalog: &PaletteCatalog,
    world_pt: [f32; 2],
) -> Option<(String, [f32; 2])> {
    if let Some(seg) = hit_test_wire_segment(board, world_pt, WIRE_HIT_RADIUS) {
        return Some((seg.net, snap_pt(seg.projected)));
    }
    if let Some(pin) = hit_test_pin(file, catalog, world_pt, PIN_HIT_RADIUS)
        && let Some(net) = pin.net
    {
        return Some((net, snap_pt(pin.pos)));
    }
    None
}

/// Preview hint for placing a `[[label]]` named `name` at `world_pt`
/// (e.g. `"Joins net VDD"` when `name` matches a different existing net).
pub fn label_preview_hint(
    file: &CircuitFile,
    board: &Schematic,
    catalog: &PaletteCatalog,
    world_pt: [f32; 2],
    name: &str,
) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (target_net, _) = target_net_at(file, board, catalog, world_pt)?;
    if target_net.eq_ignore_ascii_case(trimmed) {
        return None;
    }
    let existing = file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(trimmed))?;
    Some(format!("Joins net {}", existing.name()))
}

/// Place a `[[label]]` at `world_pt` on a wire or pin, renaming or merging the
/// underlying net if `name` differs from the target net.
pub fn place_label_at(
    doc: &mut CircuitDocument,
    board: &Schematic,
    catalog: &PaletteCatalog,
    world_pt: [f32; 2],
    name: &str,
) -> Result<LabelPlaceOutcome, DocError> {
    let Some((target_net, at)) = target_net_at(&doc.file, board, catalog, world_pt) else {
        return Err(DocError::Invalid("click a wire or pin to place a net label".to_owned()));
    };
    let trimmed = name.trim();
    let requested = if trimmed.is_empty() {
        target_net.clone()
    } else {
        trimmed.to_owned()
    };

    if requested.eq_ignore_ascii_case(&target_net) {
        let canonical = doc
            .file
            .nets
            .iter()
            .find(|n| n.name().eq_ignore_ascii_case(&target_net))
            .map_or(target_net.clone(), |n| n.name().to_owned());
        doc.apply(EditCommand::PlaceLabel {
            entry: LabelEntry {
                net: spanned(canonical.clone()),
                at,
                rot: 0,
                kind: LabelKind::Local,
            },
        })?;
        return Ok(LabelPlaceOutcome {
            net: canonical,
            merged_from: None,
            at,
        });
    }

    let existing_other = doc
        .file
        .nets
        .iter()
        .find(|n| n.name().eq_ignore_ascii_case(&requested))
        .map(|n| n.name().to_owned());
    let final_name = existing_other.clone().unwrap_or(requested);
    let merged_from = existing_other.map(|_| target_net.clone());

    doc.apply(EditCommand::Batch {
        label: format!("Place label {final_name}"),
        cmds: vec![
            EditCommand::SetNetName {
                net: target_net,
                name: final_name.clone(),
                label: None,
                kind: None,
            },
            EditCommand::PlaceLabel {
                entry: LabelEntry {
                    net: spanned(final_name.clone()),
                    at,
                    rot: 0,
                    kind: LabelKind::Local,
                },
            },
        ],
    })?;

    Ok(LabelPlaceOutcome {
        net: final_name,
        merged_from,
        at,
    })
}

/// Route `file` through `wiring::from_circuit` and verify all `wiring::check`
/// invariants non-blockingly.
pub fn route_document(file: &CircuitFile) -> Result<RouteReport, String> {
    let schematic = wiring::from_circuit(file, &|_, _| None)?;
    let violations = wiring::check(&schematic).into_iter().map(|v| v.line()).collect();
    Ok(RouteReport { schematic, violations })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::canvas::{EditorState, delete_selected};
    use crate::editor::doc::MergeKey;
    use crate::editor::palette::catalog;
    use slabvolt_circuit::{NetKind, parse};

    fn setup_two_resistors() -> (CircuitDocument, EditorState) {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let mut ed = EditorState::default();
        ed.arm_place("generic.resistor");
        ed.place_at(&mut doc, cat, [60.0, 60.0]).unwrap(); // R1
        ed.place_at(&mut doc, cat, [160.0, 60.0]).unwrap(); // R2
        ed.cancel_tool();
        (doc, ed)
    }

    #[test]
    fn hit_test_pin_finds_closest_pin_within_radius() {
        let cat = catalog();
        let (doc, _) = setup_two_resistors();
        let p = pin_world_pos(&doc.file, cat, &PinRef::new("R1", "2")).expect("R1.2 pos");
        let hit = hit_test_pin(&doc.file, cat, [p[0] + 2.0, p[1] - 1.0], PIN_HIT_RADIUS).expect("hit R1.2");
        assert_eq!(hit.pin, PinRef::new("R1", "2"));
        assert!(hit_test_pin(&doc.file, cat, [400.0, 400.0], PIN_HIT_RADIUS).is_none());
    }

    #[test]
    fn click_to_wire_pin_to_pin_with_waypoints_merges_hidden_nets_and_routes_cleanly() {
        let cat = catalog();
        let (mut doc, _) = setup_two_resistors();
        let board0 = route_document(&doc.file).expect("route initial").schematic;

        let p_from = pin_world_pos(&doc.file, cat, &PinRef::new("R1", "2")).unwrap();
        let p_to = pin_world_pos(&doc.file, cat, &PinRef::new("R2", "1")).unwrap();
        let wp = [112.0, 100.0];

        let mut start = None;
        let mut wps = Vec::new();
        assert!(matches!(
            wire_click(&mut doc, &board0, cat, &mut start, &mut wps, p_from).unwrap(),
            WireClickOutcome::Started(WireStart::Pin(_))
        ));
        assert!(matches!(
            wire_click(&mut doc, &board0, cat, &mut start, &mut wps, wp).unwrap(),
            WireClickOutcome::WaypointAdded(_)
        ));
        let outcome = wire_click(&mut doc, &board0, cat, &mut start, &mut wps, p_to).unwrap();
        let WireClickOutcome::Connected { net } = outcome else {
            panic!("expected Connected, got {outcome:?}");
        };
        assert!(start.is_none());
        assert!(wps.is_empty());

        let n = doc.file.nets.iter().find(|n| n.name() == net).expect("connected net");
        assert!(!n.label_hidden, "connected 2-pin net should no longer be hidden");
        assert_eq!(n.pins.len(), 2);
        assert_eq!(n.waypoints, vec![wp]);

        // Must route cleanly with zero violations and pass canonical format validation.
        let report = route_document(&doc.file).expect("route after wire");
        assert!(report.violations.is_empty(), "violations: {:?}", report.violations);
        parse(&doc.save_canonical()).expect("canonical TOML valid");
    }

    #[test]
    fn click_to_wire_pin_to_wire_t_junction_and_wire_to_pin() {
        let cat = catalog();
        let (mut doc, mut ed) = setup_two_resistors();
        ed.arm_place("generic.resistor");
        ed.place_at(&mut doc, cat, [112.0, 120.0]).unwrap(); // R3
        ed.cancel_tool();

        // First wire R1.2 -> R2.1
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let board1 = route_document(&doc.file).expect("route 1").schematic;
        let net1_id = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.len() == 2)
            .unwrap()
            .name()
            .to_owned();
        let seg = board1
            .net(&net1_id)
            .and_then(|n| n.route.as_ref())
            .and_then(|r| r.polylines.first())
            .and_then(|p| p.windows(2).find(|w| w[0].distance(w[1]) >= 8.0))
            .expect("routed segment");
        let mid_wire = [(seg[0].x + seg[1].x) * 0.5, (seg[0].y + seg[1].y) * 0.5];
        let seg_hit = hit_test_wire_segment(&board1, mid_wire, WIRE_HIT_RADIUS).expect("hit R1-R2 wire");

        // Click R3.1 then click existing wire segment -> T-junction on same net
        let p_r3 = pin_world_pos(&doc.file, cat, &PinRef::new("R3", "1")).unwrap();
        let mut start = None;
        let mut wps = Vec::new();
        wire_click(&mut doc, &board1, cat, &mut start, &mut wps, p_r3).unwrap();
        let outcome = wire_click(&mut doc, &board1, cat, &mut start, &mut wps, seg_hit.projected).unwrap();
        let WireClickOutcome::Connected { net } = outcome else {
            panic!("expected Connected, got {outcome:?}");
        };
        assert_eq!(net, seg_hit.net);
        let n = doc.file.nets.iter().find(|n| n.name() == net).unwrap();
        assert_eq!(n.pins.len(), 3);

        let report = route_document(&doc.file).expect("route T-junction");
        assert!(report.violations.is_empty(), "violations: {:?}", report.violations);
    }

    #[test]
    fn click_to_wire_joins_ground_and_power_nets() {
        let cat = catalog();
        let (mut doc, mut ed) = setup_two_resistors();
        ed.arm_place("symbol.ground");
        ed.place_at(&mut doc, cat, [40.0, 120.0]).unwrap(); // GND1
        ed.arm_place("symbol.power.3v3");
        ed.place_at(&mut doc, cat, [180.0, 120.0]).unwrap(); // PWR1
        ed.cancel_tool();

        let board = route_document(&doc.file).expect("route").schematic;
        let r1_1 = pin_world_pos(&doc.file, cat, &PinRef::new("R1", "1")).unwrap();
        let gnd_1 = pin_world_pos(&doc.file, cat, &PinRef::new("GND1", "1")).unwrap();
        let mut start = None;
        let mut wps = Vec::new();
        wire_click(&mut doc, &board, cat, &mut start, &mut wps, r1_1).unwrap();
        let WireClickOutcome::Connected { net: gnd_net } =
            wire_click(&mut doc, &board, cat, &mut start, &mut wps, gnd_1).unwrap()
        else {
            panic!("expected ground connection");
        };
        let g = doc.file.nets.iter().find(|n| n.name() == gnd_net).unwrap();
        assert_eq!(g.kind, NetKind::Ground);

        let r2_2 = pin_world_pos(&doc.file, cat, &PinRef::new("R2", "2")).unwrap();
        let pwr_1 = pin_world_pos(&doc.file, cat, &PinRef::new("PWR1", "1")).unwrap();
        wire_click(&mut doc, &board, cat, &mut start, &mut wps, r2_2).unwrap();
        let WireClickOutcome::Connected { net: pwr_net } =
            wire_click(&mut doc, &board, cat, &mut start, &mut wps, pwr_1).unwrap()
        else {
            panic!("expected power connection");
        };
        let p = doc.file.nets.iter().find(|n| n.name() == pwr_net).unwrap();
        assert_eq!(p.kind, NetKind::Power);
    }

    #[test]
    fn segment_drag_nudges_into_coalesced_waypoints_and_autoroute_clears() {
        let (mut doc, _) = setup_two_resistors();
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let board = route_document(&doc.file).expect("route").schematic;
        let net_id = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.len() == 2)
            .unwrap()
            .name()
            .to_owned();
        let seg = board
            .net(&net_id)
            .and_then(|n| n.route.as_ref())
            .and_then(|r| {
                r.polylines
                    .iter()
                    .flat_map(|p| p.windows(2))
                    .find(|w| (w[0].y - w[1].y).abs() <= 1e-3 && w[0].distance(w[1]) >= 8.0)
            })
            .expect("horizontal routed segment");
        let mid = [(seg[0].x + seg[1].x) * 0.5, seg[0].y];
        let hit = hit_test_wire_segment(&board, mid, WIRE_HIT_RADIUS).expect("hit horizontal segment");
        assert!(hit.horizontal);

        let history_before = doc.history.undo_len();
        let key = MergeKey::EditWaypoints(hit.net.clone());

        // Simulate two drag updates -> must coalesce into ONE undo step.
        let wps1 = segment_drag_waypoints(&board, &hit, [112.0, 84.0]);
        assert!(!wps1.is_empty());
        doc.apply_coalesced(
            EditCommand::EditWaypoints {
                net: hit.net.clone(),
                waypoints: wps1,
            },
            Some(key.clone()),
        )
        .unwrap();
        let wps2 = segment_drag_waypoints(&board, &hit, [112.0, 96.0]);
        doc.apply_coalesced(
            EditCommand::EditWaypoints {
                net: hit.net.clone(),
                waypoints: wps2.clone(),
            },
            Some(key),
        )
        .unwrap();
        assert_eq!(doc.history.undo_len(), history_before + 1, "segment drag must coalesce");
        assert!(hit_test_waypoint(&doc.file, &hit.net, wps2[0], WAYPOINT_HIT_RADIUS).is_some());

        let report = route_document(&doc.file).expect("route nudged");
        assert!(report.violations.is_empty(), "violations: {:?}", report.violations);

        // Autoroute clears waypoints (and is undoable).
        assert!(autoroute_net(&mut doc, &hit.net).unwrap());
        let n = doc.file.nets.iter().find(|n| n.name() == hit.net).unwrap();
        assert!(n.waypoints.is_empty());
        assert!(!autoroute_net(&mut doc, &hit.net).unwrap());
    }

    #[test]
    fn delete_selected_net_disconnects_pins_to_hidden_single_pin_nets() {
        let (mut doc, _) = setup_two_resistors();
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let net_name = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.len() == 2)
            .unwrap()
            .name()
            .to_owned();

        doc.selection.clear();
        doc.selection.nets.push(net_name.clone());
        assert!(delete_selected(&mut doc).unwrap());
        assert!(doc.file.nets.iter().all(|n| n.pins.len() <= 1));
        parse(&doc.save_canonical()).expect("still valid after net delete");
    }

    #[test]
    fn place_label_on_wire_hides_default_text_and_matching_name_merges_nets() {
        let cat = catalog();
        let (mut doc, mut ed) = setup_two_resistors();
        ed.arm_place("generic.resistor");
        ed.place_at(&mut doc, cat, [60.0, 140.0]).unwrap(); // R3
        ed.place_at(&mut doc, cat, [160.0, 140.0]).unwrap(); // R4
        ed.cancel_tool();

        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R3", "2"),
            to: PinRef::new("R4", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        let board = route_document(&doc.file).expect("route").schematic;

        let top_net = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.iter().any(|p| p.get_ref() == "R1.2"))
            .unwrap()
            .name()
            .to_owned();
        let top_seg = board.net(&top_net).unwrap().route.as_ref().unwrap().polylines[0]
            .windows(2)
            .find(|w| w[0].distance(w[1]) >= 8.0)
            .unwrap();
        let top_mid = [(top_seg[0].x + top_seg[1].x) * 0.5, (top_seg[0].y + top_seg[1].y) * 0.5];
        // Place label "SIG_A" on the top wire (renames top net + places [[label]])
        let res1 = place_label_at(&mut doc, &board, cat, top_mid, "SIG_A").unwrap();
        assert_eq!(res1.net, "SIG_A");
        assert!(res1.merged_from.is_none());
        let sig_a = doc.file.nets.iter().find(|n| n.name() == "SIG_A").unwrap();
        assert!(sig_a.label_hidden);
        assert_eq!(doc.file.labels.len(), 1);
        assert_eq!(hit_test_label(&doc.file, res1.at, LABEL_HIT_RADIUS), Some(0));

        // Preview hint on bottom wire with name "SIG_A" says "Joins net SIG_A"
        let board2 = route_document(&doc.file).expect("route 2").schematic;
        let bot_net = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.iter().any(|p| p.get_ref() == "R3.2"))
            .unwrap()
            .name()
            .to_owned();
        let bot_seg = board2.net(&bot_net).unwrap().route.as_ref().unwrap().polylines[0]
            .windows(2)
            .find(|w| w[0].distance(w[1]) >= 8.0)
            .unwrap();
        let bot_mid = [(bot_seg[0].x + bot_seg[1].x) * 0.5, (bot_seg[0].y + bot_seg[1].y) * 0.5];
        let hint = label_preview_hint(&doc.file, &board2, cat, bot_mid, "SIG_A");
        assert_eq!(hint.as_deref(), Some("Joins net SIG_A"));

        // Placing "SIG_A" on the bottom wire merges the two nets in one undo step
        let undo_before = doc.history.undo_len();
        let res2 = place_label_at(&mut doc, &board2, cat, bot_mid, "SIG_A").unwrap();
        assert_eq!(res2.net, "SIG_A");
        assert!(res2.merged_from.is_some());
        assert_eq!(doc.history.undo_len(), undo_before + 1);
        let merged = doc.file.nets.iter().find(|n| n.name() == "SIG_A").unwrap();
        assert_eq!(merged.pins.len(), 4);

        // Deleting a label removes only the label, never disconnects pins
        doc.selection.clear();
        doc.selection.labels.push(0);
        assert!(delete_selected(&mut doc).unwrap());
        assert_eq!(doc.file.labels.len(), 1);
        let still_merged = doc.file.nets.iter().find(|n| n.name() == "SIG_A").unwrap();
        assert_eq!(still_merged.pins.len(), 4);
    }

    #[test]
    fn wire_preview_polyline_builds_orthogonal_path() {
        let cat = catalog();
        let (doc, _) = setup_two_resistors();
        let start = WireStart::Pin(PinRef::new("R1", "2"));
        let poly = wire_preview_polyline(&doc.file, cat, &start, &[[100.0, 80.0]], [140.0, 60.0]);
        assert!(poly.len() >= 3);
        for w in poly.windows(2) {
            let horiz = (w[0][1] - w[1][1]).abs() <= 1e-4;
            let vert = (w[0][0] - w[1][0]).abs() <= 1e-4;
            assert!(
                horiz || vert,
                "preview segment not orthogonal: {:?} -> {:?}",
                w[0],
                w[1]
            );
        }
    }
}
