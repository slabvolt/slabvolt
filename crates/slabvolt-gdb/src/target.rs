//! `gdbstub::target::Target` implementation for Slabvolt's ESP32-C3.

use gdbstub::common::{Pid, Signal};
use gdbstub::outputln;
use gdbstub::target::ext::base::BaseOps;
use gdbstub::target::ext::base::single_register_access::{SingleRegisterAccess, SingleRegisterAccessOps};
use gdbstub::target::ext::base::singlethread::{
    SingleThreadBase, SingleThreadResume, SingleThreadResumeOps, SingleThreadSingleStep, SingleThreadSingleStepOps,
};
use gdbstub::target::ext::breakpoints::{Breakpoints, BreakpointsOps, SwBreakpoint, SwBreakpointOps};
use gdbstub::target::ext::extended_mode::{Args, AttachKind, ExtendedMode, ExtendedModeOps, ShouldTerminate};
use gdbstub::target::ext::monitor_cmd::{ConsoleOutput, MonitorCmd, MonitorCmdOps};
use gdbstub::target::ext::target_description_xml_override::{
    TargetDescriptionXmlOverride, TargetDescriptionXmlOverrideOps,
};
use gdbstub::target::{Target, TargetError, TargetResult};
use gdbstub_arch::riscv::Riscv32;
use gdbstub_arch::riscv::reg::RiscvCoreRegs;
use gdbstub_arch::riscv::reg::id::RiscvRegId;
use slabvolt_cpu_riscv::{AccessKind, Bus, Size};

use crate::arch::{read_csr, write_csr, xml_annex};
use crate::backend::{DebugBackend, ResetMode};

/// Requested execution mode after GDB sends `c` or `s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecMode {
    Continue,
    SingleStep,
}

/// `gdbstub` target wrapping any [`DebugBackend`].
pub struct SlabvoltGdbTarget<'a, B: DebugBackend> {
    backend: &'a mut B,
    exec_mode: ExecMode,
    quantum: slabvolt_core::SimTime,
}

impl<'a, B: DebugBackend> SlabvoltGdbTarget<'a, B> {
    /// Create a GDB target wrapping `backend`.
    ///
    /// Halts the hart immediately so virtual time stays frozen while GDB
    /// inspects the initial state.
    pub fn new(backend: &'a mut B, quantum: slabvolt_core::SimTime) -> Self {
        backend.soc_mut().hart.halt();
        Self {
            backend,
            exec_mode: ExecMode::Continue,
            quantum,
        }
    }

    pub(crate) fn backend(&self) -> &B {
        self.backend
    }

    pub(crate) fn backend_mut(&mut self) -> &mut B {
        self.backend
    }

    pub(crate) fn exec_mode(&self) -> ExecMode {
        self.exec_mode
    }

    pub(crate) fn quantum(&self) -> slabvolt_core::SimTime {
        self.quantum
    }
}

impl<B: DebugBackend> Target for SlabvoltGdbTarget<'_, B> {
    type Arch = Riscv32;
    type Error = crate::GdbError;

    fn base_ops(&mut self) -> BaseOps<'_, Self::Arch, Self::Error> {
        BaseOps::SingleThread(self)
    }

    fn guard_rail_implicit_sw_breakpoints(&self) -> bool {
        true
    }

    fn support_breakpoints(&mut self) -> Option<BreakpointsOps<'_, Self>> {
        Some(self)
    }

    fn support_extended_mode(&mut self) -> Option<ExtendedModeOps<'_, Self>> {
        Some(self)
    }

    fn support_monitor_cmd(&mut self) -> Option<MonitorCmdOps<'_, Self>> {
        Some(self)
    }

    fn support_target_description_xml_override(&mut self) -> Option<TargetDescriptionXmlOverrideOps<'_, Self>> {
        Some(self)
    }
}

