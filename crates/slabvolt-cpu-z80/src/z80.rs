//! Pin-level Z80 CPU digital model (`rust:z80`, Z84C0008PEC) backed by [`hg80::Cpu`].
//!
//! Stepped on real `CLK` rising and falling edges inside [`slabvolt_digital::DigitalKernel`].
//! Every opcode fetch, memory read/write, and I/O read/write propagates through the
//! digital address, control, and data nets (and glue logic) with real timing — no
//! shadow memory or faked bus reads.

use hg80::{BusRequest, Cpu, Host};
use slabvolt_core::SimTime;
use slabvolt_digital::{DigitalCtx, DigitalDevice, DriverId, Logic, NetChange, NetId};

/// Z84C0008PEC data hold time after `/WR` rises on memory/I/O writes (PS0178 `t_DH` ~60 ns at 3.6864 MHz).
const DATA_HOLD_AFTER_WR: SimTime = SimTime::from_ns(60);

/// Pin bundle for [`Z80Cpu`] (Z84C0008PEC 40-pin DIP).
#[derive(Debug, Clone, Copy)]
pub struct Z80Pins {
    /// System clock input (`CLK`).
    pub clk: NetId,
    /// Active-low reset input (`/RESET`).
    pub reset: NetId,
    /// Active-low maskable interrupt input (`/INT`).
    pub int: NetId,
    /// Active-low non-maskable interrupt input (`/NMI`).
    pub nmi: NetId,
    /// Active-low wait input (`/WAIT`).
    pub wait: NetId,
    /// Address bus drivers A0..A15 (LSB first).
    pub a_drv: [DriverId; 16],
    /// Bidirectional data bus nets D0..D7 (LSB first).
    pub d: [NetId; 8],
    /// Bidirectional data bus drivers D0..D7 (LSB first).
    pub d_drv: [DriverId; 8],
    /// Active-low machine cycle 1 output driver (`/M1`).
    pub m1_drv: DriverId,
    /// Active-low memory request output driver (`/MREQ`).
    pub mreq_drv: DriverId,
    /// Active-low I/O request output driver (`/IORQ`).
    pub iorq_drv: DriverId,
    /// Active-low read strobe output driver (`/RD`).
    pub rd_drv: DriverId,
    /// Active-low write strobe output driver (`/WR`).
    pub wr_drv: DriverId,
    /// Active-low refresh output driver (`/RFSH`).
    pub rfsh_drv: DriverId,
    /// Active-low halt output driver (`/HALT`).
    pub halt_drv: DriverId,
}

/// Minimal host used to probe the opening [`BusRequest`] of the next machine cycle.
struct ProbeHost {
    request: Option<BusRequest>,
}

impl Host for ProbeHost {
    fn read(&mut self, _address: u16, _at: u32) -> u8 {
        0x00
    }
    fn write(&mut self, _address: u16, _value: u8, _at: u32) {}
    fn input(&mut self, _port: u16, _at: u32) -> u8 {
        0x00
    }
    fn output(&mut self, _port: u16, _value: u8, _at: u32) {}
    fn bus_edge(&mut self, request: &BusRequest) {
        if self.request.is_none() {
            self.request = Some(*request);
        }
    }
}

/// Host used to commit a completed machine cycle with the actual byte sampled from `D0..D7`.
struct CommitHost {
    read_byte: u8,
}

impl Host for CommitHost {
    fn read(&mut self, _address: u16, _at: u32) -> u8 {
        self.read_byte
    }
    fn fetch(&mut self, _address: u16, _at: u32) -> u8 {
        self.read_byte
    }
    fn write(&mut self, _address: u16, _value: u8, _at: u32) {}
    fn input(&mut self, _port: u16, _at: u32) -> u8 {
        self.read_byte
    }
    fn output(&mut self, _port: u16, _value: u8, _at: u32) {}
}

#[derive(Debug, Clone, Copy)]
struct ActiveCycle {
    request: BusRequest,
    t_state: u32,
    total_t_states: u32,
    committed: bool,
}

/// Z84C0008PEC CMOS Z80 CPU digital device.
pub struct Z80Cpu {
    name: String,
    pins: Z80Pins,
    cpu: Cpu,
    cycle: Option<ActiveCycle>,
    in_reset: bool,
    warned_unknown_bus: bool,
}

impl Z80Cpu {
    /// Create a new Z80 CPU starting in reset.
    #[must_use]
    pub fn new(name: impl Into<String>, pins: Z80Pins) -> Self {
        let mut cpu = Cpu::new();
        cpu.reset();
        Self {
            name: name.into(),
            pins,
            cpu,
            cycle: None,
            in_reset: true,
            warned_unknown_bus: false,
        }
    }

