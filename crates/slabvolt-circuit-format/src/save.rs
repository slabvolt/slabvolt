//! Canonical writer. The layout is fixed so `save(parse(text)) == text` for
//! files already in canonical form (RFC 0003, "Canonical form").

use std::fmt::Write as _;

use crate::{
    BreadboardSettings, BusEntry, CircuitFile, ComponentBreadboard, ComponentEntry, FirmwareRef, InstrumentEntry,
    InterconnectSettings, Keepout, LabelEntry, LabelKind, NetEntry, ParamValue, SchematicPin, SimSettings, SymbolEntry,
    TraceDefaults, TraceEntry, ViaSpec, WireDefaults, WireEntry, WireInsulation,
};

/// Canonical text for `file`. Comments are not kept; use `note` and
/// `description` fields for anything worth keeping.
pub fn save(file: &CircuitFile) -> String {
    let mut w = String::new();
    let _ = writeln!(w, "format = {}", file.format.get_ref());

    w.push_str("\n[circuit]\n");
    kv(&mut w, "name", &string(&file.circuit.name));
    kv(&mut w, "ground", &string(file.circuit.ground.get_ref()));
    if let Some(d) = &file.circuit.description {
        kv(&mut w, "description", &string(d));
    }

    write_sim(&mut w, &file.sim);
    for c in &file.components {
        write_component(&mut w, c);
    }
    for y in &file.symbols {
        write_symbol(&mut w, y);
    }
    for n in &file.nets {
        write_net(&mut w, n);
    }
    for l in &file.labels {
        write_label(&mut w, l);
    }
    if !file.schematic.keepouts.is_empty() {
        w.push_str("\n[schematic]\nkeepouts = [\n");
        for k in &file.schematic.keepouts {
            let _ = writeln!(w, "  {},", keepout(k));
        }
        w.push_str("]\n");
    }
    for p in &file.probes {
        w.push_str("\n[[probe]]\n");
        kv(&mut w, "name", &string(p.name()));
        kv(&mut w, "signal", &string(p.signal()));
    }
    for i in &file.instruments {
        write_instrument(&mut w, i);
    }
    for b in &file.buses {
        write_bus(&mut w, b);
    }
    write_interconnect(&mut w, &file.interconnect);
    for wire in &file.wires {
        write_wire(&mut w, wire);
    }
    for trace in &file.traces {
        write_trace(&mut w, trace);
    }
    if let Some(bb) = &file.breadboard {
        write_breadboard(&mut w, bb);
    }
    w
}

/// True when both files have the same content (spans and layout are ignored):
/// `save(a) == save(b)`.
pub fn same_content(a: &CircuitFile, b: &CircuitFile) -> bool {
    save(a) == save(b)
}

fn kv(w: &mut String, key: &str, value: &str) {
    let _ = writeln!(w, "{key} = {value}");
}

fn write_sim(w: &mut String, sim: &SimSettings) {
    let d = SimSettings::default();
    let mut lines = Vec::new();
    if sim.quantum_us != d.quantum_us {
        lines.push(format!("quantum_us = {}", sim.quantum_us));
    }
    if sim.max_step.to_bits() != d.max_step.to_bits() {
        lines.push(format!("max_step = {}", number(sim.max_step)));
    }
    if sim.method != d.method {
        lines.push(format!("method = {}", string(sim.method.as_str())));
    }
    if sim.corner != d.corner {
        lines.push(format!("corner = {}", string(sim.corner.as_str())));
    }
    if let Some(t) = sim.temperature_c {
        lines.push(format!("temperature_c = {}", number(t)));
    }
    if sim.seed != d.seed {
        lines.push(format!("seed = {}", sim.seed));
    }
    if sim.uic {
        lines.push("uic = true".to_owned());
    }
    if !sim.ic.is_empty() {
        let items: Vec<String> = sim.ic.iter().map(|(k, v)| format!("{k} = {}", number(*v))).collect();
        lines.push(format!("ic = {{ {} }}", items.join(", ")));
    }
    if !lines.is_empty() {
        w.push_str("\n[sim]\n");
        for l in lines {
            w.push_str(&l);
            w.push('\n');
        }
    }
}

