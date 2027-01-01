//! Replay log: a recording of the host calls that drove a kernel run.
//!
//! A [`Recorder`] wraps a [`Kernel`] and logs every host call (scheduled
//! events, breakpoints, quantum changes and `run_until`) with its outcome,
//! together with the [`RunInputs`] that identify the circuit, firmware,
//! corner and seeds, and a snapshot of the starting state. Replaying the log
//! on a kernel built the same way repeats the calls and checks that every
//! outcome and the final state match the recording.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{EngineError, Kernel, KernelSnapshot, SimTime, SnapshotError, Stop};

/// Format version written into every [`ReplayLog`].
pub const REPLAY_LOG_VERSION: u32 = 1;

/// What identifies a run besides the host calls: the circuit, firmware,
/// process corner and random seeds. Replay refuses a log recorded with
/// different inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInputs {
    /// Circuit identifier (for example a content hash or path).
    pub circuit: String,
    /// Firmware identifier (for example a content hash).
    pub firmware: String,
    /// Process corner name.
    pub corner: String,
    /// Seeds used by the run.
    pub seeds: Vec<u64>,
}

/// A host call on the kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Command {
    /// [`Kernel::schedule`].
    Schedule {
        /// Event time.
        at: SimTime,
        /// Event target.
        target: u32,
        /// Event code.
        code: u32,
    },
    /// [`Kernel::add_breakpoint`].
    AddBreakpoint {
        /// Breakpoint time.
        at: SimTime,
    },
    /// [`Kernel::remove_breakpoint`].
    RemoveBreakpoint {
        /// Breakpoint time.
        at: SimTime,
    },
    /// [`Kernel::set_quantum`].
    SetQuantum {
        /// New quantum.
        quantum: SimTime,
    },
    /// [`Kernel::run_until`].
    RunUntil {
        /// Stop time.
        t_end: SimTime,
    },
}

/// What a host call returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Outcome {
    /// The call has no result (`schedule`, `add_breakpoint`, `set_quantum`).
    Done,
    /// [`Kernel::remove_breakpoint`] result.
    Removed(bool),
    /// [`Kernel::run_until`] returned.
    Stopped(Stop),
    /// [`Kernel::run_until`] failed.
    Failed(EngineError),
}

/// One recorded host call and its outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// The call.
    pub command: Command,
    /// Its outcome.
    pub outcome: Outcome,
}

/// A recorded run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayLog {
    version: u32,
    inputs: RunInputs,
    initial: KernelSnapshot,
    entries: Vec<LogEntry>,
    last: KernelSnapshot,
}

impl ReplayLog {
    /// Format version of this log.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Inputs the run was recorded with.
    #[must_use]
    pub fn inputs(&self) -> &RunInputs {
        &self.inputs
    }

    /// Kernel state before the first recorded call.
    #[must_use]
    pub fn initial(&self) -> &KernelSnapshot {
        &self.initial
    }

    /// Recorded calls in order.
    #[must_use]
    pub fn entries(&self) -> &[LogEntry] {
        &self.entries
    }

    /// Kernel state after the last recorded call (the starting state if
    /// nothing was recorded yet).
    #[must_use]
    pub fn last(&self) -> &KernelSnapshot {
        &self.last
    }

    /// Replay the log on `kernel`, which must be built like the kernel that
    /// was recorded (same engines, in the same order, same starting state),
    /// with the same `inputs`.
    ///
    /// Returns a [`Recorder`] holding the replayed kernel and a new log of
    /// the replay, which equals this log when the run is reproduced.
    ///
    /// # Errors
    ///
    /// * [`ReplayError::UnsupportedVersion`] if the log version is unknown.
    /// * [`ReplayError::InputsMismatch`] if `inputs` differ from the recording.
    /// * [`ReplayError::Snapshot`] if the kernel cannot be snapshotted.
    /// * [`ReplayError::Diverged`] at the first call whose outcome differs,
    ///   or if the kernel did not start in the recorded state (`entry` is
    ///   `None`), or if the final state differs (`entry` is the entry count).
    pub fn replay(&self, kernel: Kernel, inputs: &RunInputs) -> Result<Recorder, ReplayError> {
        if self.version != REPLAY_LOG_VERSION {
            return Err(ReplayError::UnsupportedVersion(self.version));
        }
        if &self.inputs != inputs {
            return Err(ReplayError::InputsMismatch {
                recorded: Box::new(self.inputs.clone()),
                given: Box::new(inputs.clone()),
            });
        }
        let mut rec = Recorder::start(kernel, inputs.clone()).map_err(ReplayError::Snapshot)?;
        if rec.log.initial != self.initial {
            return Err(ReplayError::Diverged {
                entry: None,
                recorded: None,
                replayed: None,
            });
        }
        for (i, entry) in self.entries.iter().enumerate() {
            let outcome = rec.apply(&entry.command);
            if outcome != entry.outcome {
                return Err(ReplayError::Diverged {
                    entry: Some(i),
                    recorded: Some(Box::new(entry.outcome.clone())),
                    replayed: Some(Box::new(outcome)),
                });
            }
        }
        if rec.log.last != self.last {
            return Err(ReplayError::Diverged {
                entry: Some(self.entries.len()),
                recorded: None,
                replayed: None,
            });
        }
        Ok(rec)
    }
}

