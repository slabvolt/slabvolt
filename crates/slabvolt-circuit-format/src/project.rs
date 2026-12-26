//! File-based project pack manifest (`project.toml`, `format = 1`), safe entry
//! path validation, and secret-file exclusion rules.
//!
//! Pure data and validation with no host I/O, so CLI, desktop, and P4 web builds
//! share the exact same rules.

use std::fmt;

use serde::{Deserialize, Serialize};

/// File name of the pack manifest at the root of a project pack.
pub const MANIFEST_FILE: &str = "project.toml";

/// Supported project pack manifest format version.
pub const PACK_FORMAT_VERSION: u32 = 1;

/// Default archive extension for packed Slabvolt projects.
pub const PACK_EXTENSION: &str = "slabvolt";

/// Error returned when parsing or validating a project pack manifest or entry path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    /// TOML syntax or schema error in `project.toml`.
    Parse(String),
    /// Manifest field value is invalid or unsupported.
    InvalidManifest(String),
    /// Archive or manifest entry path is unsafe (absolute, traversal, backslash, etc.).
    UnsafePath {
        /// The rejected path string.
        path: String,
        /// Why the path was rejected.
        reason: &'static str,
    },
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(msg) => write!(f, "invalid {MANIFEST_FILE}: {msg}"),
            Self::InvalidManifest(msg) => write!(f, "invalid {MANIFEST_FILE}: {msg}"),
            Self::UnsafePath { path, reason } => {
                write!(f, "unsafe pack entry path '{path}': {reason}")
            }
        }
    }
}

impl std::error::Error for PackError {}

/// Firmware metadata inside `[firmware]` of `project.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFirmware {
    /// Relative POSIX path to a bundled firmware image inside the pack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Human-readable command or recipe to rebuild the firmware from source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<String>,
    /// SPDX licence expression for the firmware source or binary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// The `project.toml` manifest at the root of a Slabvolt project pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectManifest {
    /// Pack manifest format version (must be `1`).
    pub format: u32,
    /// Human-readable project title.
    pub name: String,
    /// Relative POSIX path to the main `*.circuit.toml` file inside the pack.
    pub circuit: String,
    /// Short one-line summary of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Primary microcontroller or target chip (for example `esp32c3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// Difficulty level (for example `beginner` or `intermediate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<String>,
    /// SPDX licence expression for the circuit and documentation (typically `CC-BY-SA-4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Relative POSIX path to the project README inside the pack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    /// Relative POSIX path to user-supplied BOM notes or prices (`bom.toml` / `bom.csv`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom: Option<String>,
    /// Relative POSIX path to a bundled custom parts directory (for example `parts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts_dir: Option<String>,
    /// Optional firmware image path and rebuild instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<ProjectFirmware>,
}

impl ProjectManifest {
    /// Validate every field of the manifest.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] if `format != 1`, `name` is blank, `circuit` does not
    /// end with `.circuit.toml`, or any referenced relative path is unsafe or points
    /// at a blocked secret file.
    pub fn validate(&self) -> Result<(), PackError> {
        if self.format != PACK_FORMAT_VERSION {
            return Err(PackError::InvalidManifest(format!(
                "unsupported format = {}; expected format = {PACK_FORMAT_VERSION}",
                self.format
            )));
        }
        if self.name.trim().is_empty() {
            return Err(PackError::InvalidManifest("name must not be empty".to_owned()));
        }
        let circuit = validate_entry_path(&self.circuit)?;
        if !circuit.ends_with(".circuit.toml") {
            return Err(PackError::InvalidManifest(format!(
                "circuit '{circuit}' must end with .circuit.toml"
            )));
        }
        if is_secret_path(&circuit) {
            return Err(PackError::UnsafePath {
                path: circuit,
                reason: "secret files are not allowed in project packs",
            });
        }
        for opt_path in [
            self.readme.as_deref(),
            self.bom.as_deref(),
            self.parts_dir.as_deref(),
            self.firmware.as_ref().and_then(|fw| fw.path.as_deref()),
        ]
        .into_iter()
        .flatten()
        {
            let validated = validate_entry_path(opt_path)?;
            if is_secret_path(&validated) {
                return Err(PackError::UnsafePath {
                    path: validated,
                    reason: "secret files are not allowed in project packs",
                });
            }
        }
        Ok(())
    }
}

