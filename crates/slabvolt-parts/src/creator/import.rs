// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Import of public, unencrypted SPICE `.subckt` and `.model` files into a
//! new `part.toml` pack with a `[model_source]` licence record.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::sha256::sha256_hex;
use super::validate::{encrypted_reason, subckt_ports};
use super::{OFFICIAL_LICENSE, analog_kind_pins, suffix_warnings, toml_float, toml_string};
use crate::parse_part;
use slabvolt_netlist::spice;

/// Licence and provenance the user declares for an imported model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLicense {
    /// Source URL of the SPICE file.
    pub url: String,
    /// Retrieval date (ISO-8601, for example `2026-12-26`).
    pub retrieved: String,
    /// SPDX licence identifier or clear licence statement.
    pub license: String,
    /// Whether the licence permits copying the file into a pack.
    pub redistributable: bool,
    /// Original copyright notice, if known.
    pub copyright: Option<String>,
    /// User-side fetch hint when `redistributable` is `false`.
    pub fetch_hint: Option<String>,
}

/// Which definition in the SPICE file to bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportTarget {
    /// A `.subckt` (by name, or the only one when `None`).
    Subckt(Option<String>),
    /// A `.model` card, bound as a primitive `[analog]` kind.
    Model(String),
}

/// Everything an import needs besides the file bytes.
#[derive(Debug, Clone)]
pub struct ImportRequest {
    /// File name of the source, for messages and the copied file.
    pub file_name: String,
    /// `.lib` section to import, when the file uses `.lib` sections.
    pub lib_section: Option<String>,
    /// Definition to bind.
    pub target: ImportTarget,
    /// New `[part] id`.
    pub part_id: String,
    /// New `[part] name`.
    pub part_name: String,
    /// New `[part] category`.
    pub category: String,
    /// Declared licence and provenance.
    pub license: ImportLicense,
    /// Official pack (CC-BY-SA-4.0 data and artwork) or personal (the
    /// declared model licence is written as the pack licence).
    pub official: bool,
}

/// A generated pack, not yet written.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedPack {
    /// Generated `part.toml`.
    pub part_toml: String,
    /// Files to write next to `part.toml` (the model, plus its includes).
    pub files: Vec<(String, Vec<u8>)>,
    /// SHA-256 of the imported model bytes.
    pub sha256: String,
    /// Subcircuit name as written in the file, and as stored (lower-case).
    pub names: Option<(String, String)>,
    /// Subcircuit ports in order (empty for a `.model` import).
    pub ports: Vec<String>,
    /// Warnings (suffix traps, unused definitions).
    pub warnings: Vec<String>,
}

impl ImportedPack {
    /// Writes the pack into `dir`, refusing to overwrite an existing
    /// `part.toml`.
    ///
    /// # Errors
    /// When `dir/part.toml` exists or a file cannot be written.
    pub fn write_to(&self, dir: &Path) -> Result<(), String> {
        let part = dir.join("part.toml");
        if part.exists() {
            return Err(format!("{} already exists; not overwriting it", part.display()));
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (name, bytes) in &self.files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        std::fs::write(&part, &self.part_toml).map_err(|e| format!("{}: {e}", part.display()))
    }
}

fn refused(file: &str, reason: &str) -> String {
    format!(
        "{file}: refused: {reason}. Use a public unencrypted model, or record its URL, checksum and licence for a user-side fetch; Slabvolt never decrypts a model"
    )
}

/// Section names of a `.lib` section file (`.lib <name>` ... `.endl`).
pub fn list_lib_sections(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let lower = l.to_ascii_lowercase();
            let rest = lower.strip_prefix(".lib")?;
            if !rest.starts_with(char::is_whitespace) {
                return None;
            }
            let name = rest.split_whitespace().next()?;
            // `.lib file section` includes a section of another file.
            (rest.split_whitespace().count() == 1).then(|| name.trim_matches(['\'', '"']).to_owned())
        })
        .collect()
}

