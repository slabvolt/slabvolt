// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! KiCad netlist and fabrication handoff (#162).
//!
//! Slabvolt has no PCB layout, so it does not write Gerber, drill or
//! pick-and-place (CPL) files. [`export_fabrication`] writes what a board
//! layout in KiCad starts from: a KiCad s-expression netlist whose
//! components carry the footprint and MPN recorded in the part pack, and an
//! assembly BOM in the column layout JLCPCB and similar services read. The
//! user lays the board out in KiCad and plots Gerber, drill and CPL there.
//!
//! Footprints and MPNs come only from the part pack. A part whose variant
//! records no footprint is exported with an empty footprint and listed in
//! [`FabReport::missing_footprints`]; nothing is invented.

pub mod schematic;

use std::collections::{BTreeMap, BTreeSet};

pub use schematic::{export_schematic, html_schematic_for_circuit};
use std::fmt::Write as _;
use std::path::PathBuf;

use slabvolt_bom::{BomPlacement, variant_for_placement};
use slabvolt_circuit_format::{CircuitFile, ComponentEntry, ParamValue};
use slabvolt_parts::{PartFile, Variant};

/// Options for [`export_fabrication`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FabOptions {
    /// Source name written into the netlist design block (the circuit file name).
    pub source: Option<String>,
    /// A KiCad footprint library folder (containing `LIB.pretty` folders).
    /// When given, footprints that are not in it are listed in the report.
    pub footprint_libs: Option<PathBuf>,
}

/// A component left off the board export, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excluded {
    /// Reference designator.
    pub refdes: String,
    /// Why it is not a board part.
    pub reason: String,
}

/// A board component whose variant records no footprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFootprint {
    /// Reference designator.
    pub refdes: String,
    /// Library part id.
    pub part_id: String,
    /// MPN of the chosen variant.
    pub mpn: String,
}

/// A board component with no orderable variant for its value. It stays in the
/// netlist, with no MPN or footprint, because neither is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoVariant {
    /// Reference designator.
    pub refdes: String,
    /// The BOM message, naming the reference and the values.
    pub message: String,
}

/// A footprint name that the given footprint library folder does not contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedFootprint {
    /// Reference designator.
    pub refdes: String,
    /// Footprint id, for example `Module:ESP32-C3-MINI-1`.
    pub footprint: String,
}

/// What the export left out or could not resolve. Nothing here stops the export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FabReport {
    /// Bench gear and other parts with `bom = false`.
    pub excluded: Vec<Excluded>,
    /// Board components whose variant has no footprint.
    pub missing_footprints: Vec<MissingFootprint>,
    /// Board components with no orderable variant for their value.
    pub no_variant: Vec<NoVariant>,
    /// Footprints not found in [`FabOptions::footprint_libs`].
    pub unresolved_footprints: Vec<UnresolvedFootprint>,
    /// Whether a footprint library folder was checked.
    pub library_checked: bool,
}

impl FabReport {
    /// The report as plain text, one finding per line.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::from("Slabvolt fabrication handoff report\n\n");
        out += "Gerber, drill and pick-and-place (CPL) files are not written by Slabvolt: \
                they need a board layout. Import the netlist in KiCad, assign any missing \
                footprints, lay out and route the board, then plot Gerber and drill files and \
                export the position file from KiCad.\n\n";
        if self.excluded.is_empty() {
            out += "Excluded (not board parts): none\n";
        } else {
            out += "Excluded (not board parts):\n";
            for e in &self.excluded {
                let _ = writeln!(out, "  {}: {}", e.refdes, e.reason);
            }
        }
        if self.no_variant.is_empty() {
            out += "No orderable variant: none\n";
        } else {
            out += "No orderable variant (kept in the netlist without MPN or footprint):\n";
            for n in &self.no_variant {
                let _ = writeln!(out, "  {}", n.message);
            }
        }
        if self.missing_footprints.is_empty() {
            out += "Missing footprints: none\n";
        } else {
            out += "Missing footprints (left empty in the netlist and BOM):\n";
            for m in &self.missing_footprints {
                let _ = writeln!(out, "  {}: {} ({})", m.refdes, m.part_id, m.mpn);
            }
        }
        if !self.library_checked {
            out += "Footprint library: not checked (pass --footprints DIR to check)\n";
        } else if self.unresolved_footprints.is_empty() {
            out += "Footprints not found in the checked library: none\n";
        } else {
            out += "Footprints not found in the checked library:\n";
            for u in &self.unresolved_footprints {
                let _ = writeln!(out, "  {}: {}", u.refdes, u.footprint);
            }
        }
        out
    }
}