/// Why a replay failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplayError {
    /// The log was written by a newer or unknown format version.
    UnsupportedVersion(u32),
    /// The replay was given different circuit, firmware, corner or seeds.
    InputsMismatch {
        /// Inputs in the log.
        recorded: Box<RunInputs>,
        /// Inputs given to [`ReplayLog::replay`].
        given: Box<RunInputs>,
    },
    /// The kernel could not be snapshotted (an engine cannot save its state).
    Snapshot(SnapshotError),
    /// The replayed run differs from the recording.
    Diverged {
        /// Index of the differing entry; `None` if the starting state
        /// differed.
        entry: Option<usize>,
        /// Recorded outcome, if the difference is an outcome.
        recorded: Option<Box<Outcome>>,
        /// Replayed outcome, if the difference is an outcome.
        replayed: Option<Box<Outcome>>,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported replay log version {v}"),
            Self::InputsMismatch { .. } => f.write_str("replay inputs differ from the recording"),
            Self::Snapshot(e) => write!(f, "{e}"),
            Self::Diverged { entry: None, .. } => f.write_str("kernel starting state differs from the recording"),
            Self::Diverged {
                entry: Some(i),
                recorded: Some(a),
                replayed: Some(b),
            } => {
                write!(f, "replay diverged at entry {i}: recorded {a:?}, got {b:?}")
            }
            Self::Diverged { entry: Some(i), .. } => write!(f, "replay diverged at entry {i}"),
        }
    }
}

impl std::error::Error for ReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Snapshot(e) => Some(e),
            _ => None,
        }
    }
}

/// A kernel that records its host calls into a [`ReplayLog`].
#[derive(Debug)]
pub struct Recorder {
    kernel: Kernel,
    log: ReplayLog,
}

impl Recorder {
    /// Start recording `kernel`. `inputs` identify the circuit, firmware,
    /// corner and seeds.
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError`] if an engine cannot be snapshotted, because
    /// the log stores the starting state.
    pub fn new(kernel: Kernel, inputs: RunInputs) -> Result<Self, SnapshotError> {
        Self::start(kernel, inputs)
    }

    fn start(kernel: Kernel, inputs: RunInputs) -> Result<Self, SnapshotError> {
        let initial = kernel.snapshot()?;
        Ok(Self {
            kernel,
            log: ReplayLog {
                version: REPLAY_LOG_VERSION,
                inputs,
                initial: initial.clone(),
                entries: Vec::new(),
                last: initial,
            },
        })
    }

    /// The recorded kernel.
    #[must_use]
    pub fn kernel(&self) -> &Kernel {
        &self.kernel
    }

    /// The recorded kernel, for access to its engines. Calls made directly
    /// on it are not logged, and a replay of the log will then diverge.
    pub fn kernel_mut(&mut self) -> &mut Kernel {
        &mut self.kernel
    }

    /// The log recorded so far.
    #[must_use]
    pub fn log(&self) -> &ReplayLog {
        &self.log
    }

    /// Stop recording and return the kernel and its log.
    #[must_use]
    pub fn finish(self) -> (Kernel, ReplayLog) {
        (self.kernel, self.log)
    }

    fn record(&mut self, command: Command, outcome: Outcome) {
        self.log.entries.push(LogEntry { command, outcome });
        // Engines that can be snapshotted at the start stay snapshotable;
        // if one stops providing state, keep the previous snapshot so the
        // replay reports the difference instead of panicking.
        if let Ok(state) = self.kernel.snapshot() {
            self.log.last = state;
        }
    }

    fn apply(&mut self, command: &Command) -> Outcome {
        let outcome = match *command {
            Command::Schedule { at, target, code } => {
                self.kernel.schedule(at, target, code);
                Outcome::Done
            }
            Command::AddBreakpoint { at } => {
                self.kernel.add_breakpoint(at);
                Outcome::Done
            }
            Command::RemoveBreakpoint { at } => Outcome::Removed(self.kernel.remove_breakpoint(at)),
            Command::SetQuantum { quantum } => {
                self.kernel.set_quantum(quantum);
                Outcome::Done
            }
            Command::RunUntil { t_end } => match self.kernel.run_until(t_end) {
                Ok(stop) => Outcome::Stopped(stop),
                Err(e) => Outcome::Failed(e),
            },
        };
        self.record(command.clone(), outcome.clone());
        outcome
    }

    /// [`Kernel::schedule`], recorded.
    pub fn schedule(&mut self, at: SimTime, target: u32, code: u32) {
        self.apply(&Command::Schedule { at, target, code });
    }

    /// [`Kernel::add_breakpoint`], recorded.
    pub fn add_breakpoint(&mut self, at: SimTime) {
        self.apply(&Command::AddBreakpoint { at });
    }

    /// [`Kernel::remove_breakpoint`], recorded.
    pub fn remove_breakpoint(&mut self, at: SimTime) -> bool {
        matches!(self.apply(&Command::RemoveBreakpoint { at }), Outcome::Removed(true))
    }

    /// [`Kernel::set_quantum`], recorded.
    pub fn set_quantum(&mut self, quantum: SimTime) {
        self.apply(&Command::SetQuantum { quantum });
    }

    /// [`Kernel::run_until`], recorded with its result.
    ///
    /// # Errors
    ///
    /// As [`Kernel::run_until`].
    pub fn run_until(&mut self, t_end: SimTime) -> Result<Stop, EngineError> {
        match self.apply(&Command::RunUntil { t_end }) {
            Outcome::Stopped(s) => Ok(s),
            Outcome::Failed(e) => Err(e),
            other => unreachable!("run_until recorded {other:?}"),
        }
    }
}
