//! Event scheduler tests for `slabvolt-digital`.

use slabvolt_core::{Kernel, SimTime};
use slabvolt_digital::{
    DeviceId, DigitalCtx, DigitalDevice, DigitalKernel, DriverId, Logic, NetChange, NetId, WeakPull,
};

struct Inverter {
    a: NetId,
    y_drv: DriverId,
    tpd: SimTime,
}

impl DigitalDevice for Inverter {
    fn name(&self) -> &str {
        "inv"
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        let out = ctx.read(self.a).invert();
        ctx.drive_after(self.y_drv, out, self.tpd);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.a {
            ctx.drive_after(self.y_drv, change.next.invert(), self.tpd);
        }
    }
}

struct OrGate {
    a: NetId,
    b: NetId,
    y_drv: DriverId,
    tpd: SimTime,
}

impl DigitalDevice for OrGate {
    fn name(&self) -> &str {
        "or2"
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        let out = ctx.read(self.a).or(ctx.read(self.b));
        ctx.drive_after(self.y_drv, out, self.tpd);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, _change: NetChange) {
        let out = ctx.read(self.a).or(ctx.read(self.b));
        ctx.drive_after(self.y_drv, out, self.tpd);
    }
}

struct PeriodicToggle {
    drv: DriverId,
    half_period: SimTime,
    state: bool,
}

impl DigitalDevice for PeriodicToggle {
    fn name(&self) -> &str {
        "osc"
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        ctx.drive(self.drv, Logic::Low);
        ctx.schedule_after(self.half_period, 1);
    }

    fn on_net_change(&mut self, _ctx: &mut DigitalCtx<'_>, _change: NetChange) {}

    fn on_timer(&mut self, ctx: &mut DigitalCtx<'_>, _code: u32) {
        self.state = !self.state;
        ctx.drive(self.drv, Logic::from_bool(self.state));
        ctx.schedule_after(self.half_period, 1);
    }
}

#[test]
fn floating_net_is_high_z_and_pull_up_resolves_only_when_undriven() {
    let mut k = DigitalKernel::new();
    let floating = k.add_net("rxd_floating");
    let pulled = k.add_net_with_pull("rxd_pulled", WeakPull::PullUp);
    let drv = k.add_driver(pulled);

    assert_eq!(k.net_value(floating), Logic::HighZ);
    assert_eq!(k.net_value(pulled), Logic::High);

    k.drive_at(drv, Logic::Low, SimTime::from_ns(10));
    k.drive_at(drv, Logic::HighZ, SimTime::from_ns(20));

    k.run_until(SimTime::from_ns(15));
    assert_eq!(k.net_value(pulled), Logic::Low);

    k.run_until(SimTime::from_ns(25));
    assert_eq!(k.net_value(pulled), Logic::High);
    assert_eq!(k.net_value(floating), Logic::HighZ);
}

#[test]
fn cascaded_or_gates_preserve_exact_propagation_delays() {
    let mut k = DigitalKernel::new();
    let iorq = k.add_net("iorq");
    let wr = k.add_net("wr");
    let a7 = k.add_net("a7");
    let mid = k.add_net("iorq_or_wr");
    let clk = k.add_net("latch_clk");

    let d_iorq = k.add_driver(iorq);
    let d_wr = k.add_driver(wr);
    let d_a7 = k.add_driver(a7);
    let d_mid = k.add_driver(mid);
    let d_clk = k.add_driver(clk);

    let tpd = SimTime::from_ns(12);
    let _: DeviceId = k.add_device(
        Box::new(OrGate {
            a: iorq,
            b: wr,
            y_drv: d_mid,
            tpd,
        }),
        &[iorq, wr],
    );
    let _: DeviceId = k.add_device(
        Box::new(OrGate {
            a: mid,
            b: a7,
            y_drv: d_clk,
            tpd,
        }),
        &[mid, a7],
    );

    k.drive_at(d_iorq, Logic::Low, SimTime::ZERO);
    k.drive_at(d_wr, Logic::Low, SimTime::ZERO);
    k.drive_at(d_a7, Logic::Low, SimTime::ZERO);
    k.initialize();
    k.run_until(SimTime::from_ns(50));
    assert_eq!(k.net_value(clk), Logic::Low);

    // /WR rises at t = 100 ns -> mid rises at 112 ns -> latch_clk rises at 124 ns
    k.drive_at(d_wr, Logic::High, SimTime::from_ns(100));
    k.run_until(SimTime::from_ns(110));
    assert_eq!(k.net_value(mid), Logic::Low);
    assert_eq!(k.net_value(clk), Logic::Low);

    k.run_until(SimTime::from_ns(115));
    assert_eq!(k.net_value(mid), Logic::High);
    assert_eq!(k.net_value(clk), Logic::Low);

    k.run_until(SimTime::from_ns(125));
    assert_eq!(k.net_value(clk), Logic::High);
}

#[test]
fn digital_kernel_runs_inside_slabvolt_core_kernel() {
    let mut k = DigitalKernel::new();
    let clk = k.add_net("clk");
    let inv_clk = k.add_net("inv_clk");
    let d_clk = k.add_driver(clk);
    let d_inv = k.add_driver(inv_clk);

    k.add_device(
        Box::new(PeriodicToggle {
            drv: d_clk,
            half_period: SimTime::from_ns(100),
            state: false,
        }),
        &[],
    );
    k.add_device(
        Box::new(Inverter {
            a: clk,
            y_drv: d_inv,
            tpd: SimTime::from_ns(10),
        }),
        &[clk],
    );
    k.initialize();

    let mut core = Kernel::new(SimTime::from_ns(500));
    let id = core.add_engine(Box::new(k));
    core.run_until(SimTime::from_ns(105)).unwrap();
    let dk = core.engine_as::<DigitalKernel>(id).unwrap();
    // At t = 100 ns clk rose to High; inverter delay is 10 ns so at 105 ns inv_clk is still High.
    assert_eq!(dk.net_value(clk), Logic::High);
    assert_eq!(dk.net_value(inv_clk), Logic::High);

    core.run_until(SimTime::from_ns(115)).unwrap();
    let dk = core.engine_as::<DigitalKernel>(id).unwrap();
    assert_eq!(dk.net_value(inv_clk), Logic::Low);
}
