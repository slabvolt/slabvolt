//! Mapping between QEMU virtual time (nanoseconds) and `slabvolt_core::SimTime` (picoseconds).

use slabvolt_core::SimTime;

use crate::error::IpcError;

/// Number of picoseconds per nanosecond.
pub const NS_TO_PS: u64 = 1_000;

/// Convert a [`SimTime`] (picoseconds) to QEMU virtual clock nanoseconds,
/// truncating sub-nanosecond fractions.
#[must_use]
pub const fn sim_time_to_qemu_ns(t: SimTime) -> u64 {
    t.0 / NS_TO_PS
}

/// Convert QEMU virtual clock nanoseconds to [`SimTime`] (picoseconds),
/// saturating on overflow.
#[must_use]
pub const fn qemu_ns_to_sim_time(ns: u64) -> SimTime {
    SimTime(ns.saturating_mul(NS_TO_PS))
}

/// Tracks the sidecar's monotonic virtual clock in [`SimTime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualClock {
    now: SimTime,
    tick_ps: u64,
}

impl VirtualClock {
    /// Create a clock at `SimTime::ZERO` with the sidecar's reported tick resolution in picoseconds.
    #[must_use]
    pub const fn new(tick_ps: u64) -> Self {
        Self {
            now: SimTime::ZERO,
            tick_ps: if tick_ps == 0 { NS_TO_PS } else { tick_ps },
        }
    }

    /// Current simulated time reported by the sidecar.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// Virtual-clock resolution in picoseconds.
    #[must_use]
    pub const fn tick_ps(&self) -> u64 {
        self.tick_ps
    }

    /// Advance the clock to `target`, rejecting any backwards jump.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Protocol`] if `target < self.now()`.
    pub fn advance_to(&mut self, target: SimTime) -> Result<(), IpcError> {
        if target < self.now {
            return Err(IpcError::Protocol(format!(
                "sidecar clock moved backwards: {} ps -> {} ps",
                self.now.0, target.0
            )));
        }
        self.now = target;
        Ok(())
    }

    /// Reset the clock back to `SimTime::ZERO`.
    pub fn reset(&mut self) {
        self.now = SimTime::ZERO;
    }
}
