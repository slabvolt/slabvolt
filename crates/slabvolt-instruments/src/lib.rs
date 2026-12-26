//! Oscilloscope, logic analyser, protocol decoders, multimeter, PSU.
//!
//! Engine E5 (#49, RFC 0004): the UI-free measurement service. A [`Signal`]
//! names anything measurable, a [`Probeable`] source (the engine `Session`
//! from E5b) samples it, and the [`MeasurementService`] records watched
//! signals into bounded [`ring::TraceBuf`] rings on a [`SamplePlan`]; [`session`]
//! makes the engine `Session` a [`Probeable`] (E5b).
//! [`stats`] holds the windowed and period-aligned averages, duty/frequency,
//! min/max and RMS. [`profile`] holds the real-world profiles (E5f: Fluke 87V,
//! Rigol DS1054Z and DP832) and the [`profile::LoadElement`]s they add. The serial monitor model lives in [`serial`]; egui panels
//! live in `slabvolt-ui`. E5g adds the [`logic`] analyser (thresholds with hold, edges
//! on its sample clock) and the [`uart`] console decoder; roadmap B5 adds the
//! [`spi`] decoder, channel-based I²C/SPI/UART decoding, CSV table export, and
//! VCD / sigrok `.sr` waveform export in [`export`].

pub mod digital;
pub mod export;
pub mod i2c;
pub mod logic;
pub mod meter;
pub mod profile;
pub mod psu;
pub mod ring;
pub mod scope;
pub mod serial;
pub mod service;
pub mod session;
pub mod signal;
pub mod spi;
pub mod stats;
pub mod uart;

pub use i2c::{I2cDecoder, TimedI2cEvent};
pub use logic::{LogicAnalyser, LogicChannel, LogicInput};
pub use meter::{Averaging, Candidate, MeterError, MeterMode, Multimeter, PartPins, Reading, candidates};
pub use psu::PsuReadout;
pub use ring::{SampleClock, TraceBuf};
pub use scope::{Scope, ScopeTrace};
pub use serial::{Delivery, Dir, Entry, FindHit, SendError, SerialMonitor};
pub use service::{Channel, ChannelId, MeasurementService, ProbeError, Probeable, SamplePlan};
pub use signal::{ParseSignalError, Signal};
pub use spi::{SpiConfig, SpiDecoder, TimedSpiEvent};
pub use uart::{UartConfig, UartDataBits, UartDecoder, UartEvent, UartParity, UartStopBits};
