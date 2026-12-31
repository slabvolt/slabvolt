//! L2 full schematic auto-layout: functional grouping, left-to-right signal
//! flow, supply up / ground down, Sugiyama layered placement with port
//! constraints, decoupling satellites, power/ground symbols, and net labels.

use std::collections::{BTreeMap, BTreeSet};

use slabvolt_circuit::{
    CircuitFile, ComponentEntry, ComponentSchematic, Dir, LabelEntry, LabelKind, NetKind as FileNetKind, SchematicPin,
    SymbolEntry, spanned, validate,
};

use crate::wiring::model::{GRID, Schematic};

use super::{LayoutReport, LintConfig, PartLookup, check_circuit};

const EPS: f32 = 1e-3;
const ORIGIN_X: f32 = 32.0;
const ORIGIN_Y: f32 = 44.0;
const SATELLITE_GAP: f32 = 24.0;

/// Options controlling L2 full schematic auto-layout.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoLayoutOptions {
    /// Horizontal routing channel base spacing in schematic units (snapped to `GRID`).
    pub column_gap: f32,
    /// Vertical spacing between components in the same layer (snapped to `GRID`).
    pub row_gap: f32,
    /// Minimum layer span (`>= 2` intermediate layers) that promotes a long
    /// signal net to net-label stubs instead of a long cross-sheet wire.
    pub long_net_layer_span: usize,
    /// Maximum component count that may keep a short drawn power/ground rail
    /// when it introduces zero crossings (design doc §8 decision 2).
    pub small_board_rail_limit: usize,
    /// When `true`, also route and lint the input file before layout to populate
    /// `AutoLayoutResult::before`. Defaults to `false` to avoid redundant routing
    /// on large unplaced boards.
    pub measure_before: bool,
}

impl Default for AutoLayoutOptions {
    fn default() -> Self {
        Self {
            column_gap: 48.0,
            row_gap: 32.0,
            long_net_layer_span: 2,
            small_board_rail_limit: 6,
            measure_before: false,
        }
    }
}

