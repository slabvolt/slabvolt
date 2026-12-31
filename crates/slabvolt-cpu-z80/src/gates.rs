//! Digital glue-logic gates (74HCT04 inverter and 74HCT32 2-input OR gate)
//! with explicit propagation delays so bus hold and cascaded clock paths
//! are faithfully modeled.

use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, NetChange, NetId};

/// Typical 74HCT04 propagation delay at VCC = 5 V, CL = 50 pF (TI SCLS078: ~10 ns typ).
pub const HCT04_TPD: SimTime = SimTime::from_ns(10);

/// Typical 74HCT32 propagation delay at VCC = 5 V, CL = 50 pF (TI SCLS072: ~12 ns typ).
pub const HCT32_TPD: SimTime = SimTime::from_ns(12);

/// Single inverter section (e.g. one gate of a 74HCT04).
pub struct DigitalInverter {
    name: String,
    a: NetId,
    y_drv: DriverId,
    tpd: SimTime,
}

impl DigitalInverter {
    /// Create an inverter with propagation delay `tpd`.
    #[must_use]
    pub fn new(name: impl Into<String>, a: NetId, y_drv: DriverId, tpd: SimTime) -> Self {
        Self {
            name: name.into(),
            a,
            y_drv,
            tpd,
        }
    }
}

impl DigitalDevice for DigitalInverter {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        ctx.drive_after(self.y_drv, ctx.read(self.a).invert(), self.tpd);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.a {
            ctx.drive_after(self.y_drv, change.next.invert(), self.tpd);
        }
    }
}

/// Single 2-input OR gate section (e.g. one gate of a 74HCT32).
pub struct DigitalOrGate {
    name: String,
    a: NetId,
    b: NetId,
    y_drv: DriverId,
    tpd: SimTime,
}

impl DigitalOrGate {
    /// Create a 2-input OR gate with propagation delay `tpd`.
    #[must_use]
    pub fn new(name: impl Into<String>, a: NetId, b: NetId, y_drv: DriverId, tpd: SimTime) -> Self {
        Self {
            name: name.into(),
            a,
            b,
            y_drv,
            tpd,
        }
    }
}

impl DigitalDevice for DigitalOrGate {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        ctx.drive_after(self.y_drv, ctx.read(self.a).or(ctx.read(self.b)), self.tpd);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, _change: NetChange) {
        ctx.drive_after(self.y_drv, ctx.read(self.a).or(ctx.read(self.b)), self.tpd);
    }
}