    fn drive_idle_pins(&self, ctx: &mut DigitalCtx<'_>) {
        ctx.drive(self.pins.m1_drv, Logic::High);
        ctx.drive(self.pins.mreq_drv, Logic::High);
        ctx.drive(self.pins.iorq_drv, Logic::High);
        ctx.drive(self.pins.rd_drv, Logic::High);
        ctx.drive(self.pins.wr_drv, Logic::High);
        ctx.drive(self.pins.rfsh_drv, Logic::High);
        ctx.drive(self.pins.halt_drv, Logic::from_bool(!self.cpu.is_halted()));
        ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
    }

    fn sample_data_bus(&mut self, ctx: &mut DigitalCtx<'_>) -> u8 {
        match ctx.read_byte(&self.pins.d) {
            Some(b) => b,
            None => {
                if !self.warned_unknown_bus {
                    self.warned_unknown_bus = true;
                    ctx.warn("Z80 sampled HighZ/Unknown on data bus D0..D7");
                }
                0xFF
            }
        }
    }

    fn on_clk_rising(&mut self, ctx: &mut DigitalCtx<'_>) {
        if ctx.read(self.pins.reset).is_low() {
            if !self.in_reset {
                self.cpu.reset();
                self.cycle = None;
                self.in_reset = true;
            }
            self.drive_idle_pins(ctx);
            return;
        }
        self.in_reset = false;
        self.cpu.set_interrupt_requested(ctx.read(self.pins.int).is_low());

        if self.cycle.is_none() {
            // Probe next machine cycle without mutating real CPU state.
            let mut probe_cpu = self.cpu.clone();
            let mut probe = ProbeHost { request: None };
            let total = probe_cpu.run_cycle(&mut probe).max(1);
            let req = probe.request.unwrap_or(BusRequest::Internal {
                address: self.cpu.registers().pc,
            });
            self.cycle = Some(ActiveCycle {
                request: req,
                t_state: 1,
                total_t_states: total,
                committed: false,
            });
            // T1 rising: present address bus and /M1.
            match req {
                BusRequest::OpcodeFetch { address } => {
                    ctx.drive_bus_after(&self.pins.a_drv, address, SimTime::ZERO);
                    ctx.drive(self.pins.m1_drv, Logic::Low);
                    ctx.drive(self.pins.rfsh_drv, Logic::High);
                    ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
                }
                BusRequest::MemoryRead { address }
                | BusRequest::MemoryWrite { address, .. }
                | BusRequest::Internal { address }
                | BusRequest::Refresh { address } => {
                    ctx.drive_bus_after(&self.pins.a_drv, address, SimTime::ZERO);
                    ctx.drive(self.pins.m1_drv, Logic::High);
                    ctx.drive(self.pins.rfsh_drv, Logic::High);
                }
                BusRequest::PortRead { port } | BusRequest::PortWrite { port, .. } => {
                    ctx.drive_bus_after(&self.pins.a_drv, port, SimTime::ZERO);
                    ctx.drive(self.pins.m1_drv, Logic::High);
                    ctx.drive(self.pins.rfsh_drv, Logic::High);
                }
                BusRequest::InterruptAcknowledge { address } => {
                    ctx.drive_bus_after(&self.pins.a_drv, address, SimTime::ZERO);
                    ctx.drive(self.pins.m1_drv, Logic::Low);
                    ctx.drive(self.pins.rfsh_drv, Logic::High);
                }
                _ => {}
            }
            return;
        }

        let mut cyc = self.cycle.expect("checked Some");
        cyc.t_state += 1;
        match (cyc.request, cyc.t_state) {
            (BusRequest::OpcodeFetch { .. }, 3) => {
                // T3 rising: Z80 samples opcode on D0..D7, deasserts /MREQ, /RD, /M1, asserts /RFSH.
                let byte = self.sample_data_bus(ctx);
                ctx.drive(self.pins.mreq_drv, Logic::High);
                ctx.drive(self.pins.rd_drv, Logic::High);
                ctx.drive(self.pins.m1_drv, Logic::High);
                ctx.drive(self.pins.rfsh_drv, Logic::Low);
                let mut commit = CommitHost { read_byte: byte };
                self.cpu.run_cycle(&mut commit);
                cyc.committed = true;
                ctx.drive(self.pins.halt_drv, Logic::from_bool(!self.cpu.is_halted()));
            }
            (BusRequest::PortRead { .. }, 2) => {
                // T2 rising: assert /IORQ and /RD.
                ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
                ctx.drive(self.pins.iorq_drv, Logic::Low);
                ctx.drive(self.pins.rd_drv, Logic::Low);
            }
            (BusRequest::PortWrite { value, .. }, 2) => {
                // T2 rising: assert /IORQ and /WR with data already on D0..D7.
                ctx.drive_byte_after(&self.pins.d_drv, value, SimTime::ZERO);
                ctx.drive(self.pins.iorq_drv, Logic::Low);
                ctx.drive(self.pins.wr_drv, Logic::Low);
            }
            _ => {}
        }
        self.cycle = Some(cyc);
    }

