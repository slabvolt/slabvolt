// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Import public, unencrypted SPICE `.model`, `.subckt`, and `.lib` files
//! into a Slabvolt `part.toml` pack with a `[model_source]` licence record.

use std::fmt::Write as _;

use slabvolt_netlist::import::{ImportError, InspectedSpice, inspect_spice};

/// Licence and provenance record captured during a SPICE model import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportLicense {
    /// Source URL of the SPICE file.
    pub url: String,
    /// Retrieval date (ISO-8601, e.g. `2026-12-25`).
    pub retrieved: String,
    /// SPDX licence identifier or clear licence statement.
    pub license: String,
    /// Whether the licence permits copying the file into a pack.
    pub redistributable: bool,
    /// Original copyright notice, if present.
    pub copyright: Option<String>,
    /// User-side fetch hint when `redistributable` is `false`.
    pub fetch_hint: Option<String>,
}

/// Which definition inside the inspected SPICE file to bind into `part.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportTarget {
    /// Bind a `.subckt <name>` definition as `[analog] kind = "subckt"`.
    Subckt(String),
    /// Bind a `.model <name>` card as a primitive `[analog]` kind.
    Model(String),
}

/// Output of [`import_spice_to_toml`].
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedPack {
    /// Generated `part.toml` document.
    pub part_toml: String,
    /// Full inspection summary (including SHA-256 and warnings).
    pub inspected: InspectedSpice,
}

