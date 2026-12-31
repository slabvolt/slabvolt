//! Thread-safe simulation host shared by the control server, serial servers, and watcher.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use slabvolt_circuit::build::{Built, build, corner};
use slabvolt_circuit::fs::{FsResolver, RomSource, load_parts_dirs, read_circuit};
use slabvolt_components::analog::{Env, Library};
use slabvolt_core::SimTime;
use slabvolt_engine::Registry;
use slabvolt_firmware::{ElfImage, EspImage};
use slabvolt_soc_esp32c3::bus::{STRAP_DOWNLOAD, STRAP_SPI_BOOT};
use slabvolt_soc_esp32c3::{Esp32c3, Esp32c3Engine, ResetKind};

use crate::ControlError;
use crate::protocol::{CircuitStatus, ResetMode, SerialEndpoints};
use crate::rfc2217::{AutoResetCircuit, AutoResetEvent};

const C3_ROM: RomSource = RomSource {
    release: slabvolt_soc_esp32c3::rom::ROM_ELFS_RELEASE,
    rom_file: slabvolt_soc_esp32c3::rom::C3_ROM_FILE,
    rom_sha256: slabvolt_soc_esp32c3::rom::C3_ROM_SHA256,
    bootloader_file: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_FILE,
    bootloader_sha256: slabvolt_soc_esp32c3::bootloader::C3_BOOTLOADER_SHA256,
};

/// How the host simulation is backed.
enum Backend {
    /// Full analog + digital circuit session built from a `.circuit.toml`.
    Circuit {
        built: Box<Built>,
        mcu_refdes: Option<String>,
    },
    /// Standalone ESP32-C3 chip (no external analog circuit; useful for headless firmware tests).
    StandaloneMcu { soc: Box<Esp32c3>, refdes: String },
}

struct SimInner {
    backend: Backend,
    circuit_path: Option<PathBuf>,
    firmware_path: Option<PathBuf>,
    running: bool,
    speed: f64,
    auto_reset: AutoResetCircuit,
    reset_count: u64,
    firmware_reloads: u64,
    serial_endpoints: SerialEndpoints,
    watch_path: Option<PathBuf>,
}

/// Shared, thread-safe handle to a running Slabvolt simulation session.
#[derive(Clone)]
pub struct SimHost {
    inner: Arc<Mutex<SimInner>>,
}

impl std::fmt::Debug for SimHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimHost").finish_non_exhaustive()
    }
}

