//! Headless schematic properties inspector and view-only groups/layers filter.
//!
//! Pure Rust (compiles without the `gui` feature) so all SI parsing, BOM variant
//! matching, atomic edits, and group visibility rules can be unit-tested headlessly.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};

use slabvolt_circuit::{
    CircuitFile, ComponentEntry, LabelEntry, LabelKind, NetEntry, NetKind, ParamValue, SymbolEntry, validate,
};
use slabvolt_parts::{Offer, PartFile, Variant};

use super::doc::{CircuitDocument, EditCommand, MergeKey, Selection};

/// Display mode for a visual group/layer (view state only; never saved or undone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupMode {
    /// Draw normally and allow pointer hit-testing.
    #[default]
    Show,
    /// Draw in a muted stroke; remains hit-testable.
    Dim,
    /// Omit from canvas drawing and skip pointer hit-testing.
    Hide,
}

impl GroupMode {
    /// Cycle `Show -> Dim -> Hide -> Show`.
    pub fn cycle(self) -> Self {
        match self {
            Self::Show => Self::Dim,
            Self::Dim => Self::Hide,
            Self::Hide => Self::Show,
        }
    }

    /// Short display label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Show => "Show",
            Self::Dim => "Dim",
            Self::Hide => "Hide",
        }
    }
}

/// View-only filter state mapping group names to their display mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupFilter {
    modes: BTreeMap<String, GroupMode>,
}

impl GroupFilter {
    /// Effective display mode for a single group name (defaults to [`GroupMode::Show`]).
    pub fn mode(&self, group: &str) -> GroupMode {
        self.modes.get(group).copied().unwrap_or(GroupMode::Show)
    }

    /// Set the display mode for `group`.
    pub fn set_mode(&mut self, group: impl Into<String>, mode: GroupMode) {
        let key = group.into();
        if mode == GroupMode::Show {
            self.modes.remove(&key);
        } else {
            self.modes.insert(key, mode);
        }
    }

    /// Cycle `group` through `Show -> Dim -> Hide -> Show` and return the new mode.
    pub fn cycle(&mut self, group: &str) -> GroupMode {
        let next = self.mode(group).cycle();
        self.set_mode(group, next);
        next
    }

    /// Reset every group back to [`GroupMode::Show`].
    pub fn show_all(&mut self) {
        self.modes.clear();
    }

    /// True when at least one group is dimmed or hidden.
    pub fn has_active_filters(&self) -> bool {
        self.modes.values().any(|&m| m != GroupMode::Show)
    }

    /// Sorted, deduplicated list of all group names present on components and symbols.
    pub fn all_groups(file: &CircuitFile) -> Vec<String> {
        let mut set = BTreeSet::new();
        for c in &file.components {
            if let Some(sch) = &c.schematic {
                for g in &sch.groups {
                    if !g.is_empty() {
                        set.insert(g.clone());
                    }
                }
            }
        }
        for y in &file.symbols {
            for g in &y.groups {
                if !g.is_empty() {
                    set.insert(g.clone());
                }
            }
        }
        set.into_iter().collect()
    }

    /// Effective visibility for an item belonging to `groups`.
    ///
    /// Ungrouped items stay [`GroupMode::Show`]. Multi-group items use precedence:
    /// visible if any group is `Show`, else dimmed if any is `Dim`, else `Hide`.
    pub fn visibility_for_groups(&self, groups: &[String]) -> GroupMode {
        if groups.is_empty() {
            return GroupMode::Show;
        }
        let mut any_dim = false;
        for g in groups {
            match self.mode(g) {
                GroupMode::Show => return GroupMode::Show,
                GroupMode::Dim => any_dim = true,
                GroupMode::Hide => {}
            }
        }
        if any_dim { GroupMode::Dim } else { GroupMode::Hide }
    }