fn write_component(w: &mut String, c: &ComponentEntry) {
    w.push_str("\n[[component]]\n");
    kv(w, "ref", &string(c.reference()));
    kv(w, "part", &string(c.part_id()));
    if let Some(at) = c.at {
        kv(w, "at", &coords(&at));
    }
    if c.rot != 0 {
        kv(w, "rot", &c.rot.to_string());
    }
    if !c.params.is_empty() {
        let items: Vec<String> = c
            .params
            .iter()
            .map(|(k, v)| format!("{} = {}", key(k), param(v)))
            .collect();
        kv(w, "params", &format!("{{ {} }}", items.join(", ")));
    }
    if let Some(seed) = c.seed {
        kv(w, "seed", &seed.to_string());
    }
    if !c.nc.is_empty() {
        let pins: Vec<String> = c.nc.iter().map(|p| string(p.get_ref())).collect();
        kv(w, "nc", &format!("[{}]", pins.join(", ")));
    }
    if let Some(fw) = &c.firmware {
        write_firmware(w, fw);
    }
    if let Some(sch) = &c.schematic {
        w.push_str("\n[component.schematic]\n");
        if let Some(id) = &sch.id {
            kv(w, "id", &string(id));
        }
        if let Some(label) = &sch.label {
            kv(w, "label", &string(label));
        }
        if !sch.groups.is_empty() {
            let groups: Vec<String> = sch.groups.iter().map(|g| string(g)).collect();
            kv(w, "groups", &format!("[{}]", groups.join(", ")));
        }
        kv(w, "body", &coords(&sch.body));
        write_pins(w, &sch.pins);
    }
    if let Some(bb) = &c.breadboard {
        write_component_breadboard(w, bb);
    }
}

fn write_instrument(w: &mut String, i: &InstrumentEntry) {
    w.push_str("\n[[instrument]]\n");
    kv(w, "ref", &string(i.reference()));
    kv(w, "kind", &string(i.kind()));
    if let Some(p) = &i.profile {
        kv(w, "profile", &string(p.get_ref()));
    }
    if let Some(m) = i.mode() {
        kv(w, "mode", &string(m));
    }
    let probes: Vec<String> = i.probes.iter().map(|p| string(p.get_ref())).collect();
    kv(w, "probes", &format!("[{}]", probes.join(", ")));
    if let Some(at) = i.at {
        kv(w, "at", &coords(&at));
    }
    if !i.params.is_empty() {
        let items: Vec<String> = i
            .params
            .iter()
            .map(|(k, v)| format!("{} = {}", key(k), param(v)))
            .collect();
        kv(w, "params", &format!("{{ {} }}", items.join(", ")));
    }
}

fn write_firmware(w: &mut String, fw: &FirmwareRef) {
    w.push_str("\n[component.firmware]\n");
    kv(w, "app", &string(fw.app.get_ref()));
    kv(w, "app_sha256", &string(fw.app_sha256.get_ref()));
    kv(w, "boot", &string(fw.boot.as_str()));
    if let Some(p) = &fw.partitions {
        kv(w, "partitions", &string(p.get_ref()));
    }
    if let Some(h) = &fw.partitions_sha256 {
        kv(w, "partitions_sha256", &string(h.get_ref()));
    }
    if let Some(t) = &fw.ready_text {
        kv(w, "ready_text", &string(t));
    }
}

fn write_symbol(w: &mut String, y: &SymbolEntry) {
    w.push_str("\n[[symbol]]\n");
    kv(w, "ref", &string(y.reference()));
    kv(w, "kind", &string(y.kind.get_ref()));
    if let Some(net) = &y.net {
        kv(w, "net", &string(net));
    }
    if let Some(id) = &y.id {
        kv(w, "id", &string(id));
    }
    kv(w, "at", &coords(&y.at));
    if y.rot != 0 {
        kv(w, "rot", &y.rot.to_string());
    }
    if !y.groups.is_empty() {
        let groups: Vec<String> = y.groups.iter().map(|g| string(g)).collect();
        kv(w, "groups", &format!("[{}]", groups.join(", ")));
    }
    kv(w, "body", &coords(&y.body));
    write_pins(w, &y.pins);
}

