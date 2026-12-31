//! Digital square-wave clock oscillator (`rust:clock-oscillator`).

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange};

/// Timer code for the next clock half-period toggle.
const TICK_CODE: u32 = 1;

/// CMOS square-wave clock oscillator driving a single digital net.
pub struct ClockOscillator {
    name: String,
    out_drv: DriverId,
    high_ps: u64,
    low_ps: u64,
    state: bool,
}

impl ClockOscillator {
    /// Create a 50% duty-cycle oscillator at `frequency_hz`.
    ///
    /// # Panics
    /// Panics if `frequency_hz` is not finite and positive.
    #[must_use]
    pub fn new(name: impl Into<String>, out_drv: DriverId, frequency_hz: f64) -> Self {
        Self::with_duty(name, out_drv, frequency_hz, 0.5)
    }

    /// Create an oscillator with custom duty cycle (`0.0 < duty < 1.0`).
    ///
    /// # Panics
    /// Panics if `frequency_hz` is not finite and positive, or `duty` is outside `(0, 1)`.
    #[must_use]
    pub fn with_duty(name: impl Into<String>, out_drv: DriverId, frequency_hz: f64, duty: f64) -> Self {
        assert!(
            frequency_hz.is_finite() && frequency_hz > 0.0,
            "oscillator frequency must be positive, got {frequency_hz}"
        );
        assert!(
            duty.is_finite() && duty > 0.0 && duty < 1.0,
            "oscillator duty must be in (0, 1), got {duty}"
        );
        let period_ps = (1e12 / frequency_hz).round().max(2.0) as u64;
        let high_ps = ((period_ps as f64) * duty).round().max(1.0) as u64;
        let low_ps = period_ps.saturating_sub(high_ps).max(1);
        Self {
            name: name.into(),
            out_drv,
            high_ps,
            low_ps,
            state: false,
        }
    }
}

impl DigitalDevice for ClockOscillator {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        self.state = false;
        ctx.drive(self.out_drv, Logic::Low);
        ctx.schedule_after(SimTime(self.low_ps), TICK_CODE);
    }

    fn on_net_change(&mut self, _ctx: &mut DigitalCtx<'_>, _change: NetChange) {}

    fn on_timer(&mut self, ctx: &mut DigitalCtx<'_>, code: u32) {
        if code != TICK_CODE {
            return;
        }
        self.state = !self.state;
        ctx.drive(self.out_drv, Logic::from_bool(self.state));
        let next = if self.state { self.high_ps } else { self.low_ps };
        ctx.schedule_after(SimTime(next), TICK_CODE);
    }
}