/// Output of [`auto_layout`]: the updated circuit file, its routed schematic,
/// and L1 reports before and after layout.
#[derive(Clone, Debug)]
pub struct AutoLayoutResult {
    /// Circuit file with updated component/symbol positions, power/ground symbols, and net labels.
    pub file: CircuitFile,
    /// Routed schematic for `file`.
    pub schematic: Schematic,
    /// L1 report of the input file before auto-layout (populated when `measure_before` is `true`).
    pub before: Option<LayoutReport>,
    /// L1 report of the auto-laid-out schematic (checked against strict `GRID = 4.0`).
    pub after: LayoutReport,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Role {
    PowerSource = 0,
    InputSensor = 1,
    McuLogic = 2,
    Passive = 3,
    OutputLoad = 4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PinRole {
    Power,
    Ground,
    Input,
    Output,
    Io,
    Passive,
}

fn snap(v: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    (v / GRID).round() * GRID
}

fn snap_up(v: f32) -> f32 {
    if !v.is_finite() {
        return GRID;
    }
    (v / GRID).ceil() * GRID
}

fn dir_vec(d: Dir) -> (f32, f32) {
    match d {
        Dir::N => (0.0, -1.0),
        Dir::E => (1.0, 0.0),
        Dir::S => (0.0, 1.0),
        Dir::W => (-1.0, 0.0),
    }
}

/// Ensure every component has a grid-snapped, origin-normalized `ComponentSchematic`.
fn normalize_component_schematics(file: &mut CircuitFile, parts: &dyn PartLookup) {
    for c in &mut file.components {
        let mut s = match c.schematic.take() {
            Some(existing) => existing,
            None => {
                if let Some(part) = parts.part_file(c.part_id()) {
                    crate::editor::synth::synthesize_schematic(part, c.rot)
                } else {
                    fallback_schematic(file_pins_for_comp(c.reference(), &file.nets))
                }
            }
        };
        let x0 = s.body[0].min(s.body[2]);
        let y0 = s.body[1].min(s.body[3]);
        let raw_w = (s.body[0].max(s.body[2]) - x0).max(GRID * 4.0);
        let raw_h = (s.body[1].max(s.body[3]) - y0).max(GRID * 4.0);
        let w = snap_up(raw_w);
        let h = snap_up(raw_h);
        s.body = [0.0, 0.0, w, h];

        let mut used: BTreeSet<(i32, i32)> = BTreeSet::new();
        for p in &mut s.pins {
            let mut px = snap(p.at[0] - x0);
            let mut py = snap(p.at[1] - y0);
            // Snap pins onto their declared side edge so stubs depart cleanly
            match p.dir {
                Dir::W => px = 0.0,
                Dir::E => px = w,
                Dir::N => py = 0.0,
                Dir::S => py = h,
            }
            px = px.clamp(0.0, w);
            py = py.clamp(0.0, h);
            // Avoid two pins collapsing onto the same grid point (bounded to prevent stalling at a corner)
            let mut tries = 0usize;
            while !used.insert((px as i32, py as i32)) && tries < 64 {
                tries += 1;
                match p.dir {
                    Dir::W | Dir::E => {
                        if py + GRID <= h + EPS {
                            py += GRID;
                        } else if py - GRID >= -EPS {
                            py -= GRID;
                        } else {
                            break;
                        }
                    }
                    Dir::N | Dir::S => {
                        if px + GRID <= w + EPS {
                            px += GRID;
                        } else if px - GRID >= -EPS {
                            px -= GRID;
                        } else {
                            break;
                        }
                    }
                }
            }
            p.at = [px, py];
            p.stub = false;
            if let Some(slide) = &mut p.slide {
                // Keep slide delta a multiple of 2*GRID so the default 0.5 midpoint sits on GRID.
                let step2 = GRID * 2.0;
                let dx = (((slide.to[0] - x0) - px) / step2).round() * step2;
                let dy = (((slide.to[1] - y0) - py) / step2).round() * step2;
                slide.to = [px + dx, py + dy];
            }
        }
        c.schematic = Some(s);
    }
}

fn file_pins_for_comp(refdes: &str, nets: &[slabvolt_circuit::NetEntry]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for n in nets {
        for t in n.pins() {
            if let Some((r, p)) = validate::split_pin(t)
                && r.eq_ignore_ascii_case(refdes)
            {
                out.insert(p.to_owned());
            }
        }
    }
    out.into_iter().collect()
}

fn fallback_schematic(pin_names: Vec<String>) -> ComponentSchematic {
    let n = pin_names.len().max(2);
    let left = n.div_ceil(2);
    let pitch = 4.0 * GRID;
    let h = snap_up(20.0 + (left.saturating_sub(1) as f32) * pitch + 12.0);
    let w = 64.0;
    let mut pins = Vec::with_capacity(pin_names.len());
    for (i, name) in pin_names.into_iter().enumerate() {
        let (x, y, dir) = if i < left {
            (0.0, snap(16.0 + (i as f32) * pitch), Dir::W)
        } else {
            (w, snap(16.0 + ((i - left) as f32) * pitch), Dir::E)
        };
        pins.push(SchematicPin {
            pin: spanned(name),
            id: None,
            name: None,
            at: [x, y],
            dir,
            stub: false,
            slide: None,
        });
    }
    ComponentSchematic {
        id: None,
        label: None,
        groups: Vec::new(),
        body: [0.0, 0.0, w, h],
        pins,
    }
}

fn classify_pin(c: &ComponentEntry, pin_name: &str, parts: &dyn PartLookup) -> PinRole {
    if let Some(part) = parts.part_file(c.part_id())
        && let Some(p) = part
            .pins
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(pin_name) || p.number.eq_ignore_ascii_case(pin_name))
    {
        return match p.kind.as_deref() {
            Some("power") => PinRole::Power,
            Some("ground") => PinRole::Ground,
            Some("input") => PinRole::Input,
            Some("output") => PinRole::Output,
            Some("io") => PinRole::Io,
            _ => PinRole::Passive,
        };
    }
    PinRole::Passive
}

fn classify_component(c: &ComponentEntry, file: &CircuitFile, parts: &dyn PartLookup) -> Role {
    let pid = c.part_id().to_lowercase();
    let cat = parts
        .part_file(c.part_id())
        .map(|p| p.part.category.to_lowercase())
        .unwrap_or_default();

    if pid.starts_with("bench.") || cat.contains("power") || cat.contains("supply") || cat.contains("regulator") {
        return Role::PowerSource;
    }
    if pid.contains("led")
        || cat.contains("led")
        || cat.contains("display")
        || cat.contains("motor")
        || cat.contains("relay")
    {
        return Role::OutputLoad;
    }
    if cat.contains("sensor")
        || cat.contains("switch")
        || pid.contains("pushbutton")
        || pid.contains("ptv09a")
        || pid.contains("pot")
        || pid.contains("ntc")
    {
        return Role::InputSensor;
    }
    if cat.contains("mcu")
        || cat.contains("logic")
        || cat.contains("ic/")
        || cat.contains("opamp")
        || cat.contains("comparator")
        || cat.contains("timer")
        || cat.contains("driver")
        || cat.contains("memory")
        || pid.contains("esp32")
        || pid.contains("ne555")
        || pid.contains("74hc")
    {
        return Role::McuLogic;
    }
    // Check if component only connects to power/ground and is not a capacitor
    let mut has_signal = false;
    for n in &file.nets {
        if n.kind == FileNetKind::Signal
            && n.pins()
                .any(|t| validate::split_pin(t).is_some_and(|(r, _)| r.eq_ignore_ascii_case(c.reference())))
        {
            has_signal = true;
            break;
        }
    }
    if !has_signal && !is_capacitor(c, parts) {
        return Role::PowerSource;
    }
    Role::Passive
}

fn is_capacitor(c: &ComponentEntry, parts: &dyn PartLookup) -> bool {
    let pid = c.part_id().to_lowercase();
    let cat = parts
        .part_file(c.part_id())
        .map(|p| p.part.category.to_lowercase())
        .unwrap_or_default();
    pid.contains("capacitor") || cat.contains("capacitor")
}

/// Detect decoupling capacitors (2-pin caps wired solely between a Power net and a Ground net)
/// and attach them to host ICs sharing that Power net.
fn detect_decoupling_satellites(file: &CircuitFile, roles: &[Role], parts: &dyn PartLookup) -> BTreeMap<usize, usize> {
    // Map component index -> list of (net_kind, net_name)
    let ref_to_idx: BTreeMap<String, usize> = file
        .components
        .iter()
        .enumerate()
        .map(|(i, c)| (c.reference().to_lowercase(), i))
        .collect();

    let mut comp_nets: Vec<Vec<(FileNetKind, &str)>> = vec![Vec::new(); file.components.len()];
    let mut power_hosts: BTreeMap<&str, Vec<usize>> = BTreeMap::new();

    for n in &file.nets {
        for t in n.pins() {
            if let Some((r, _)) = validate::split_pin(t)
                && let Some(&idx) = ref_to_idx.get(&r.to_lowercase())
            {
                comp_nets[idx].push((n.kind, n.name()));
                if n.kind == FileNetKind::Power && roles[idx] == Role::McuLogic {
                    let entry = power_hosts.entry(n.name()).or_default();
                    if !entry.contains(&idx) {
                        entry.push(idx);
                    }
                }
            }
        }
    }
    for hosts in power_hosts.values_mut() {
        hosts.sort_by(|&a, &b| file.components[a].reference().cmp(file.components[b].reference()));
    }

    let mut sat_to_host: BTreeMap<usize, usize> = BTreeMap::new();
    let mut host_rr: BTreeMap<&str, usize> = BTreeMap::new();

    for (idx, c) in file.components.iter().enumerate() {
        if !is_capacitor(c, parts) {
            continue;
        }
        let nets = &comp_nets[idx];
        let mut pwr_net: Option<&str> = None;
        let mut has_gnd = false;
        let mut has_sig = false;
        for &(kind, name) in nets {
            match kind {
                FileNetKind::Power => pwr_net = Some(name),
                FileNetKind::Ground => has_gnd = true,
                FileNetKind::Signal => has_sig = true,
            }
        }
        if let Some(pnet) = pwr_net
            && has_gnd
            && !has_sig
            && let Some(hosts) = power_hosts.get(pnet)
            && !hosts.is_empty()
        {
            let cursor = host_rr.entry(pnet).or_insert(0);
            let host = hosts[*cursor % hosts.len()];
            *cursor += 1;
            sat_to_host.insert(idx, host);
        }
    }
    sat_to_host
}

/// Connected components on signal nets -> deterministic functional block ids.
fn compute_functional_blocks(n: usize, edges: &[(usize, usize)], file: &CircuitFile) -> Vec<usize> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(u, v) in edges {
        if u != v {
            adj[u].push(v);
            adj[v].push(u);
        }
    }
    let mut visited = vec![false; n];
    let mut raw_blocks: Vec<Vec<usize>> = Vec::new();
    for start in 0..n {
        if visited[start] {
            continue;
        }
        let mut stack = vec![start];
        visited[start] = true;
        let mut block = Vec::new();
        while let Some(u) = stack.pop() {
            block.push(u);
            for &v in &adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    stack.push(v);
                }
            }
        }
        block.sort_by(|&a, &b| file.components[a].reference().cmp(file.components[b].reference()));
        raw_blocks.push(block);
    }
    raw_blocks.sort_by(|a, b| file.components[a[0]].reference().cmp(file.components[b[0]].reference()));
    let mut block_of = vec![0usize; n];
    for (bid, blk) in raw_blocks.into_iter().enumerate() {
        for node in blk {
            block_of[node] = bid;
        }
    }
    block_of
}