/// Errors produced while building a `part.toml` from a SPICE file.
#[derive(Debug, thiserror::Error)]
pub enum SpiceImportError {
    /// Underlying SPICE inspection or encrypted-model refusal error.
    #[error("{0}")]
    Inspect(#[from] ImportError),
    /// Missing or invalid licence record.
    #[error("{0}")]
    License(String),
    /// Requested `.subckt` or `.model` was not found or cannot be mapped.
    #[error("{0}")]
    Target(String),
}

/// Inspect a public, unencrypted SPICE file and generate a `part.toml`
/// binding with its `[model_source]` licence and SHA-256 record.
///
/// # Errors
/// Returns [`SpiceImportError`] if the file is encrypted, fails parsing, has
/// an incomplete licence record, or does not contain `target`.
#[allow(clippy::too_many_arguments)]
pub fn import_spice_to_toml(
    bytes: &[u8],
    file_name: &str,
    lib_section: Option<&str>,
    target: &ImportTarget,
    part_id: &str,
    part_name: &str,
    category: &str,
    license: &ImportLicense,
) -> Result<ImportedPack, SpiceImportError> {
    if license.url.trim().is_empty() {
        return Err(SpiceImportError::License("model_source url is required".into()));
    }
    if license.retrieved.trim().is_empty() {
        return Err(SpiceImportError::License(
            "model_source retrieved date is required".into(),
        ));
    }
    if license.license.trim().is_empty() {
        return Err(SpiceImportError::License("model_source license is required".into()));
    }

    if !license.redistributable && matches!(target, ImportTarget::Model(_)) {
        return Err(SpiceImportError::License(format!(
            "{file_name}: model_source.redistributable is false, so the .model parameters must not be copied into part.toml; record the URL, checksum and licence for a user-side fetch instead"
        )));
    }

    let inspected = inspect_spice(bytes, file_name, lib_section)?;
    let mut out = String::new();
    let _ = writeln!(out, "format = 1\n");
    let _ = writeln!(out, "[part]");
    let _ = writeln!(out, "id = {:?}", part_id);
    let _ = writeln!(out, "name = {:?}", part_name);
    let _ = writeln!(out, "category = {:?}", category);

    match target {
        ImportTarget::Subckt(want) => {
            let key = want.to_ascii_lowercase();
            let sc = inspected.subckts.iter().find(|s| s.name == key).ok_or_else(|| {
                SpiceImportError::Target(format!(
                    "{file_name}: subcircuit '{want}' not found (available: {})",
                    inspected
                        .subckts
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
            let _ = writeln!(out, "model = {:?}", format!("spice:{file_name}"));
            let _ = writeln!(out, "verification = \"community\"");
            let _ = writeln!(out, "api = 1");
            let _ = writeln!(out, "capabilities = [\"analog.subckt\", \"symbol.schematic\"]\n");
            for (idx, port) in sc.ports.iter().enumerate() {
                let _ = writeln!(out, "[[pin]]");
                let _ = writeln!(out, "number = {:?}", (idx + 1).to_string());
                let _ = writeln!(out, "name = {:?}", port.to_ascii_uppercase());
                let _ = writeln!(out, "kind = \"passive\"");
            }
            let _ = writeln!(out, "\n[analog]");
            let _ = writeln!(out, "kind = \"subckt\"");
            let pin_names: Vec<String> = sc.ports.iter().map(|p| p.to_ascii_uppercase()).collect();
            let _ = writeln!(out, "pins = {:?}", pin_names);
            let _ = writeln!(out, "file = {:?}", file_name);
            let _ = writeln!(out, "subckt = {:?}", sc.name);
            if !sc.params.is_empty() {
                let kv: Vec<String> = sc.params.iter().map(|(k, v)| format!("{k} = {v:?}")).collect();
                let _ = writeln!(out, "params = {{ {} }}", kv.join(", "));
            }
        }
        ImportTarget::Model(want) => {
            let key = want.to_ascii_lowercase();
            let m = inspected
                .models
                .iter()
                .find(|m| m.name == key)
                .ok_or_else(|| SpiceImportError::Target(format!("{file_name}: .model '{want}' not found")))?;
            let (kind, pins, cap): (&str, &[&str], &str) = match m.kind.as_str() {
                "d" => ("diode", &["A", "K"], "analog.primitive"),
                "npn" => ("npn", &["C", "B", "E"], "analog.primitive"),
                "pnp" => ("pnp", &["C", "B", "E"], "analog.primitive"),
                "nmos" => ("nmos", &["D", "G", "S"], "analog.mosfet"),
                "pmos" => ("pmos", &["D", "G", "S"], "analog.mosfet"),
                other => {
                    return Err(SpiceImportError::Target(format!(
                        "{file_name}: .model kind '{other}' has no primitive mapping"
                    )));
                }
            };
            let _ = writeln!(out, "model = {:?}", format!("rust:{kind}"));
            let _ = writeln!(out, "verification = \"community\"");
            let _ = writeln!(out, "api = 1");
            let _ = writeln!(out, "capabilities = [{cap:?}, \"symbol.schematic\"]\n");
            for (idx, pin) in pins.iter().enumerate() {
                let _ = writeln!(out, "[[pin]]");
                let _ = writeln!(out, "number = {:?}", (idx + 1).to_string());
                let _ = writeln!(out, "name = {:?}", pin);
                let _ = writeln!(out, "kind = \"passive\"");
            }
            let _ = writeln!(out, "\n[analog]");
            let _ = writeln!(out, "kind = {:?}", kind);
            let _ = writeln!(out, "pins = {:?}", pins);
            if !m.params.is_empty() {
                let kv: Vec<String> = m.params.iter().map(|(k, v)| format!("{k} = {v:?}")).collect();
                let _ = writeln!(out, "params = {{ {} }}", kv.join(", "));
            }
        }
    }

    let _ = writeln!(out, "\n[model_source]");
    let _ = writeln!(out, "url = {:?}", license.url);
    let _ = writeln!(out, "retrieved = {:?}", license.retrieved);
    let _ = writeln!(out, "sha256 = {:?}", inspected.sha256);
    let _ = writeln!(out, "license = {:?}", license.license);
    let _ = writeln!(out, "redistributable = {}", license.redistributable);
    if let Some(c) = &license.copyright {
        let _ = writeln!(out, "copyright = {:?}", c);
    }
    if let Some(h) = &license.fetch_hint {
        let _ = writeln!(out, "fetch_hint = {:?}", h);
    }
    if let Some(sec) = lib_section {
        let _ = writeln!(out, "section = {:?}", sec);
    }

    let _ = writeln!(out, "\n[license]");
    let _ = writeln!(out, "data = \"CC-BY-SA-4.0\"");
    let _ = writeln!(out, "artwork = \"CC-BY-SA-4.0\"");
    let _ = writeln!(out, "\n[symbol]");
    let _ = writeln!(out, "class = \"box\"");
    let _ = writeln!(out, "body = [0.0, 0.0, 60.0, 40.0]");

    Ok(ImportedPack {
        part_toml: out,
        inspected,
    })
}
