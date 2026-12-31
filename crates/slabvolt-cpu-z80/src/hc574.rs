//! Octal D-type edge-triggered flip-flop with 3-state outputs (`rust:hc574`, SN74HC574N).

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange, NetId};

use crate::memory::{PowerUpState, splitmix64};

/// Pin bundle for [`Hc574`].
#[derive(Debug, Clone, Copy)]
pub struct Hc574Pins {
    /// Rising-edge clock input (`CLK`).
    pub clk: NetId,
    /// Active-low output enable (`/OE`).
    pub oe: NetId,
    /// Data inputs D0..D7 (LSB first).
    pub d: [NetId; 8],
    /// 3-state output drivers Q0..Q7 (LSB first).
    pub q_drv: [DriverId; 8],
}

/// SN74HC574N octal D-type flip-flop with 3-state outputs.
///
/// Powers up according to [`PowerUpState`] — never cleared to zero.
pub struct Hc574 {
    name: String,
    pins: Hc574Pins,
    latched: [Logic; 8],
    t_pd: SimTime,
    t_dis: SimTime,
}

impl Hc574 {
    /// Create a 74HC574 with TI SCLS148 typical 5 V propagation delays (`t_pd = 15 ns`, `t_dis = 15 ns`).
    #[must_use]
    pub fn new(name: impl Into<String>, pins: Hc574Pins, power_up: PowerUpState) -> Self {
        let latched = match power_up {
            PowerUpState::Unknown => [Logic::Unknown; 8],
            PowerUpState::Seeded(seed) => {
                let byte = (splitmix64(seed ^ 0x5740_5740) & 0xFF) as u8;
                std::array::from_fn(|bit| Logic::from_bool((byte >> bit) & 1 != 0))
            }
        };
        Self {
            name: name.into(),
            pins,
            latched,
            t_pd: SimTime::from_ns(15),
            t_dis: SimTime::from_ns(15),
        }
    }

    fn drive_outputs(&self, ctx: &mut DigitalCtx<'_>) {
        if ctx.read(self.pins.oe).is_low() {
            for (bit, &drv) in self.pins.q_drv.iter().enumerate() {
                ctx.drive_after(drv, self.latched[bit], self.t_pd);
            }
        } else {
            ctx.tristate_bus_after(&self.pins.q_drv, self.t_dis);
        }
    }
}

impl DigitalDevice for Hc574 {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        self.drive_outputs(ctx);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.pins.clk && change.is_rising() {
            for (bit, &net) in self.pins.d.iter().enumerate() {
                let v = ctx.read(net);
                self.latched[bit] = match v {
                    Logic::Low | Logic::High => v,
                    Logic::HighZ | Logic::Unknown => Logic::Unknown,
                };
            }
            self.drive_outputs(ctx);
        } else if change.net == self.pins.oe {
            self.drive_outputs(ctx);
        }
    }
}
