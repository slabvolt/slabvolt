//! Classic ESP32 (Xtensa LX6) native Rust SoC and optional out-of-process QEMU sidecar adapter.
//!
//! Runs classic ESP32 firmware natively in Rust (including `wasm32-unknown-unknown`) on
//! [`slabvolt_cpu_xtensa::XtensaHart`]. On native hosts, the out-of-process QEMU sidecar
//! adapter ([`Esp32Soc`] / [`Esp32Engine`]) remains available for explicit opt-in use without
//! ever linking GPL-2.0 QEMU code.

pub mod bus;
mod component;
mod engine;
mod firmware;
mod gpio;
pub mod map;
mod native_soc;
pub mod periph;
mod soc;

pub use bus::Esp32Bus;
pub use component::{Esp32BoardComponent, MODEL, register, register_all};
#[cfg(not(target_arch = "wasm32"))]
pub use engine::Esp32Engine;
pub use engine::{
    InputWatch, PinLink, all_pin_codes, decode_input_code, decode_pin_code, initial_input_level, input_code,
    input_watches, pin_code,
};
pub use firmware::{Esp32Image, Esp32ImageKind, LoadSegment};
pub use gpio::{GPIO_COUNT, PinEdge, PinOut, R_PULL, U0RXD_PIN, U0TXD_PIN, VIH_FRACTION, VIL_FRACTION, is_input_only};
pub use native_soc::{Esp32NativeEngine, Esp32NativeSoc};
pub use slabvolt_soc_esp32c3::UartByte;
#[cfg(not(target_arch = "wasm32"))]
pub use soc::Esp32Soc;
pub use soc::{Esp32Error, PeripheralWrite};
