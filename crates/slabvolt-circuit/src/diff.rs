//! Semantic diff engine for `*.circuit.toml` files.
//!
//! Compares two parsed [`CircuitFile`] values by logical circuit identity
//! (component reference designators, net names, parameters, placements,
//! waypoints, and BOM quantities) rather than raw text lines. All output
//! collections are deterministically sorted so both human-readable reports
//! and serialized JSON are stable across runs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use serde::Serialize;
use slabvolt_circuit_format::{CircuitFile, ComponentEntry, NetEntry, ParamValue};

/// Coordinate tolerance (in schematic world units) below which two positions
/// are treated as unchanged.
const POS_EPSILON: f32 = 1e-4;

/// Numeric parameter tolerance for comparing floating-point values.
const NUM_EPSILON: f64 = 1e-12;

/// Complete semantic diff between two [`CircuitFile`] instances.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CircuitDiff {
    /// Changes to `[circuit]` metadata (name, ground net, description).
    pub meta_changes: Vec<MetaChange>,
    /// Component additions, removals, moves, and parameter/part edits.
    pub components: Vec<ComponentDiff>,
    /// Net/wire additions, removals, reroutes, and membership edits.
    pub nets: Vec<NetDiff>,
    /// Bill-of-materials quantity and part deltas.
    pub bom_delta: Vec<BomDeltaEntry>,
}

/// Summary counts for a [`CircuitDiff`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct DiffSummary {
    /// Number of metadata fields changed.
    pub meta_changed: usize,
    /// Number of components added.
    pub components_added: usize,
    /// Number of components removed.
    pub components_removed: usize,
    /// Number of components whose position or rotation changed (with no electrical edit).
    pub components_moved: usize,
    /// Number of components with part, parameter, firmware, or NC edits.
    pub components_modified: usize,
    /// Number of nets added.
    pub nets_added: usize,
    /// Number of nets removed.
    pub nets_removed: usize,
    /// Number of nets whose waypoints changed without pin/kind/label changes.
    pub nets_rerouted: usize,
    /// Number of nets whose pin membership, kind, or label changed.
    pub nets_modified: usize,
    /// Number of BOM line deltas.
    pub bom_changes: usize,
}

/// One changed `[circuit]` metadata field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MetaChange {
    /// Metadata field name (`"name"`, `"ground"`, or `"description"`).
    pub field: String,
    /// Value in the `before` circuit (`None` if unset).
    pub before: Option<String>,
    /// Value in the `after` circuit (`None` if unset).
    pub after: Option<String>,
}

/// Classification of a component change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentDiffKind {
    /// Present only in the `after` circuit.
    Added,
    /// Present only in the `before` circuit.
    Removed,
    /// Same electrical part and parameters, but position or rotation changed.
    Moved,
    /// Part id, parameters, firmware, or no-connect pins changed (may also have moved).
    Modified,
}

/// One changed component parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParamChange {
    /// Parameter key (e.g. `"resistance"`).
    pub key: String,
    /// Formatted value in `before` (`None` if newly added).
    pub before: Option<String>,
    /// Formatted value in `after` (`None` if removed).
    pub after: Option<String>,
}

/// Semantic diff entry for one component reference designator.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComponentDiff {
    /// Reference designator (e.g. `"R1"`).
    pub reference: String,
    /// Change classification.
    pub kind: ComponentDiffKind,
    /// Part id in `before` (`None` if added).
    pub part_before: Option<String>,
    /// Part id in `after` (`None` if removed).
    pub part_after: Option<String>,
    /// Schematic origin in `before`.
    pub position_before: Option<[f32; 2]>,
    /// Schematic origin in `after`.
    pub position_after: Option<[f32; 2]>,
    /// Clockwise rotation in degrees in `before`.
    pub rotation_before: Option<u16>,
    /// Clockwise rotation in degrees in `after`.
    pub rotation_after: Option<u16>,
    /// Sorted list of changed parameters.
    pub param_changes: Vec<ParamChange>,
    /// True when the component's firmware reference changed.
    pub firmware_changed: bool,
    /// Sorted no-connect pins added in `after`.
    pub nc_added: Vec<String>,
    /// Sorted no-connect pins removed from `before`.
    pub nc_removed: Vec<String>,
}

/// Classification of a net/wire change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetDiffKind {
    /// Net exists only in `after`.
    Added,
    /// Net exists only in `before`.
    Removed,
    /// Pins, kind, and label are unchanged, but wire waypoints changed.
    Rerouted,
    /// Connected pins, net kind, or display label changed (waypoints may also have changed).
    Modified,
}

/// Semantic diff entry for one net.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetDiff {
    /// Net name (solver node id).
    pub name: String,
    /// Change classification.
    pub kind: NetDiffKind,
    /// Sorted `REF.PIN` terminals added to this net.
    pub pins_added: Vec<String>,
    /// Sorted `REF.PIN` terminals removed from this net.
    pub pins_removed: Vec<String>,
    /// Net kind in `before` when changed (or when removed).
    pub net_kind_before: Option<String>,
    /// Net kind in `after` when changed (or when added).
    pub net_kind_after: Option<String>,
    /// Display label in `before` when changed.
    pub label_before: Option<String>,
    /// Display label in `after` when changed.
    pub label_after: Option<String>,
    /// True when editor waypoints changed.
    pub waypoints_changed: bool,
}

