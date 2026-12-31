//! Circuit files (`*.circuit.toml`, [RFC 0003](https://github.com/slabvolt/slabvolt/blob/main/rfcs/0003-circuit-file.md)).
//!
//! One TOML file describes a circuit for both the simulation and the schematic:
//! components with typed parameters, firmware by path and SHA-256, nets in
//! router order, per-instance schematic geometry, keepouts and probes.
//!
//! - The file format itself (data model, [`parse`], [`save`], [`diagnostics`],
//!   [`CircuitError`]) lives in the MIT OR Apache-2.0 crate `slabvolt-circuit-format`
//!   and is re-exported here, so `slabvolt_circuit::parse` and friends keep working.
//! - Feature `engine`: [`library`] checks parts, pins and firmware hashes;
//!   [`build`] turns a file into a `slabvolt_engine` session through the model
//!   registry; [`embedded`] resolves firmware from memory.
//! - Feature `fs`: [`fs`] reads files, the parts directory and the fetched
//!   mask ROM from disk.
//! - Feature `bom`: [`bom`] turns a file into a `slabvolt_bom` bill of materials
//!   (placements with their values, bench supplies for the checklist).
//! - Feature `demos`: [`demos`] embeds the shipped `circuits/demos` files and
//!   the firmware they name.
//!
//! The default build has no host I/O and builds for `wasm32-unknown-unknown`.
//! The files themselves are data, licensed CC-BY-SA-4.0 (`circuits/LICENSE.md`).

#[cfg(feature = "bom")]
pub mod bom;
#[cfg(feature = "engine")]
pub mod breadboard;
#[cfg(feature = "engine")]
pub mod build;
#[cfg(feature = "demos")]
pub mod demos;
pub mod diff;
#[cfg(feature = "engine")]
pub mod embedded;
#[cfg(feature = "erc")]
pub mod erc;
#[cfg(feature = "fs")]
pub mod fs;
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub mod history;
#[cfg(feature = "engine")]
pub mod interconnect;
#[cfg(feature = "engine")]
pub mod library;
#[cfg(feature = "engine")]
pub mod loads;
#[cfg(feature = "fs")]
pub mod pack;
#[cfg(feature = "engine")]
pub mod resistance;
/// Schematic themes (#144): TOML theme files, the built-in themes and the contrast validator.
pub mod schematic_theme;
#[cfg(feature = "engine")]
pub mod stress;

pub use slabvolt_circuit_format::*;
#[cfg(feature = "engine")]
pub use slabvolt_component_api::Health;