impl SimHost {
    /// Create a host backed by a standalone ESP32-C3 chip.
    #[must_use]
    pub fn standalone_esp32c3(soc: Esp32c3) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SimInner {
                backend: Backend::StandaloneMcu {
                    soc: Box::new(soc),
                    refdes: "U1".to_owned(),
                },
                circuit_path: None,
                firmware_path: None,
                running: false,
                speed: 1.0,
                auto_reset: AutoResetCircuit::new(),
                reset_count: 0,
                firmware_reloads: 0,
                serial_endpoints: SerialEndpoints::default(),
                watch_path: None,
            })),
        }
    }

    /// Create a host backed by an already-built circuit.
    #[must_use]
    pub fn from_built(mut built: Built, circuit_path: Option<PathBuf>) -> Self {
        let candidates: Vec<String> = built.file.components.iter().map(|c| c.reference().to_owned()).collect();
        let mcu_refdes = candidates
            .into_iter()
            .find(|r| built.session.engine_as::<Esp32c3Engine>(r).is_some());
        Self {
            inner: Arc::new(Mutex::new(SimInner {
                backend: Backend::Circuit {
                    built: Box::new(built),
                    mcu_refdes,
                },
                circuit_path,
                firmware_path: None,
                running: false,
                speed: 1.0,
                auto_reset: AutoResetCircuit::new(),
                reset_count: 0,
                firmware_reloads: 0,
                serial_endpoints: SerialEndpoints::default(),
                watch_path: None,
            })),
        }
    }

    /// Load and build a `.circuit.toml` file into a [`SimHost`].
    ///
    /// # Errors
    /// Returns [`ControlError::Sim`] if reading or building the circuit fails.
    pub fn from_circuit_file(path: &Path, parts_dirs: &[PathBuf]) -> Result<Self, ControlError> {
        let dirs: Vec<PathBuf> = if parts_dirs.is_empty() {
            vec![PathBuf::from("parts")]
        } else {
            parts_dirs.to_vec()
        };
        let (src, file) = read_circuit(path).map_err(|e| ControlError::Sim(e.to_string()))?;
        let parts = load_parts_dirs(&dirs).map_err(|e| ControlError::Sim(e.to_string()))?;
        let lib = Library::load_dirs(&dirs).map_err(|e| ControlError::Sim(e.to_string()))?;
        let env = Env {
            temp_c: file.sim.temperature_c.unwrap_or(Env::default().temp_c),
            ..Env::default()
        };
        let mut reg = Registry::new();
        slabvolt_soc_esp32c3::register_all(&mut reg, Arc::new(lib), corner(file.sim.corner), env);
        let resolver = FsResolver::for_file(path).with_rom("espressif.esp32-c3", C3_ROM);
        let built = build(&src, &file, &parts, &reg, &resolver)
            .map_err(|e| ControlError::Sim(e.with_path(path).to_string()))?;
        Ok(Self::from_built(built, Some(path.to_path_buf())))
    }

    /// Record the active virtual serial endpoints for discovery.
    pub fn set_serial_endpoints(&self, endpoints: SerialEndpoints) {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        inner.serial_endpoints = endpoints;
    }

    /// Return the active virtual serial endpoints.
    #[must_use]
    pub fn serial_endpoints(&self) -> SerialEndpoints {
        let inner = self.inner.lock().expect("sim lock poisoned");
        inner.serial_endpoints.clone()
    }

    /// Record the active watch path (for `session.info` / `watch.status`).
    pub fn set_watch_path(&self, path: Option<PathBuf>) {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        inner.watch_path = path;
    }

    /// Current watch path, if any.
    #[must_use]
    pub fn watch_path(&self) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("sim lock poisoned");
        inner.watch_path.clone()
    }

    /// Path to the loaded circuit file, if any.
    #[must_use]
    pub fn circuit_path(&self) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("sim lock poisoned");
        inner.circuit_path.clone()
    }

    /// Start continuous background stepping.
    pub fn play(&self) {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        inner.running = true;
    }

    /// Pause continuous background stepping.
    pub fn pause(&self) {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        inner.running = false;
    }

    /// Set simulation speed multiplier (must be finite and > 0).
    ///
    /// # Errors
    /// Returns [`ControlError::Sim`] if `speed` is not finite and positive.
    pub fn set_speed(&self, speed: f64) -> Result<(), ControlError> {
        if !speed.is_finite() || speed <= 0.0 {
            return Err(ControlError::Sim("speed must be a positive finite number".into()));
        }
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        inner.speed = speed;
        Ok(())
    }

    /// Advance the simulation by `duration_ps` picoseconds.
    ///
    /// # Errors
    /// Returns [`ControlError::Sim`] if the simulation engine fails.
    pub fn step_ps(&self, duration_ps: u64) -> Result<CircuitStatus, ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        step_inner(&mut inner, duration_ps)?;
        Ok(snapshot_inner(&mut inner))
    }

    /// Advance one small quantum if currently playing (used by the background ticker).
    pub fn tick_if_running(&self, quantum_ps: u64) -> Result<(), ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        if !inner.running || !inner.auto_reset.en_high() {
            return Ok(());
        }
        let scaled = ((quantum_ps as f64) * inner.speed).max(1.0) as u64;
        step_inner(&mut inner, scaled)
    }

    /// Perform an MCU reset (`en`, `power_on`, or `download`), preserving analog circuit state.
    ///
    /// # Errors
    /// Returns [`ControlError::Sim`] if no MCU is present.
    pub fn reset(&self, mode: ResetMode) -> Result<CircuitStatus, ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        reset_inner(&mut inner, mode)?;
        Ok(snapshot_inner(&mut inner))
    }

    /// Apply RFC 2217 DTR/RTS modem line states through the ESP32-C3 auto-reset circuit.
    ///
    /// Returns the triggered [`AutoResetEvent`], if EN rose out of reset.
    pub fn apply_modem_lines(&self, dtr: bool, rts: bool) -> Option<AutoResetEvent> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        let event = inner.auto_reset.set_lines(dtr, rts);
        if let Some(ev) = event {
            let mode = match ev {
                AutoResetEvent::NormalBootReset => ResetMode::En,
                AutoResetEvent::DownloadModeReset => ResetMode::Download,
            };
            let _ = reset_inner(&mut inner, mode);
        }
        event
    }

    /// Push host bytes into the MCU's UART0 RX FIFO.
    pub fn push_uart_rx(&self, bytes: &[u8]) -> Result<(), ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        let soc = mcu_mut(&mut inner)?;
        soc.push_uart_rx(bytes);
        Ok(())
    }

    /// Read captured UART0 TX bytes starting at `offset`, returning `(bytes, next_offset)`.
    #[must_use]
    pub fn read_uart_tx(&self, offset: usize) -> (Vec<u8>, usize) {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        let Ok(soc) = mcu_mut(&mut inner) else {
            return (Vec::new(), offset);
        };
        let all = soc.uart_bytes();
        let start = offset.min(all.len());
        let slice: Vec<u8> = all[start..].iter().map(|b| b.byte).collect();
        (slice, all.len())
    }

    /// Load an ELF or ESP flash image from bytes into the MCU and reset it cleanly
    /// while preserving analog circuit state (voltages, sim time, pot/PSU settings).
    ///
    /// # Errors
    /// Returns [`ControlError::Firmware`] or [`ControlError::Sim`] on failure.
    pub fn load_firmware_bytes(
        &self,
        bytes: &[u8],
        source_path: Option<PathBuf>,
    ) -> Result<CircuitStatus, ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        {
            let soc = mcu_mut(&mut inner)?;
            if bytes.starts_with(b"\x7fELF") {
                let img = ElfImage::parse(bytes).map_err(|e| ControlError::Firmware(e.to_string()))?;
                soc.external_reset(ResetKind::Core, Some(STRAP_SPI_BOOT));
                soc.load_elf(&img).map_err(|e| ControlError::Firmware(e.to_string()))?;
            } else {
                let img = EspImage::parse(bytes).map_err(|e| ControlError::Firmware(e.to_string()))?;
                soc.external_reset(ResetKind::Core, Some(STRAP_SPI_BOOT));
                soc.load_flash_image(&img)
                    .map_err(|e| ControlError::Firmware(e.to_string()))?;
            }
        }
        if let Some(p) = source_path {
            inner.firmware_path = Some(p);
        }
        inner.firmware_reloads += 1;
        inner.reset_count += 1;
        Ok(snapshot_inner(&mut inner))
    }

    /// Load an ELF or ESP flash image from a file path on disk.
    ///
    /// # Errors
    /// Returns [`ControlError::Io`] or [`ControlError::Firmware`] on failure.
    pub fn load_firmware_path(&self, path: &Path) -> Result<CircuitStatus, ControlError> {
        let bytes = std::fs::read(path)?;
        self.load_firmware_bytes(&bytes, Some(path.to_path_buf()))
    }

    /// Write raw bytes directly into the MCU's SPI flash at `offset`, optionally resetting.
    ///
    /// # Errors
    /// Returns [`ControlError::Sim`] if no MCU is present.
    pub fn write_flash(&self, offset: u32, bytes: &[u8], reset: bool) -> Result<CircuitStatus, ControlError> {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        {
            let soc = mcu_mut(&mut inner)?;
            soc.write_flash(offset, bytes);
        }
        if reset {
            reset_inner(&mut inner, ResetMode::En)?;
        }
        Ok(snapshot_inner(&mut inner))
    }

    /// Take a snapshot of the current circuit and MCU status.
    #[must_use]
    pub fn status(&self) -> CircuitStatus {
        let mut inner = self.inner.lock().expect("sim lock poisoned");
        snapshot_inner(&mut inner)
    }
}

