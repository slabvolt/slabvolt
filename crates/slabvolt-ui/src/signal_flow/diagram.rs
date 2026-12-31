//! Generic per-chip block diagram data loader (G2, #74).
//!
//! Loads block coordinates and modelled flags from TOML diagram files
//! (CC-BY-SA-4.0) so other SoCs can ship their own files without a new
//! drawing path.

use std::sync::OnceLock;

use serde::Deserialize;
use slabvolt_soc_esp32c3::signal_flow::BlockId;

const ESP32C3_TOML: &str = include_str!("../../../../docs/design/diagrams/esp32c3-chip.toml");

/// One block in a chip diagram.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DiagramBlock {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub modelled: bool,
}

impl DiagramBlock {
    pub(crate) fn block_id(&self) -> Option<BlockId> {
        BlockId::from_id(&self.id)
    }

    pub(crate) fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// Parsed per-chip diagram layout.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ChipDiagram {
    pub chip: String,
    pub width: f32,
    pub height: f32,
    pub blocks: Vec<DiagramBlock>,
}

impl ChipDiagram {
    /// Parse a diagram TOML document.
    pub(crate) fn parse(src: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(src)
    }

    /// Embedded ESP32-C3 diagram.
    pub(crate) fn esp32c3() -> &'static Self {
        static CACHE: OnceLock<ChipDiagram> = OnceLock::new();
        CACHE.get_or_init(|| Self::parse(ESP32C3_TOML).expect("embedded esp32c3-chip.toml is valid"))
    }

    /// Look up a block by [`BlockId`].
    pub(crate) fn block(&self, id: BlockId) -> Option<&DiagramBlock> {
        let key = id.as_str();
        self.blocks.iter().find(|b| b.id == key)
    }
}
