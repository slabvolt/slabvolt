//! egui views and instrument panels, enabled by the `gui` feature.

pub mod editor;

#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod wiring;

#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub use wiring::layout;

#[cfg(feature = "gui")]
mod about;
#[cfg(feature = "gui")]
mod adc_pwm;
#[cfg(feature = "gui")]
mod bench;
#[cfg(feature = "gui")]
mod blink;
#[cfg(feature = "gui")]
mod boards;
#[cfg(feature = "gui")]
pub mod brand;
#[cfg(feature = "gui")]
mod breadboard_ui;
#[cfg(feature = "gui")]
mod button;
#[cfg(feature = "gui")]
mod canvas_theme;
#[cfg(feature = "gui")]
mod command_palette;
#[cfg_attr(not(feature = "gui"), allow(dead_code, unused_imports))]
mod console;
#[cfg(feature = "gui")]
mod dc_values;
#[cfg(feature = "gui")]
mod demo;
#[cfg(feature = "gui")]
mod digital_ui;
#[cfg(feature = "gui")]
mod envelope;
pub mod first_run;
#[cfg(feature = "gui")]
mod focus_ring;
#[cfg(feature = "gui")]
mod inspect_card;
#[cfg(feature = "gui")]
mod kind;
#[cfg(feature = "gui")]
mod kit;
#[cfg(feature = "gui")]
mod labels;
#[cfg(feature = "gui")]
mod live;
#[cfg(feature = "gui")]
mod meters;
#[cfg(feature = "gui")]
mod meters_ui;
#[cfg(feature = "gui")]
pub mod motion;
#[cfg(feature = "gui")]
mod ne555;
#[cfg(feature = "gui")]
mod open;
#[cfg(feature = "gui")]
mod pack_symbol;
#[cfg(all(feature = "gui", test))]
mod parity;
#[cfg(feature = "gui")]
#[cfg(feature = "gui")]
pub mod prefs;
#[cfg(feature = "gui")]
mod rom;
#[cfg(feature = "gui")]
mod schematic;
#[cfg(feature = "gui")]
mod serial;
#[cfg(feature = "gui")]
mod session_sim;
#[cfg(all(feature = "gui", test))]
mod shape_dump;
#[cfg(feature = "gui")]
mod signal_flow;
#[cfg(feature = "gui")]
pub mod splash;
#[cfg(all(feature = "gui", test))]
mod stats;
#[cfg(feature = "gui")]
mod status;
#[cfg(feature = "gui")]
mod status_sentence;
#[cfg(feature = "gui")]
mod stress;
#[cfg(feature = "gui")]
mod supply;
#[cfg(feature = "gui")]
pub mod theme;
#[cfg(feature = "gui")]
mod time_travel;
#[cfg(feature = "gui")]
mod trace;
#[cfg(feature = "gui")]
mod wire_flow;
#[cfg(all(feature = "gui", test))]
mod wire_flow_flash;

#[cfg(feature = "gui")]
pub use demo::SlabvoltDemo;
#[cfg(feature = "gui")]
pub use serial::SerialMonitorPanel;

#[cfg(feature = "gui")]
mod scope_export;

mod firmware_picker;
#[cfg(feature = "gui")]
mod transport;
