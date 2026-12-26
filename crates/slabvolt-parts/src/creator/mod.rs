// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Part creator, slice C1: authoring helpers shared by `slabvolt part`
//! and the desktop part creator window.
//!
//! - [`check_pack`] and [`check_library`]: the stricter validator, in an
//!   official mode (the rules of the in-tree `parts/` library) and a
//!   personal mode (a declared licence is enough).
//! - [`encrypted_reason`]: refuses encrypted or binary SPICE models.
//! - [`import_spice`]: binds a public, unencrypted SPICE `.subckt` or
//!   `.model` into a new pack, with a `[model_source]` licence record.
//! - [`export_deck`]: a self-contained testbench deck that ngspice runs
//!   unchanged.
//! - [`new_pack`], [`format_part`] and [`PackDocument`]: pack templates,
//!   canonical formatting and comment-preserving edits.
//! - [`parse_spice_number`], [`parse_si_number`] and
//!   [`suffix_warnings`]: the two number languages (SPICE suffixes and SI).
//!
//! Design: `docs/design/part-creator.md` and `docs/design/part-creator/`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::{ANALOG_KINDS, PartFile, parse_part};

pub mod document;
pub mod export;
pub mod import;
pub mod numbers;
pub mod sha256;
pub mod validate;

pub use document::{NewPack, PackDocument, Template, format_part, new_pack};
pub use export::{DeckAnalysis, ExportedDeck, export_deck};
pub use import::{ImportLicense, ImportRequest, ImportTarget, ImportedPack, import_spice, list_lib_sections};
pub use numbers::{NumberProblem, parse_si_number, parse_spice_number, suffix_warnings};
pub use sha256::sha256_hex;
pub use validate::{Finding, LibraryReport, Mode, PackReport, Severity, check_library, check_pack, encrypted_reason};

/// Pin kinds a `[[pin]]` may declare.
pub const PIN_KINDS: [&str; 6] = ["power", "ground", "input", "output", "io", "passive"];

/// Values `[part] verification` may take.
pub const VERIFICATION_LEVELS: [&str; 3] = ["datasheet", "bench-measured", "community"];

/// The official licence of part data and artwork.
pub const OFFICIAL_LICENSE: &str = "CC-BY-SA-4.0";

/// The default validation mode for `path`: official when it lies inside a
/// checkout's `parts/` directory (a folder named `parts` beside a
/// `Cargo.toml`), personal otherwise.
pub fn default_mode(path: &Path) -> Mode {
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut current = Some(absolute.as_path());
    while let Some(p) = current {
        if p.file_name().is_some_and(|n| n == "parts")
            && p.parent().is_some_and(|parent| parent.join("Cargo.toml").is_file())
        {
            return Mode::Official;
        }
        current = p.parent();
    }
    Mode::Personal
}

/// The folder that holds a pack: `path` itself, or the folder of a
/// `part.toml` file.
pub fn pack_dir(path: &Path) -> PathBuf {
    if path.is_file() {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A TOML float that always reads back as a float (`1000.0`, `1e-6`).
pub(crate) fn toml_float(v: f64) -> String {
    let s = format!("{v}");
    if s.contains(['.', 'e', 'E']) || !v.is_finite() {
        s
    } else {
        format!("{s}.0")
    }
}

pub(crate) fn read_part(dir: &Path) -> Result<(String, PartFile), String> {
    let path = dir.join("part.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let part = parse_part(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((text, part))
}

pub(crate) fn analog_kind_pins(kind: &str) -> Option<usize> {
    match kind {
        "npn" | "pnp" | "nmos" | "pmos" | "potentiometer" => Some(3),
        "half_h" | "hc595" => Some(16),
        "hc_gates" => Some(14),
        "tb6612" => Some(24),
        "subckt" => None,
        k if ANALOG_KINDS.contains(&k) => Some(2),
        _ => None,
    }
}
