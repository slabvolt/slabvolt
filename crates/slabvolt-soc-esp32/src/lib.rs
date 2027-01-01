//! Classic ESP32 (Xtensa LX6) SoC adapter over the out-of-process QEMU sidecar.
//!
//! Couples an external, user-supplied `qemu-system-xtensa` process (via
//! `slabvolt-cpu-qemu-ipc`) to Slabvolt's `slabvolt-core` kernel and `slabvolt-analog`
//! circuit solver without ever linking GPL-2.0 QEMU code.

mod component;
mod engine;
mod firmware;
mod gpio;
mod soc;

pub use engine::{
    Esp32Engine, InputWatch, PinLink, all_pin_codes, decode_input_code, decode_pin_code, initial_input_level,
    input_code, input_watches, pin_code,
};
pub use firmware::{Esp32Image, Esp32ImageKind};
pub use gpio::{GPIO_COUNT, PinEdge, PinOut, R_PULL, U0RXD_PIN, U0TXD_PIN, VIH_FRACTION, VIL_FRACTION, is_input_only};
pub use soc::{Esp32Error, Esp32Soc, PeripheralWrite};

pub use component::{Esp32BoardComponent, MODEL, register, register_all};