    /// Effective visibility for a component or symbol reference.
    pub fn ref_visibility(&self, file: &CircuitFile, refdes: &str) -> GroupMode {
        if let Some(c) = file
            .components
            .iter()
            .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        {
            return c
                .schematic
                .as_ref()
                .map_or(GroupMode::Show, |s| self.visibility_for_groups(&s.groups));
        }
        if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(refdes)) {
            return self.visibility_for_groups(&y.groups);
        }
        GroupMode::Show
    }

    /// True when `refdes` is currently hidden by the group filter.
    pub fn is_ref_hidden(&self, file: &CircuitFile, refdes: &str) -> bool {
        self.ref_visibility(file, refdes) == GroupMode::Hide
    }

    /// Effective visibility for a net based on its connected pin owners.
    ///
    /// Hidden if every connected pin owner is hidden; visible if any connected
    /// pin owner is `Show`; otherwise `Dim`.
    pub fn net_visibility(&self, file: &CircuitFile, net: &NetEntry) -> GroupMode {
        if net.pins.is_empty() {
            return GroupMode::Show;
        }
        let mut any_dim = false;
        let mut saw_pin = false;
        for pin in &net.pins {
            let Some((refdes, _)) = validate::split_pin(pin.get_ref()) else {
                continue;
            };
            saw_pin = true;
            match self.ref_visibility(file, refdes) {
                GroupMode::Show => return GroupMode::Show,
                GroupMode::Dim => any_dim = true,
                GroupMode::Hide => {}
            }
        }
        if !saw_pin {
            GroupMode::Show
        } else if any_dim {
            GroupMode::Dim
        } else {
            GroupMode::Hide
        }
    }

    /// Effective visibility for a placed `[[label]]` (follows its target net).
    pub fn label_visibility(&self, file: &CircuitFile, label: &LabelEntry) -> GroupMode {
        file.nets
            .iter()
            .find(|n| n.name().eq_ignore_ascii_case(label.net()))
            .map_or(GroupMode::Show, |n| self.net_visibility(file, n))
    }

    /// Reveal a hidden component or symbol by resetting its hidden groups to `Show`.
    pub fn reveal_ref(&mut self, file: &CircuitFile, refdes: &str) {
        let groups: Vec<String> = if let Some(c) = file
            .components
            .iter()
            .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        {
            c.schematic.as_ref().map_or_else(Vec::new, |s| s.groups.clone())
        } else if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(refdes)) {
            y.groups.clone()
        } else {
            Vec::new()
        };
        for g in groups {
            if self.mode(&g) == GroupMode::Hide {
                self.set_mode(g, GroupMode::Show);
            }
        }
    }
}

/// What the Properties Inspector is currently inspecting.
#[derive(Debug)]
pub enum InspectorTarget<'a> {
    /// Nothing selected.
    Empty,
    /// One component selected.
    Component(&'a ComponentEntry),
    /// One ground or power symbol selected.
    Symbol(&'a SymbolEntry),
    /// One net selected.
    Net(&'a NetEntry),
    /// One placed `[[label]]` selected.
    Label(usize, &'a LabelEntry),
    /// Multiple items selected.
    Multiple {
        /// Selected component/symbol references.
        refs: Vec<String>,
        /// Selected net names.
        nets: Vec<String>,
        /// Selected label indices.
        labels: Vec<usize>,
    },
}

/// Resolve the active [`Selection`] into an [`InspectorTarget`].
pub fn inspect_target<'a>(file: &'a CircuitFile, selection: &Selection) -> InspectorTarget<'a> {
    let total = selection.refs.len() + selection.nets.len() + selection.labels.len();
    if total == 0 {
        return InspectorTarget::Empty;
    }
    if total > 1 {
        return InspectorTarget::Multiple {
            refs: selection.refs.clone(),
            nets: selection.nets.clone(),
            labels: selection.labels.clone(),
        };
    }
    if let Some(r) = selection.refs.first() {
        if let Some(c) = file.components.iter().find(|c| c.reference().eq_ignore_ascii_case(r)) {
            return InspectorTarget::Component(c);
        }
        if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(r)) {
            return InspectorTarget::Symbol(y);
        }
    }
    if let Some(n_name) = selection.nets.first()
        && let Some(n) = file.nets.iter().find(|n| n.name().eq_ignore_ascii_case(n_name))
    {
        return InspectorTarget::Net(n);
    }
    if let Some(&idx) = selection.labels.first()
        && let Some(l) = file.labels.get(idx)
    {
        return InspectorTarget::Label(idx, l);
    }
    InspectorTarget::Empty
}

/// One editable parameter row for a component.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamField {
    /// Parameter key (e.g. `"resistance"`).
    pub key: String,
    /// Explicit value on `ComponentEntry.params`, if set.
    pub value: Option<ParamValue>,
    /// Typical default from `part.toml`, if defined.
    pub default: Option<f64>,
    /// SI unit string from `part.toml` (e.g. `"Ω"`, `"F"`, `"V"`).
    pub unit: Option<String>,
    /// Optional note from `part.toml`.
    pub note: Option<String>,
    /// True when this parameter participates in BOM variant selection.
    pub is_value_param: bool,
}

/// Collect editable parameter fields for `comp`, combining `part.toml` metadata
/// with any explicit parameters already present on the component.
pub fn component_param_fields(comp: &ComponentEntry, part: Option<&PartFile>) -> Vec<ParamField> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    let value_params: &[&str] = part.map_or(&[], PartFile::value_params);

    // 1. Primary value parameters first (e.g. resistance, capacitance, inductance).
    for &k in value_params {
        if seen.insert(k.to_owned()) {
            let spec = part
                .and_then(|p| p.analog.as_ref())
                .and_then(|a| a.params.get(k))
                .map(|v| v.spec());
            out.push(ParamField {
                key: k.to_owned(),
                value: comp.params.get(k).cloned(),
                default: spec.as_ref().and_then(|s| s.typical()),
                unit: spec
                    .as_ref()
                    .and_then(|s| s.unit.clone())
                    .or_else(|| default_unit_for_key(k)),
                note: spec.and_then(|s| s.note),
                is_value_param: true,
            });
        }
    }

    // 2. Remaining analog parameters defined in `part.toml`.
    if let Some(analog) = part.and_then(|p| p.analog.as_ref()) {
        for (k, v) in &analog.params {
            if seen.insert(k.clone()) {
                let spec = v.spec();
                out.push(ParamField {
                    key: k.clone(),
                    value: comp.params.get(k).cloned(),
                    default: spec.typical(),
                    unit: spec.unit.or_else(|| default_unit_for_key(k)),
                    note: spec.note,
                    is_value_param: false,
                });
            }
        }
    }

    // 3. Any additional explicit parameters already stored on the component.
    for (k, v) in &comp.params {
        if seen.insert(k.clone()) {
            out.push(ParamField {
                key: k.clone(),
                value: Some(v.clone()),
                default: None,
                unit: default_unit_for_key(k),
                note: None,
                is_value_param: false,
            });
        }
    }

    out
}