/// Parse and validate a `project.toml` manifest string.
///
/// # Errors
///
/// Returns [`PackError::Parse`] on invalid TOML or unknown fields, or
/// [`PackError::InvalidManifest`] / [`PackError::UnsafePath`] if validation fails.
pub fn parse_manifest(src: &str) -> Result<ProjectManifest, PackError> {
    let manifest: ProjectManifest = toml::from_str(src).map_err(|e| PackError::Parse(e.to_string()))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Serialize a [`ProjectManifest`] in deterministic canonical TOML form.
#[must_use]
pub fn save_manifest(manifest: &ProjectManifest) -> String {
    let mut out = String::new();
    push_kv(&mut out, "format", &manifest.format.to_string());
    push_str(&mut out, "name", &manifest.name);
    push_str(&mut out, "circuit", &manifest.circuit);
    if let Some(v) = &manifest.description {
        push_str(&mut out, "description", v);
    }
    if let Some(v) = &manifest.chip {
        push_str(&mut out, "chip", v);
    }
    if let Some(v) = &manifest.difficulty {
        push_str(&mut out, "difficulty", v);
    }
    if let Some(v) = &manifest.license {
        push_str(&mut out, "license", v);
    }
    if let Some(v) = &manifest.readme {
        push_str(&mut out, "readme", v);
    }
    if let Some(v) = &manifest.bom {
        push_str(&mut out, "bom", v);
    }
    if let Some(v) = &manifest.parts_dir {
        push_str(&mut out, "parts_dir", v);
    }
    if let Some(fw) = &manifest.firmware
        && (fw.path.is_some() || fw.rebuild.is_some() || fw.license.is_some())
    {
        out.push_str("\n[firmware]\n");
        if let Some(v) = &fw.path {
            push_str(&mut out, "path", v);
        }
        if let Some(v) = &fw.rebuild {
            push_str(&mut out, "rebuild", v);
        }
        if let Some(v) = &fw.license {
            push_str(&mut out, "license", v);
        }
    }
    out
}

fn push_kv(out: &mut String, key: &str, raw_value: &str) {
    out.push_str(key);
    out.push_str(" = ");
    out.push_str(raw_value);
    out.push('\n');
}

fn push_str(out: &mut String, key: &str, value: &str) {
    let encoded = toml::Value::String(value.to_owned()).to_string();
    push_kv(out, key, &encoded);
}

/// Validate that `path` is a safe relative POSIX file path inside a project pack.
///
/// Rejects empty paths, leading or trailing slashes, backslashes, NUL or control
/// characters, Windows drive prefixes (such as `C:`), empty segments (`//`), and
/// `.` or `..` traversal components.
///
/// # Errors
///
/// Returns [`PackError::UnsafePath`] if `path` violates any safety rule.
pub fn validate_entry_path(path: &str) -> Result<String, PackError> {
    let reject = |reason: &'static str| PackError::UnsafePath {
        path: path.to_owned(),
        reason,
    };
    if path.is_empty() {
        return Err(reject("path must not be empty"));
    }
    if path.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err(reject("path contains NUL or control characters"));
    }
    if path.contains('\\') {
        return Err(reject("backslashes are not allowed; use POSIX '/' separators"));
    }
    if path.starts_with('/') {
        return Err(reject("absolute paths are not allowed"));
    }
    if path.ends_with('/') {
        return Err(reject("file entry paths must not end with '/'"));
    }
    if has_windows_drive_prefix(path) {
        return Err(reject("Windows drive prefixes are not allowed"));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(reject("empty path segments ('//') are not allowed"));
        }
        if segment == "." || segment == ".." {
            return Err(reject("relative traversal segments ('.' or '..') are not allowed"));
        }
    }
    Ok(path.to_owned())
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Return `true` when `rel_path` looks like a secret, credential, keychain, or
/// private VCS/tooling file that must never be packed or unpacked.
#[must_use]
pub fn is_secret_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }

    // Blocked hidden/sensitive directories anywhere in the path.
    for dir in &segments[..segments.len().saturating_sub(1)] {
        let lower = dir.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".git" | ".ssh" | ".aws" | ".gnupg" | ".gpg" | ".kube" | ".azure"
        ) {
            return true;
        }
    }

    let file = segments[segments.len() - 1];
    let lower = file.to_ascii_lowercase();

    // Dot-env files and common credential dotfiles.
    if lower == ".env"
        || lower.starts_with(".env.")
        || matches!(
            lower.as_str(),
            ".netrc" | ".npmrc" | ".pypirc" | ".git-credentials" | "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519"
        )
    {
        return true;
    }

    // Sensitive file extensions.
    for ext in [
        ".pem", ".key", ".p12", ".pfx", ".jks", ".kdbx", ".secret", ".secrets", ".token",
    ] {
        if lower.ends_with(ext) {
            return true;
        }
    }

    // Sensitive filename substrings (credentials, keychain, API keys, secrets).
    for needle in [
        "credential",
        "keychain",
        "api_key",
        "apikey",
        "secret",
        "private_key",
        "privatekey",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }

    false
}