impl<B: DebugBackend> SingleThreadBase for SlabvoltGdbTarget<'_, B> {
    fn read_registers(&mut self, regs: &mut RiscvCoreRegs<u32>) -> TargetResult<(), Self> {
        let hart = &self.backend.soc().hart;
        regs.x = *hart.regs();
        regs.pc = hart.pc();
        Ok(())
    }

    fn write_registers(&mut self, regs: &RiscvCoreRegs<u32>) -> TargetResult<(), Self> {
        let hart = &mut self.backend.soc_mut().hart;
        for (i, &val) in regs.x.iter().enumerate() {
            hart.set_reg(i as u8, val);
        }
        hart.set_pc(regs.pc);
        Ok(())
    }

    fn read_addrs(&mut self, start_addr: u32, data: &mut [u8]) -> TargetResult<usize, Self> {
        let bus = &mut self.backend.soc_mut().bus;
        let mut offset = 0usize;
        while offset < data.len() {
            let Some(addr) = u32::try_from(offset).ok().and_then(|o| start_addr.checked_add(o)) else {
                break;
            };
            let remaining = data.len() - offset;
            // Prefer naturally aligned word/half accesses so 32-bit peripheral
            // registers (such as GPIO_OUT_REG) are read atomically.
            let (size, width) = if addr & 3 == 0 && remaining >= 4 {
                (Size::Word, 4)
            } else if addr & 1 == 0 && remaining >= 2 {
                (Size::Half, 2)
            } else {
                (Size::Byte, 1)
            };
            match bus.read(addr, size, AccessKind::Load) {
                Ok(val) => {
                    let bytes = val.to_le_bytes();
                    data[offset..offset + width].copy_from_slice(&bytes[..width]);
                    offset += width;
                }
                Err(_) => {
                    if offset == 0 {
                        let _ = bus.take_sync_request();
                        return Err(TargetError::Errno(14));
                    }
                    break;
                }
            }
        }
        // Clear any peripheral sync flag triggered by debugger inspection.
        let _ = bus.take_sync_request();
        Ok(offset)
    }

    fn write_addrs(&mut self, start_addr: u32, data: &[u8]) -> TargetResult<(), Self> {
        let soc = self.backend.soc_mut();
        let mut offset = 0usize;
        while offset < data.len() {
            let Some(addr) = u32::try_from(offset).ok().and_then(|o| start_addr.checked_add(o)) else {
                let _ = soc.bus.take_sync_request();
                return Err(TargetError::Errno(14));
            };
            let remaining = data.len() - offset;
            let (size, width, val) = if addr & 3 == 0 && remaining >= 4 {
                let mut b = [0u8; 4];
                b.copy_from_slice(&data[offset..offset + 4]);
                (Size::Word, 4, u32::from_le_bytes(b))
            } else if addr & 1 == 0 && remaining >= 2 {
                let mut b = [0u8; 2];
                b.copy_from_slice(&data[offset..offset + 2]);
                (Size::Half, 2, u32::from(u16::from_le_bytes(b)))
            } else {
                (Size::Byte, 1, u32::from(data[offset]))
            };
            if soc.bus.write(addr, size, val, AccessKind::Store).is_err() {
                let _ = soc.bus.take_sync_request();
                return Err(TargetError::Errno(14));
            }
            offset += width;
        }
        let _ = soc.bus.take_sync_request();
        soc.hart.flush_decode_cache();
        Ok(())
    }

    fn support_resume(&mut self) -> Option<SingleThreadResumeOps<'_, Self>> {
        Some(self)
    }

    fn support_single_register_access(&mut self) -> Option<SingleRegisterAccessOps<'_, (), Self>> {
        Some(self)
    }
}

