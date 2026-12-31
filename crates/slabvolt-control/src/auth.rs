//! Per-session token generation, constant-time verification, and loopback guards.

use std::fs::OpenOptions;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::ControlError;

/// Number of random bytes in a session token (256 bits -> 64 hex chars).
const TOKEN_BYTES: usize = 32;

/// Cryptographically random per-session bearer token (never printed in `Debug`).
#[derive(Clone)]
pub struct SessionToken(String);

impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionToken([REDACTED])")
    }
}

impl SessionToken {
    /// Generate a fresh 256-bit random hex token using the OS CSPRNG.
    ///
    /// # Errors
    /// Returns [`ControlError::Rng`] if the OS random source fails.
    pub fn generate() -> Result<Self, ControlError> {
        let mut raw = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut raw).map_err(|e| ControlError::Rng(e.to_string()))?;
        let mut hex = String::with_capacity(TOKEN_BYTES * 2);
        for byte in raw {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        Ok(Self(hex))
    }

    /// Construct a token from a known secret string (for clients reading a session file or tests).
    #[must_use]
    pub fn from_secret(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// Borrow the raw secret string (only for writing the 0600 session file or client requests).
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Constant-time verification of a candidate token.
    #[must_use]
    pub fn verify(&self, candidate: &str) -> bool {
        constant_time_eq(self.0.as_bytes(), candidate.as_bytes())
    }
}

/// Constant-time byte-slice equality.
///
/// Compares every byte without early return on mismatch; length mismatch is
/// folded into the final result.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(ba ^ bb);
    }
    diff == 0
}

/// Ensure `addr` is a loopback address (`127.0.0.1` / `::1`).
///
/// # Errors
/// Returns [`ControlError::NonLoopbackBind`] if `addr.ip()` is not loopback.
pub fn validate_loopback(addr: SocketAddr) -> Result<(), ControlError> {
    if !addr.ip().is_loopback() {
        return Err(ControlError::NonLoopbackBind(addr));
    }
    Ok(())
}

/// Session discovery file written with user-only permissions (`0600` on Unix)
/// and automatically removed on [`Drop`].
#[derive(Debug)]
pub struct SessionFile {
    path: PathBuf,
}

impl SessionFile {
    /// Write session metadata JSON to `path` with user-only permissions (`0600` on Unix).
    ///
    /// # Errors
    /// Returns [`ControlError::Io`] or [`ControlError::Json`] if writing fails.
    pub fn write(path: PathBuf, contents: &serde_json::Value) -> Result<Self, ControlError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let payload = serde_json::to_vec_pretty(contents)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&payload)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(Self { path })
    }

    /// Path to the session file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SessionFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