/// Files of a fabrication handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FabExport {
    /// KiCad 8/9 s-expression schematic (`.kicad_sch`).
    pub schematic: String,
    /// KiCad s-expression netlist.
    pub netlist: String,
    /// Assembly BOM CSV.
    pub bom_csv: String,
    /// Findings.
    pub report: FabReport,
}

/// Errors that stop a fabrication export. Each names the component.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FabError {
    /// A component names a part that is not in the library.
    #[error("{refdes}: unknown part '{part}'")]
    UnknownPart {
        /// Reference designator.
        refdes: String,
        /// Part id.
        part: String,
    },
    /// No variant of the part matches the component's value.
    #[error("{0}")]
    Bom(#[from] slabvolt_bom::BomError),
    /// A net names a pin the part does not have.
    #[error("{refdes}: net '{net}' names pin '{pin}', which part '{part}' does not have")]
    UnknownPin {
        /// Reference designator.
        refdes: String,
        /// Net name.
        net: String,
        /// Pin as written in the circuit file.
        pin: String,
        /// Part id.
        part: String,
    },
    /// A net terminal names no component or schematic symbol.
    #[error("net '{net}': terminal '{terminal}' names no component")]
    UnknownTerminal {
        /// Net name.
        net: String,
        /// Terminal as written.
        terminal: String,
    },
}

struct BoardPart<'a> {
    refdes: String,
    part: &'a PartFile,
    /// `None` when no variant matches the value; nothing is substituted.
    variant: Option<&'a Variant>,
    value: String,
}

pub(crate) fn placement(c: &ComponentEntry) -> BomPlacement {
    c.params
        .iter()
        .filter_map(|(k, v)| Some((k, v.as_number()?)))
        .fold(BomPlacement::new(c.reference(), c.part_id()), |p, (k, v)| {
            p.with_param(k, v)
        })
}

pub(crate) fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn csv(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

pub(crate) fn pin_number(part: &PartFile, pin: &str) -> Option<String> {
    part.pins
        .iter()
        .find(|p| p.number == pin)
        .or_else(|| part.pins.iter().find(|p| p.name == pin))
        .map(|p| p.number.clone())
}

pub(crate) fn value_of(c: &ComponentEntry, part: &PartFile, variant: Option<&Variant>) -> String {
    let keys = part.value_params();
    if keys.len() == 1 {
        let key = keys[0];
        let v = c
            .params
            .get(key)
            .and_then(ParamValue::as_number)
            .or_else(|| variant.and_then(|v| v.params.get(key).copied()))
            .or_else(|| part.analog_default(key));
        if let Some(v) = v {
            let unit = part
                .analog
                .as_ref()
                .and_then(|a| a.params.get(key))
                .and_then(|p| p.spec().unit)
                .unwrap_or_default();
            return format!("{}{unit}", si(v));
        }
    }
    variant.map_or_else(|| part.part.name.clone(), |v| v.label.clone())
}

/// SI-prefixed number, as the BOM writes values (`10k`, `100n`).
fn si(v: f64) -> String {
    const PREFIXES: [(f64, &str); 9] = [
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
        return format!("{v}");
    }
    let (scale, prefix) = PREFIXES
        .iter()
        .find(|(s, _)| v.abs() >= *s * (1.0 - 1e-9))
        .copied()
        .unwrap_or((1e-15, "f"));
    let text = format!("{:.3}", v / scale);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}{prefix}")
}

