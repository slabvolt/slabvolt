//! Z80 CPU core (`hg80`, MIT OR Apache-2.0) and digital companion models for
//! the Grant Searle 32K-RAM Z80 breadboard example (#148).

pub mod acia;
pub mod breadboard;
pub mod clock;
pub mod gates;
pub mod hc574;
pub mod memory;
pub mod uart_header;
pub mod z80;

pub use acia::{ACIA_MAX_CLOCK_HZ, ACIA_RW_HOLD_TIME, Mc6850Acia, Mc6850Pins};
pub use breadboard::{Z80Breadboard, Z80BreadboardConfig};
pub use clock::ClockOscillator;
pub use gates::{DigitalInverter, DigitalOrGate, HCT04_TPD, HCT32_TPD};
pub use hc574::{Hc574, Hc574Pins};
pub use memory::{ParallelRom, ParallelRomPins, PowerUpState, Sram, SramPins};
pub use uart_header::{UartHeader, UartHeaderPins, UartHost};
pub use z80::{Z80Cpu, Z80Pins};
