//! Headless live re-simulation debounce and commit coordinator (Editor E5, #168, #158).
//!
//! Settled M0 §7.1 rule:
//! - 150 ms debounce while typing in the Inspector or dragging.
//! - Immediate re-simulation on committed edits (structural edit, Enter/blur,
//!   drag release, undo/redo, New/Open).
//! - View-only changes (group filter, non-connectivity label moves) never re-simulate.
//! - Explicit Pause halts transient stepping and defers re-elaboration until Resume
//!   (or an explicit one-shot DC op check).

use std::time::{Duration, Instant};

/// Debounce delay while typing or dragging (M0 §10 decision #5).
pub const LIVE_SIM_DEBOUNCE: Duration = Duration::from_millis(150);

/// Worker execution mode reported in snapshots (M0 §7.1 #4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SimMode {
    /// Normal transient / DC simulation.
    #[default]
    Normal,
    /// Expensive or stalled circuit fell back to a labelled DC operating point preview.
    Preview {
        /// Plain explanation shown in the status strip.
        reason: String,
    },
}

/// How an editor change should schedule re-simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// Active typing or dragging: debounce by [`LIVE_SIM_DEBOUNCE`].
    Debounced,
    /// Structural edit, Enter/blur, drag release, undo/redo, New/Open: immediate.
    Committed,
    /// View-only change (group filter, etc.): never triggers re-simulation.
    ViewOnly,
}

/// High-level live simulation status for the UI status badge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveSimStatus {
    /// Worker is running and synced with the latest document revision.
    Live,
    /// Waiting for the 150 ms debounce window or worker elaboration.
    Pending,
    /// Explicitly paused by the user.
    Paused,
    /// Worker fell back to a DC operating point preview.
    Preview {
        /// Plain explanation shown in the status strip.
        reason: String,
    },
    /// Solver or netlist build failed with an error naming the component(s)/net(s).
    Error {
        /// Error message from the worker.
        message: String,
    },
}

/// Pure, deterministic state machine coordinating editor document revisions
/// with `LiveSession` worker re-elaboration.
#[derive(Debug, Clone)]
pub struct LiveSimScheduler {
    latest_revision: u64,
    last_dispatched_revision: u64,
    last_synced_revision: u64,
    pending_deadline: Option<Instant>,
    paused: bool,
}

impl LiveSimScheduler {
    /// Create a scheduler already synced to `initial_revision`.
    pub fn new(initial_revision: u64) -> Self {
        Self {
            latest_revision: initial_revision,
            last_dispatched_revision: initial_revision,
            last_synced_revision: initial_revision,
            pending_deadline: None,
            paused: false,
        }
    }

    /// Reset scheduler state (e.g. on New, Open, or demo switch).
    pub fn reset(&mut self, revision: u64) {
        *self = Self::new(revision);
    }

    /// Record a document edit at `revision` with its scheduling `kind`.
    pub fn note_edit(&mut self, revision: u64, kind: EditKind, now: Instant) {
        match kind {
            EditKind::ViewOnly => {
                // Keep revision counters aligned without triggering re-simulation.
                if self.latest_revision == self.last_dispatched_revision {
                    self.latest_revision = revision;
                    self.last_dispatched_revision = revision;
                    self.last_synced_revision = revision;
                }
            }
            EditKind::Debounced => {
                self.latest_revision = revision;
                if self.latest_revision != self.last_dispatched_revision {
                    self.pending_deadline = Some(now + LIVE_SIM_DEBOUNCE);
                }
            }
            EditKind::Committed => {
                self.latest_revision = revision;
                if self.latest_revision != self.last_dispatched_revision {
                    self.pending_deadline = Some(now);
                }
            }
        }
    }

