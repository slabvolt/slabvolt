//! Classic ESP32 SoC state backed by an out-of-process QEMU sidecar client.

use slabvolt_core::SimTime;
#[cfg(not(target_arch = "wasm32"))]
use slabvolt_cpu_qemu_ipc::{IpcError, SidecarClient, SidecarEvent};
use thiserror::Error;

#[cfg(not(target_arch = "wasm32"))]
use crate::firmware::Esp32Image;
#[cfg(not(target_arch = "wasm32"))]
use crate::gpio::{GPIO_COUNT, PinEdge, PinOut, is_input_only};

/// Error returned by classic ESP32 SoC operations.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Esp32Error {
    /// Underlying out-of-process IPC failure.
    #[cfg(not(target_arch = "wasm32"))]
    #[error("QEMU sidecar IPC error: {0}")]
    Ipc(#[from] IpcError),

    /// Firmware image is not a valid classic ESP32 binary or Xtensa ELF.
    #[error("invalid classic ESP32 firmware image: {0}")]
    InvalidImage(String),

    /// GPIO number is outside `0..40`.
    #[error("GPIO pin {0} out of range for classic ESP32 (0..40)")]
    InvalidPin(u8),
}

/// A timestamped peripheral MMIO register write observed from the sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeripheralWrite {
    /// Exact simulated time of the write.
    pub at: SimTime,
    /// Physical MMIO address.
    pub addr: u32,
    /// 32-bit value written.
    pub value: u32,
}

/// Classic ESP32 (Xtensa LX6) SoC driven by an out-of-process QEMU sidecar.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Esp32Soc {
    client: SidecarClient,
    image: Option<Esp32Image>,
    pad_outputs: [PinOut; GPIO_COUNT],
    pin_edges: Vec<PinEdge>,
    uart0_tx: Vec<u8>,
    peripheral_writes: Vec<PeripheralWrite>,
    halted: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Esp32Soc {
    /// Wrap an already-connected [`SidecarClient`].
    #[must_use]
    pub fn new(client: SidecarClient) -> Self {
        Self {
            client,
            image: None,
            pad_outputs: [PinOut::hi_z(); GPIO_COUNT],
            pin_edges: Vec::new(),
            uart0_tx: Vec::new(),
            peripheral_writes: Vec::new(),
            halted: false,
        }
    }

    /// Record a validated classic ESP32 firmware image and reset the sidecar to time zero.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::Ipc`] if resetting the sidecar fails.
    pub fn load_image(&mut self, image: Esp32Image) -> Result<(), Esp32Error> {
        self.client.reset()?;
        self.image = Some(image);
        self.pad_outputs = [PinOut::hi_z(); GPIO_COUNT];
        self.pin_edges.clear();
        self.uart0_tx.clear();
        self.peripheral_writes.clear();
        self.halted = false;
        Ok(())
    }

    /// Currently loaded firmware image, if any.
    #[must_use]
    pub fn image(&self) -> Option<&Esp32Image> {
        self.image.as_ref()
    }

    /// Current simulated time reported by the sidecar.
    #[must_use]
    pub fn local_time(&self) -> SimTime {
        self.client.local_time()
    }

    /// Whether the emulated Xtensa CPU has halted.
    #[must_use]
    pub const fn is_halted(&self) -> bool {
        self.halted
    }

    /// Step the sidecar up to `limit`, recording any GPIO, UART, and peripheral events.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::Ipc`] on transport or protocol failure.
    pub fn step_until(&mut self, limit: SimTime) -> Result<SimTime, Esp32Error> {
        let outcome = self.client.step_until(limit)?;
        self.halted = outcome.halted;
        for ev in outcome.events {
            match ev {
                SidecarEvent::PinOut { at_ps, pin, state } => {
                    if usize::from(pin) < GPIO_COUNT && !is_input_only(pin) {
                        let out = PinOut::from(state);
                        if self.pad_outputs[usize::from(pin)] != out {
                            self.pad_outputs[usize::from(pin)] = out;
                            self.pin_edges.push(PinEdge {
                                at: SimTime(at_ps),
                                pin,
                                out,
                            });
                        }
                    }
                }
                SidecarEvent::UartTx { uart, bytes, .. } => {
                    if uart == 0 {
                        self.uart0_tx.extend_from_slice(&bytes);
                    }
                }
                SidecarEvent::PeripheralWrite { at_ps, addr, value } => {
                    self.peripheral_writes.push(PeripheralWrite {
                        at: SimTime(at_ps),
                        addr,
                        value,
                    });
                }
            }
        }
        Ok(outcome.at)
    }

    /// Deliver an external logic level on `pin` at simulated time `at`.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::InvalidPin`] if `pin >= 40`, or [`Esp32Error::Ipc`] on transport error.
    pub fn set_pin_input_at(&mut self, pin: u8, level: bool, at: SimTime) -> Result<(), Esp32Error> {
        if usize::from(pin) >= GPIO_COUNT {
            return Err(Esp32Error::InvalidPin(pin));
        }
        self.client.set_pin_input(pin, level, at)?;
        Ok(())
    }

    /// Recorded GPIO output edges.
    #[must_use]
    pub fn pin_edges(&self) -> &[PinEdge] {
        &self.pin_edges
    }

    /// Drop the oldest `count` recorded pin edges.
    pub fn drain_pin_edges(&mut self, count: usize) {
        let n = count.min(self.pin_edges.len());
        self.pin_edges.drain(..n);
    }

    /// Raw bytes emitted on UART0.
    #[must_use]
    pub fn uart_bytes(&self) -> &[u8] {
        &self.uart0_tx
    }

    /// Lossy UTF-8 view of UART0 output.
    #[must_use]
    pub fn uart_text(&self) -> String {
        String::from_utf8_lossy(&self.uart0_tx).into_owned()
    }

    /// Peripheral register writes reported by the sidecar.
    #[must_use]
    pub fn peripheral_writes(&self) -> &[PeripheralWrite] {
        &self.peripheral_writes
    }

    /// Gracefully stop the underlying sidecar process.
    ///
    /// # Errors
    ///
    /// Returns [`Esp32Error::Ipc`] if shutdown fails.
    pub fn stop(self) -> Result<(), Esp32Error> {
        self.client.stop()?;
        Ok(())
    }
}
