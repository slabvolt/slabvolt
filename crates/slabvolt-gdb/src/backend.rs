//! Simulation backends driven by [`crate::SlabvoltGdbTarget`].

use slabvolt_core::{SimTime, Stop};
use slabvolt_cpu_riscv::{HaltReason, RunExit, StepOutcome};
use slabvolt_engine::Session;
use slabvolt_soc_esp32c3::{DebugStop, Esp32c3, Esp32c3Engine};

use crate::GdbError;

/// Whether a reset leaves the hart halted or ready to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Reset and halt at the entry / reset vector (`monitor reset halt`).
    Halt,
    /// Reset and leave the hart runnable (`monitor reset run`).
    Run,
}

/// Outcome of advancing the target for one simulation quantum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStop {
    /// Quantum completed with the target still running.
    QuantumElapsed,
    /// The hart stopped before executing a software breakpoint at `pc`.
    Breakpoint(u32),
    /// The hart executed `ebreak` at `pc`.
    Ebreak(u32),
    /// The hart halted (explicit halt request).
    Halted,
}

/// Target simulation backend for the GDB stub.
///
/// Implemented for both a standalone [`Esp32c3`] ([`SocBackend`]) and a full
/// mixed-signal [`Session`] ([`SessionBackend`]).
pub trait DebugBackend {
    /// Shared access to the ESP32-C3 SoC.
    fn soc(&self) -> &Esp32c3;

    /// Mutable access to the ESP32-C3 SoC.
    fn soc_mut(&mut self) -> &mut Esp32c3;

    /// Current virtual time of the simulation.
    fn virtual_time(&self) -> SimTime;

    /// Advance the target by a single instruction and synchronize any peer
    /// engines (such as the analog solver) to the resulting virtual instant.
    ///
    /// # Errors
    /// Returns [`GdbError::Sim`] if a peer simulation engine fails.
    fn step_instruction(&mut self) -> Result<StepOutcome, GdbError>;

    /// Run the target for up to `quantum` of virtual time, stopping early on
    /// a breakpoint, `ebreak`, or halt.
    ///
    /// # Errors
    /// Returns [`GdbError::Sim`] if a simulation engine fails.
    fn run_quantum(&mut self, quantum: SimTime) -> Result<RunStop, GdbError>;

    /// Reset the ESP32-C3 and set its run state according to `mode`.
    fn reset(&mut self, mode: ResetMode);

    /// Current simulation speed factor (`0.0` means unbounded / max speed).
    fn speed(&self) -> f64;

    /// Set the simulation speed factor (`0.0` means unbounded / max speed).
    fn set_speed(&mut self, factor: f64);
}

/// Standalone ESP32-C3 debugging backend (no analog circuit).
#[derive(Debug)]
pub struct SocBackend {
    soc: Esp32c3,
    speed: f64,
}

impl SocBackend {
    /// Wrap an [`Esp32c3`] for debugging.
    #[must_use]
    pub fn new(soc: Esp32c3) -> Self {
        Self { soc, speed: 0.0 }
    }

    /// Recover the underlying [`Esp32c3`].
    #[must_use]
    pub fn into_soc(self) -> Esp32c3 {
        self.soc
    }
}

impl DebugBackend for SocBackend {
    fn soc(&self) -> &Esp32c3 {
        &self.soc
    }

    fn soc_mut(&mut self) -> &mut Esp32c3 {
        &mut self.soc
    }

    fn virtual_time(&self) -> SimTime {
        self.soc.hart.local_time()
    }

    fn step_instruction(&mut self) -> Result<StepOutcome, GdbError> {
        self.soc.hart.resume();
        let out = self.soc.step_instruction();
        self.soc.hart.halt();
        Ok(out)
    }

    fn run_quantum(&mut self, quantum: SimTime) -> Result<RunStop, GdbError> {
        self.soc.hart.resume();
        let deadline = self.soc.hart.local_time().saturating_add(quantum);
        match self.soc.run_until(deadline) {
            RunExit::Breakpoint(pc) => {
                self.soc.hart.halt();
                Ok(RunStop::Breakpoint(pc))
            }
            RunExit::Halted(HaltReason::Ebreak { pc }) => Ok(RunStop::Ebreak(pc)),
            RunExit::Halted(HaltReason::Requested) => Ok(RunStop::Halted),
            RunExit::BudgetExhausted
            | RunExit::WaitingForInterrupt
            | RunExit::SyncRequested(_)
            | RunExit::Deferred(_) => Ok(RunStop::QuantumElapsed),
        }
    }