/// A directed signal edge between two component indices with pin relative y offsets.
#[derive(Clone, Debug)]
struct SignalEdge {
    from: usize,
    to: usize,
    from_pin_y: f32,
    to_pin_y: f32,
    net_idx: usize,
}

fn pin_rel_y(file: &CircuitFile, comp_idx: usize, pin_name: &str) -> f32 {
    file.components[comp_idx]
        .schematic
        .as_ref()
        .and_then(|s| {
            s.pins
                .iter()
                .find(|p| p.pin.get_ref().eq_ignore_ascii_case(pin_name))
                .map(|p| p.at[1])
        })
        .unwrap_or(0.0)
}

fn build_signal_edges(
    file: &CircuitFile,
    roles: &[Role],
    satellites: &BTreeMap<usize, usize>,
    parts: &dyn PartLookup,
) -> Vec<SignalEdge> {
    let ref_to_idx: BTreeMap<String, usize> = file
        .components
        .iter()
        .enumerate()
        .map(|(i, c)| (c.reference().to_lowercase(), i))
        .collect();

    let mut edges = Vec::new();
    for (net_idx, net) in file.nets.iter().enumerate() {
        if net.kind != FileNetKind::Signal {
            continue;
        }
        // Collect unique (comp_idx, pin_role, pin_y)
        let mut terms: Vec<(usize, PinRole, f32)> = Vec::new();
        for t in net.pins() {
            let Some((r, p)) = validate::split_pin(t) else { continue };
            let Some(&idx) = ref_to_idx.get(&r.to_lowercase()) else {
                continue;
            };
            if satellites.contains_key(&idx) {
                continue;
            }
            let pr = classify_pin(&file.components[idx], p, parts);
            let py = pin_rel_y(file, idx, p);
            if !terms.iter().any(|&(ci, _, _)| ci == idx) {
                terms.push((idx, pr, py));
            }
        }
        if terms.len() < 2 {
            continue;
        }

        // Determine drivers vs receivers
        let explicit_outputs: Vec<(usize, f32)> = terms
            .iter()
            .filter(|(_, pr, _)| *pr == PinRole::Output)
            .map(|&(i, _, y)| (i, y))
            .collect();

        if !explicit_outputs.is_empty() {
            for &(drv, drv_y) in &explicit_outputs {
                for &(rcv, pr, rcv_y) in &terms {
                    if rcv != drv && pr != PinRole::Output {
                        edges.push(SignalEdge {
                            from: drv,
                            to: rcv,
                            from_pin_y: drv_y,
                            to_pin_y: rcv_y,
                            net_idx,
                        });
                    }
                }
            }
            continue;
        }

        // No explicit output pin: orient by functional role (InputSensor -> McuLogic -> Passive -> OutputLoad)
        terms.sort_by(|&(a, _, _), &(b, _, _)| {
            roles[a]
                .cmp(&roles[b])
                .then_with(|| file.components[a].reference().cmp(file.components[b].reference()))
        });
        let (src, _, src_y) = terms[0];
        for &(dst, _, dst_y) in &terms[1..] {
            if dst != src {
                edges.push(SignalEdge {
                    from: src,
                    to: dst,
                    from_pin_y: src_y,
                    to_pin_y: dst_y,
                    net_idx,
                });
            }
        }
    }
    edges
}

