//! Error types for scenario sweeps.

use std::path::PathBuf;

/// Errors produced while parsing, validating, expanding, or running a sweep.
#[derive(Debug, thiserror::Error)]
pub enum SweepError {
    /// Failed to read or write a file on disk.
    #[error("{path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Failed to parse the sweep TOML file.
    #[error("sweep TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    /// The sweep specification failed semantic validation.
    #[error("invalid sweep spec: {0}")]
    InvalidSpec(String),
    /// A measure expression failed to parse or evaluate.
    #[error("invalid measure: {0}")]
    Measure(String),
    /// Expanding scenarios exceeded limits or could not resolve a variable.
    #[error("scenario expansion error: {0}")]
    Expansion(String),
    /// Failed to load the circuit or parts library.
    #[error("{0}")]
    Load(String),
}