/// Classification of a BOM delta line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BomDeltaKind {
    /// Part/value line did not exist in `before`.
    Added,
    /// Part/value line no longer exists in `after`.
    Removed,
    /// Quantity increased or decreased.
    QuantityChanged,
}

/// One line in the bill-of-materials delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BomDeltaEntry {
    /// Library part id (e.g. `"resistor"`).
    pub part: String,
    /// Canonical value/parameter summary (empty when the part has no parameters).
    pub value: String,
    /// Classification of the BOM change.
    pub kind: BomDeltaKind,
    /// Count in `before`.
    pub quantity_before: usize,
    /// Count in `after`.
    pub quantity_after: usize,
    /// Signed quantity change (`quantity_after - quantity_before`).
    pub delta: i64,
    /// Sorted references newly using this part/value line.
    pub refs_added: Vec<String>,
    /// Sorted references no longer using this part/value line.
    pub refs_removed: Vec<String>,
}

/// Compute a deterministic semantic diff between `before` and `after`.
#[must_use]
pub fn diff_circuits(before: &CircuitFile, after: &CircuitFile) -> CircuitDiff {
    let meta_changes = diff_meta(before, after);
    let components = diff_components(&before.components, &after.components);
    let nets = diff_nets(&before.nets, &after.nets);
    let bom_delta = diff_bom(&before.components, &after.components);

    CircuitDiff {
        meta_changes,
        components,
        nets,
        bom_delta,
    }
}