/// Remove back-edges deterministically so the directed signal graph is a DAG.
fn make_acyclic(n: usize, edges: &mut [SignalEdge]) {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (ei, e) in edges.iter().enumerate() {
        adj[e.from].push(ei);
    }
    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = visiting, 2 = done
    let mut to_reverse = vec![false; edges.len()];

    fn dfs(u: usize, adj: &[Vec<usize>], edges: &[SignalEdge], state: &mut [u8], to_reverse: &mut [bool]) {
        state[u] = 1;
        for &ei in &adj[u] {
            let v = edges[ei].to;
            if state[v] == 1 {
                to_reverse[ei] = true;
            } else if state[v] == 0 {
                dfs(v, adj, edges, state, to_reverse);
            }
        }
        state[u] = 2;
    }

    for u in 0..n {
        if state[u] == 0 {
            dfs(u, &adj, edges, &mut state, &mut to_reverse);
        }
    }
    for (ei, rev) in to_reverse.into_iter().enumerate() {
        if rev {
            let e = &mut edges[ei];
            std::mem::swap(&mut e.from, &mut e.to);
            std::mem::swap(&mut e.from_pin_y, &mut e.to_pin_y);
        }
    }
}

/// Longest-path layering + pull-right balancing for source nodes.
fn assign_layers(n: usize, roles: &[Role], satellites: &BTreeMap<usize, usize>, edges: &[SignalEdge]) -> Vec<usize> {
    let mut indeg = vec![0usize; n];
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in edges {
        out_edges[e.from].push(e.to);
        indeg[e.to] += 1;
    }
    let mut queue: BTreeSet<usize> = (0..n)
        .filter(|&i| !satellites.contains_key(&i) && indeg[i] == 0)
        .collect();
    let mut layer = vec![0usize; n];

    while let Some(u) = queue.pop_first() {
        for &v in &out_edges[u] {
            if layer[v] < layer[u] + 1 {
                layer[v] = layer[u] + 1;
            }
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.insert(v);
            }
        }
    }

    // Pull source nodes (in-degree 0, not PowerSource) right next to their earliest consumer
    let mut has_in = vec![false; n];
    for e in edges {
        has_in[e.to] = true;
    }
    for u in 0..n {
        if satellites.contains_key(&u) || has_in[u] || roles[u] == Role::PowerSource {
            continue;
        }
        if let Some(min_succ) = out_edges[u].iter().map(|&v| layer[v]).min()
            && min_succ > 0
        {
            layer[u] = min_succ - 1;
        }
    }

    // Keep PowerSource in layer 0
    for u in 0..n {
        if roles[u] == Role::PowerSource {
            layer[u] = 0;
        }
    }
    layer
}

/// Port-aware crossing count between two adjacent layers.
fn layer_pair_crossings(left: &[usize], right: &[usize], edges: &[SignalEdge]) -> usize {
    let mut left_pos: BTreeMap<usize, f32> = BTreeMap::new();
    for (i, &u) in left.iter().enumerate() {
        left_pos.insert(u, (i as f32) * 1000.0);
    }
    let mut right_pos: BTreeMap<usize, f32> = BTreeMap::new();
    for (i, &v) in right.iter().enumerate() {
        right_pos.insert(v, (i as f32) * 1000.0);
    }
    let mut segs: Vec<(f32, f32)> = Vec::new();
    for e in edges {
        if let (Some(&ly), Some(&ry)) = (left_pos.get(&e.from), right_pos.get(&e.to)) {
            segs.push((ly + e.from_pin_y, ry + e.to_pin_y));
        } else if let (Some(&ly), Some(&ry)) = (left_pos.get(&e.to), right_pos.get(&e.from)) {
            segs.push((ly + e.to_pin_y, ry + e.from_pin_y));
        }
    }
    let mut crossings = 0usize;
    for i in 0..segs.len() {
        for j in (i + 1)..segs.len() {
            let (l1, r1) = segs[i];
            let (l2, r2) = segs[j];
            if (l1 < l2 && r1 > r2) || (l1 > l2 && r1 < r2) {
                crossings += 1;
            }
        }
    }
    crossings
}

