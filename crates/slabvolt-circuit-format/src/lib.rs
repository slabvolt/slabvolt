//! The circuit file format (`*.circuit.toml`, [RFC 0003](https://github.com/slabvolt/slabvolt/blob/main/rfcs/0003-circuit-file.md)),
//! licensed MIT OR Apache-2.0 so other tools can read and write it.
//!
//! One TOML file describes a circuit for both the simulation and the schematic:
//! components with typed parameters, firmware by path and SHA-256, nets in
//! router order, per-instance schematic geometry, keepouts and probes.
//!
//! - [`parse`] reads a file and runs the structural checks ([`diagnostics`]);
//!   every error carries a 1-based line and column ([`CircuitError`]).
//! - [`save`] writes the canonical form; canonical files round-trip byte for byte.
//!
//! This crate has no engine and no host I/O, and builds for `wasm32-unknown-unknown`.
//! Checks against the parts library, the circuit-file to simulation builder, file
//! loading, the shipped demos and the bill of materials live in the AGPL crate
//! `slabvolt-circuit`, which re-exports everything here.
//! The files themselves are data, licensed CC-BY-SA-4.0 (`circuits/LICENSE.md`).

mod breadboard;
mod error;
mod format;
mod interconnect;
mod parse;
pub mod project;
mod save;
pub mod share;
pub mod validate;

pub use breadboard::*;
pub use error::CircuitError;
pub use format::*;
pub use interconnect::*;
pub use parse::{parse, parse_unchecked};
pub use save::{same_content, save};
pub use toml::Spanned;
pub use validate::diagnostics;