fn default_unit_for_key(key: &str) -> Option<String> {
    match key {
        "resistance" | "r_on" | "r_off" | "esr" => Some("Ω".to_owned()),
        "capacitance" => Some("F".to_owned()),
        "inductance" => Some("H".to_owned()),
        "voltage" | "vf" | "vth" | "v_max" => Some("V".to_owned()),
        "current" | "i_max" | "if_nom" => Some("A".to_owned()),
        "frequency" | "freq" => Some("Hz".to_owned()),
        "power" | "p_max" => Some("W".to_owned()),
        _ => None,
    }
}

/// BOM preview information for one `[[variant]]` in a part pack.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantPreview {
    /// Index in `PartFile.variants`.
    pub index: usize,
    /// Human label.
    pub label: String,
    /// Manufacturer part number.
    pub mpn: String,
    /// Manufacturer name.
    pub manufacturer: String,
    /// Optional footprint name.
    pub footprint: Option<String>,
    /// Variant parameter values.
    pub params: BTreeMap<String, f64>,
    /// Preferred supplier name, if an offer exists.
    pub supplier: Option<String>,
    /// Preferred supplier SKU, if an offer exists.
    pub sku: Option<String>,
    /// Optional product URL.
    pub url: Option<String>,
    /// Unit price in ZAR cents, if priced.
    pub unit_price_zar_cents: Option<u64>,
}

/// Result of matching a component's current parameter values against a part pack's variants.
#[derive(Debug, Clone, PartialEq)]
pub enum VariantMatch {
    /// Matched an exact stock variant in the part pack.
    Matched(VariantPreview),
    /// Part has variants, but the placement's values do not match any stock variant.
    Custom {
        /// Human-readable message for the inspector.
        reason: String,
    },
    /// Part defines no purchasable variants.
    NoVariants,
}

fn pick_offer(offers: &[Offer]) -> Option<&Offer> {
    offers
        .iter()
        .find(|o| o.price_zar_cents.is_some())
        .or_else(|| offers.first())
}

fn preview_from_variant(index: usize, v: &Variant) -> VariantPreview {
    let offer = pick_offer(&v.offers);
    VariantPreview {
        index,
        label: v.label.clone(),
        mpn: v.mpn.clone(),
        manufacturer: v.manufacturer.clone(),
        footprint: v.footprint.clone(),
        params: v.params.clone(),
        supplier: offer.map(|o| o.supplier.clone()),
        sku: offer.map(|o| o.sku.clone()),
        url: offer.and_then(|o| o.url.clone()),
        unit_price_zar_cents: offer.and_then(|o| o.price_zar_cents),
    }
}

fn same_value(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
}

/// List all purchasable variants defined by `part`.
pub fn part_variants(part: &PartFile) -> Vec<VariantPreview> {
    part.variants
        .iter()
        .enumerate()
        .map(|(i, v)| preview_from_variant(i, v))
        .collect()
}

/// Match a component's current parameters against `part.variants` using the same
/// value-matching rules as `slabvolt-bom`.
pub fn match_component_variant(comp: &ComponentEntry, part: &PartFile) -> VariantMatch {
    if part.variants.is_empty() {
        return VariantMatch::NoVariants;
    }
    let mut keys: Vec<&str> = part.value_params().to_vec();
    for v in &part.variants {
        for k in v.params.keys() {
            if !keys.contains(&k.as_str()) {
                keys.push(k);
            }
        }
    }
    let wanted: Vec<(&str, Option<f64>)> = keys
        .iter()
        .map(|&k| {
            let val = comp
                .params
                .get(k)
                .and_then(ParamValue::as_number)
                .or_else(|| part.analog_default(k));
            (k, val)
        })
        .collect();

    for (idx, v) in part.variants.iter().enumerate() {
        let ok = wanted.iter().all(|(k, want)| match (v.params.get(*k), want) {
            (Some(have), Some(want)) => same_value(*have, *want),
            (None, None) => true,
            _ => false,
        });
        if ok {
            return VariantMatch::Matched(preview_from_variant(idx, v));
        }
    }

    VariantMatch::Custom {
        reason: "Custom value — no exact stock variant in pack".to_owned(),
    }
}

