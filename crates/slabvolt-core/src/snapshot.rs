//! Snapshots of scheduler and kernel state.
//!
//! A [`SchedulerSnapshot`] holds the clock, the sequence counter and the
//! queued events. A [`KernelSnapshot`] adds the kernel's own time, quantum,
//! breakpoints and counters, plus the state of every engine (through
//! [`Engine::snapshot_state`]). Both serialize with serde, so a stopped run
//! can be saved, loaded and continued.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::engine::Kernel;
use crate::{Event, Scheduler, SimTime};

/// Why a snapshot could not be taken or restored.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SnapshotError {
    /// An engine does not implement [`crate::Engine::snapshot_state`].
    EngineNotSnapshotable {
        /// Engine name.
        engine: String,
    },
    /// The snapshot was taken with different engines (count or names, in
    /// registration order).
    EngineMismatch {
        /// Engine names in the snapshot.
        snapshot: Vec<String>,
        /// Engine names in the kernel.
        kernel: Vec<String>,
    },
    /// An engine rejected its saved state.
    EngineRejected {
        /// Engine name.
        engine: String,
        /// The engine's message.
        message: String,
    },
    /// The snapshot breaks a scheduler or kernel invariant.
    Inconsistent(String),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EngineNotSnapshotable { engine } => write!(f, "engine {engine} cannot be snapshotted"),
            Self::EngineMismatch { snapshot, kernel } => write!(
                f,
                "snapshot engines {snapshot:?} do not match kernel engines {kernel:?}"
            ),
            Self::EngineRejected { engine, message } => {
                write!(f, "engine {engine} rejected its saved state: {message}")
            }
            Self::Inconsistent(why) => write!(f, "inconsistent snapshot: {why}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Saved [`Scheduler`] state. Pending events are stored in firing order, so
/// equal schedulers give equal bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerSnapshot {
    /// Scheduler clock.
    pub now: SimTime,
    /// Last sequence number handed out.
    pub seq: u64,
    /// Pending events in firing order (time, then insertion sequence).
    pub events: Vec<Event>,
}

/// Checks the invariants a scheduler keeps: sequence numbers are unique and
/// within `1..=seq`, and no pending event lies before `now`.
fn validate_scheduler(s: &SchedulerSnapshot) -> Result<(), SnapshotError> {
    let mut seqs = BTreeSet::new();
    for e in &s.events {
        if e.seq == 0 || e.seq > s.seq {
            return Err(SnapshotError::Inconsistent(format!(
                "event sequence {} outside 1..={}",
                e.seq, s.seq
            )));
        }
        if !seqs.insert(e.seq) {
            return Err(SnapshotError::Inconsistent(format!(
                "duplicate event sequence {}",
                e.seq
            )));
        }
        if e.at < s.now {
            return Err(SnapshotError::Inconsistent(format!(
                "event at {} ps is before scheduler time {} ps",
                e.at.0, s.now.0
            )));
        }
    }
    Ok(())
}

impl Scheduler {
    /// Save the clock, sequence counter and queued events.
    #[must_use]
    pub fn snapshot(&self) -> SchedulerSnapshot {
        let mut events: Vec<Event> = self.queue.iter().map(|Reverse(e)| e.clone()).collect();
        events.sort();
        SchedulerSnapshot {
            now: self.now,
            seq: self.seq,
            events,
        }
    }

    /// Replace the scheduler's state with `snapshot`.
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError::Inconsistent`] if the snapshot could not have
    /// come from a scheduler. The scheduler is left unchanged in that case.
    pub fn restore(&mut self, snapshot: &SchedulerSnapshot) -> Result<(), SnapshotError> {
        validate_scheduler(snapshot)?;
        self.now = snapshot.now;
        self.seq = snapshot.seq;
        self.queue = snapshot.events.iter().cloned().map(Reverse).collect::<BinaryHeap<_>>();
        Ok(())
    }
}

/// Saved state of one engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSnapshot {
    /// Engine name, checked on restore.
    pub name: String,
    /// Engine-defined state from [`crate::Engine::snapshot_state`].
    pub state: Vec<u8>,
}

/// Saved [`Kernel`] state, including its engines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelSnapshot {
    /// Scheduler state (clock, sequence counter, queued events, including
    /// events addressed to [`crate::HOST`]).
    pub scheduler: SchedulerSnapshot,
    /// Kernel time.
    pub now: SimTime,
    /// Longest time slice.
    pub quantum: SimTime,
    /// Breakpoints not yet reached, in time order.
    pub breakpoints: Vec<SimTime>,
    /// Counters.
    pub stats: crate::KernelStats,
    /// Engine states in registration order.
    pub engines: Vec<EngineSnapshot>,
}

impl Kernel {
    /// Save the kernel, scheduler and engine state.
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError::EngineNotSnapshotable`] if an engine does not
    /// implement [`crate::Engine::snapshot_state`].
    pub fn snapshot(&self) -> Result<KernelSnapshot, SnapshotError> {
        let mut engines = Vec::with_capacity(self.engines.len());
        for e in &self.engines {
            let state = e.snapshot_state().ok_or_else(|| SnapshotError::EngineNotSnapshotable {
                engine: e.name().to_owned(),
            })?;
            engines.push(EngineSnapshot {
                name: e.name().to_owned(),
                state,
            });
        }
        Ok(KernelSnapshot {
            scheduler: self.sched.snapshot(),
            now: self.now,
            quantum: self.quantum,
            breakpoints: self.breakpoints.iter().copied().collect(),
            stats: self.stats,
            engines,
        })
    }

    /// Restore a snapshot taken from a kernel with the same engines, in the
    /// same order. Engines are matched by name.
    ///
    /// # Errors
    ///
    /// Returns an error if the snapshot is inconsistent, its engines differ,
    /// an engine cannot be snapshotted (needed to roll back), or an engine
    /// rejects its state. A failed restore leaves the kernel unchanged.
    pub fn restore(&mut self, snapshot: &KernelSnapshot) -> Result<(), SnapshotError> {
        validate_scheduler(&snapshot.scheduler)?;
        if snapshot.quantum.0 == 0 {
            return Err(SnapshotError::Inconsistent("quantum is zero".to_owned()));
        }
        let names: Vec<String> = self.engines.iter().map(|e| e.name().to_owned()).collect();
        let saved: Vec<String> = snapshot.engines.iter().map(|e| e.name.clone()).collect();
        if names != saved {
            return Err(SnapshotError::EngineMismatch {
                snapshot: saved,
                kernel: names,
            });
        }
        // Save the current engine states first, so a rejected state can be
        // rolled back and a failed restore leaves the kernel unchanged.
        let mut before = Vec::with_capacity(self.engines.len());
        for e in &self.engines {
            let state = e.snapshot_state().ok_or_else(|| SnapshotError::EngineNotSnapshotable {
                engine: e.name().to_owned(),
            })?;
            before.push(state);
        }
        for (i, (engine, saved)) in self.engines.iter_mut().zip(&snapshot.engines).enumerate() {
            if let Err(message) = engine.restore_state(&saved.state) {
                for (engine, state) in self.engines.iter_mut().zip(&before).take(i + 1) {
                    // Best effort: the saved state came from this engine.
                    let _ = engine.restore_state(state);
                }
                return Err(SnapshotError::EngineRejected {
                    engine: saved.name.clone(),
                    message,
                });
            }
        }
        self.sched.restore(&snapshot.scheduler)?;
        self.now = snapshot.now;
        self.quantum = snapshot.quantum;
        self.breakpoints = snapshot.breakpoints.iter().copied().collect();
        self.stats = snapshot.stats;
        Ok(())
    }
}
