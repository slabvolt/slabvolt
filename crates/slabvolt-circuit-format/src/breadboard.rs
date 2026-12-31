// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Additive breadboard placement and jumper metadata for `*.circuit.toml`
//! (`format` stays 1; optional so files without breadboard data round-trip
//! byte for byte).

use std::collections::BTreeMap;

use serde::Deserialize;
use toml::Spanned;

/// Standard solderless breadboard types supported by `[breadboard] board`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum BreadboardKind {
    /// Standard 830-point full-size board (63 columns A–J + 4 × 50 rail holes).
    #[default]
    #[serde(rename = "generic.breadboard-830")]
    Board830,
    /// Standard 400-point half-size board (30 columns A–J + 4 × 25 rail holes).
    #[serde(rename = "generic.breadboard-400")]
    Board400,
}

impl BreadboardKind {
    /// Canonical TOML spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Board830 => "generic.breadboard-830",
            Self::Board400 => "generic.breadboard-400",
        }
    }

    /// Number of terminal columns (63 for 830-point, 30 for 400-point).
    #[must_use]
    pub const fn columns(self) -> u8 {
        match self {
            Self::Board830 => 63,
            Self::Board400 => 30,
        }
    }

    /// Number of holes along each power rail (50 for 830-point, 25 for 400-point).
    #[must_use]
    pub const fn rail_holes(self) -> u8 {
        match self {
            Self::Board830 => 50,
            Self::Board400 => 25,
        }
    }
}

/// Top-level `[breadboard]` section in `*.circuit.toml`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreadboardSettings {
    /// Board type (defaults to `generic.breadboard-830`).
    #[serde(default)]
    pub board: BreadboardKind,
    /// Explicit hole-to-hole jumper wires (`[[breadboard.jumper]]`).
    #[serde(default, rename = "jumper")]
    pub jumpers: Vec<BreadboardJumper>,
}

/// One hole-to-hole jumper wire (`[[breadboard.jumper]]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreadboardJumper {
    /// Starting hole coordinate (for example `"J12"` or `"T+5"`).
    pub from: Spanned<String>,
    /// Ending hole coordinate (for example `"A12"` or `"B-5"`).
    pub to: Spanned<String>,
    /// Optional wire insulation colour name (`"red"`, `"black"`, `"orange"`, ...).
    #[serde(default)]
    pub color: Option<String>,
    /// Optional schematic net hint.
    #[serde(default)]
    pub net: Option<String>,
    /// Optional free-text note.
    #[serde(default)]
    pub note: Option<String>,
}

/// Per-component breadboard placement (`[component.breadboard]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentBreadboard {
    /// Board instance id (omitted when single board `"BB1"`).
    #[serde(default)]
    pub board: Option<String>,
    /// Anchor hole coordinate (for example `"E10"` or `"G12"`).
    pub hole: Spanned<String>,
    /// Clockwise rotation in 90-degree steps (`0`, `90`, `180`, `270`).
    #[serde(default)]
    pub rot: u16,
    /// Optional explicit per-pin hole coordinates (for bendable leads or bench leads).
    #[serde(default)]
    pub pin_holes: BTreeMap<String, String>,
}

/// Check whether `coord` is a syntactically valid breadboard hole on `kind`.
///
/// Terminal holes look like `A1`..`J63` (or `J30` on 400-point boards).
/// Power rail holes look like `T+1`..`T+50`, `T-1`..`T-50`, `B+1`..`B+50`,
/// `B-1`..`B-50` (up to 25 on 400-point boards).
#[must_use]
pub fn is_valid_hole_coord(coord: &str, kind: BreadboardKind) -> bool {
    let s = coord.trim();
    if s.len() < 2 {
        return false;
    }
    let bytes = s.as_bytes();
    let first = bytes[0].to_ascii_uppercase();
    if bytes.len() >= 3 && matches!(first, b'T' | b'B') && matches!(bytes[1], b'+' | b'-') {
        return s[2..]
            .parse::<u8>()
            .is_ok_and(|idx| (1..=kind.rail_holes()).contains(&idx));
    }
    if (b'A'..=b'J').contains(&first) {
        return s[1..]
            .parse::<u8>()
            .is_ok_and(|col| (1..=kind.columns()).contains(&col));
    }
    false
}