/// Sugiyama within-layer ordering with port-constrained barycenter sweeps + adjacent swaps.
fn order_layers(layers: &mut [Vec<usize>], edges: &[SignalEdge], blocks: &[usize], roles: &[Role], file: &CircuitFile) {
    // Deterministic initial sort by (role for PowerSource top, block, role, refdes)
    for layer in layers.iter_mut() {
        layer.sort_by(|&a, &b| {
            let pa = u8::from(roles[a] != Role::PowerSource);
            let pb = u8::from(roles[b] != Role::PowerSource);
            pa.cmp(&pb)
                .then_with(|| blocks[a].cmp(&blocks[b]))
                .then_with(|| roles[a].cmp(&roles[b]))
                .then_with(|| file.components[a].reference().cmp(file.components[b].reference()))
        });
    }

    if layers.len() < 2 {
        return;
    }

    for _iter in 0..12 {
        // Forward sweep (left -> right)
        for l in 1..layers.len() {
            let prev_pos: BTreeMap<usize, f32> = layers[l - 1]
                .iter()
                .enumerate()
                .map(|(i, &u)| (u, (i as f32) * 1000.0))
                .collect();
            let mut keys: Vec<(usize, f32)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, &v)| {
                    let mut sum = 0.0f32;
                    let mut cnt = 0usize;
                    for e in edges {
                        if e.to == v
                            && let Some(&py) = prev_pos.get(&e.from)
                        {
                            sum += py + e.from_pin_y - e.to_pin_y;
                            cnt += 1;
                        }
                    }
                    let bary = if cnt > 0 {
                        sum / (cnt as f32)
                    } else {
                        (cur_idx as f32) * 1000.0
                    };
                    (v, bary)
                })
                .collect();
            keys.sort_by(|&(a, ba), &(b, bb)| {
                ba.total_cmp(&bb)
                    .then_with(|| blocks[a].cmp(&blocks[b]))
                    .then_with(|| file.components[a].reference().cmp(file.components[b].reference()))
            });
            layers[l] = keys.into_iter().map(|(v, _)| v).collect();
        }

        // Backward sweep (right -> left)
        for l in (0..(layers.len() - 1)).rev() {
            let next_pos: BTreeMap<usize, f32> = layers[l + 1]
                .iter()
                .enumerate()
                .map(|(i, &u)| (u, (i as f32) * 1000.0))
                .collect();
            let mut keys: Vec<(usize, f32)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, &v)| {
                    let mut sum = 0.0f32;
                    let mut cnt = 0usize;
                    for e in edges {
                        if e.from == v
                            && let Some(&ny) = next_pos.get(&e.to)
                        {
                            sum += ny + e.to_pin_y - e.from_pin_y;
                            cnt += 1;
                        }
                    }
                    let bary = if cnt > 0 {
                        sum / (cnt as f32)
                    } else {
                        (cur_idx as f32) * 1000.0
                    };
                    (v, bary)
                })
                .collect();
            keys.sort_by(|&(a, ba), &(b, bb)| {
                let pa = u8::from(roles[a] != Role::PowerSource);
                let pb = u8::from(roles[b] != Role::PowerSource);
                pa.cmp(&pb)
                    .then_with(|| ba.total_cmp(&bb))
                    .then_with(|| blocks[a].cmp(&blocks[b]))
                    .then_with(|| file.components[a].reference().cmp(file.components[b].reference()))
            });
            layers[l] = keys.into_iter().map(|(v, _)| v).collect();
        }

        // Adjacent swap polish
        for l in 0..layers.len() {
            let len = layers[l].len();
            if len < 2 {
                continue;
            }
            for i in 0..(len - 1) {
                let before = adj_crossings(layers, l, edges);
                layers[l].swap(i, i + 1);
                let after = adj_crossings(layers, l, edges);
                if after >= before {
                    layers[l].swap(i, i + 1);
                }
            }
        }
    }
}

fn adj_crossings(layers: &[Vec<usize>], l: usize, edges: &[SignalEdge]) -> usize {
    let mut c = 0;
    if l > 0 {
        c += layer_pair_crossings(&layers[l - 1], &layers[l], edges);
    }
    if l + 1 < layers.len() {
        c += layer_pair_crossings(&layers[l], &layers[l + 1], edges);
    }
    c
}