impl<B: DebugBackend> SingleRegisterAccess<()> for SlabvoltGdbTarget<'_, B> {
    fn read_register(&mut self, _tid: (), reg_id: RiscvRegId<u32>, buf: &mut [u8]) -> TargetResult<usize, Self> {
        let soc = self.backend.soc_mut();
        match reg_id {
            RiscvRegId::Gpr(i) if i < 32 => {
                let bytes = soc.hart.reg(i).to_le_bytes();
                if buf.len() < 4 {
                    return Err(TargetError::NonFatal);
                }
                buf[..4].copy_from_slice(&bytes);
                Ok(4)
            }
            RiscvRegId::Pc => {
                let bytes = soc.hart.pc().to_le_bytes();
                if buf.len() < 4 {
                    return Err(TargetError::NonFatal);
                }
                buf[..4].copy_from_slice(&bytes);
                Ok(4)
            }
            RiscvRegId::Csr(csr) => {
                let Some(val) = read_csr(soc, csr) else {
                    return Err(TargetError::NonFatal);
                };
                if buf.len() < 4 {
                    return Err(TargetError::NonFatal);
                }
                buf[..4].copy_from_slice(&val.to_le_bytes());
                Ok(4)
            }
            RiscvRegId::Priv => {
                if buf.is_empty() {
                    return Err(TargetError::NonFatal);
                }
                // ESP32-C3 runs in Machine mode (privilege 3).
                buf[0] = 3;
                Ok(1)
            }
            _ => Err(TargetError::NonFatal),
        }
    }

    fn write_register(&mut self, _tid: (), reg_id: RiscvRegId<u32>, val: &[u8]) -> TargetResult<(), Self> {
        let soc = self.backend.soc_mut();
        match reg_id {
            RiscvRegId::Gpr(i) if i < 32 => {
                let word = u32::from_le_bytes(val.try_into().map_err(|_| TargetError::NonFatal)?);
                soc.hart.set_reg(i, word);
                Ok(())
            }
            RiscvRegId::Pc => {
                let word = u32::from_le_bytes(val.try_into().map_err(|_| TargetError::NonFatal)?);
                soc.hart.set_pc(word);
                Ok(())
            }
            RiscvRegId::Csr(csr) => {
                let word = u32::from_le_bytes(val.try_into().map_err(|_| TargetError::NonFatal)?);
                if write_csr(soc, csr, word) {
                    Ok(())
                } else {
                    Err(TargetError::NonFatal)
                }
            }
            _ => Err(TargetError::NonFatal),
        }
    }
}

impl<B: DebugBackend> SingleThreadResume for SlabvoltGdbTarget<'_, B> {
    fn resume(&mut self, _signal: Option<Signal>) -> Result<(), Self::Error> {
        self.exec_mode = ExecMode::Continue;
        Ok(())
    }

    fn support_single_step(&mut self) -> Option<SingleThreadSingleStepOps<'_, Self>> {
        Some(self)
    }
}

impl<B: DebugBackend> SingleThreadSingleStep for SlabvoltGdbTarget<'_, B> {
    fn step(&mut self, _signal: Option<Signal>) -> Result<(), Self::Error> {
        self.exec_mode = ExecMode::SingleStep;
        Ok(())
    }
}

impl<B: DebugBackend> Breakpoints for SlabvoltGdbTarget<'_, B> {
    fn support_sw_breakpoint(&mut self) -> Option<SwBreakpointOps<'_, Self>> {
        Some(self)
    }
}

impl<B: DebugBackend> SwBreakpoint for SlabvoltGdbTarget<'_, B> {
    fn add_sw_breakpoint(&mut self, addr: u32, _kind: usize) -> TargetResult<bool, Self> {
        self.backend.soc_mut().hart.add_breakpoint(addr);
        Ok(true)
    }

    fn remove_sw_breakpoint(&mut self, addr: u32, _kind: usize) -> TargetResult<bool, Self> {
        Ok(self.backend.soc_mut().hart.remove_breakpoint(addr))
    }
}

impl<B: DebugBackend> ExtendedMode for SlabvoltGdbTarget<'_, B> {
    fn run(&mut self, _filename: Option<&[u8]>, _args: Args<'_, '_>) -> TargetResult<Pid, Self> {
        self.backend.reset(ResetMode::Halt);
        Ok(Pid::new(1).expect("1 is non-zero"))
    }

    fn attach(&mut self, _pid: Pid) -> TargetResult<(), Self> {
        self.backend.soc_mut().hart.halt();
        Ok(())
    }

    fn query_if_attached(&mut self, _pid: Pid) -> TargetResult<AttachKind, Self> {
        Ok(AttachKind::Attach)
    }

    fn kill(&mut self, _pid: Option<Pid>) -> TargetResult<ShouldTerminate, Self> {
        self.backend.soc_mut().hart.halt();
        Ok(ShouldTerminate::Yes)
    }

    fn restart(&mut self) -> Result<(), Self::Error> {
        self.backend.reset(ResetMode::Halt);
        Ok(())
    }
}