fn write_pins(w: &mut String, pins: &[SchematicPin]) {
    if pins.is_empty() {
        w.push_str("pins = []\n");
        return;
    }
    w.push_str("pins = [\n");
    for p in pins {
        let mut items = vec![format!("pin = {}", string(p.pin.get_ref()))];
        if let Some(id) = &p.id {
            items.push(format!("id = {}", string(id)));
        }
        if let Some(name) = &p.name {
            items.push(format!("name = {}", string(name)));
        }
        items.push(format!("at = {}", coords(&p.at)));
        items.push(format!("dir = {}", string(p.dir.as_str())));
        if p.stub {
            items.push("stub = true".into());
        }
        if let Some(s) = &p.slide {
            items.push(format!(
                "slide = {{ to = {}, param = {} }}",
                coords(&s.to),
                string(s.param.get_ref())
            ));
        }
        let _ = writeln!(w, "  {{ {} }},", items.join(", "));
    }
    w.push_str("]\n");
}

fn write_net(w: &mut String, n: &NetEntry) {
    w.push_str("\n[[net]]\n");
    kv(w, "name", &string(n.name()));
    if let Some(label) = &n.label {
        kv(w, "label", &string(label));
    }
    if n.label_hidden {
        kv(w, "label_hidden", "true");
    }
    kv(w, "kind", &string(n.kind.as_str()));
    let pins: Vec<String> = n.pins().map(string).collect();
    kv(w, "pins", &format!("[{}]", pins.join(", ")));
    if !n.waypoints.is_empty() {
        let pts: Vec<String> = n.waypoints.iter().map(|p| coords(p)).collect();
        kv(w, "waypoints", &format!("[{}]", pts.join(", ")));
    }
}

fn write_label(w: &mut String, l: &LabelEntry) {
    w.push_str("\n[[label]]\n");
    kv(w, "net", &string(l.net()));
    kv(w, "at", &coords(&l.at));
    if l.rot != 0 {
        kv(w, "rot", &l.rot.to_string());
    }
    if l.kind != LabelKind::Local {
        kv(w, "kind", &string(l.kind.as_str()));
    }
}

fn keepout(k: &Keepout) -> String {
    match &k.note {
        Some(note) => format!("{{ rect = {}, note = {} }}", coords(&k.rect), string(note)),
        None => format!("{{ rect = {} }}", coords(&k.rect)),
    }
}