/// The body of `.lib <section>` up to its `.endl`.
pub fn extract_lib_section(text: &str, section: &str) -> Result<String, String> {
    let want = section.to_ascii_lowercase();
    let mut out = String::new();
    let mut inside = false;
    let mut found = false;
    for line in text.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if !inside {
            let starts = lower
                .strip_prefix(".lib")
                .filter(|r| r.starts_with(char::is_whitespace))
                .is_some_and(|r| r.split_whitespace().eq([want.as_str()]));
            if starts {
                inside = true;
                found = true;
            }
            continue;
        }
        if lower.starts_with(".endl") {
            inside = false;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if found {
        Ok(out)
    } else {
        Err(format!(
            "no .lib {section} section (sections: {})",
            list_lib_sections(text).join(", ")
        ))
    }
}

/// `.include` / `.inc` targets of `text`.
fn includes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let t = l.trim();
            let lower = t.to_ascii_lowercase();
            let rest = if let Some(r) = lower.strip_prefix(".include") {
                r
            } else {
                lower.strip_prefix(".inc ")?
            };
            let start = t.len() - rest.len();
            let arg = t[start..].split([';', '$']).next().unwrap_or("").trim();
            (!arg.is_empty()).then(|| arg.trim_matches(['\'', '"']).to_owned())
        })
        .collect()
}

fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with('+')
            && let Some(last) = out.last_mut()
        {
            last.1.push(' ');
            last.1.push_str(line.trim_start().trim_start_matches('+'));
        } else {
            out.push((i + 1, line.to_owned()));
        }
    }
    out
}

/// Every `.subckt` name as written, in file order.
fn subckt_names(text: &str) -> Vec<String> {
    logical_lines(text)
        .iter()
        .filter_map(|(_, l)| {
            let mut t = l.split_whitespace();
            t.next()
                .filter(|h| h.eq_ignore_ascii_case(".subckt"))
                .and_then(|_| t.next())
                .map(str::to_owned)
        })
        .collect()
}

/// A `.model` card: name, type and parameters as written.
type ModelCard = (String, String, Vec<(String, String)>);

/// `.model` cards in `text`.
fn model_cards(text: &str) -> Vec<ModelCard> {
    logical_lines(text)
        .iter()
        .filter_map(|(_, l)| {
            let l = l.split(';').next().unwrap_or(l);
            let mut t = l.split_whitespace();
            if !t.next()?.eq_ignore_ascii_case(".model") {
                return None;
            }
            let name = t.next()?.to_owned();
            let rest: Vec<&str> = t.collect();
            let joined = rest.join(" ");
            let (kind, params) = match joined.find('(') {
                Some(i) => (
                    joined[..i].trim().to_ascii_lowercase(),
                    joined[i + 1..].trim_end().trim_end_matches(')').to_owned(),
                ),
                None => {
                    let mut it = joined.splitn(2, char::is_whitespace);
                    (
                        it.next().unwrap_or("").to_ascii_lowercase(),
                        it.next().unwrap_or("").to_owned(),
                    )
                }
            };
            let mut kv = Vec::new();
            let cleaned = params.replace('=', " = ");
            let toks: Vec<&str> = cleaned.split_whitespace().collect();
            let mut i = 0;
            while i < toks.len() {
                if i + 2 < toks.len() && toks[i + 1] == "=" {
                    kv.push((toks[i].to_ascii_lowercase(), toks[i + 2].to_owned()));
                    i += 3;
                } else {
                    i += 1;
                }
            }
            Some((name, kind, kv))
        })
        .collect()
}

fn pin_kind(port: &str) -> &'static str {
    let p = port.to_ascii_lowercase();
    if matches!(p.as_str(), "gnd" | "vss" | "ground" | "0" | "agnd" | "dgnd") {
        "ground"
    } else if p.starts_with("vcc") || p.starts_with("vdd") || matches!(p.as_str(), "vin" | "v+" | "vp") {
        "power"
    } else {
        "passive"
    }
}

fn model_kind(spice_type: &str) -> Option<&'static str> {
    match spice_type {
        "d" => Some("diode"),
        "npn" => Some("npn"),
        "pnp" => Some("pnp"),
        "nmos" => Some("nmos"),
        "pmos" => Some("pmos"),
        "r" => Some("resistor"),
        "c" => Some("capacitor"),
        "l" => Some("inductor"),
        _ => None,
    }
}