fn mcu_mut(inner: &mut SimInner) -> Result<&mut Esp32c3, ControlError> {
    match &mut inner.backend {
        Backend::StandaloneMcu { soc, .. } => Ok(soc),
        Backend::Circuit { built, mcu_refdes } => {
            let Some(refdes) = mcu_refdes.as_deref() else {
                return Err(ControlError::Sim("circuit has no ESP32-C3 MCU".into()));
            };
            built
                .session
                .engine_as::<Esp32c3Engine>(refdes)
                .map(|e| &mut e.soc)
                .ok_or_else(|| ControlError::Sim(format!("MCU {refdes} engine not found")))
        }
    }
}

fn step_inner(inner: &mut SimInner, duration_ps: u64) -> Result<(), ControlError> {
    match &mut inner.backend {
        Backend::StandaloneMcu { soc, .. } => {
            let target = SimTime(soc.hart.local_time().0.saturating_add(duration_ps));
            soc.run_until(target);
            Ok(())
        }
        Backend::Circuit { built, .. } => {
            let target = SimTime(built.session.now().0.saturating_add(duration_ps));
            built
                .session
                .run_until(target)
                .map(|_| ())
                .map_err(|e| ControlError::Sim(e.to_string()))
        }
    }
}

fn reset_inner(inner: &mut SimInner, mode: ResetMode) -> Result<(), ControlError> {
    let (kind, strap) = match mode {
        ResetMode::En => (ResetKind::Core, Some(STRAP_SPI_BOOT)),
        ResetMode::PowerOn => (ResetKind::System, Some(STRAP_SPI_BOOT)),
        ResetMode::Download => (ResetKind::Core, Some(STRAP_DOWNLOAD)),
    };
    let soc = mcu_mut(inner)?;
    soc.external_reset(kind, strap);
    inner.reset_count += 1;
    Ok(())
}

fn snapshot_inner(inner: &mut SimInner) -> CircuitStatus {
    let (sim_time, mcu_refdes, nodes) = match &mut inner.backend {
        Backend::StandaloneMcu { soc, refdes } => (soc.hart.local_time(), Some(refdes.clone()), BTreeMap::new()),
        Backend::Circuit { built, mcu_refdes } => {
            let (t, snap) = built.session.snapshot_analog_state();
            (t, mcu_refdes.clone(), snap)
        }
    };
    let (strapping, uart_tx_bytes) = match mcu_mut(inner) {
        Ok(soc) => (Some(soc.bus.strapping), soc.uart_bytes().len()),
        Err(_) => (None, 0),
    };
    CircuitStatus {
        running: inner.running,
        sim_time_ps: sim_time.0,
        sim_time_s: sim_time.as_secs_f64(),
        speed: inner.speed,
        mcu_refdes,
        strapping,
        en_high: inner.auto_reset.en_high(),
        gpio9_high: inner.auto_reset.gpio9_high(),
        reset_count: inner.reset_count,
        firmware_reloads: inner.firmware_reloads,
        uart_tx_bytes,
        nodes,
    }
}