fn param(v: &ParamValue) -> String {
    match v {
        ParamValue::Number(x) => number(*x),
        ParamValue::Bool(b) => b.to_string(),
        ParamValue::Text(t) => string(t),
        ParamValue::List(items) => {
            let items: Vec<String> = items.iter().map(|s| string(s)).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

/// Bare key when TOML allows it, else a quoted key.
fn key(k: &str) -> String {
    if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        k.to_owned()
    } else {
        string(k)
    }
}

/// Non-finite values in TOML spelling, or `None`.
fn special(v: f64) -> Option<&'static str> {
    if v.is_nan() {
        Some("nan")
    } else if v == f64::INFINITY {
        Some("inf")
    } else if v == f64::NEG_INFINITY {
        Some("-inf")
    } else {
        None
    }
}

/// A physical value: integral values without `.0`, very small or very large
/// values as `{:e}` (`5e-6`), everything else in the shortest form that
/// reads back to the same `f64`.
pub(crate) fn number(v: f64) -> String {
    if let Some(s) = special(v) {
        return s.into();
    }
    let a = v.abs();
    if v == v.trunc() && a < 1e15 {
        format!("{}", v as i64)
    } else if a < 1e-3 || a >= 1e15 {
        format!("{v:e}")
    } else {
        format!("{v}")
    }
}

/// A coordinate, like `fmt_coord` in the schematic goldens.
fn coord(v: f32) -> String {
    if let Some(s) = special(f64::from(v)) {
        return s.into();
    }
    if v == v.trunc() && v.abs() < 1e9 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn coords(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(|&c| coord(c)).collect();
    format!("[{}]", parts.join(", "))
}

/// TOML basic string. Non-ASCII stays UTF-8; control characters are escaped.
pub(crate) fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_bus(w: &mut String, b: &BusEntry) {
    w.push_str("\n[[bus]]\n");
    kv(w, "name", &string(b.name()));
    kv(w, "kind", &string(b.kind()));
    if let Some(level) = &b.level {
        kv(w, "level", &string(level.get_ref()));
    }
    if !b.nets.is_empty() {
        let pairs: Vec<String> = b
            .nets
            .iter()
            .map(|(role, net)| format!("{role} = {}", string(net.get_ref())))
            .collect();
        kv(w, "nets", &format!("{{ {} }}", pairs.join(", ")));
    }
}

fn format_insulation(ins: &WireInsulation) -> String {
    let mut parts = vec![
        format!("material = {}", string(ins.material.as_str())),
        format!("rated_c = {}", number(ins.rated_c)),
    ];
    if let Some(v) = ins.rated_v {
        parts.push(format!("rated_v = {}", number(v)));
    }
    format!("{{ {} }}", parts.join(", "))
}

fn format_vias(v: &ViaSpec) -> String {
    let mut parts = vec![
        format!("count = {}", v.count),
        format!("drill_mm = {}", number(v.drill_mm)),
        format!("plating_um = {}", number(v.plating_um)),
    ];
    if let Some(b) = v.board_mm {
        parts.push(format!("board_mm = {}", number(b)));
    }
    format!("{{ {} }}", parts.join(", "))
}

fn write_interconnect(w: &mut String, ic: &InterconnectSettings) {
    let d = InterconnectSettings::default();
    let mut lines = Vec::new();
    if let Some(model) = ic.model {
        lines.push(format!("model = {}", string(model.as_str())));
    }
    if ic.units != d.units {
        lines.push(format!("units = {}", string(ic.units.as_str())));
    }
    if let Some(amb) = ic.ambient_c {
        lines.push(format!("ambient_c = {}", number(amb)));
    }
    if ic.drop_warn.to_bits() != d.drop_warn.to_bits() {
        lines.push(format!("drop_warn = {}", number(ic.drop_warn)));
    }
    if !lines.is_empty() {
        w.push_str("\n[interconnect]\n");
        for l in lines {
            w.push_str(&l);
            w.push('\n');
        }
    }
    let wd = &ic.defaults.wire;
    let wd_def = WireDefaults::default();
    if *wd != wd_def {
        w.push_str("\n[interconnect.defaults.wire]\n");
        if wd.size_mm2.to_bits() != wd_def.size_mm2.to_bits() {
            kv(w, "size_mm2", &number(wd.size_mm2));
        }
        if wd.material != wd_def.material {
            kv(w, "material", &string(wd.material.as_str()));
        }
        if wd.class != wd_def.class {
            kv(w, "class", &wd.class.code().to_string());
        }
        if wd.insulation != wd_def.insulation {
            kv(w, "insulation", &format_insulation(&wd.insulation));
        }
        if wd.length_mm.to_bits() != wd_def.length_mm.to_bits() {
            kv(w, "length_mm", &number(wd.length_mm));
        }
    }
    let td = &ic.defaults.trace;
    let td_def = TraceDefaults::default();
    if *td != td_def {
        w.push_str("\n[interconnect.defaults.trace]\n");
        if td.width_mm.to_bits() != td_def.width_mm.to_bits() {
            kv(w, "width_mm", &number(td.width_mm));
        }
        if td.copper_um.to_bits() != td_def.copper_um.to_bits() {
            kv(w, "copper_um", &number(td.copper_um));
        }
        if td.material != td_def.material {
            kv(w, "material", &string(td.material.as_str()));
        }
        if td.layer != td_def.layer {
            kv(w, "layer", &string(td.layer.as_str()));
        }
        if td.length_mm.to_bits() != td_def.length_mm.to_bits() {
            kv(w, "length_mm", &number(td.length_mm));
        }
        if td.max_temp_rise_c.to_bits() != td_def.max_temp_rise_c.to_bits() {
            kv(w, "max_temp_rise_c", &number(td.max_temp_rise_c));
        }
    }
}

fn write_wire(w: &mut String, wire: &WireEntry) {
    w.push_str("\n[[wire]]\n");
    if let Some(name) = &wire.name {
        kv(w, "name", &string(name.get_ref()));
    }
    kv(w, "net", &string(wire.net.get_ref()));
    kv(w, "from", &string(wire.from.get_ref()));
    kv(w, "to", &string(wire.to.get_ref()));
    if let Some(a) = wire.size_mm2 {
        kv(w, "size_mm2", &number(a));
    }
    if let Some(awg) = wire.awg {
        kv(w, "awg", &number(awg));
    }
    if let Some(m) = wire.material {
        kv(w, "material", &string(m.as_str()));
    }
    if let Some(c) = wire.class {
        kv(w, "class", &c.code().to_string());
    }
    if let Some(ins) = &wire.insulation {
        kv(w, "insulation", &format_insulation(ins));
    }
    if let Some(l) = wire.length_mm {
        kv(w, "length_mm", &number(l));
    }
    if let Some(col) = &wire.colour {
        kv(w, "colour", &string(col));
    }
    if let Some(amp) = wire.ampacity_a {
        kv(w, "ampacity_a", &number(amp));
    }
}

fn write_trace(w: &mut String, trace: &TraceEntry) {
    w.push_str("\n[[trace]]\n");
    if let Some(name) = &trace.name {
        kv(w, "name", &string(name.get_ref()));
    }
    kv(w, "net", &string(trace.net.get_ref()));
    kv(w, "from", &string(trace.from.get_ref()));
    kv(w, "to", &string(trace.to.get_ref()));
    if let Some(width) = trace.width_mm {
        kv(w, "width_mm", &number(width));
    }
    if let Some(um) = trace.copper_um {
        kv(w, "copper_um", &number(um));
    }
    if let Some(oz) = trace.copper_oz {
        kv(w, "copper_oz", &number(oz));
    }
    if let Some(m) = trace.material {
        kv(w, "material", &string(m.as_str()));
    }
    if let Some(layer) = trace.layer {
        kv(w, "layer", &string(layer.as_str()));
    }
    if let Some(l) = trace.length_mm {
        kv(w, "length_mm", &number(l));
    }
    if let Some(dt) = trace.max_temp_rise_c {
        kv(w, "max_temp_rise_c", &number(dt));
    }
    if let Some(vias) = &trace.vias {
        kv(w, "vias", &format_vias(vias));
    }
    if let Some(amp) = trace.ampacity_a {
        kv(w, "ampacity_a", &number(amp));
    }
}

fn write_component_breadboard(w: &mut String, bb: &ComponentBreadboard) {
    w.push_str("\n[component.breadboard]\n");
    if let Some(board) = &bb.board {
        kv(w, "board", &string(board));
    }
    kv(w, "hole", &string(bb.hole.get_ref()));
    if bb.rot != 0 {
        kv(w, "rot", &bb.rot.to_string());
    }
    if !bb.pin_holes.is_empty() {
        let items: Vec<String> = bb
            .pin_holes
            .iter()
            .map(|(k, v)| format!("{} = {}", key(k), string(v)))
            .collect();
        kv(w, "pin_holes", &format!("{{ {} }}", items.join(", ")));
    }
}

fn write_breadboard(w: &mut String, bb: &BreadboardSettings) {
    w.push_str("\n[breadboard]\n");
    kv(w, "board", &string(bb.board.as_str()));
    for j in &bb.jumpers {
        w.push_str("\n[[breadboard.jumper]]\n");
        kv(w, "from", &string(j.from.get_ref()));
        kv(w, "to", &string(j.to.get_ref()));
        if let Some(color) = &j.color {
            kv(w, "color", &string(color));
        }
        if let Some(net) = &j.net {
            kv(w, "net", &string(net));
        }
        if let Some(note) = &j.note {
            kv(w, "note", &string(note));
        }
    }
}