fn primitive_pins(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "diode" => &[("1", "A"), ("2", "K")],
        "npn" | "pnp" => &[("1", "C"), ("2", "B"), ("3", "E")],
        "nmos" | "pmos" => &[("1", "D"), ("2", "G"), ("3", "S")],
        _ => &[("1", "1"), ("2", "2")],
    }
}

/// Refuses devices the simulator cannot run, including those inside a
/// `.subckt` body that the parser only expands when the subcircuit is
/// instantiated: behavioural `B` sources and other unsupported element
/// letters, and MOSFET `.model` cards whose `LEVEL` is not 1 or 3.
fn unsupported_devices(file: &str, text: &str) -> Result<(), String> {
    const SUPPORTED: &[char] = &[
        'r', 'c', 'l', 'k', 'v', 'i', 'd', 'q', 'm', 's', 'w', 'e', 'g', 'f', 'h', 'x',
    ];
    for (line, raw) in logical_lines(text) {
        // SPICE treats the first line as the title, whatever it says.
        if line == 1 {
            continue;
        }
        let card = raw.split(';').next().unwrap_or(&raw).trim();
        if card.is_empty() || card.starts_with('*') {
            continue;
        }
        let lower = card.to_ascii_lowercase();
        if lower.starts_with('.') {
            if lower.starts_with(".model")
                && (lower.contains(" nmos")
                    || lower.contains(" pmos")
                    || lower.contains("nmos(")
                    || lower.contains("pmos("))
            {
                let flat = lower.replace('=', " = ");
                let toks: Vec<&str> = flat
                    .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
                    .collect();
                if let Some(i) = toks.iter().position(|t| *t == "level") {
                    let value = toks
                        .get(i + 1)
                        .copied()
                        .filter(|t| *t != "=")
                        .or_else(|| toks.get(i + 2).copied());
                    if let Some(v) = value.and_then(|v| v.parse::<f64>().ok())
                        && v != 1.0
                        && v != 3.0
                    {
                        return Err(format!(
                            "{file}: line {line}: MOSFET LEVEL={v} is not supported (Slabvolt models LEVEL 1 and LEVEL 3 only)"
                        ));
                    }
                }
            }
            continue;
        }
        let Some(letter) = lower.chars().next() else {
            continue;
        };
        if !SUPPORTED.contains(&letter) {
            let hint = if letter == 'b' {
                "; behavioural B sources are not in Slabvolt's SPICE subset: use a primitive or an in-tree macromodel instead"
            } else {
                ""
            };
            return Err(format!("{file}: line {line}: unsupported element '{letter}'{hint}"));
        }
    }
    Ok(())
}