    fn reset(&mut self, mode: ResetMode) {
        self.soc.reset();
        match mode {
            ResetMode::Halt => self.soc.hart.halt(),
            ResetMode::Run => self.soc.hart.resume(),
        }
    }

    fn speed(&self) -> f64 {
        self.speed
    }

    fn set_speed(&mut self, factor: f64) {
        self.speed = factor;
    }
}

/// Full mixed-signal [`Session`] backend: the kernel stops the analog engine
/// at the exact virtual instant of any hart halt or breakpoint.
#[derive(Debug)]
pub struct SessionBackend {
    session: Session,
    refdes: String,
    speed: f64,
}

impl SessionBackend {
    /// Attach to the ESP32-C3 component named `refdes` in `session`.
    ///
    /// # Errors
    /// Returns [`GdbError::UnknownMcu`] if `refdes` is not an [`Esp32c3Engine`]
    /// in `session`.
    pub fn new(session: Session, refdes: &str) -> Result<Self, GdbError> {
        if session.engine_ref::<Esp32c3Engine>(refdes).is_none() {
            return Err(GdbError::UnknownMcu {
                refdes: refdes.to_owned(),
            });
        }
        Ok(Self {
            session,
            refdes: refdes.to_owned(),
            speed: 0.0,
        })
    }

    /// Borrow the underlying [`Session`].
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Mutably borrow the underlying [`Session`].
    #[must_use]
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Recover the underlying [`Session`].
    #[must_use]
    pub fn into_session(self) -> Session {
        self.session
    }

    fn engine(&self) -> &Esp32c3Engine {
        self.session
            .engine_ref::<Esp32c3Engine>(&self.refdes)
            .expect("MCU refdes validated in SessionBackend::new")
    }

    fn engine_mut(&mut self) -> &mut Esp32c3Engine {
        self.session
            .engine_as::<Esp32c3Engine>(&self.refdes)
            .expect("MCU refdes validated in SessionBackend::new")
    }
}

impl DebugBackend for SessionBackend {
    fn soc(&self) -> &Esp32c3 {
        &self.engine().soc
    }

    fn soc_mut(&mut self) -> &mut Esp32c3 {
        &mut self.engine_mut().soc
    }

    fn virtual_time(&self) -> SimTime {
        self.session.now()
    }

    fn step_instruction(&mut self) -> Result<StepOutcome, GdbError> {
        let (out, t_next, events) = {
            let eng = self.engine_mut();
            eng.soc.hart.resume();
            let out = eng.soc.step_instruction();
            eng.soc.hart.halt();
            let t_next = eng.soc.hart.local_time();
            let events = eng.take_unsent_events();
            (out, t_next, events)
        };
        for (at, target, code) in events {
            self.session.kernel().schedule(at, target, code);
        }
        // Advance peer engines (including the analog solver) to `t_next`;
        // the ESP32-C3 engine is already at `t_next` so the kernel skips it.
        let target_rel = SimTime(t_next.0.saturating_sub(self.session.origin().0));
        if target_rel > self.session.now() {
            self.session
                .run_until(target_rel)
                .map_err(|e| GdbError::Sim(e.to_string()))?;
        }
        Ok(out)
    }

    fn run_quantum(&mut self, quantum: SimTime) -> Result<RunStop, GdbError> {
        {
            let eng = self.engine_mut();
            eng.take_debug_stop();
            eng.soc.hart.resume();
        }
        let target = self.session.now().saturating_add(quantum);
        let stop = self
            .session
            .run_until(target)
            .map_err(|e| GdbError::Sim(e.to_string()))?;
        match stop {
            Stop::Requested(_) => {
                let eng = self.engine_mut();
                let reason = match eng.take_debug_stop() {
                    Some(DebugStop::Breakpoint(pc)) => {
                        eng.soc.hart.halt();
                        RunStop::Breakpoint(pc)
                    }
                    Some(DebugStop::Ebreak(pc)) => RunStop::Ebreak(pc),
                    Some(DebugStop::Halted) | None => {
                        eng.soc.hart.halt();
                        RunStop::Halted
                    }
                };
                Ok(reason)
            }
            Stop::Reached(_) | Stop::Breakpoint(_) | Stop::Host(_) => Ok(RunStop::QuantumElapsed),
        }
    }

    fn reset(&mut self, mode: ResetMode) {
        let eng = self.engine_mut();
        eng.take_debug_stop();
        eng.soc.reset();
        match mode {
            ResetMode::Halt => eng.soc.hart.halt(),
            ResetMode::Run => eng.soc.hart.resume(),
        }
    }

    fn speed(&self) -> f64 {
        self.speed
    }

    fn set_speed(&mut self, factor: f64) {
        self.speed = factor;
    }
}