impl CircuitDiff {
    /// True when there are no semantic differences between the two circuits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.meta_changes.is_empty() && self.components.is_empty() && self.nets.is_empty() && self.bom_delta.is_empty()
    }

    /// Aggregate counts for quick summaries and status badges.
    #[must_use]
    pub fn summary(&self) -> DiffSummary {
        let mut s = DiffSummary {
            meta_changed: self.meta_changes.len(),
            bom_changes: self.bom_delta.len(),
            ..DiffSummary::default()
        };
        for c in &self.components {
            match c.kind {
                ComponentDiffKind::Added => s.components_added += 1,
                ComponentDiffKind::Removed => s.components_removed += 1,
                ComponentDiffKind::Moved => s.components_moved += 1,
                ComponentDiffKind::Modified => s.components_modified += 1,
            }
        }
        for n in &self.nets {
            match n.kind {
                NetDiffKind::Added => s.nets_added += 1,
                NetDiffKind::Removed => s.nets_removed += 1,
                NetDiffKind::Rerouted => s.nets_rerouted += 1,
                NetDiffKind::Modified => s.nets_modified += 1,
            }
        }
        s
    }

    /// Format the diff as a clean, deterministic human-readable report.
    #[must_use]
    pub fn format_human(&self) -> String {
        if self.is_empty() {
            return "No semantic differences.".to_owned();
        }
        let mut out = String::new();
        let s = self.summary();

        let _ = writeln!(
            out,
            "Summary: {} component(s) (+{} -{} ~{} moved {}), {} net(s) (+{} -{} ~{} rerouted {}), {} BOM delta(s)",
            self.components.len(),
            s.components_added,
            s.components_removed,
            s.components_modified,
            s.components_moved,
            self.nets.len(),
            s.nets_added,
            s.nets_removed,
            s.nets_modified,
            s.nets_rerouted,
            s.bom_changes,
        );

        if !self.meta_changes.is_empty() {
            out.push_str("\nCircuit metadata:\n");
            for m in &self.meta_changes {
                let b = m.before.as_deref().unwrap_or("<none>");
                let a = m.after.as_deref().unwrap_or("<none>");
                let _ = writeln!(out, "  ~ {}: {b} -> {a}", m.field);
            }
        }

        if !self.components.is_empty() {
            out.push_str("\nComponents:\n");
            for c in &self.components {
                match c.kind {
                    ComponentDiffKind::Added => {
                        let part = c.part_after.as_deref().unwrap_or("?");
                        if c.param_changes.is_empty() {
                            let _ = writeln!(out, "  + {} ({part})", c.reference);
                        } else {
                            let params: Vec<String> = c
                                .param_changes
                                .iter()
                                .map(|p| format!("{}={}", p.key, p.after.as_deref().unwrap_or("")))
                                .collect();
                            let _ = writeln!(out, "  + {} ({part}, {})", c.reference, params.join(", "));
                        }
                    }
                    ComponentDiffKind::Removed => {
                        let part = c.part_before.as_deref().unwrap_or("?");
                        let _ = writeln!(out, "  - {} ({part})", c.reference);
                    }
                    ComponentDiffKind::Moved => {
                        let mut details = Vec::new();
                        if c.position_before != c.position_after {
                            details.push(format!(
                                "at {} -> {}",
                                format_pos(c.position_before),
                                format_pos(c.position_after)
                            ));
                        }
                        if c.rotation_before != c.rotation_after {
                            details.push(format!(
                                "rot {}° -> {}°",
                                c.rotation_before.unwrap_or(0),
                                c.rotation_after.unwrap_or(0)
                            ));
                        }
                        let _ = writeln!(out, "  <> {}: {}", c.reference, details.join(", "));
                    }
                    ComponentDiffKind::Modified => {
                        let mut details = Vec::new();
                        if c.part_before != c.part_after {
                            details.push(format!(
                                "part {} -> {}",
                                c.part_before.as_deref().unwrap_or("?"),
                                c.part_after.as_deref().unwrap_or("?")
                            ));
                        }
                        for p in &c.param_changes {
                            match (&p.before, &p.after) {
                                (Some(b), Some(a)) => details.push(format!("{}: {b} -> {a}", p.key)),
                                (None, Some(a)) => details.push(format!("+{}={a}", p.key)),
                                (Some(b), None) => details.push(format!("-{} (was {b})", p.key)),
                                (None, None) => {}
                            }
                        }
                        if c.firmware_changed {
                            details.push("firmware changed".to_owned());
                        }
                        if !c.nc_added.is_empty() {
                            details.push(format!("+nc [{}]", c.nc_added.join(", ")));
                        }
                        if !c.nc_removed.is_empty() {
                            details.push(format!("-nc [{}]", c.nc_removed.join(", ")));
                        }
                        if c.position_before != c.position_after {
                            details.push(format!(
                                "at {} -> {}",
                                format_pos(c.position_before),
                                format_pos(c.position_after)
                            ));
                        }
                        if c.rotation_before != c.rotation_after {
                            details.push(format!(
                                "rot {}° -> {}°",
                                c.rotation_before.unwrap_or(0),
                                c.rotation_after.unwrap_or(0)
                            ));
                        }
                        let _ = writeln!(out, "  ~ {}: {}", c.reference, details.join(", "));
                    }
                }
            }
        }

        if !self.nets.is_empty() {
            out.push_str("\nNets:\n");
            for n in &self.nets {
                match n.kind {
                    NetDiffKind::Added => {
                        let _ = writeln!(out, "  + {} [{}]", n.name, n.pins_added.join(", "));
                    }
                    NetDiffKind::Removed => {
                        let _ = writeln!(out, "  - {} [{}]", n.name, n.pins_removed.join(", "));
                    }
                    NetDiffKind::Rerouted => {
                        let _ = writeln!(out, "  <> {}: waypoints rerouted", n.name);
                    }
                    NetDiffKind::Modified => {
                        let mut details = Vec::new();
                        if !n.pins_added.is_empty() {
                            details.push(format!("+pins [{}]", n.pins_added.join(", ")));
                        }
                        if !n.pins_removed.is_empty() {
                            details.push(format!("-pins [{}]", n.pins_removed.join(", ")));
                        }
                        if n.net_kind_before != n.net_kind_after {
                            details.push(format!(
                                "kind {} -> {}",
                                n.net_kind_before.as_deref().unwrap_or("?"),
                                n.net_kind_after.as_deref().unwrap_or("?")
                            ));
                        }
                        if n.label_before != n.label_after {
                            details.push(format!(
                                "label {} -> {}",
                                n.label_before.as_deref().unwrap_or("<default>"),
                                n.label_after.as_deref().unwrap_or("<default>")
                            ));
                        }
                        if n.waypoints_changed {
                            details.push("waypoints changed".to_owned());
                        }
                        let _ = writeln!(out, "  ~ {}: {}", n.name, details.join(", "));
                    }
                }
            }
        }

        if !self.bom_delta.is_empty() {
            out.push_str("\nBOM delta:\n");
            for b in &self.bom_delta {
                let label = if b.value.is_empty() {
                    b.part.clone()
                } else {
                    format!("{} ({})", b.part, b.value)
                };
                let sign = if b.delta > 0 { "+" } else { "" };
                let _ = writeln!(
                    out,
                    "  {sign}{} {label} ({} -> {})",
                    b.delta, b.quantity_before, b.quantity_after
                );
            }
        }

        out
    }

    /// Serialize this diff as deterministic, pretty-printed JSON.
    #[must_use]
    pub fn to_json_pretty(&self) -> String {
        let mut out = String::new();
        let s = self.summary();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"is_empty\": {},", self.is_empty());
        out.push_str("  \"summary\": {\n");
        let _ = writeln!(out, "    \"meta_changed\": {},", s.meta_changed);
        let _ = writeln!(out, "    \"components_added\": {},", s.components_added);
        let _ = writeln!(out, "    \"components_removed\": {},", s.components_removed);
        let _ = writeln!(out, "    \"components_moved\": {},", s.components_moved);
        let _ = writeln!(out, "    \"components_modified\": {},", s.components_modified);
        let _ = writeln!(out, "    \"nets_added\": {},", s.nets_added);
        let _ = writeln!(out, "    \"nets_removed\": {},", s.nets_removed);
        let _ = writeln!(out, "    \"nets_rerouted\": {},", s.nets_rerouted);
        let _ = writeln!(out, "    \"nets_modified\": {},", s.nets_modified);
        let _ = writeln!(out, "    \"bom_changes\": {}", s.bom_changes);
        out.push_str("  },\n");

        out.push_str("  \"meta_changes\": [");
        for (i, m) in self.meta_changes.iter().enumerate() {
            if i == 0 {
                out.push('\n');
            }
            out.push_str("    {\n");
            let _ = writeln!(out, "      \"field\": {},", json_str(&m.field));
            let _ = writeln!(out, "      \"before\": {},", json_opt_str(m.before.as_deref()));
            let _ = writeln!(out, "      \"after\": {}", json_opt_str(m.after.as_deref()));
            out.push_str(if i + 1 < self.meta_changes.len() {
                "    },\n"
            } else {
                "    }\n  "
            });
        }
        out.push_str("],\n");

        out.push_str("  \"components\": [");
        for (i, c) in self.components.iter().enumerate() {
            if i == 0 {
                out.push('\n');
            }
            let kind = match c.kind {
                ComponentDiffKind::Added => "added",
                ComponentDiffKind::Removed => "removed",
                ComponentDiffKind::Moved => "moved",
                ComponentDiffKind::Modified => "modified",
            };
            out.push_str("    {\n");
            let _ = writeln!(out, "      \"reference\": {},", json_str(&c.reference));
            let _ = writeln!(out, "      \"kind\": {},", json_str(kind));
            let _ = writeln!(
                out,
                "      \"part_before\": {},",
                json_opt_str(c.part_before.as_deref())
            );
            let _ = writeln!(out, "      \"part_after\": {},", json_opt_str(c.part_after.as_deref()));
            let _ = writeln!(out, "      \"position_before\": {},", json_opt_pos(c.position_before));
            let _ = writeln!(out, "      \"position_after\": {},", json_opt_pos(c.position_after));
            let _ = writeln!(out, "      \"rotation_before\": {},", json_opt_u16(c.rotation_before));
            let _ = writeln!(out, "      \"rotation_after\": {},", json_opt_u16(c.rotation_after));
            out.push_str("      \"param_changes\": [");
            for (j, p) in c.param_changes.iter().enumerate() {
                if j == 0 {
                    out.push('\n');
                }
                out.push_str("        {\n");
                let _ = writeln!(out, "          \"key\": {},", json_str(&p.key));
                let _ = writeln!(out, "          \"before\": {},", json_opt_str(p.before.as_deref()));
                let _ = writeln!(out, "          \"after\": {}", json_opt_str(p.after.as_deref()));
                out.push_str(if j + 1 < c.param_changes.len() {
                    "        },\n"
                } else {
                    "        }\n      "
                });
            }
            out.push_str("],\n");
            let _ = writeln!(out, "      \"firmware_changed\": {},", c.firmware_changed);
            let _ = writeln!(out, "      \"nc_added\": {},", json_str_list(&c.nc_added));
            let _ = writeln!(out, "      \"nc_removed\": {}", json_str_list(&c.nc_removed));
            out.push_str(if i + 1 < self.components.len() {
                "    },\n"
            } else {
                "    }\n  "
            });
        }
        out.push_str("],\n");

        out.push_str("  \"nets\": [");
        for (i, n) in self.nets.iter().enumerate() {
            if i == 0 {
                out.push('\n');
            }
            let kind = match n.kind {
                NetDiffKind::Added => "added",
                NetDiffKind::Removed => "removed",
                NetDiffKind::Rerouted => "rerouted",
                NetDiffKind::Modified => "modified",
            };
            out.push_str("    {\n");
            let _ = writeln!(out, "      \"name\": {},", json_str(&n.name));
            let _ = writeln!(out, "      \"kind\": {},", json_str(kind));
            let _ = writeln!(out, "      \"pins_added\": {},", json_str_list(&n.pins_added));
            let _ = writeln!(out, "      \"pins_removed\": {},", json_str_list(&n.pins_removed));
            let _ = writeln!(
                out,
                "      \"net_kind_before\": {},",
                json_opt_str(n.net_kind_before.as_deref())
            );
            let _ = writeln!(
                out,
                "      \"net_kind_after\": {},",
                json_opt_str(n.net_kind_after.as_deref())
            );
            let _ = writeln!(
                out,
                "      \"label_before\": {},",
                json_opt_str(n.label_before.as_deref())
            );
            let _ = writeln!(
                out,
                "      \"label_after\": {},",
                json_opt_str(n.label_after.as_deref())
            );
            let _ = writeln!(out, "      \"waypoints_changed\": {}", n.waypoints_changed);
            out.push_str(if i + 1 < self.nets.len() {
                "    },\n"
            } else {
                "    }\n  "
            });
        }
        out.push_str("],\n");

        out.push_str("  \"bom_delta\": [");
        for (i, b) in self.bom_delta.iter().enumerate() {
            if i == 0 {
                out.push('\n');
            }
            let kind = match b.kind {
                BomDeltaKind::Added => "added",
                BomDeltaKind::Removed => "removed",
                BomDeltaKind::QuantityChanged => "quantity_changed",
            };
            out.push_str("    {\n");
            let _ = writeln!(out, "      \"part\": {},", json_str(&b.part));
            let _ = writeln!(out, "      \"value\": {},", json_str(&b.value));
            let _ = writeln!(out, "      \"kind\": {},", json_str(kind));
            let _ = writeln!(out, "      \"quantity_before\": {},", b.quantity_before);
            let _ = writeln!(out, "      \"quantity_after\": {},", b.quantity_after);
            let _ = writeln!(out, "      \"delta\": {},", b.delta);
            let _ = writeln!(out, "      \"refs_added\": {},", json_str_list(&b.refs_added));
            let _ = writeln!(out, "      \"refs_removed\": {}", json_str_list(&b.refs_removed));
            out.push_str(if i + 1 < self.bom_delta.len() {
                "    },\n"
            } else {
                "    }\n  "
            });
        }
        out.push_str("]\n}\n");
        out
    }
}