fn si_multiplier(ch: char) -> Option<f64> {
    match ch {
        'f' => Some(1e-15),
        'p' => Some(1e-12),
        'n' => Some(1e-9),
        'u' | 'µ' | 'μ' => Some(1e-6),
        'm' => Some(1e-3),
        'r' | 'R' => Some(1.0),
        'k' | 'K' => Some(1e3),
        'M' => Some(1e6),
        'G' => Some(1e9),
        'T' => Some(1e12),
        _ => None,
    }
}

fn strip_trailing_unit(s: &str) -> &str {
    let s = s.trim();
    // Order longest suffixes first; be careful not to strip bare SI prefix letters
    // like `f` (femto) vs `F` (Farad) or `m` (milli) vs `H`/`Hz`.
    for unit in [
        "ohms", "ohm", "OHMS", "OHM", "Ω", "Ω", "Hz", "hz", "F", "H", "V", "A", "W", "s",
    ] {
        if let Some(rest) = s.strip_suffix(unit) {
            let rest = rest.trim_end();
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    s
}

/// Parse an engineering / SI-suffixed numeric string (e.g. `"10k"`, `"4k7"`,
/// `"100n"`, `"4.7u"`, `"1M"`, `"330 Ω"`, `"100nF"`, `"3.3V"`).
pub fn parse_si_value(input: &str) -> Result<f64, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("value must not be empty".to_owned());
    }
    let body = strip_trailing_unit(trimmed);
    // Plain or scientific number first (`330`, `4.7`, `1e-6`, `-3.3`).
    if let Ok(v) = body.parse::<f64>() {
        if v.is_finite() {
            return Ok(v);
        }
        return Err(format!("value '{trimmed}' is not finite"));
    }

    // Split sign if present.
    let (sign, unsigned) = if let Some(rest) = body.strip_prefix('-') {
        (-1.0, rest.trim_start())
    } else if let Some(rest) = body.strip_prefix('+') {
        (1.0, rest.trim_start())
    } else {
        (1.0, body)
    };

    // Check for RKM / European inline notation (e.g. `4k7`, `4R7`, `2u2`, `1M2`, `1n5`).
    if let Some((idx, ch)) = unsigned.char_indices().find(|&(_, c)| si_multiplier(c).is_some()) {
        let left = unsigned[..idx].trim();
        let right = unsigned[idx + ch.len_utf8()..].trim();
        let scale = si_multiplier(ch).unwrap();

        if right.is_empty() {
            // Trailing SI prefix: `10k`, `4.7 u`, `100n`, `330R`.
            if let Ok(num) = left.parse::<f64>()
                && num.is_finite()
            {
                return Ok(sign * num * scale);
            }
        } else if !left.is_empty()
            && left.chars().all(|c| c.is_ascii_digit())
            && right.chars().all(|c| c.is_ascii_digit())
        {
            // Inline RKM: `4k7` -> `4.7 * 1e3`.
            let combined = format!("{left}.{right}");
            if let Ok(num) = combined.parse::<f64>()
                && num.is_finite()
            {
                return Ok(sign * num * scale);
            }
        }
    }

    Err(format!(
        "invalid value '{trimmed}' (expected number with optional SI suffix like 10k, 4k7, 100n, 4.7u)"
    ))
}

fn split_si(v: f64) -> (String, &'static str) {
    const PREFIXES: [(f64, &str); 10] = [
        (1e12, "T"),
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "u"),
        (1e-9, "n"),
        (1e-12, "p"),
        (1e-15, "f"),
    ];
    if v == 0.0 || !v.is_finite() {
        return (format!("{v}"), "");
    }
    let (scale, prefix) = PREFIXES
        .iter()
        .find(|(s, _)| v.abs() >= *s * (1.0 - 1e-9))
        .copied()
        .unwrap_or((1e-15, "f"));
    let n = v / scale;
    let text = format!("{n:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.').to_owned();
    (text, prefix)
}

/// Format a numeric value with an SI prefix and optional unit (e.g. `"10 kΩ"`, `"100 nF"`).
pub fn format_si_value(value: f64, unit: Option<&str>) -> String {
    let (num, prefix) = split_si(value);
    match unit {
        Some(u) if !u.is_empty() => {
            if prefix.is_empty() {
                format!("{num} {u}")
            } else {
                format!("{num} {prefix}{u}")
            }
        }
        _ => format!("{num}{prefix}"),
    }
}

/// Format a numeric value as compact editable SI text without unit (e.g. `"10k"`, `"100n"`).
pub fn format_si_input(value: f64) -> String {
    let (num, prefix) = split_si(value);
    format!("{num}{prefix}")
}

/// Format ZAR cents as `R0.12` or `R12.50`.
pub fn format_zar(cents: u64) -> String {
    format!("R{}.{:02}", cents / 100, cents % 100)
}

/// Rename a component or symbol atomically, updating all net/probe references
/// and keeping the renamed item selected.
pub fn rename_ref(doc: &mut CircuitDocument, old_ref: &str, new_ref: &str) -> Result<String, String> {
    let trimmed = new_ref.trim();
    if trimmed.is_empty() {
        return Err(format!("{old_ref}: reference must not be empty"));
    }
    if trimmed == old_ref {
        return Ok(trimmed.to_owned());
    }
    let cmd = EditCommand::RenameComponent {
        old: old_ref.to_owned(),
        new: trimmed.to_owned(),
    };
    doc.apply_coalesced(cmd, Some(MergeKey::RenameComponent(old_ref.to_owned())))
        .map_err(|e| format!("{old_ref}: {e}"))?;
    for r in &mut doc.selection.refs {
        if r.eq_ignore_ascii_case(old_ref) {
            *r = trimmed.to_owned();
        }
    }
    Ok(trimmed.to_owned())
}

