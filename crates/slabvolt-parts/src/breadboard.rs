// Copyright (c) 2026 Stefan Norval and Slabvolt contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Optional `[breadboard]` physical footprint metadata in `part.toml`.
//!
//! Dimensions are in millimetres and pin offsets are in 2.54 mm breadboard
//! hole steps relative to a component's anchor hole. Parts that omit this
//! section stay valid for schematic and simulation work, and the breadboard
//! view marks them as unplaced rather than guessing holes.

use serde::Deserialize;

/// Physical mounting style on a 2.54 mm solderless breadboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BreadboardPackage {
    /// Dual in-line IC package straddling the central gutter.
    Dip,
    /// Development module or breakout board with pin headers.
    #[default]
    Module,
    /// Axial two-lead passive (resistor, diode).
    Axial,
    /// Radial passive or LED with bendable leads.
    Radial,
    /// Tactile pushbutton switch (typically 4-pin gutter-straddling).
    Tactile,
    /// Trimmer or panel potentiometer with inline pins.
    Potentiometer,
    /// Single-row pin header.
    Header,
    /// Off-board bench instrument connected via test leads / jumpers.
    Bench,
}

/// One pin's default position on the 2.54 mm breadboard grid.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreadboardPin {
    /// Pin name or number matching `[[pin]]` in `part.toml`.
    pub pin: String,
    /// Offset `[dx, dy]` in 2.54 mm hole steps from the component anchor hole.
    pub at: [i16; 2],
}

/// Physical breadboard dimensions and pin spacing (`[breadboard]` in `part.toml`).
#[derive(Debug, Clone, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreadboardSpec {
    /// Physical package style used for rendering and fit checks.
    #[serde(default)]
    pub style: BreadboardPackage,
    /// Body outline `[width_mm, height_mm]` in millimetres.
    pub body_mm: [f64; 2],
    /// True when the package naturally straddles the 7.62 mm central gutter.
    #[serde(default)]
    pub spans_gutter: bool,
    /// True for off-board bench gear (such as a bench PSU) wired by leads.
    #[serde(default)]
    pub off_board: bool,
    /// Optional allowed `[min_holes, max_holes]` lead span for bendable leads.
    #[serde(default)]
    pub flex_span: Option<[u16; 2]>,
    /// Pin offsets in 2.54 mm grid steps relative to the anchor hole.
    #[serde(default, rename = "pin")]
    pub pins: Vec<BreadboardPin>,
}

impl BreadboardSpec {
    /// Validate dimensions, lead span, and pin declarations.
    pub fn validate(&self) -> Result<(), String> {
        let [w, h] = self.body_mm;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err(format!(
                "breadboard body_mm must be positive and finite, got [{w}, {h}]"
            ));
        }
        if let Some([min_span, max_span]) = self.flex_span
            && (min_span == 0 || min_span > max_span)
        {
            return Err(format!(
                "breadboard flex_span must satisfy 1 <= min <= max, got [{min_span}, {max_span}]"
            ));
        }
        for p in &self.pins {
            if p.pin.trim().is_empty() {
                return Err("breadboard pin name must not be empty".to_owned());
            }
        }
        Ok(())
    }
}