impl fmt::Display for CircuitDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_human())
    }
}

fn diff_meta(before: &CircuitFile, after: &CircuitFile) -> Vec<MetaChange> {
    let mut out = Vec::new();
    if before.circuit.name != after.circuit.name {
        out.push(MetaChange {
            field: "name".to_owned(),
            before: Some(before.circuit.name.clone()),
            after: Some(after.circuit.name.clone()),
        });
    }
    if before.circuit.ground.get_ref() != after.circuit.ground.get_ref() {
        out.push(MetaChange {
            field: "ground".to_owned(),
            before: Some(before.circuit.ground.get_ref().clone()),
            after: Some(after.circuit.ground.get_ref().clone()),
        });
    }
    if before.circuit.description != after.circuit.description {
        out.push(MetaChange {
            field: "description".to_owned(),
            before: before.circuit.description.clone(),
            after: after.circuit.description.clone(),
        });
    }
    out
}

fn diff_components(before: &[ComponentEntry], after: &[ComponentEntry]) -> Vec<ComponentDiff> {
    let before_map: BTreeMap<String, &ComponentEntry> =
        before.iter().map(|c| (c.reference().to_ascii_uppercase(), c)).collect();
    let after_map: BTreeMap<String, &ComponentEntry> =
        after.iter().map(|c| (c.reference().to_ascii_uppercase(), c)).collect();

    let all_keys: BTreeSet<String> = before_map.keys().chain(after_map.keys()).cloned().collect();
    let mut out = Vec::new();

    for key in all_keys {
        match (before_map.get(&key), after_map.get(&key)) {
            (None, Some(a)) => {
                let param_changes = a
                    .params
                    .iter()
                    .map(|(k, v)| ParamChange {
                        key: k.clone(),
                        before: None,
                        after: Some(format_param(v)),
                    })
                    .collect();
                let mut nc_added: Vec<String> = a.nc.iter().map(|p| p.get_ref().clone()).collect();
                nc_added.sort();
                out.push(ComponentDiff {
                    reference: a.reference().to_owned(),
                    kind: ComponentDiffKind::Added,
                    part_before: None,
                    part_after: Some(a.part_id().to_owned()),
                    position_before: None,
                    position_after: a.at,
                    rotation_before: None,
                    rotation_after: Some(a.rot),
                    param_changes,
                    firmware_changed: a.firmware.is_some(),
                    nc_added,
                    nc_removed: Vec::new(),
                });
            }
            (Some(b), None) => {
                let param_changes = b
                    .params
                    .iter()
                    .map(|(k, v)| ParamChange {
                        key: k.clone(),
                        before: Some(format_param(v)),
                        after: None,
                    })
                    .collect();
                let mut nc_removed: Vec<String> = b.nc.iter().map(|p| p.get_ref().clone()).collect();
                nc_removed.sort();
                out.push(ComponentDiff {
                    reference: b.reference().to_owned(),
                    kind: ComponentDiffKind::Removed,
                    part_before: Some(b.part_id().to_owned()),
                    part_after: None,
                    position_before: b.at,
                    position_after: None,
                    rotation_before: Some(b.rot),
                    rotation_after: None,
                    param_changes,
                    firmware_changed: b.firmware.is_some(),
                    nc_added: Vec::new(),
                    nc_removed,
                });
            }
            (Some(b), Some(a)) => {
                let part_changed = b.part_id() != a.part_id();
                let pos_changed = !opt_pos_eq(b.at, a.at);
                let rot_changed = b.rot != a.rot;
                let param_changes = diff_params(&b.params, &a.params);
                let firmware_changed = b.firmware != a.firmware;
                let (nc_added, nc_removed) = diff_string_sets(
                    b.nc.iter().map(|s| s.get_ref().as_str()),
                    a.nc.iter().map(|s| s.get_ref().as_str()),
                );

                let electrical_changed = part_changed
                    || !param_changes.is_empty()
                    || firmware_changed
                    || !nc_added.is_empty()
                    || !nc_removed.is_empty();
                let geometry_changed = pos_changed || rot_changed;

                if !electrical_changed && !geometry_changed {
                    continue;
                }

                let kind = if electrical_changed {
                    ComponentDiffKind::Modified
                } else {
                    ComponentDiffKind::Moved
                };

                out.push(ComponentDiff {
                    reference: a.reference().to_owned(),
                    kind,
                    part_before: Some(b.part_id().to_owned()),
                    part_after: Some(a.part_id().to_owned()),
                    position_before: b.at,
                    position_after: a.at,
                    rotation_before: Some(b.rot),
                    rotation_after: Some(a.rot),
                    param_changes,
                    firmware_changed,
                    nc_added,
                    nc_removed,
                });
            }
            (None, None) => {}
        }
    }

    out.sort_by(|x, y| {
        x.reference
            .to_ascii_uppercase()
            .cmp(&y.reference.to_ascii_uppercase())
            .then_with(|| x.reference.cmp(&y.reference))
    });
    out
}