/// Assign grid-aligned `[x, y]` origins to every component (and decoupling satellites).
fn assign_coordinates(
    file: &mut CircuitFile,
    layers: &[Vec<usize>],
    edges: &[SignalEdge],
    satellites: &BTreeMap<usize, usize>,
    options: &AutoLayoutOptions,
) {
    let mut host_sats: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (&sat, &host) in satellites {
        host_sats.entry(host).or_default().push(sat);
    }
    for sats in host_sats.values_mut() {
        sats.sort_by(|&a, &b| file.components[a].reference().cmp(file.components[b].reference()));
    }

    let comp_size = |idx: usize, f: &CircuitFile| -> (f32, f32) {
        f.components[idx]
            .schematic
            .as_ref()
            .map_or((64.0, 48.0), |s| (s.body[2] - s.body[0], s.body[3] - s.body[1]))
    };

    // Count nets crossing between layer L and L+1 to size routing channels
    let mut node_layer: BTreeMap<usize, usize> = BTreeMap::new();
    for (li, layer) in layers.iter().enumerate() {
        for &u in layer {
            node_layer.insert(u, li);
        }
    }

    let mut col_x = vec![ORIGIN_X; layers.len()];
    let mut x = ORIGIN_X;
    for (li, layer) in layers.iter().enumerate() {
        col_x[li] = snap(x);
        let mut max_w = 0.0f32;
        for &u in layer {
            let (mut w, _) = comp_size(u, file);
            if let Some(sats) = host_sats.get(&u) {
                let sat_w: f32 = sats.iter().map(|&s| comp_size(s, file).0 + SATELLITE_GAP).sum();
                w += sat_w;
            }
            max_w = max_w.max(w);
        }
        let cross_nets: usize = edges
            .iter()
            .filter(|e| {
                let la = node_layer.get(&e.from).copied().unwrap_or(0);
                let lb = node_layer.get(&e.to).copied().unwrap_or(0);
                let lo = la.min(lb);
                let hi = la.max(lb);
                lo <= li && li < hi
            })
            .map(|e| e.net_idx)
            .collect::<BTreeSet<_>>()
            .len();
        let gap = snap(options.column_gap + (cross_nets.min(6) as f32) * 8.0);
        x += snap_up(max_w) + gap;
    }

    let row_gap = snap(options.row_gap.max(24.0));
    let mut positions: Vec<[f32; 2]> = vec![[ORIGIN_X, ORIGIN_Y]; file.components.len()];

    for (li, layer) in layers.iter().enumerate() {
        let mut cursor_y = ORIGIN_Y;
        for &u in layer {
            let (_, h) = comp_size(u, file);
            let mut target_y = cursor_y;
            if li > 0 {
                // Align vertically with connected predecessors in earlier layers
                let mut targets: Vec<f32> = Vec::new();
                for e in edges {
                    if e.to == u && node_layer.get(&e.from).copied().unwrap_or(li) < li {
                        targets.push(positions[e.from][1] + e.from_pin_y - e.to_pin_y);
                    }
                }
                if !targets.is_empty() {
                    targets.sort_by(f32::total_cmp);
                    let med = targets[targets.len() / 2];
                    target_y = snap(med).max(cursor_y);
                }
            }
            positions[u] = [col_x[li], snap(target_y)];
            cursor_y = snap(positions[u][1] + h + row_gap);
        }
    }

    // Place decoupling satellites directly to the right of their host IC (within the reserved column slot)
    for (&host, sats) in &host_sats {
        let [hx, hy] = positions[host];
        let (hw, _) = comp_size(host, file);
        let mut sx = snap(hx + hw + SATELLITE_GAP);
        for &sat in sats {
            let (sw, _) = comp_size(sat, file);
            positions[sat] = [sx, snap(hy)];
            sx = snap(sx + sw + SATELLITE_GAP);
        }
    }

    for (i, c) in file.components.iter_mut().enumerate() {
        c.at = Some(positions[i]);
    }
}