    fn on_clk_falling(&mut self, ctx: &mut DigitalCtx<'_>) {
        if self.in_reset {
            return;
        }
        let Some(mut cyc) = self.cycle else {
            return;
        };
        match (cyc.request, cyc.t_state) {
            (BusRequest::OpcodeFetch { .. } | BusRequest::MemoryRead { .. }, 1) => {
                // T1 falling: assert /MREQ and /RD.
                ctx.tristate_bus_after(&self.pins.d_drv, SimTime::ZERO);
                ctx.drive(self.pins.mreq_drv, Logic::Low);
                ctx.drive(self.pins.rd_drv, Logic::Low);
            }
            (BusRequest::MemoryWrite { value, .. }, 1) => {
                // T1 falling: assert /MREQ and drive D0..D7.
                ctx.drive(self.pins.mreq_drv, Logic::Low);
                ctx.drive_byte_after(&self.pins.d_drv, value, SimTime::ZERO);
            }
            (BusRequest::MemoryWrite { .. }, 2) => {
                // T2 falling: assert /WR.
                ctx.drive(self.pins.wr_drv, Logic::Low);
            }
            (BusRequest::PortWrite { value, .. }, 1) => {
                // T1 falling: drive D0..D7 ahead of T2 /IORQ and /WR.
                ctx.drive_byte_after(&self.pins.d_drv, value, SimTime::ZERO);
            }
            (BusRequest::MemoryRead { .. }, t) if t >= cyc.total_t_states => {
                // Final falling edge: sample D0..D7 and deassert /MREQ, /RD.
                let byte = self.sample_data_bus(ctx);
                ctx.drive(self.pins.mreq_drv, Logic::High);
                ctx.drive(self.pins.rd_drv, Logic::High);
                let mut commit = CommitHost { read_byte: byte };
                self.cpu.run_cycle(&mut commit);
                cyc.committed = true;
            }
            (BusRequest::MemoryWrite { .. }, t) if t >= cyc.total_t_states => {
                // Final falling edge: deassert /WR and /MREQ, hold data for t_DH.
                ctx.drive(self.pins.wr_drv, Logic::High);
                ctx.drive(self.pins.mreq_drv, Logic::High);
                ctx.tristate_bus_after(&self.pins.d_drv, DATA_HOLD_AFTER_WR);
                let mut commit = CommitHost { read_byte: 0 };
                self.cpu.run_cycle(&mut commit);
                cyc.committed = true;
            }
            (BusRequest::PortRead { .. }, t) if t >= cyc.total_t_states => {
                // Final falling edge: sample D0..D7 and deassert /IORQ, /RD.
                let byte = self.sample_data_bus(ctx);
                ctx.drive(self.pins.iorq_drv, Logic::High);
                ctx.drive(self.pins.rd_drv, Logic::High);
                let mut commit = CommitHost { read_byte: byte };
                self.cpu.run_cycle(&mut commit);
                cyc.committed = true;
            }
            (BusRequest::PortWrite { .. }, t) if t >= cyc.total_t_states => {
                // Final falling edge: deassert /IORQ and /WR together, hold data for t_DH.
                ctx.drive(self.pins.iorq_drv, Logic::High);
                ctx.drive(self.pins.wr_drv, Logic::High);
                ctx.tristate_bus_after(&self.pins.d_drv, DATA_HOLD_AFTER_WR);
                let mut commit = CommitHost { read_byte: 0 };
                self.cpu.run_cycle(&mut commit);
                cyc.committed = true;
            }
            _ => {}
        }

        // Honour active-low /WAIT on T2 falling (insert one wait T-state).
        if cyc.t_state == 2 && ctx.read(self.pins.wait).is_low() {
            cyc.total_t_states += 1;
        }

        if cyc.t_state >= cyc.total_t_states {
            if !cyc.committed {
                let mut commit = CommitHost { read_byte: 0xFF };
                self.cpu.run_cycle(&mut commit);
            }
            ctx.drive(self.pins.rfsh_drv, Logic::High);
            ctx.drive(self.pins.halt_drv, Logic::from_bool(!self.cpu.is_halted()));
            self.cycle = None;
        } else {
            self.cycle = Some(cyc);
        }
    }
}

impl DigitalDevice for Z80Cpu {
    fn name(&self) -> &str {
        &self.name
    }

    fn init(&mut self, ctx: &mut DigitalCtx<'_>) {
        self.drive_idle_pins(ctx);
    }

    fn on_net_change(&mut self, ctx: &mut DigitalCtx<'_>, change: NetChange) {
        if change.net == self.pins.nmi && change.is_falling() {
            self.cpu.request_nmi();
        }
        if change.net == self.pins.clk {
            if change.is_rising() {
                self.on_clk_rising(ctx);
            } else if change.is_falling() {
                self.on_clk_falling(ctx);
            }
        }
    }
}