fn diff_nets(before: &[NetEntry], after: &[NetEntry]) -> Vec<NetDiff> {
    let before_map: BTreeMap<String, &NetEntry> = before.iter().map(|n| (n.name().to_ascii_lowercase(), n)).collect();
    let after_map: BTreeMap<String, &NetEntry> = after.iter().map(|n| (n.name().to_ascii_lowercase(), n)).collect();

    let all_keys: BTreeSet<String> = before_map.keys().chain(after_map.keys()).cloned().collect();
    let mut out = Vec::new();

    for key in all_keys {
        match (before_map.get(&key), after_map.get(&key)) {
            (None, Some(a)) => {
                let mut pins_added: Vec<String> = a.pins().map(str::to_owned).collect();
                pins_added.sort();
                out.push(NetDiff {
                    name: a.name().to_owned(),
                    kind: NetDiffKind::Added,
                    pins_added,
                    pins_removed: Vec::new(),
                    net_kind_before: None,
                    net_kind_after: Some(a.kind.as_str().to_owned()),
                    label_before: None,
                    label_after: a.label.clone(),
                    waypoints_changed: !a.waypoints.is_empty(),
                });
            }
            (Some(b), None) => {
                let mut pins_removed: Vec<String> = b.pins().map(str::to_owned).collect();
                pins_removed.sort();
                out.push(NetDiff {
                    name: b.name().to_owned(),
                    kind: NetDiffKind::Removed,
                    pins_added: Vec::new(),
                    pins_removed,
                    net_kind_before: Some(b.kind.as_str().to_owned()),
                    net_kind_after: None,
                    label_before: b.label.clone(),
                    label_after: None,
                    waypoints_changed: !b.waypoints.is_empty(),
                });
            }
            (Some(b), Some(a)) => {
                let (pins_added, pins_removed) = diff_string_sets(b.pins(), a.pins());
                let kind_changed = b.kind != a.kind;
                let label_changed = b.label != a.label;
                let waypoints_changed = !waypoints_eq(&b.waypoints, &a.waypoints);

                let semantic_changed =
                    !pins_added.is_empty() || !pins_removed.is_empty() || kind_changed || label_changed;
                if !semantic_changed && !waypoints_changed {
                    continue;
                }

                let kind = if semantic_changed {
                    NetDiffKind::Modified
                } else {
                    NetDiffKind::Rerouted
                };

                out.push(NetDiff {
                    name: a.name().to_owned(),
                    kind,
                    pins_added,
                    pins_removed,
                    net_kind_before: kind_changed.then(|| b.kind.as_str().to_owned()),
                    net_kind_after: kind_changed.then(|| a.kind.as_str().to_owned()),
                    label_before: label_changed.then(|| b.label.clone()).flatten(),
                    label_after: label_changed.then(|| a.label.clone()).flatten(),
                    waypoints_changed,
                });
            }
            (None, None) => {}
        }
    }

    out.sort_by(|x, y| {
        x.name
            .to_ascii_lowercase()
            .cmp(&y.name.to_ascii_lowercase())
            .then_with(|| x.name.cmp(&y.name))
    });
    out
}

