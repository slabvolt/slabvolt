//! Headless schematic editor document model, typed commands, undo/redo history,
//! parts palette catalog, symbol synthesis, canvas interaction state, and
//! atomic canonical file persistence.
//!
//! This module is pure Rust and compiles without the `gui` feature so it can
//! be unit-tested headlessly and reused on `wasm32` or in future crates.

pub mod canvas;
pub mod doc;
pub mod palette;
pub mod synth;
#[cfg(feature = "gui")]
pub mod ui;

pub use canvas::{
    CanvasTool, EditorState, delete_selected, duplicate_selected, hit_test_box, hit_test_ref, item_world_bounds,
    rotate_selected,
};
pub use doc::{
    CircuitDocument, DEFAULT_HISTORY_LIMIT, DocError, EditCommand, GRID, History, HistoryEntry, MergeKey, PinRef,
    Selection, snap, snap_pt,
};
pub use palette::{PaletteCatalog, PaletteCategory, PaletteEntry, PaletteItemKind, catalog};
pub use synth::{build_component_entry, build_symbol_entry, ref_prefix_from_ref, synthesize_schematic};
