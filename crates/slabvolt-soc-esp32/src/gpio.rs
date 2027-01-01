//! Classic ESP32 (Xtensa LX6) GPIO electrical pad model and pin constants.
//!
//! Classic ESP32 provides 40 GPIO pads (`GPIO0` to `GPIO39`). Pads `GPIO34` to
//! `GPIO39` are input-only; `GPIO6` to `GPIO11` are normally reserved for the
//! module's internal SPI flash. Default UART0 pins are `GPIO1` (TX) and `GPIO3` (RX).

use slabvolt_core::SimTime;
#[cfg(not(target_arch = "wasm32"))]
use slabvolt_cpu_qemu_ipc::PinState;

/// Total number of GPIO pads on the classic ESP32 (`GPIO0`..=`GPIO39`).
pub const GPIO_COUNT: usize = 40;

/// Default UART0 TX pad on the classic ESP32 (`GPIO1`).
pub const U0TXD_PIN: u8 = 1;

/// Default UART0 RX pad on the classic ESP32 (`GPIO3`).
pub const U0RXD_PIN: u8 = 3;

/// Weak pull-up and pull-down resistance (Ω): datasheet typical `R_PU`/`R_PD`.
pub const R_PULL: f64 = 45_000.0;

/// Input high threshold as a fraction of VDD (datasheet `V_IH` minimum).
pub const VIH_FRACTION: f64 = 0.75;

/// Input low threshold as a fraction of VDD (datasheet `V_IL` maximum).
pub const VIL_FRACTION: f64 = 0.25;

/// Returns `true` if `pin` is one of the classic ESP32's input-only pads (`GPIO34`..=`GPIO39`).
#[must_use]
pub const fn is_input_only(pin: u8) -> bool {
    matches!(pin, 34..=39)
}

/// Electrical output stage and weak pulls of an ESP32 GPIO pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PinOut {
    /// `Some(level)` when driving, `None` when high-impedance.
    pub level: Option<bool>,
    /// IO MUX drive strength `FUN_DRV` (0..=3: roughly 5, 10, 20, 40 mA).
    pub strength: u8,
    /// Weak pull-up enabled (`FUN_WPU`).
    pub pull_up: bool,
    /// Weak pull-down enabled (`FUN_WPD`).
    pub pull_down: bool,
}

impl PinOut {
    /// High-impedance pad with no weak pulls.
    #[must_use]
    pub const fn hi_z() -> Self {
        Self {
            level: None,
            strength: 2,
            pull_up: false,
            pull_down: false,
        }
    }

    /// Thevenin equivalent `(volts, ohms)` for `slabvolt_analog::devices::PinDriver`.
    #[must_use]
    pub fn thevenin(self, vdd: f64) -> (f64, f64) {
        let driver = self.level.map(|l| {
            (
                if l { vdd } else { 0.0 },
                120.0 / f64::from(1u32 << self.strength.min(3)),
            )
        });
        let sources = [
            driver,
            self.pull_up.then_some((vdd, R_PULL)),
            self.pull_down.then_some((0.0, R_PULL)),
        ];
        let mut g_sum = 0.0;
        let mut i_sum = 0.0;
        for (v, r) in sources.into_iter().flatten() {
            let g = 1.0 / r;
            g_sum += g;
            i_sum += v * g;
        }
        if g_sum == 0.0 {
            (0.0, 1e9)
        } else {
            (i_sum / g_sum, 1.0 / g_sum)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl From<PinState> for PinOut {
    fn from(s: PinState) -> Self {
        Self {
            level: s.level,
            strength: s.strength & 3,
            pull_up: s.pull_up,
            pull_down: s.pull_down,
        }
    }
}

/// A timestamped GPIO output transition produced by the emulated ESP32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinEdge {
    /// Exact simulated time of the transition.
    pub at: SimTime,
    /// GPIO pad number (`0..40`).
    pub pin: u8,
    /// New electrical pad state.
    pub out: PinOut,
}