fn diff_bom(before: &[ComponentEntry], after: &[ComponentEntry]) -> Vec<BomDeltaEntry> {
    let mut before_groups: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for c in before {
        before_groups
            .entry(bom_key(c))
            .or_default()
            .insert(c.reference().to_owned());
    }
    let mut after_groups: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for c in after {
        after_groups
            .entry(bom_key(c))
            .or_default()
            .insert(c.reference().to_owned());
    }

    let all_keys: BTreeSet<(String, String)> = before_groups.keys().chain(after_groups.keys()).cloned().collect();
    let mut out = Vec::new();

    for key in all_keys {
        let b_refs = before_groups.get(&key);
        let a_refs = after_groups.get(&key);
        let qty_b = b_refs.map_or(0, BTreeSet::len);
        let qty_a = a_refs.map_or(0, BTreeSet::len);
        if qty_b == qty_a {
            continue;
        }
        let kind = match (qty_b, qty_a) {
            (0, _) => BomDeltaKind::Added,
            (_, 0) => BomDeltaKind::Removed,
            _ => BomDeltaKind::QuantityChanged,
        };
        let empty = BTreeSet::new();
        let b_set = b_refs.unwrap_or(&empty);
        let a_set = a_refs.unwrap_or(&empty);
        let refs_added: Vec<String> = a_set.difference(b_set).cloned().collect();
        let refs_removed: Vec<String> = b_set.difference(a_set).cloned().collect();

        out.push(BomDeltaEntry {
            part: key.0,
            value: key.1,
            kind,
            quantity_before: qty_b,
            quantity_after: qty_a,
            delta: qty_a as i64 - qty_b as i64,
            refs_added,
            refs_removed,
        });
    }

    out
}