/// Parse SI input and set a numeric parameter on a component, coalesced in undo history.
pub fn set_component_param_from_str(
    doc: &mut CircuitDocument,
    refdes: &str,
    key: &str,
    input: &str,
) -> Result<f64, String> {
    let value = parse_si_value(input).map_err(|e| format!("{refdes}.{key}: {e}"))?;
    let cmd = EditCommand::SetParam {
        refdes: refdes.to_owned(),
        key: key.to_owned(),
        value: Some(ParamValue::Number(value)),
    };
    doc.apply_coalesced(cmd, Some(MergeKey::EditParam(refdes.to_owned(), key.to_owned())))
        .map_err(|e| format!("{refdes}: {e}"))?;
    Ok(value)
}

/// Apply the `variant_idx`-th variant of `part` to `refdes` via `EditCommand::SetVariant`.
pub fn select_component_variant(
    doc: &mut CircuitDocument,
    refdes: &str,
    part: &PartFile,
    variant_idx: usize,
) -> Result<(), String> {
    let Some(variant) = part.variants.get(variant_idx) else {
        return Err(format!("{refdes}: unknown variant index {variant_idx}"));
    };
    let mut params = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        .map(|c| c.params.clone())
        .ok_or_else(|| format!("{refdes}: component not found"))?;
    for (k, &v) in &variant.params {
        params.insert(k.clone(), ParamValue::Number(v));
    }
    doc.apply(EditCommand::SetVariant {
        refdes: refdes.to_owned(),
        variant_params: params,
    })
    .map_err(|e| format!("{refdes}: {e}"))
}

/// Set a component or symbol's rotation to an absolute angle (`0`, `90`, `180`, `270`).
pub fn set_item_rotation(doc: &mut CircuitDocument, refdes: &str, target_deg: u16) -> Result<(), String> {
    if !slabvolt_circuit::valid_rot(target_deg) {
        return Err(format!(
            "{refdes}: rotation must be 0, 90, 180 or 270 (got {target_deg})"
        ));
    }
    let current = doc
        .file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
        .map(|c| c.rot)
        .or_else(|| {
            doc.file
                .symbols
                .iter()
                .find(|s| s.reference().eq_ignore_ascii_case(refdes))
                .map(|s| s.rot)
        })
        .ok_or_else(|| format!("{refdes}: item not found"))?;
    let delta = (target_deg as i16 - current as i16).rem_euclid(360);
    if delta == 0 {
        return Ok(());
    }
    doc.apply(EditCommand::RotateItems {
        refs: vec![refdes.to_owned()],
        label_indices: Vec::new(),
        delta_deg: delta,
    })
    .map_err(|e| format!("{refdes}: {e}"))
}

/// Set a placed label's rotation to an absolute angle (`0`, `90`, `180`, `270`).
pub fn set_label_rotation(doc: &mut CircuitDocument, index: usize, target_deg: u16) -> Result<(), String> {
    if !slabvolt_circuit::valid_rot(target_deg) {
        return Err(format!(
            "label #{index}: rotation must be 0, 90, 180 or 270 (got {target_deg})"
        ));
    }
    let current = doc
        .file
        .labels
        .get(index)
        .map(|l| l.rot)
        .ok_or_else(|| format!("label #{index}: not found"))?;
    let delta = (target_deg as i16 - current as i16).rem_euclid(360);
    if delta == 0 {
        return Ok(());
    }
    doc.apply(EditCommand::RotateItems {
        refs: Vec::new(),
        label_indices: vec![index],
        delta_deg: delta,
    })
    .map_err(|e| format!("label #{index}: {e}"))
}

/// Set a power symbol's target net name (updating `symbol.net` and rebinding its pin).
pub fn set_symbol_net(doc: &mut CircuitDocument, refdes: &str, net_name: &str) -> Result<String, String> {
    let trimmed = net_name.trim();
    if trimmed.is_empty() {
        return Err(format!("{refdes}: power net name must not be empty"));
    }
    doc.apply(EditCommand::SetSymbolNet {
        refdes: refdes.to_owned(),
        net: trimmed.to_owned(),
    })
    .map_err(|e| e.to_string())?;
    Ok(trimmed.to_owned())
}

/// Parse a comma-separated group list into deduplicated, trimmed group names.
pub fn parse_groups_csv(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input.split(',') {
        let t = part.trim();
        if !t.is_empty() && !out.iter().any(|e| e == t) {
            out.push(t.to_owned());
        }
    }
    out
}

fn hash_refs(refs: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for r in refs {
        r.to_ascii_lowercase().hash(&mut h);
    }
    h.finish()
}