impl<B: DebugBackend> TargetDescriptionXmlOverride for SlabvoltGdbTarget<'_, B> {
    fn target_description_xml(
        &self,
        annex: &[u8],
        offset: u64,
        length: usize,
        buf: &mut [u8],
    ) -> TargetResult<usize, Self> {
        let Some(xml) = xml_annex(annex) else {
            return Err(TargetError::Errno(2));
        };
        let start = usize::try_from(offset).unwrap_or(xml.len());
        if start >= xml.len() {
            return Ok(0);
        }
        let n = (xml.len() - start).min(length).min(buf.len());
        buf[..n].copy_from_slice(&xml[start..start + n]);
        Ok(n)
    }
}

impl<B: DebugBackend> MonitorCmd for SlabvoltGdbTarget<'_, B> {
    fn handle_monitor_cmd(&mut self, cmd: &[u8], mut out: ConsoleOutput<'_>) -> Result<(), Self::Error> {
        let text = String::from_utf8_lossy(cmd);
        let tokens: Vec<&str> = text.split_whitespace().collect();
        match tokens.as_slice() {
            [] | ["help"] => {
                outputln!(out, "Slabvolt GDB monitor commands:");
                outputln!(
                    out,
                    "  reset halt | run     Reset the ESP32-C3 and halt (default) or run"
                );
                outputln!(out, "  halt                 Halt the hart at current virtual time");
                outputln!(
                    out,
                    "  speed [<factor>|max] Query or set simulation speed (e.g. 0.1, 1.0, max)"
                );
                outputln!(
                    out,
                    "  time                 Print current virtual time and elapsed cycles"
                );
                outputln!(
                    out,
                    "  info | status        Print PC, hart state, virtual time, clock, breakpoints"
                );
                outputln!(out, "  help                 Show this help");
            }
            ["reset"] | ["reset", "halt"] => {
                self.backend.reset(ResetMode::Halt);
                let pc = self.backend.soc().hart.pc();
                outputln!(out, "Target reset and halted at {pc:#010x}");
            }
            ["reset", "run"] => {
                self.backend.reset(ResetMode::Run);
                let pc = self.backend.soc().hart.pc();
                outputln!(out, "Target reset and ready to run at {pc:#010x}");
            }
            ["halt"] => {
                self.backend.soc_mut().hart.halt();
                let pc = self.backend.soc().hart.pc();
                outputln!(out, "Target halted at {pc:#010x}");
            }
            ["speed"] => {
                let s = self.backend.speed();
                if s <= 0.0 {
                    outputln!(out, "speed: max (unbounded)");
                } else {
                    outputln!(out, "speed: {s}x");
                }
            }
            ["speed", arg] => match *arg {
                "max" | "unbounded" | "0" => {
                    self.backend.set_speed(0.0);
                    outputln!(out, "speed set to max (unbounded)");
                }
                val => match val.parse::<f64>() {
                    Ok(f) if f.is_finite() && f > 0.0 => {
                        self.backend.set_speed(f);
                        outputln!(out, "speed set to {f}x");
                    }
                    _ => {
                        outputln!(out, "error: speed must be a positive number or 'max'");
                    }
                },
            },
            ["time"] => {
                let t = self.backend.virtual_time();
                let cycles = self.backend.soc().hart.elapsed_cycles();
                let us = t.0 as f64 / 1_000_000.0;
                outputln!(out, "time: {} ps ({us:.6} us), cycles={cycles}", t.0);
            }
            ["info"] | ["status"] => {
                let t = self.backend.virtual_time();
                let soc = self.backend.soc();
                let pc = soc.hart.pc();
                let state = soc.hart.state();
                let cycles = soc.hart.elapsed_cycles();
                let bps = soc.hart.breakpoints().count();
                let hz = soc.cpu_hz();
                let speed = self.backend.speed();
                let speed_str = if speed <= 0.0 {
                    "max".to_owned()
                } else {
                    format!("{speed}x")
                };
                outputln!(
                    out,
                    "pc={pc:#010x} state={state:?} time={}ps cycles={cycles} cpu_hz={hz} breakpoints={bps} speed={speed_str}",
                    t.0
                );
            }
            _ => {
                outputln!(out, "unknown monitor command: '{}' (try 'monitor help')", text.trim());
            }
        }
        Ok(())
    }
}