fn bom_key(c: &ComponentEntry) -> (String, String) {
    let val = if c.params.is_empty() {
        String::new()
    } else {
        c.params
            .iter()
            .map(|(k, v)| format!("{k}={}", format_param(v)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    (c.part_id().to_owned(), val)
}

fn diff_params(before: &BTreeMap<String, ParamValue>, after: &BTreeMap<String, ParamValue>) -> Vec<ParamChange> {
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        match (before.get(k), after.get(k)) {
            (Some(b), Some(a)) if param_eq(b, a) => {}
            (Some(b), Some(a)) => out.push(ParamChange {
                key: k.clone(),
                before: Some(format_param(b)),
                after: Some(format_param(a)),
            }),
            (None, Some(a)) => out.push(ParamChange {
                key: k.clone(),
                before: None,
                after: Some(format_param(a)),
            }),
            (Some(b), None) => out.push(ParamChange {
                key: k.clone(),
                before: Some(format_param(b)),
                after: None,
            }),
            (None, None) => {}
        }
    }
    out
}

fn diff_string_sets<'a>(
    before: impl Iterator<Item = &'a str>,
    after: impl Iterator<Item = &'a str>,
) -> (Vec<String>, Vec<String>) {
    let b_set: BTreeSet<String> = before.map(str::to_owned).collect();
    let a_set: BTreeSet<String> = after.map(str::to_owned).collect();
    let added: Vec<String> = a_set.difference(&b_set).cloned().collect();
    let removed: Vec<String> = b_set.difference(&a_set).cloned().collect();
    (added, removed)
}

fn param_eq(a: &ParamValue, b: &ParamValue) -> bool {
    match (a, b) {
        (ParamValue::Number(x), ParamValue::Number(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else {
                let scale = x.abs().max(y.abs()).max(1.0);
                (x - y).abs() <= NUM_EPSILON * scale
            }
        }
        _ => a == b,
    }
}

fn opt_pos_eq(a: Option<[f32; 2]>, b: Option<[f32; 2]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(p), Some(q)) => (p[0] - q[0]).abs() <= POS_EPSILON && (p[1] - q[1]).abs() <= POS_EPSILON,
        _ => false,
    }
}

fn waypoints_eq(a: &[[f32; 2]], b: &[[f32; 2]]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(p, q)| (p[0] - q[0]).abs() <= POS_EPSILON && (p[1] - q[1]).abs() <= POS_EPSILON)
}

fn format_param(v: &ParamValue) -> String {
    match v {
        ParamValue::Number(n) => format_number(*n),
        ParamValue::Bool(b) => b.to_string(),
        ParamValue::Text(s) => s.clone(),
        ParamValue::List(items) => format!("[{}]", items.join(", ")),
    }
}

fn format_number(n: f64) -> String {
    if n == 0.0 {
        return "0".to_owned();
    }
    let abs = n.abs();
    let (scaled, suffix) = if abs >= 1e9 {
        (n / 1e9, "G")
    } else if abs >= 1e6 {
        (n / 1e6, "M")
    } else if abs >= 1e3 {
        (n / 1e3, "k")
    } else if abs >= 1.0 {
        (n, "")
    } else if abs >= 1e-3 {
        (n * 1e3, "m")
    } else if abs >= 1e-6 {
        (n * 1e6, "u")
    } else if abs >= 1e-9 {
        (n * 1e9, "n")
    } else if abs >= 1e-12 {
        (n * 1e12, "p")
    } else {
        return format!("{n:e}");
    };
    let s = format!("{scaled:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}{suffix}")
}