/// Imports `bytes` (the SPICE file, plus `includes` of files it names, by
/// the path as written) into a new pack.
///
/// # Errors
/// Encrypted or binary files, `.lib` section files without a chosen
/// section, parser errors with their line, missing includes, an unknown
/// target, and an incomplete licence record.
pub fn import_spice(bytes: &[u8], includes: &[(String, Vec<u8>)], req: &ImportRequest) -> Result<ImportedPack, String> {
    let file = req.file_name.as_str();
    if let Some(reason) = encrypted_reason(bytes) {
        return Err(refused(file, &reason));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| format!("{file}: not UTF-8 or ASCII text ({e})"))?
        .trim_start_matches('\u{feff}');
    for (field, v) in [
        ("url", &req.license.url),
        ("retrieved", &req.license.retrieved),
        ("license", &req.license.license),
    ] {
        if v.trim().is_empty() {
            return Err(format!(
                "{file}: model_source {field} is required: declare where the model came from and under which licence (or 'unknown', and do not copy it into the official tree)"
            ));
        }
    }
    if req.part_id.trim().is_empty() {
        return Err("the new part needs an id".into());
    }

    let sections = list_lib_sections(text);
    let (body, stored_bytes): (String, Vec<u8>) = if sections.is_empty() {
        (text.to_owned(), bytes.to_vec())
    } else {
        let Some(section) = &req.lib_section else {
            return Err(format!(
                "{file}: uses .lib sections ({}), which Slabvolt does not read as a library; choose one section to extract (--section <name>)",
                sections.join(", ")
            ));
        };
        let body = extract_lib_section(text, section).map_err(|m| format!("{file}: {m}"))?;
        // Keep a title line so the stored section is a complete SPICE file.
        let bytes = format!("* extracted .lib section\n{body}").into_bytes();
        (body, bytes)
    };

    // Includes must resolve to files the caller supplied; they are copied
    // next to the model so the relative paths keep working.
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for inc in includes_recursive(&body, includes, file)? {
        files.push(inc);
    }

    // Parse with the simulator's own parser, after a title line.
    // The first line of a SPICE file is its title; do not prepend another.
    // A file keeps its own title line. An extracted .lib section has none,
    // so give it a comment title; otherwise the parser would skip its first card.
    let deck_text = if sections.is_empty() {
        body.clone()
    } else {
        format!("* extracted section\n{body}")
    };
    let parsed = spice::parse_str(&deck_text).map_err(|e| {
        let mut msg = format!("{file}: {e}");
        if e.message.contains("unsupported directive .lib") {
            msg.push_str(" (.lib sections: choose one with --section <name>)");
        }
        if e.message.contains("unsupported element 'b'") {
            msg.push_str(
                "; behavioural B sources are not in Slabvolt's SPICE subset: use a primitive or an in-tree macromodel instead",
            );
        }
        msg
    })?;

    unsupported_devices(file, &body)?;
    for (inc, bytes) in &files {
        if let Ok(t) = std::str::from_utf8(bytes) {
            unsupported_devices(inc, t)?;
        }
    }

    let mut warnings = suffix_warnings(&body);
    for w in &parsed.warnings {
        warnings.push(w.clone());
    }

    let sha = sha256_hex(&stored_bytes);
    let lib_name = Path::new(file)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model.lib".into());

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Imported from {file} by the Slabvolt part creator. Review pins, ratings and variants before use."
    );
    let _ = writeln!(out, "format = 1\n");
    let _ = writeln!(out, "[part]");
    let _ = writeln!(out, "id = {}", toml_string(&req.part_id));
    let _ = writeln!(out, "name = {}", toml_string(&req.part_name));
    let _ = writeln!(out, "category = {}", toml_string(&req.category));

    let mut names = None;
    let mut ports = Vec::new();
    let copy_model;
    match &req.target {
        ImportTarget::Subckt(want) => {
            let all = subckt_names(&body);
            let chosen = match want {
                Some(w) => all
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(w))
                    .cloned()
                    .ok_or_else(|| format!("{file}: no .subckt {w} (found: {})", all.join(", ")))?,
                None if all.len() == 1 => all[0].clone(),
                None if all.is_empty() => {
                    let models = model_cards(&body);
                    return Err(format!(
                        "{file}: no .subckt definition; .model cards: {}. Import one with --model <name>",
                        models.iter().map(|m| m.0.as_str()).collect::<Vec<_>>().join(", ")
                    ));
                }
                None => {
                    return Err(format!(
                        "{file}: {} subcircuits ({}); choose one with --subckt <name>",
                        all.len(),
                        all.join(", ")
                    ));
                }
            };
            let stored = chosen.to_ascii_lowercase();
            ports = subckt_ports(&body, &stored).unwrap_or_default();
            if ports.is_empty() {
                return Err(format!("{file}: .subckt {chosen} has no ports"));
            }
            if all.len() > 1 {
                warnings.push(format!("{file} defines {} subcircuits; bound {chosen}", all.len()));
            }
            let _ = writeln!(out, "model = {}", toml_string(&format!("spice:{lib_name}")));
            let _ = writeln!(out, "verification = \"community\"");
            let _ = writeln!(out, "api = 1");
            let _ = writeln!(out, "capabilities = [\"analog.subckt\", \"symbol.schematic\"]\n");
            for (i, port) in ports.iter().enumerate() {
                let _ = writeln!(out, "[[pin]]");
                let _ = writeln!(out, "number = \"{}\"", i + 1);
                let _ = writeln!(out, "name = {}", toml_string(&port.to_ascii_uppercase()));
                let _ = writeln!(out, "kind = \"{}\"", pin_kind(port));
            }
            let pins: Vec<String> = ports.iter().map(|p| toml_string(&p.to_ascii_uppercase())).collect();
            let _ = writeln!(out, "\n[analog]");
            let _ = writeln!(out, "kind = \"subckt\"");
            let _ = writeln!(out, "pins = [{}]", pins.join(", "));
            let _ = writeln!(out, "file = {}", toml_string(&lib_name));
            let _ = writeln!(out, "subckt = {}", toml_string(&stored));
            let _ = writeln!(
                out,
                "note = {}",
                toml_string(&format!(
                    "Imported from {file}; [analog] pins follow the .subckt port order ({}).",
                    ports.join(" ")
                ))
            );
            names = Some((chosen, stored));
            copy_model = req.license.redistributable;
        }
        ImportTarget::Model(want) => {
            let models = model_cards(&body);
            let (name, kind, params) = models.iter().find(|m| m.0.eq_ignore_ascii_case(want)).ok_or_else(|| {
                format!(
                    "{file}: no .model {want} (found: {})",
                    models.iter().map(|m| m.0.as_str()).collect::<Vec<_>>().join(", ")
                )
            })?;
            let Some(analog) = model_kind(kind) else {
                return Err(format!(
                    "{file}: .model {name} has type '{kind}', which no [analog] kind maps to"
                ));
            };
            if !req.license.redistributable {
                return Err(format!(
                    "{file}: model_source.redistributable is false, so the .model {name} parameters must not be copied into part.toml; record the URL, checksum and licence for a user-side fetch instead"
                ));
            }
            if matches!(analog, "nmos" | "pmos")
                && let Some((_, v)) = params.iter().find(|(k, _)| k == "level")
                && let Some(level) = spice::parse_value(v)
                && level != 1.0
                && level != 3.0
            {
                return Err(format!(
                    "{file}: .model {name}: MOSFET LEVEL={level} is not supported (Slabvolt models LEVEL 1 and LEVEL 3 only)"
                ));
            }
            let pins = primitive_pins(analog);
            debug_assert_eq!(analog_kind_pins(analog), Some(pins.len()));
            let caps: Vec<&str> = if matches!(analog, "nmos" | "pmos") {
                vec!["analog.mosfet"]
            } else {
                vec!["analog.primitive"]
            };
            let _ = writeln!(out, "model = \"rust:{analog}\"");
            let _ = writeln!(out, "verification = \"community\"");
            let _ = writeln!(out, "api = 1");
            let mut caps = caps;
            caps.push("symbol.schematic");
            let caps: Vec<String> = caps.iter().map(|c| toml_string(c)).collect();
            let _ = writeln!(out, "capabilities = [{}]\n", caps.join(", "));
            for (number, pname) in pins {
                let _ = writeln!(out, "[[pin]]");
                let _ = writeln!(out, "number = \"{number}\"");
                let _ = writeln!(out, "name = \"{pname}\"");
                let _ = writeln!(out, "kind = \"passive\"");
            }
            let _ = writeln!(out, "\n[analog]");
            let _ = writeln!(out, "kind = \"{analog}\"");
            let pin_list: Vec<String> = pins.iter().map(|(_, n)| toml_string(n)).collect();
            let _ = writeln!(out, "pins = [{}]", pin_list.join(", "));
            let mut entries = Vec::new();
            for (k, v) in params {
                let value =
                    spice::parse_value(v).ok_or_else(|| format!("{file}: .model {name}: {k} = {v} is not a number"))?;
                entries.push(format!("{k} = {}", toml_float(value)));
            }
            if !entries.is_empty() {
                let _ = writeln!(out, "params = {{ {} }}", entries.join(", "));
            }
            let _ = writeln!(
                out,
                "note = {}",
                toml_string(&format!("Imported .model {name} ({kind}) from {file}."))
            );
            copy_model = false;
        }
    }

    let _ = writeln!(out, "\n[model_source]");
    let _ = writeln!(out, "url = {}", toml_string(&req.license.url));
    let _ = writeln!(out, "retrieved = {}", toml_string(&req.license.retrieved));
    let _ = writeln!(out, "sha256 = \"{sha}\"");
    let _ = writeln!(out, "license = {}", toml_string(&req.license.license));
    let _ = writeln!(out, "redistributable = {}", req.license.redistributable);
    if let Some(c) = &req.license.copyright {
        let _ = writeln!(out, "copyright = {}", toml_string(c));
    }
    if let Some(h) = &req.license.fetch_hint {
        let _ = writeln!(out, "fetch_hint = {}", toml_string(h));
    }
    if let Some(s) = &req.lib_section {
        let _ = writeln!(out, "section = {}", toml_string(s));
    }

    let (data, artwork) = if req.official {
        (OFFICIAL_LICENSE, OFFICIAL_LICENSE)
    } else {
        (req.license.license.as_str(), req.license.license.as_str())
    };
    let _ = writeln!(out, "\n[license]");
    let _ = writeln!(out, "data = {}", toml_string(data));
    let _ = writeln!(out, "artwork = {}", toml_string(artwork));
    // A basic box symbol; the author refines it (C2 edits the symbol).
    let _ = writeln!(
        out,
        "
[symbol]"
    );
    let _ = writeln!(out, "class = \"box\"");
    let _ = writeln!(
        out,
        "title = {}",
        toml_string(req.part_id.rsplit('.').next().unwrap_or(&req.part_id))
    );
    let _ = writeln!(out, "body = [0.0, 0.0, 104.0, 160.0]");

    if copy_model {
        files.insert(0, (lib_name.clone(), stored_bytes));
    } else if matches!(req.target, ImportTarget::Subckt(_)) {
        warnings.push(format!(
            "{lib_name} is not redistributable, so it was not copied; fetch it from {} before simulating",
            req.license.url
        ));
        files.clear();
    }

    parse_part(&out).map_err(|e| format!("internal: generated part.toml does not parse: {e}"))?;
    Ok(ImportedPack {
        part_toml: out,
        files,
        sha256: sha,
        names,
        ports,
        warnings,
    })
}