/// Build a candidate `CircuitFile` with power/ground symbols (or drawn rails) and long-net labels.
fn materialize_candidate(
    base: &CircuitFile,
    layers: &[Vec<usize>],
    roles: &[Role],
    satellites: &BTreeMap<usize, usize>,
    use_power_ground_symbols: bool,
    options: &AutoLayoutOptions,
) -> CircuitFile {
    let mut file = base.clone();
    // Clear old symbols, labels, waypoints, and hand-placed keepouts
    let old_sym_refs: BTreeSet<String> = file.symbols.iter().map(|s| s.reference().to_lowercase()).collect();
    file.symbols.clear();
    file.labels.clear();
    file.schematic.keepouts.clear();
    for n in &mut file.nets {
        n.waypoints.clear();
        n.pins.retain(|p| {
            validate::split_pin(p.get_ref()).is_none_or(|(r, _)| !old_sym_refs.contains(&r.to_lowercase()))
        });
    }

    // Build lookup: comp ref (lowercase) -> layer index
    let mut comp_layer: BTreeMap<String, usize> = BTreeMap::new();
    for (li, layer) in layers.iter().enumerate() {
        for &u in layer {
            comp_layer.insert(file.components[u].reference().to_lowercase(), li);
        }
    }
    for (&sat, &host) in satellites {
        if let Some(&li) = comp_layer.get(&file.components[host].reference().to_lowercase()) {
            comp_layer.insert(file.components[sat].reference().to_lowercase(), li);
        }
    }

    // Identify long signal nets (spanning >= long_net_layer_span layers)
    let mut stub_nets: BTreeSet<String> = BTreeSet::new();
    let mut label_signal_nets: BTreeSet<String> = BTreeSet::new();
    for n in &file.nets {
        match n.kind {
            FileNetKind::Power | FileNetKind::Ground if use_power_ground_symbols => {
                stub_nets.insert(n.name().to_lowercase());
            }
            FileNetKind::Signal => {
                let mut min_l = usize::MAX;
                let mut max_l = 0usize;
                let mut count = 0usize;
                for t in n.pins() {
                    if let Some((r, _)) = validate::split_pin(t)
                        && let Some(&li) = comp_layer.get(&r.to_lowercase())
                    {
                        min_l = min_l.min(li);
                        max_l = max_l.max(li);
                        count += 1;
                    }
                }
                if count >= 2 && max_l.saturating_sub(min_l) >= options.long_net_layer_span {
                    stub_nets.insert(n.name().to_lowercase());
                    label_signal_nets.insert(n.name().to_lowercase());
                }
            }
            _ => {}
        }
    }

    // Map (comp_ref_lower, pin_lower) -> net_name
    let mut pin_to_net: BTreeMap<(String, String), (String, FileNetKind)> = BTreeMap::new();
    for n in &file.nets {
        for t in n.pins() {
            if let Some((r, p)) = validate::split_pin(t) {
                pin_to_net.insert((r.to_lowercase(), p.to_lowercase()), (n.name().to_owned(), n.kind));
            }
        }
    }

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    let mut psu_pwr_anchor: Option<[f32; 2]> = None;
    let mut psu_gnd_anchor: Option<[f32; 2]> = None;

    for (ci, c) in file.components.iter_mut().enumerate() {
        let comp_ref = c.reference().to_lowercase();
        let is_power_source = roles.get(ci).copied() == Some(Role::PowerSource);
        let origin = c.at.unwrap_or([ORIGIN_X, ORIGIN_Y]);
        if let Some(s) = &mut c.schematic {
            min_x = min_x.min(origin[0] + s.body[0]);
            max_x = max_x.max(origin[0] + s.body[2]);
            min_y = min_y.min(origin[1] + s.body[1]);
            max_y = max_y.max(origin[1] + s.body[3]);
            for p in &mut s.pins {
                let key = (comp_ref.clone(), p.pin.get_ref().to_lowercase());
                if let Some((net_name, kind)) = pin_to_net.get(&key) {
                    let net_lower = net_name.to_lowercase();
                    // Power sources (e.g. bench PSU) must keep their + and - pins routed
                    // onto the power/ground symbols (router invariant: source-open).
                    let is_stub = if is_power_source && matches!(kind, FileNetKind::Power | FileNetKind::Ground) {
                        match kind {
                            FileNetKind::Power => {
                                psu_pwr_anchor = Some([origin[0] + p.at[0], origin[1] + s.body[1]]);
                            }
                            FileNetKind::Ground => {
                                psu_gnd_anchor = Some([origin[0] + p.at[0], origin[1] + s.body[3]]);
                            }
                            FileNetKind::Signal => {}
                        }
                        false
                    } else {
                        stub_nets.contains(&net_lower)
                    };
                    p.stub = is_stub;
                    if is_stub && label_signal_nets.contains(&net_name.to_lowercase()) {
                        let (vx, vy) = dir_vec(p.dir);
                        let lx = snap(origin[0] + p.at[0] + vx * GRID * 2.0);
                        let ly = snap(origin[1] + p.at[1] + vy * GRID * 2.0);
                        file.labels.push(LabelEntry {
                            net: spanned(net_name.clone()),
                            at: [lx, ly],
                            rot: 0,
                            kind: LabelKind::Local,
                        });
                    }
                }
            }
        }
    }

    if !min_x.is_finite() {
        min_x = ORIGIN_X;
        max_x = ORIGIN_X + 64.0;
        min_y = ORIGIN_Y;
        max_y = ORIGIN_Y + 48.0;
    }

    // Add power symbols at the top (supply up) and ground symbol at the bottom (ground down)
    let mut used_refs: BTreeSet<String> = file.components.iter().map(|c| c.reference().to_lowercase()).collect();
    let mut alloc_ref = |prefix: &str| -> String {
        let mut idx = 1usize;
        loop {
            let cand = if idx == 1 && !used_refs.contains(&prefix.to_lowercase()) {
                prefix.to_owned()
            } else {
                format!("{prefix}{idx}")
            };
            if used_refs.insert(cand.to_lowercase()) {
                return cand;
            }
            idx += 1;
        }
    };

    if use_power_ground_symbols {
        let mut pwr_x = snap(psu_pwr_anchor.map_or(min_x, |a| a[0] + 12.0));
        let pwr_y = snap(psu_pwr_anchor.map_or(min_y - 32.0, |a| a[1] - 28.0).max(4.0));
        for n in &mut file.nets {
            if n.kind == FileNetKind::Power {
                let sym_ref = alloc_ref("PWR");
                let pin_term = format!("{sym_ref}.1");
                n.pins.push(spanned(pin_term));
                file.symbols.push(SymbolEntry {
                    reference: spanned(sym_ref),
                    kind: spanned("power".to_owned()),
                    net: Some(n.name().to_owned()),
                    id: None,
                    at: [pwr_x, pwr_y],
                    rot: 0,
                    groups: Vec::new(),
                    body: [0.0, 0.0, 24.0, 12.0],
                    pins: vec![SchematicPin {
                        pin: spanned("1".to_owned()),
                        id: None,
                        name: None,
                        at: [12.0, 12.0],
                        dir: Dir::S,
                        stub: psu_pwr_anchor.is_none(),
                        slide: None,
                    }],
                });
                pwr_x = snap(pwr_x + 48.0);
            }
        }
    }

    // Place a ground symbol below the schematic / PSU (ground down)
    if let Some(gnd_net) = file.nets.iter_mut().find(|n| n.kind == FileNetKind::Ground) {
        let sym_ref = alloc_ref("GND");
        let gnd_x = snap(psu_gnd_anchor.map_or(0.5 * (min_x + max_x) - 12.0, |a| a[0] + 12.0)).max(ORIGIN_X);
        let gnd_y = snap(max_y + 24.0);
        gnd_net.pins.push(spanned(format!("{sym_ref}.1")));
        file.symbols.push(SymbolEntry {
            reference: spanned(sym_ref),
            kind: spanned("ground".to_owned()),
            net: None,
            id: None,
            at: [gnd_x, gnd_y],
            rot: 0,
            groups: Vec::new(),
            body: [0.0, 0.0, 24.0, 12.0],
            pins: vec![SchematicPin {
                pin: spanned("1".to_owned()),
                id: None,
                name: None,
                at: [12.0, 0.0],
                dir: Dir::N,
                stub: use_power_ground_symbols && psu_gnd_anchor.is_none(),
                slide: None,
            }],
        });
    }

    file
}