fn format_pos(pos: Option<[f32; 2]>) -> String {
    match pos {
        Some([x, y]) => format!("[{x:.1}, {y:.1}]"),
        None => "<auto>".to_owned(),
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_opt_str(s: Option<&str>) -> String {
    match s {
        Some(v) => json_str(v),
        None => "null".to_owned(),
    }
}

fn json_opt_u16(v: Option<u16>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_owned(),
    }
}

fn json_opt_pos(v: Option<[f32; 2]>) -> String {
    match v {
        Some([x, y]) if x.is_finite() && y.is_finite() => format!("[{x}, {y}]"),
        _ => "null".to_owned(),
    }
}

fn json_str_list(items: &[String]) -> String {
    let joined: Vec<String> = items.iter().map(|s| json_str(s)).collect();
    format!("[{}]", joined.join(", "))
}

#[cfg(test)]
mod tests {
    use slabvolt_circuit_format::parse_unchecked;

    use super::*;

    const BASE_CIRCUIT: &str = r#"
format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "V1"
part = "dc-supply"
at = [40.0, 80.0]
params = { volts = 5.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 10000.0 }

[[component]]
ref = "R2"
part = "resistor"
at = [120.0, 160.0]
params = { resistance = 10000.0 }

[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]

[[net]]
name = "mid"
kind = "signal"
pins = ["R1.2", "R2.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R2.2"]
"#;

    #[test]
    fn identical_circuits_produce_empty_diff() {
        let a = parse_unchecked(BASE_CIRCUIT).expect("parse base");
        let b = parse_unchecked(BASE_CIRCUIT).expect("parse base");
        let diff = diff_circuits(&a, &b);
        assert!(diff.is_empty());
        assert_eq!(diff.format_human(), "No semantic differences.");
    }

    #[test]
    fn detects_added_removed_moved_and_modified_components() {
        let after_src = r#"
format = 1

[circuit]
name = "Divider v2"
ground = "gnd"

[[component]]
ref = "V1"
part = "dc-supply"
at = [80.0, 80.0]
rot = 90
params = { volts = 5.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 4700.0 }

[[component]]
ref = "C1"
part = "capacitor"
at = [200.0, 160.0]
params = { capacitance = 1e-7 }

[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]
waypoints = [[80.0, 60.0], [120.0, 60.0]]

[[net]]
name = "mid"
kind = "signal"
pins = ["R1.2", "C1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "C1.2"]
"#;
        let a = parse_unchecked(BASE_CIRCUIT).expect("parse before");
        let b = parse_unchecked(after_src).expect("parse after");
        let diff = diff_circuits(&a, &b);

        assert!(!diff.is_empty());
        assert_eq!(diff.meta_changes.len(), 1);
        assert_eq!(diff.meta_changes[0].field, "name");

        let s = diff.summary();
        assert_eq!(s.components_added, 1);
        assert_eq!(s.components_removed, 1);
        assert_eq!(s.components_moved, 1);
        assert_eq!(s.components_modified, 1);
        assert_eq!(s.nets_rerouted, 1);
        assert_eq!(s.nets_modified, 2);

        let refs: Vec<&str> = diff.components.iter().map(|c| c.reference.as_str()).collect();
        assert_eq!(refs, vec!["C1", "R1", "R2", "V1"]);

        assert_eq!(diff.components[0].kind, ComponentDiffKind::Added);
        assert_eq!(diff.components[1].kind, ComponentDiffKind::Modified);
        assert_eq!(diff.components[1].param_changes[0].key, "resistance");
        assert_eq!(diff.components[1].param_changes[0].before.as_deref(), Some("10k"));
        assert_eq!(diff.components[1].param_changes[0].after.as_deref(), Some("4.7k"));
        assert_eq!(diff.components[2].kind, ComponentDiffKind::Removed);
        assert_eq!(diff.components[3].kind, ComponentDiffKind::Moved);

        assert_eq!(diff.bom_delta.len(), 3);
        let cap = diff.bom_delta.iter().find(|e| e.part == "capacitor").expect("cap bom");
        assert_eq!(cap.kind, BomDeltaKind::Added);
        assert_eq!(cap.delta, 1);

        let r10k = diff
            .bom_delta
            .iter()
            .find(|e| e.part == "resistor" && e.value.contains("10k"))
            .expect("10k bom");
        assert_eq!(r10k.kind, BomDeltaKind::Removed);
        assert_eq!(r10k.delta, -2);

        let r4k7 = diff
            .bom_delta
            .iter()
            .find(|e| e.part == "resistor" && e.value.contains("4.7k"))
            .expect("4.7k bom");
        assert_eq!(r4k7.kind, BomDeltaKind::Added);
        assert_eq!(r4k7.delta, 1);

        let human = diff.format_human();
        assert!(human.contains("R1: resistance: 10k -> 4.7k"), "{human}");
        assert!(human.contains("+ C1 (capacitor"), "{human}");
        assert!(human.contains("- R2 (resistor)"), "{human}");

        let json = diff.to_json_pretty();
        assert!(json.starts_with('{') && json.trim_end().ends_with('}'));
        assert!(json.contains("\"reference\": \"R1\""));
        assert!(json.contains("\"is_empty\": false"));
    }

    #[test]
    fn bom_quantity_changed_is_tracked_separately() {
        let after_src = r#"
format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "V1"
part = "dc-supply"
at = [40.0, 80.0]
params = { volts = 5.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 10000.0 }

[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "R1.2"]
"#;
        let a = parse_unchecked(BASE_CIRCUIT).expect("parse before");
        let b = parse_unchecked(after_src).expect("parse after");
        let diff = diff_circuits(&a, &b);

        assert_eq!(diff.bom_delta.len(), 1);
        assert_eq!(diff.bom_delta[0].kind, BomDeltaKind::QuantityChanged);
        assert_eq!(diff.bom_delta[0].quantity_before, 2);
        assert_eq!(diff.bom_delta[0].quantity_after, 1);
        assert_eq!(diff.bom_delta[0].delta, -1);
        assert_eq!(diff.bom_delta[0].refs_removed, vec!["R2"]);
    }

    #[test]
    fn diff_ordering_is_deterministic_regardless_of_input_order() {
        let reordered = r#"
format = 1

[circuit]
name = "Divider"
ground = "gnd"

[[component]]
ref = "R2"
part = "resistor"
at = [120.0, 160.0]
params = { resistance = 10000.0 }

[[component]]
ref = "R1"
part = "resistor"
at = [120.0, 80.0]
params = { resistance = 10000.0 }

[[component]]
ref = "V1"
part = "dc-supply"
at = [40.0, 80.0]
params = { volts = 5.0 }

[[net]]
name = "gnd"
kind = "ground"
pins = ["R2.2", "V1.-"]

[[net]]
name = "mid"
kind = "signal"
pins = ["R2.1", "R1.2"]

[[net]]
name = "vcc"
kind = "power"
pins = ["R1.1", "V1.+"]
"#;
        let a = parse_unchecked(BASE_CIRCUIT).expect("parse before");
        let b = parse_unchecked(reordered).expect("parse reordered");
        let diff = diff_circuits(&a, &b);
        assert!(diff.is_empty(), "reordering should not produce semantic diff: {diff}");
    }

    #[test]
    fn json_escapes_special_characters() {
        assert_eq!(json_str("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }
}
