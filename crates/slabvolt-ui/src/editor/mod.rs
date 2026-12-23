//! Headless schematic editor document model, typed commands, undo/redo history,
//! and atomic canonical file persistence.
//!
//! This module is pure Rust and compiles without the `gui` feature so it can
//! be unit-tested headlessly and reused on `wasm32` or in future crates.

pub mod doc;

pub use doc::{
    CircuitDocument, DEFAULT_HISTORY_LIMIT, DocError, EditCommand, GRID, History, HistoryEntry, MergeKey, PinRef,
    Selection, snap, snap_pt,
};