/// Replace the visual group list on `refs` (coalesced in undo history).
pub fn set_groups(doc: &mut CircuitDocument, refs: &[String], groups: Vec<String>) -> Result<(), String> {
    if refs.is_empty() {
        return Ok(());
    }
    let key = MergeKey::SetGroups(hash_refs(refs));
    doc.apply_coalesced(
        EditCommand::SetGroups {
            refs: refs.to_vec(),
            groups,
        },
        Some(key),
    )
    .map_err(|e| e.to_string())
}

/// Read the current group list for a component or symbol reference.
pub fn ref_groups(file: &CircuitFile, refdes: &str) -> Vec<String> {
    if let Some(c) = file
        .components
        .iter()
        .find(|c| c.reference().eq_ignore_ascii_case(refdes))
    {
        return c.schematic.as_ref().map_or_else(Vec::new, |s| s.groups.clone());
    }
    if let Some(y) = file.symbols.iter().find(|s| s.reference().eq_ignore_ascii_case(refdes)) {
        return y.groups.clone();
    }
    Vec::new()
}

/// Add a single group tag to every ref in `refs`.
pub fn add_group(doc: &mut CircuitDocument, refs: &[String], group: &str) -> Result<(), String> {
    let g = group.trim();
    if g.is_empty() {
        return Err("group name must not be empty".to_owned());
    }
    let mut cmds = Vec::new();
    for r in refs {
        let mut groups = ref_groups(&doc.file, r);
        if !groups.iter().any(|e| e == g) {
            groups.push(g.to_owned());
            cmds.push(EditCommand::SetGroups {
                refs: vec![r.clone()],
                groups,
            });
        }
    }
    if cmds.is_empty() {
        return Ok(());
    }
    if cmds.len() == 1 {
        doc.apply(cmds.pop().unwrap()).map_err(|e| e.to_string())
    } else {
        doc.apply(EditCommand::Batch {
            label: format!("Add group '{g}'"),
            cmds,
        })
        .map_err(|e| e.to_string())
    }
}

/// Remove a single group tag from every ref in `refs`.
pub fn remove_group(doc: &mut CircuitDocument, refs: &[String], group: &str) -> Result<(), String> {
    let mut cmds = Vec::new();
    for r in refs {
        let mut groups = ref_groups(&doc.file, r);
        let before = groups.len();
        groups.retain(|e| e != group);
        if groups.len() != before {
            cmds.push(EditCommand::SetGroups {
                refs: vec![r.clone()],
                groups,
            });
        }
    }
    if cmds.is_empty() {
        return Ok(());
    }
    if cmds.len() == 1 {
        doc.apply(cmds.pop().unwrap()).map_err(|e| e.to_string())
    } else {
        doc.apply(EditCommand::Batch {
            label: format!("Remove group '{group}'"),
            cmds,
        })
        .map_err(|e| e.to_string())
    }
}

/// Rename (or merge) a net and optionally change its kind, keeping selection in sync.
pub fn rename_net(
    doc: &mut CircuitDocument,
    old_name: &str,
    new_name: &str,
    kind: Option<NetKind>,
) -> Result<String, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(format!("net '{old_name}': name must not be empty"));
    }
    doc.apply(EditCommand::SetNetName {
        net: old_name.to_owned(),
        name: trimmed.to_owned(),
        label: None,
        kind,
    })
    .map_err(|e| format!("net '{old_name}': {e}"))?;
    for n in &mut doc.selection.nets {
        if n.eq_ignore_ascii_case(old_name) {
            *n = trimmed.to_owned();
        }
    }
    Ok(trimmed.to_owned())
}

