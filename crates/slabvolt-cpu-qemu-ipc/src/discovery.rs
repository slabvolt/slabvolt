//! Discovery and command-line builder for the external `qemu-system-xtensa` binary.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::IpcError;

/// Environment variable overriding the `qemu-system-xtensa` executable path.
pub const QEMU_ENV_VAR: &str = "SLABVOLT_QEMU_XTENSA";

/// Default executable name searched on `PATH`.
pub const DEFAULT_QEMU_BINARY: &str = "qemu-system-xtensa";

/// Locate an external `qemu-system-xtensa` binary without linking QEMU.
///
/// Search order:
/// 1. `explicit` path (if provided)
/// 2. `SLABVOLT_QEMU_XTENSA` environment variable
/// 3. `qemu-system-xtensa` on `PATH`
///
/// # Errors
///
/// Returns [`IpcError::BinaryNotFound`] naming `qemu-system-xtensa` and
/// `SLABVOLT_QEMU_XTENSA` if no executable file exists at any candidate location.
pub fn find_qemu_binary(explicit: Option<&Path>) -> Result<PathBuf, IpcError> {
    let env_val = env::var_os(QEMU_ENV_VAR);
    let path_val = env::var_os("PATH");
    find_qemu_binary_with(explicit, env_val.as_deref(), path_val.as_deref())
}

/// Testable binary lookup accepting explicit `SLABVOLT_QEMU_XTENSA` and `PATH` values.
///
/// # Errors
///
/// Returns [`IpcError::BinaryNotFound`] if no candidate path exists as a file.
pub fn find_qemu_binary_with(
    explicit: Option<&Path>,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> Result<PathBuf, IpcError> {
    let mut searched = Vec::new();

    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        searched.push(format!("explicit path {}", p.display()));
    }

    if let Some(raw) = env_override
        && !raw.is_empty()
    {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Ok(p);
        }
        searched.push(format!("{QEMU_ENV_VAR}={}", p.display()));
    }

    if let Some(path_os) = path_env {
        for dir in env::split_paths(path_os) {
            let candidate = dir.join(DEFAULT_QEMU_BINARY);
            if candidate.is_file() {
                return Ok(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{DEFAULT_QEMU_BINARY}.exe"));
                if exe.is_file() {
                    return Ok(exe);
                }
            }
        }
        searched.push(format!("{DEFAULT_QEMU_BINARY} on PATH"));
    }

    if searched.is_empty() {
        searched.push(format!("{QEMU_ENV_VAR} (unset), {DEFAULT_QEMU_BINARY} on PATH (unset)"));
    }

    Err(IpcError::BinaryNotFound {
        searched: searched.join(", "),
    })
}

/// Launch parameters for Espressif's external `qemu-system-xtensa` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QemuLaunchConfig {
    binary: PathBuf,
    machine: String,
    flash_image: Option<PathBuf>,
    icount_shift: Option<u8>,
    qmp_stdio: bool,
    extra_args: Vec<String>,
}

impl QemuLaunchConfig {
    /// Create a default classic ESP32 launch configuration for `binary`.
    #[must_use]
    pub fn new(binary: &Path) -> Self {
        Self {
            binary: binary.to_path_buf(),
            machine: "esp32".into(),
            flash_image: None,
            icount_shift: None,
            qmp_stdio: false,
            extra_args: Vec::new(),
        }
    }

    /// Attach a raw SPI flash image (`-drive file=...,if=mtd,format=raw`).
    #[must_use]
    pub fn with_flash_image(mut self, path: &Path) -> Self {
        self.flash_image = Some(path.to_path_buf());
        self
    }

    /// Set a fixed `-icount shift=N` value instead of `shift=auto`.
    #[must_use]
    pub fn with_icount_shift(mut self, shift: u8) -> Self {
        self.icount_shift = Some(shift);
        self
    }

    /// Enable QEMU Machine Protocol over stdio (`-qmp stdio`).
    #[must_use]
    pub fn with_qmp_stdio(mut self) -> Self {
        self.qmp_stdio = true;
        self
    }

    /// Append an extra raw argument for custom QEMU forks or chardev bridges.
    #[must_use]
    pub fn with_extra_arg(mut self, arg: impl Into<String>) -> Self {
        self.extra_args.push(arg.into());
        self
    }

    /// Executable path.
    #[must_use]
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// Render the argument list passed to `qemu-system-xtensa`.
    #[must_use]
    pub fn args(&self) -> Vec<String> {
        let mut out = vec![
            "-M".into(),
            self.machine.clone(),
            "-nographic".into(),
            "-icount".into(),
            match self.icount_shift {
                Some(s) => format!("shift={s},align=off,sleep=off"),
                None => "shift=auto,align=off,sleep=off".into(),
            },
        ];
        if let Some(flash) = &self.flash_image {
            out.push("-drive".into());
            out.push(format!("file={},if=mtd,format=raw", flash.display()));
        }
        if self.qmp_stdio {
            out.push("-qmp".into());
            out.push("stdio".into());
        }
        out.extend(self.extra_args.iter().cloned());
        out
    }

    /// Build a [`Command`] ready to spawn.
    #[must_use]
    pub fn to_command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.args(self.args());
        cmd
    }
}