fn score(report: &LayoutReport) -> (usize, usize, usize, i64) {
    (
        report.metrics.violation_count,
        report.metrics.crossings,
        report.metrics.bends,
        (report.metrics.wire_length_units * 100.0) as i64,
    )
}

/// Place all components automatically using layered (Sugiyama-style) placement
/// with port constraints, power/ground symbols, decoupling satellites, and net
/// labels, then route with the existing orthogonal router.
///
/// # Errors
/// Returns an error if the resulting schematic cannot be built.
pub fn auto_layout(
    file: &CircuitFile,
    parts: &dyn PartLookup,
    options: &AutoLayoutOptions,
) -> Result<AutoLayoutResult, String> {
    let before = if options.measure_before {
        check_circuit(file, Some(parts), &LintConfig::default())
            .ok()
            .map(|(_, r)| r)
    } else {
        None
    };

    let mut work = file.clone();
    normalize_component_schematics(&mut work, parts);

    let n = work.components.len();
    if n == 0 {
        let (schematic, after) = check_circuit(&work, Some(parts), &LintConfig { grid_step: Some(GRID) })?;
        return Ok(AutoLayoutResult {
            file: work,
            schematic,
            before,
            after,
        });
    }

    let roles: Vec<Role> = work
        .components
        .iter()
        .map(|c| classify_component(c, &work, parts))
        .collect();
    let satellites = detect_decoupling_satellites(&work, &roles, parts);
    let mut edges = build_signal_edges(&work, &roles, &satellites, parts);
    make_acyclic(n, &mut edges);

    let undir: Vec<(usize, usize)> = edges.iter().map(|e| (e.from, e.to)).collect();
    let blocks = compute_functional_blocks(n, &undir, &work);
    let layer_of = assign_layers(n, &roles, &satellites, &edges);

    let max_layer = (0..n)
        .filter(|i| !satellites.contains_key(i))
        .map(|i| layer_of[i])
        .max()
        .unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for i in 0..n {
        if !satellites.contains_key(&i) {
            layers[layer_of[i]].push(i);
        }
    }
    layers.retain(|l| !l.is_empty());

    order_layers(&mut layers, &edges, &blocks, &roles, &work);
    assign_coordinates(&mut work, &layers, &edges, &satellites, options);

    let non_sat_count = n - satellites.len();
    let strict_cfg = LintConfig { grid_step: Some(GRID) };

    // Always evaluate the power/ground symbol candidate (fast & low-crossing)
    let sym_file = materialize_candidate(&work, &layers, &roles, &satellites, true, options);
    let (mut best_sch, mut best_rep) = check_circuit(&sym_file, Some(parts), &strict_cfg)?;
    let mut best_file = sym_file;
    let mut best_uses_symbols = true;

    // Design doc §8 decision 2: small boards keep a short drawn rail when it has 0 crossings and 0 violations
    if non_sat_count <= options.small_board_rail_limit {
        let rail_file = materialize_candidate(&work, &layers, &roles, &satellites, false, options);
        if let Ok((rail_sch, rail_rep)) = check_circuit(&rail_file, Some(parts), &strict_cfg)
            && rail_rep.is_clean()
            && rail_rep.metrics.crossings == 0
        {
            best_file = rail_file;
            best_sch = rail_sch;
            best_rep = rail_rep;
            best_uses_symbols = false;
        }
    }

    // Bounded deterministic local swap refinement when crossings or violations remain
    if !best_rep.is_clean() || best_rep.metrics.crossings > 0 {
        let mut budget = 12usize;
        'refine: for l in 0..layers.len() {
            if layers[l].len() < 2 {
                continue;
            }
            for i in 0..(layers[l].len() - 1) {
                if budget == 0 {
                    break 'refine;
                }
                budget -= 1;
                layers[l].swap(i, i + 1);
                assign_coordinates(&mut work, &layers, &edges, &satellites, options);
                let cand_file = materialize_candidate(&work, &layers, &roles, &satellites, best_uses_symbols, options);
                if let Ok((cand_sch, cand_rep)) = check_circuit(&cand_file, Some(parts), &strict_cfg)
                    && score(&cand_rep) < score(&best_rep)
                {
                    best_file = cand_file;
                    best_sch = cand_sch;
                    best_rep = cand_rep;
                } else {
                    layers[l].swap(i, i + 1);
                }
            }
        }
    }

    Ok(AutoLayoutResult {
        file: best_file,
        schematic: best_sch,
        before,
        after: best_rep,
    })
}