/// Update a placed `[[label]]`'s target net and/or kind.
pub fn update_label(
    doc: &mut CircuitDocument,
    index: usize,
    net_name: &str,
    kind: Option<LabelKind>,
) -> Result<(), String> {
    let trimmed = net_name.trim();
    if trimmed.is_empty() {
        return Err(format!("label #{index}: net name must not be empty"));
    }
    doc.apply(EditCommand::SetLabel {
        index,
        net: trimmed.to_owned(),
        kind,
    })
    .map_err(|e| format!("label #{index}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::catalog;
    use crate::editor::doc::{EditCommand, PinRef};
    use crate::editor::palette::PaletteItemKind;
    use crate::editor::synth::{build_component_entry, build_symbol_entry};

    fn doc_with_two_resistors() -> CircuitDocument {
        let cat = catalog();
        let mut doc = CircuitDocument::new_empty();
        let r_entry = cat.by_id("generic.resistor").expect("generic.resistor in catalog");
        let part = cat.part_file(&r_entry.id).expect("part file");
        let r1 = build_component_entry(&doc, r_entry, part, [80.0, 80.0], 0);
        doc.apply(EditCommand::PlaceComponent { entry: Box::new(r1) }).unwrap();
        let r2 = build_component_entry(&doc, r_entry, part, [160.0, 80.0], 0);
        doc.apply(EditCommand::PlaceComponent { entry: Box::new(r2) }).unwrap();
        doc.apply(EditCommand::ConnectPins {
            from: PinRef::new("R1", "2"),
            to: PinRef::new("R2", "1"),
            waypoints: Vec::new(),
        })
        .unwrap();
        doc
    }

    #[test]
    fn parse_si_values_handles_suffixes_rkm_and_units() {
        assert!((parse_si_value("330").unwrap() - 330.0).abs() < 1e-9);
        assert!((parse_si_value("10k").unwrap() - 10_000.0).abs() < 1e-6);
        assert!((parse_si_value("4k7").unwrap() - 4_700.0).abs() < 1e-6);
        assert!((parse_si_value("4R7").unwrap() - 4.7).abs() < 1e-9);
        assert!((parse_si_value("100n").unwrap() - 100e-9).abs() < 1e-15);
        assert!((parse_si_value("100nF").unwrap() - 100e-9).abs() < 1e-15);
        assert!((parse_si_value("4.7u").unwrap() - 4.7e-6).abs() < 1e-12);
        assert!((parse_si_value("2u2").unwrap() - 2.2e-6).abs() < 1e-12);
        assert!((parse_si_value("4.7 µF").unwrap() - 4.7e-6).abs() < 1e-12);
        assert!((parse_si_value("1M").unwrap() - 1_000_000.0).abs() < 1e-3);
        assert!((parse_si_value("10 kΩ").unwrap() - 10_000.0).abs() < 1e-6);
        assert!((parse_si_value("3.3V").unwrap() - 3.3).abs() < 1e-9);
        assert!(parse_si_value("").is_err());
        assert!(parse_si_value("abc").is_err());
        assert!(parse_si_value("10z").is_err());
    }

    #[test]
    fn format_si_values_and_zar() {
        assert_eq!(format_si_value(330.0, Some("Ω")), "330 Ω");
        assert_eq!(format_si_value(10_000.0, Some("Ω")), "10 kΩ");
        assert_eq!(format_si_value(4_700.0, Some("Ω")), "4.7 kΩ");
        assert_eq!(format_si_value(100e-9, Some("F")), "100 nF");
        assert_eq!(format_si_input(10_000.0), "10k");
        assert_eq!(format_si_input(100e-9), "100n");
        assert_eq!(format_zar(12), "R0.12");
        assert_eq!(format_zar(1250), "R12.50");
    }

    #[test]
    fn rename_ref_updates_nets_selection_and_rejects_duplicates() {
        let mut doc = doc_with_two_resistors();
        doc.selection.refs = vec!["R1".to_owned()];

        let renamed = rename_ref(&mut doc, "R1", "R_LED").unwrap();
        assert_eq!(renamed, "R_LED");
        assert_eq!(doc.selection.refs, vec!["R_LED".to_owned()]);
        assert!(
            doc.file
                .nets
                .iter()
                .any(|n| n.pins.iter().any(|p| p.get_ref() == "R_LED.2"))
        );
        assert!(
            !doc.file
                .nets
                .iter()
                .any(|n| n.pins.iter().any(|p| p.get_ref() == "R1.2"))
        );

        let empty_err = rename_ref(&mut doc, "R_LED", "  ").unwrap_err();
        assert!(empty_err.contains("R_LED"), "error should name component: {empty_err}");

        let dup_err = rename_ref(&mut doc, "R_LED", "R2").unwrap_err();
        assert!(dup_err.contains("R_LED"), "error should name component: {dup_err}");
    }

    #[test]
    fn edit_param_coalesces_and_updates_bom_variant_match() {
        let cat = catalog();
        let part = cat.part_file("generic.resistor").expect("resistor part");
        let mut doc = doc_with_two_resistors();

        let undo_before = doc.history.undo_len();
        set_component_param_from_str(&mut doc, "R1", "resistance", "330").unwrap();
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        let mpn_330 = match match_component_variant(comp, part) {
            VariantMatch::Matched(v) => v.mpn,
            other => panic!("expected stock 330 ohm variant, got {other:?}"),
        };

        set_component_param_from_str(&mut doc, "R1", "resistance", "10k").unwrap();
        assert_eq!(doc.history.undo_len(), undo_before + 1);
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        let mpn_10k = match match_component_variant(comp, part) {
            VariantMatch::Matched(v) => v.mpn,
            other => panic!("expected stock 10k ohm variant, got {other:?}"),
        };
        assert_ne!(mpn_330, mpn_10k, "changing R1 from 330 to 10k must switch BOM MPN");

        set_component_param_from_str(&mut doc, "R1", "resistance", "337").unwrap();
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        assert!(matches!(
            match_component_variant(comp, part),
            VariantMatch::Custom { .. }
        ));

        let bad = set_component_param_from_str(&mut doc, "R1", "resistance", "not-a-num").unwrap_err();
        assert!(bad.contains("R1"), "error should name component: {bad}");
    }

    #[test]
    fn select_variant_updates_component_params() {
        let cat = catalog();
        let part = cat.part_file("generic.resistor").expect("resistor part");
        let variants = part_variants(part);
        assert!(variants.len() >= 2, "generic.resistor should have multiple variants");

        let mut doc = doc_with_two_resistors();
        select_component_variant(&mut doc, "R1", part, 1).unwrap();
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        match match_component_variant(comp, part) {
            VariantMatch::Matched(v) => assert_eq!(v.index, 1),
            other => panic!("expected variant 1 to match after select, got {other:?}"),
        }
    }

    #[test]
    fn set_item_rotation_syncs_component() {
        let mut doc = doc_with_two_resistors();
        set_item_rotation(&mut doc, "R1", 90).unwrap();
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        assert_eq!(comp.rot, 90);
        set_item_rotation(&mut doc, "R1", 270).unwrap();
        let comp = doc.file.components.iter().find(|c| c.reference() == "R1").unwrap();
        assert_eq!(comp.rot, 270);
    }

    #[test]
    fn symbol_net_rename_and_groups() {
        let mut doc = CircuitDocument::new_empty();
        let sym = build_symbol_entry(
            &doc,
            &PaletteItemKind::PowerSymbol {
                ref_prefix: "PWR".to_owned(),
                net: "3v3".to_owned(),
            },
            [80.0, 40.0],
            0,
        )
        .unwrap();
        let sym_ref = sym.reference().to_owned();
        let net = sym.net.clone();
        doc.apply(EditCommand::PlaceSymbol {
            entry: Box::new(sym),
            net,
        })
        .unwrap();

        set_symbol_net(&mut doc, &sym_ref, "+5V").unwrap();
        let y = doc.file.symbols.iter().find(|s| s.reference() == sym_ref).unwrap();
        assert_eq!(y.net.as_deref(), Some("+5V"));
        assert!(
            doc.file
                .nets
                .iter()
                .any(|n| n.name() == "+5V" && n.pins.iter().any(|p| p.get_ref().starts_with(&sym_ref)))
        );

        add_group(&mut doc, std::slice::from_ref(&sym_ref), "power").unwrap();
        let y = doc.file.symbols.iter().find(|s| s.reference() == sym_ref).unwrap();
        assert_eq!(y.groups, vec!["power".to_owned()]);
    }

    #[test]
    fn net_rename_and_label_update() {
        let mut doc = doc_with_two_resistors();
        let net_name = doc
            .file
            .nets
            .iter()
            .find(|n| n.pins.iter().any(|p| p.get_ref() == "R1.2"))
            .unwrap()
            .name()
            .to_owned();
        doc.selection.nets = vec![net_name.clone()];

        let renamed = rename_net(&mut doc, &net_name, "led_anode", Some(NetKind::Signal)).unwrap();
        assert_eq!(renamed, "led_anode");
        assert_eq!(doc.selection.nets, vec!["led_anode".to_owned()]);
        assert!(doc.file.nets.iter().any(|n| n.name() == "led_anode"));

        doc.apply(EditCommand::PlaceLabel {
            entry: LabelEntry {
                net: slabvolt_circuit::spanned("led_anode".to_owned()),
                at: [120.0, 80.0],
                rot: 0,
                kind: LabelKind::Local,
            },
        })
        .unwrap();
        update_label(&mut doc, 0, "led_anode", Some(LabelKind::Global)).unwrap();
        assert_eq!(doc.file.labels[0].kind, LabelKind::Global);
    }

    #[test]
    fn group_filter_modes_precedence_and_view_only_invariant() {
        let mut doc = doc_with_two_resistors();
        set_groups(
            &mut doc,
            &["R1".to_owned()],
            vec!["power".to_owned(), "analog".to_owned()],
        )
        .unwrap();
        set_groups(&mut doc, &["R2".to_owned()], vec!["power".to_owned()]).unwrap();

        let rev_before = doc.revision;
        let file_before = doc.file.clone();

        assert_eq!(
            GroupFilter::all_groups(&doc.file),
            vec!["analog".to_owned(), "power".to_owned()]
        );

        let mut filter = GroupFilter::default();
        assert!(!filter.has_active_filters());
        assert_eq!(filter.cycle("power"), GroupMode::Dim);
        assert_eq!(filter.cycle("power"), GroupMode::Hide);
        assert!(filter.has_active_filters());

        assert_eq!(filter.ref_visibility(&doc.file, "R2"), GroupMode::Hide);
        assert!(filter.is_ref_hidden(&doc.file, "R2"));
        assert_eq!(filter.ref_visibility(&doc.file, "R1"), GroupMode::Show);

        filter.set_mode("analog", GroupMode::Dim);
        assert_eq!(filter.ref_visibility(&doc.file, "R1"), GroupMode::Dim);

        filter.set_mode("analog", GroupMode::Hide);
        let shared_net = doc.file.nets.iter().find(|n| n.pins.len() >= 2).unwrap();
        assert_eq!(filter.net_visibility(&doc.file, shared_net), GroupMode::Hide);

        filter.reveal_ref(&doc.file, "R1");
        assert_eq!(filter.ref_visibility(&doc.file, "R1"), GroupMode::Show);

        assert_eq!(filter.visibility_for_groups(&[]), GroupMode::Show);

        filter.show_all();
        assert!(!filter.has_active_filters());

        assert_eq!(doc.revision, rev_before);
        assert_eq!(doc.file, file_before);
    }
}