fn includes_recursive(
    body: &str,
    supplied: &[(String, Vec<u8>)],
    file: &str,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut stack: Vec<String> = includes(body);
    while let Some(inc) = stack.pop() {
        if out.iter().any(|(n, _)| *n == inc) {
            continue;
        }
        if PathBuf::from(&inc).is_absolute() || inc.split(['/', '\\']).any(|c| c == "..") {
            return Err(format!(
                "{file}: .include {inc} is not a relative path inside the model's folder; copy it next to the model and use a relative name"
            ));
        }
        let Some((_, bytes)) = supplied.iter().find(|(n, _)| *n == inc) else {
            return Err(format!(
                "{file}: .include {inc} is missing (expected it next to {file})"
            ));
        };
        if let Some(reason) = encrypted_reason(bytes) {
            return Err(refused(&inc, &reason));
        }
        let text = String::from_utf8_lossy(bytes);
        stack.extend(includes(&text));
        out.push((inc, bytes.clone()));
    }
    out.sort();
    Ok(out)
}

/// Included files by the path as written: `(path, bytes)`.
pub type Includes = Vec<(String, Vec<u8>)>;

/// Reads a SPICE file and the files it includes, relative to its folder.
pub fn read_with_includes(path: &Path) -> Result<(Vec<u8>, Includes), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut supplied = Vec::new();
    let mut stack = vec![bytes.clone()];
    while let Some(b) = stack.pop() {
        if encrypted_reason(&b).is_some() {
            continue;
        }
        for inc in includes(&String::from_utf8_lossy(&b)) {
            if supplied.iter().any(|(n, _)| *n == inc) {
                continue;
            }
            if let Ok(ib) = std::fs::read(base.join(&inc)) {
                stack.push(ib.clone());
                supplied.push((inc, ib));
            }
        }
    }
    Ok((bytes, supplied))
}