fn footprint_exists(libs: &std::path::Path, footprint: &str) -> bool {
    let Some((lib, name)) = footprint.split_once(':') else {
        return false;
    };
    libs.join(format!("{lib}.pretty"))
        .join(format!("{name}.kicad_mod"))
        .is_file()
}

pub(crate) fn lcsc_sku(variant: &Variant) -> Option<&str> {
    variant
        .offers
        .iter()
        .find(|o| o.supplier.eq_ignore_ascii_case("lcsc"))
        .map(|o| o.sku.as_str())
}

/// Builds the KiCad netlist, assembly BOM and report for a circuit.
///
/// Components whose part has `bom = false` (bench gear such as the PSU) are
/// left off and listed in the report, as are schematic symbols such as
/// ground. Net terminals are written with package pin numbers from the
/// part's pin list.
///
/// # Errors
///
/// Returns [`FabError`] when a component names an unknown part, or a net
/// names an unknown component or pin. A component with no matching variant
/// is not an error: it stays in the netlist and is listed in
/// [`FabReport::no_variant`].
pub fn export_fabrication(
    file: &CircuitFile,
    parts: &BTreeMap<String, PartFile>,
    options: &FabOptions,
) -> Result<FabExport, FabError> {
    let mut report = FabReport {
        library_checked: options.footprint_libs.is_some(),
        ..FabReport::default()
    };
    let mut board: Vec<BoardPart<'_>> = Vec::new();
    let mut excluded: BTreeSet<String> = BTreeSet::new();

    for c in &file.components {
        let refdes = c.reference().to_owned();
        let Some(part) = parts.get(c.part_id()) else {
            return Err(FabError::UnknownPart {
                refdes,
                part: c.part_id().to_owned(),
            });
        };
        if !part.in_bom() {
            excluded.insert(refdes.clone());
            report.excluded.push(Excluded {
                refdes,
                reason: format!("{} is bench gear (bom = false)", c.part_id()),
            });
            continue;
        }
        let variant = match variant_for_placement(part, &placement(c)) {
            Ok(v) => Some(v),
            Err(e @ (slabvolt_bom::BomError::NoVariant { .. } | slabvolt_bom::BomError::NoMatchingVariant { .. })) => {
                report.no_variant.push(NoVariant {
                    refdes: refdes.clone(),
                    message: e.to_string(),
                });
                None
            }
            Err(e) => return Err(e.into()),
        };
        match variant.and_then(|v| v.footprint.as_deref()).filter(|f| !f.is_empty()) {
            None if variant.is_none() => {}
            None => report.missing_footprints.push(MissingFootprint {
                refdes: refdes.clone(),
                part_id: c.part_id().to_owned(),
                mpn: variant.map(|v| v.mpn.clone()).unwrap_or_default(),
            }),
            Some(fp) => {
                if let Some(libs) = &options.footprint_libs
                    && !footprint_exists(libs, fp)
                {
                    report.unresolved_footprints.push(UnresolvedFootprint {
                        refdes: refdes.clone(),
                        footprint: fp.to_owned(),
                    });
                }
            }
        }
        board.push(BoardPart {
            refdes,
            part,
            variant,
            value: value_of(c, part, variant),
        });
    }
    let symbols: BTreeSet<&str> = file.symbols.iter().map(|s| s.reference.get_ref().as_str()).collect();

    let mut nets: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for net in &file.nets {
        let mut nodes: Vec<(String, String)> = Vec::new();
        for t in &net.pins {
            let terminal = t.get_ref();
            let Some((refdes, pin)) = terminal.split_once('.') else {
                return Err(FabError::UnknownTerminal {
                    net: net.name().to_owned(),
                    terminal: terminal.clone(),
                });
            };
            if symbols.contains(refdes) || excluded.contains(refdes) {
                continue;
            }
            let Some(bp) = board.iter().find(|b| b.refdes == refdes) else {
                return Err(FabError::UnknownTerminal {
                    net: net.name().to_owned(),
                    terminal: terminal.clone(),
                });
            };
            let Some(number) = pin_number(bp.part, pin) else {
                return Err(FabError::UnknownPin {
                    refdes: refdes.to_owned(),
                    net: net.name().to_owned(),
                    pin: pin.to_owned(),
                    part: bp.part.part.id.clone(),
                });
            };
            let node = (refdes.to_owned(), number);
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
        if !nodes.is_empty() {
            nets.push((net.name().to_owned(), nodes));
        }
    }

    let source = options.source.clone().unwrap_or_else(|| file.circuit.name.clone());
    let mut nl = String::from("(export (version \"E\")\n  (design\n");
    let _ = writeln!(nl, "    (source {})", quote(&source));
    nl += "    (tool \"Slabvolt\"))\n  (components\n";
    for b in &board {
        let _ = writeln!(nl, "    (comp (ref {})", quote(&b.refdes));
        let _ = writeln!(nl, "      (value {})", quote(&b.value));
        let fp = b.variant.and_then(|v| v.footprint.as_deref()).unwrap_or("");
        let _ = writeln!(nl, "      (footprint {})", quote(fp));
        nl += "      (fields\n";
        if let Some(v) = b.variant {
            let _ = writeln!(nl, "        (field (name \"MPN\") {})", quote(&v.mpn));
            let _ = writeln!(nl, "        (field (name \"Manufacturer\") {})", quote(&v.manufacturer));
        }
        if let Some(sku) = b.variant.and_then(lcsc_sku) {
            let _ = writeln!(nl, "        (field (name \"LCSC\") {})", quote(sku));
        }
        nl += "      )\n";
        let _ = writeln!(
            nl,
            "      (libsource (lib \"Slabvolt\") (part {}) (description {})))",
            quote(&b.part.part.id),
            quote(&b.part.part.name)
        );
    }
    nl += "  )\n  (nets\n";
    for (i, (name, nodes)) in nets.iter().enumerate() {
        let _ = writeln!(nl, "    (net (code \"{}\") (name {})", i + 1, quote(name));
        for (refdes, pin) in nodes {
            let _ = writeln!(nl, "      (node (ref {}) (pin {}))", quote(refdes), quote(pin));
        }
        nl += "    )\n";
    }
    nl += "  )\n)\n";

    let mut groups: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, b) in board.iter().enumerate() {
        match groups.iter_mut().find(|(j, _)| {
            let o = &board[*j];
            o.part.part.id == b.part.part.id
                && o.variant.map(|v| &v.mpn) == b.variant.map(|v| &v.mpn)
                && o.value == b.value
        }) {
            Some((_, refs)) => refs.push(b.refdes.clone()),
            None => groups.push((i, vec![b.refdes.clone()])),
        }
    }
    let mut bom = String::from("Comment,Designator,Footprint,LCSC Part #,Quantity,MPN,Manufacturer\n");
    for (i, mut refs) in groups {
        let b = &board[i];
        refs.sort_by(|a, c| natural_cmp(a, c));
        let _ = writeln!(
            bom,
            "{},{},{},{},{},{},{}",
            csv(&b.value),
            csv(&refs.join(",")),
            csv(b.variant.and_then(|v| v.footprint.as_deref()).unwrap_or("")),
            csv(b.variant.and_then(lcsc_sku).unwrap_or("")),
            refs.len(),
            csv(b.variant.map_or("", |v| v.mpn.as_str())),
            csv(b.variant.map_or("", |v| v.manufacturer.as_str()))
        );
    }

    let schematic = export_schematic(file, parts, options)?;

    Ok(FabExport {
        schematic,
        netlist: nl,
        bom_csv: bom,
        report,
    })
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| {
        let i = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
        let (p, n) = s.split_at(i);
        (p.to_owned(), n.parse::<u64>().ok())
    };
    let (pa, na) = split(a);
    let (pb, nb) = split(b);
    pa.cmp(&pb).then(na.cmp(&nb)).then(a.cmp(b))
}