    /// Update the explicit pause state. Resuming with un-dispatched edits
    /// schedules an immediate elaboration.
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        self.paused = paused;
        if !paused && self.latest_revision != self.last_dispatched_revision {
            self.pending_deadline = Some(now);
        }
    }

    /// Whether the user has explicitly paused simulation.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Request a one-shot DC operating point elaboration while paused.
    pub fn request_dc_op(&mut self) -> Option<u64> {
        if self.latest_revision != self.last_dispatched_revision {
            self.last_dispatched_revision = self.latest_revision;
            self.pending_deadline = None;
            Some(self.latest_revision)
        } else {
            Some(self.latest_revision)
        }
    }

    /// Poll whether a `LoadDocument` command should be sent to the worker at `now`.
    pub fn poll_dispatch(&mut self, now: Instant) -> Option<u64> {
        if self.paused {
            return None;
        }
        let deadline = self.pending_deadline?;
        if now >= deadline && self.latest_revision != self.last_dispatched_revision {
            self.last_dispatched_revision = self.latest_revision;
            self.pending_deadline = None;
            Some(self.latest_revision)
        } else {
            None
        }
    }

    /// Time remaining until the next debounce deadline, for `request_repaint_after`.
    pub fn next_wake_in(&self, now: Instant) -> Option<Duration> {
        if self.paused {
            return None;
        }
        let deadline = self.pending_deadline?;
        if self.latest_revision == self.last_dispatched_revision {
            return None;
        }
        Some(deadline.saturating_duration_since(now))
    }

    /// Record that the worker has published a snapshot for `revision`.
    pub fn mark_synced(&mut self, revision: u64) {
        self.last_synced_revision = revision;
    }

    /// True while a newer document revision has not yet been dispatched.
    pub fn has_pending(&self) -> bool {
        self.latest_revision != self.last_dispatched_revision
    }

    /// Compute the user-facing live simulation status badge.
    pub fn status(&self, snap_playing: bool, snap_error: Option<&str>, sim_mode: &SimMode) -> LiveSimStatus {
        if let Some(err) = snap_error {
            return LiveSimStatus::Error {
                message: err.to_owned(),
            };
        }
        if let SimMode::Preview { reason } = sim_mode {
            return LiveSimStatus::Preview { reason: reason.clone() };
        }
        if self.paused || !snap_playing {
            return LiveSimStatus::Paused;
        }
        if self.has_pending() || self.last_synced_revision != self.latest_revision {
            return LiveSimStatus::Pending;
        }
        LiveSimStatus::Live
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounced_edit_waits_150ms_and_coalesces_rapid_edits() {
        let t0 = Instant::now();
        let mut sched = LiveSimScheduler::new(0);

        sched.note_edit(1, EditKind::Debounced, t0);
        assert!(sched.has_pending());
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(50)), None);
        assert_eq!(
            sched.next_wake_in(t0 + Duration::from_millis(50)),
            Some(Duration::from_millis(100))
        );

        sched.note_edit(2, EditKind::Debounced, t0 + Duration::from_millis(100));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(150)), None);
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(249)), None);
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(250)), Some(2));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(300)), None);
    }

    #[test]
    fn committed_edit_dispatches_immediately() {
        let t0 = Instant::now();
        let mut sched = LiveSimScheduler::new(0);
        sched.note_edit(1, EditKind::Debounced, t0);
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(10)), None);

        sched.note_edit(1, EditKind::Committed, t0 + Duration::from_millis(20));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_millis(20)), Some(1));
        assert_eq!(sched.next_wake_in(t0 + Duration::from_millis(20)), None);
    }

    #[test]
    fn view_only_edit_never_dispatches() {
        let t0 = Instant::now();
        let mut sched = LiveSimScheduler::new(5);
        sched.note_edit(6, EditKind::ViewOnly, t0);
        assert!(!sched.has_pending());
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_secs(10)), None);
    }

    #[test]
    fn pause_defers_edits_and_resume_dispatches_latest() {
        let t0 = Instant::now();
        let mut sched = LiveSimScheduler::new(0);
        sched.set_paused(true, t0);
        sched.note_edit(1, EditKind::Committed, t0 + Duration::from_millis(5));
        sched.note_edit(2, EditKind::Committed, t0 + Duration::from_millis(10));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_secs(1)), None);

        assert_eq!(sched.request_dc_op(), Some(2));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_secs(1)), None);

        sched.note_edit(3, EditKind::Debounced, t0 + Duration::from_secs(2));
        sched.set_paused(false, t0 + Duration::from_secs(2));
        assert_eq!(sched.poll_dispatch(t0 + Duration::from_secs(2)), Some(3));
    }

    #[test]
    fn status_reflects_live_pending_paused_preview_and_error() {
        let t0 = Instant::now();
        let mut sched = LiveSimScheduler::new(0);
        assert_eq!(sched.status(true, None, &SimMode::Normal), LiveSimStatus::Live);
        sched.note_edit(1, EditKind::Debounced, t0);
        assert_eq!(sched.status(true, None, &SimMode::Normal), LiveSimStatus::Pending);
        assert_eq!(
            sched.status(false, Some("R1 singular"), &SimMode::Normal),
            LiveSimStatus::Error {
                message: "R1 singular".into()
            }
        );
        assert_eq!(
            sched.status(
                false,
                None,
                &SimMode::Preview {
                    reason: "transient step limit reached".into()
                }
            ),
            LiveSimStatus::Preview {
                reason: "transient step limit reached".into()
            }
        );
        sched.set_paused(true, t0);
        assert_eq!(sched.status(false, None, &SimMode::Normal), LiveSimStatus::Paused);
    }
}
