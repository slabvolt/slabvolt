//! Time travel's memory: a ring of state snapshots taken every snapshot
//! interval and on every warning or error, bounded by the snapshot memory
//! budget (the oldest go first). Log entries link to a snapshot by id
//! ([`super::log::Log::link`]); [`resolve`] turns the console's selected
//! entry into the snapshot the view pins. No egui here; the snapshot type is
//! generic so the ring is testable without the gui feature.

use std::collections::VecDeque;

use super::log::{EntryId, Log};

/// Approximate heap and inline size of a snapshot, for the memory budget.
pub trait Footprint {
    fn footprint(&self) -> usize;

    /// Shared pieces (id, bytes). The ring counts each id once, so
    /// overlapping scope traces in neighbouring snapshots are not billed twice.
    fn shared_parts(&self) -> Vec<(usize, usize)> {
        Vec::new()
    }
}

impl<T: Footprint> Footprint for std::sync::Arc<T> {
    fn footprint(&self) -> usize {
        (**self).footprint()
    }

    fn shared_parts(&self) -> Vec<(usize, usize)> {
        (**self).shared_parts()
    }
}

/// Stable id of a snapshot: never reused, even after it is evicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SnapId(pub u64);

/// One snapshot and when it was taken.
#[derive(Clone, Debug)]
pub struct Stamped<T> {
    pub id: SnapId,
    /// App time (s since start), as log entries use.
    pub at: f64,
    /// Simulated time (s).
    pub sim: f64,
    pub value: T,
    bytes: usize,
}

/// Snapshots, oldest first, within a byte budget.
#[derive(Clone, Debug)]
pub struct SnapshotRing<T> {
    items: VecDeque<Stamped<T>>,
    next: u64,
    budget: usize,
    used: usize,
}

impl<T: Footprint> SnapshotRing<T> {
    /// An empty ring holding at most `budget` bytes (the newest snapshot is
    /// always kept, even when it alone is larger).
    pub fn new(budget: usize) -> Self {
        Self {
            items: VecDeque::new(),
            next: 0,
            budget,
            used: 0,
        }
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Change the budget; a smaller one evicts the oldest at once.
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.evict();
    }

    fn evict(&mut self) {
        while self.items.len() > 1 && self.compute_used() > self.budget {
            self.items.pop_front();
        }
        self.used = self.compute_used();
    }

    fn compute_used(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut n = 0;
        for s in &self.items {
            n += s.bytes;
            for (id, b) in s.value.shared_parts() {
                if seen.insert(id) {
                    n += b;
                }
            }
        }
        n
    }

    /// Whether a periodic snapshot is due at app time `now` for an interval
    /// of `interval` s (always, when there is none yet).
    pub fn due(&self, now: f64, interval: f64) -> bool {
        // Frame timestamps are sums of floating-point seconds; ignore rounding
        // error so a frame exactly one interval later still takes a snapshot.
        const ROUNDING: f64 = 1e-9;
        self.items
            .back()
            .is_none_or(|last| now - last.at + ROUNDING >= interval)
    }

    /// Store a snapshot taken at app time `at` and simulated time `sim`.
    pub fn push(&mut self, at: f64, sim: f64, value: T) -> SnapId {
        let id = SnapId(self.next);
        self.next += 1;
        let bytes = value.footprint().max(1);
        self.items.push_back(Stamped {
            id,
            at,
            sim,
            value,
            bytes,
        });
        self.evict();
        id
    }

    pub fn get(&self, id: SnapId) -> Option<&Stamped<T>> {
        let first = self.items.front()?.id.0;
        let i = usize::try_from(id.0.checked_sub(first)?).ok()?;
        self.items.get(i).filter(|s| s.id == id)
    }

    pub fn latest(&self) -> Option<&Stamped<T>> {
        self.items.back()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Bytes the stored snapshots take (by their footprints).
    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.used
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &Stamped<T>> {
        self.items.iter()
    }

    /// Forget every snapshot (another circuit was loaded); ids keep counting.
    pub fn clear(&mut self) {
        self.items.clear();
        self.used = 0;
    }
}

/// What the view shows: live, or pinned to one entry's snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub entry: EntryId,
    pub snap: SnapId,
}

/// The pin for the console's selected entry: `Ok(None)` with nothing
/// selected (live), or an error naming the entry when its snapshot is gone.
pub fn resolve<T: Footprint>(
    log: &Log,
    ring: &SnapshotRing<T>,
    selected: Option<EntryId>,
) -> Result<Option<Pin>, String> {
    let Some(entry) = selected else {
        return Ok(None);
    };
    let Some(e) = log.get(entry) else {
        return Err(format!("Entry #{} is no longer in the log", entry.0));
    };
    match e.snapshot.filter(|s| ring.get(*s).is_some()) {
        Some(snap) => Ok(Some(Pin { entry, snap })),
        None => Err(format!(
            "No snapshot of entry #{} in memory (older than the snapshot budget keeps)",
            entry.0
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{Footprint, Pin, SnapId, SnapshotRing, resolve};
    use crate::console::log::{Level, Log, Settings, Source};

    /// A test snapshot: a reading and a size in bytes.
    #[derive(Clone, Debug, PartialEq)]
    struct S(f64, usize);

    impl Footprint for S {
        fn footprint(&self) -> usize {
            self.1
        }
    }

    #[test]
    fn the_ring_evicts_the_oldest_beyond_the_budget() {
        let mut ring = SnapshotRing::new(1_000);
        for k in 0..10 {
            ring.push(f64::from(k), f64::from(k) / 1000.0, S(f64::from(k), 300));
        }
        // 3 x 300 B fit in 1000 B.
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.used(), 900);
        assert!(ring.get(SnapId(6)).is_none());
        assert_eq!(ring.get(SnapId(7)).map(|s| s.value.0), Some(7.0));
        assert_eq!(ring.latest().map(|s| (s.id, s.at, s.sim)), Some((SnapId(9), 9.0, 9e-3)));
        // A smaller budget evicts at once; the newest stays even when too big.
        ring.set_budget(100);
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.latest().map(|s| s.id), Some(SnapId(9)));
        // Ids keep counting after a clear.
        ring.clear();
        assert!(ring.is_empty() && ring.used() == 0);
        assert_eq!(ring.push(20.0, 0.0, S(0.0, 10)), SnapId(10));
    }

    #[test]
    fn a_periodic_snapshot_is_due_once_per_interval() {
        let mut ring = SnapshotRing::new(1 << 20);
        assert!(ring.due(0.0, 0.1));
        ring.push(0.0, 0.0, S(0.0, 1));
        assert!(!ring.due(0.05, 0.1));
        assert!(ring.due(0.1, 0.1));
    }

    fn log() -> Log {
        Log::new(Settings {
            capture_level: Level::Trace,
            ..Settings::default()
        })
    }

    #[test]
    fn an_entry_finds_its_linked_snapshot() {
        let mut log = log();
        let mut ring = SnapshotRing::new(1 << 20);
        let a = ring.push(0.0, 0.0, S(1.0, 10));
        let b = ring.push(0.1, 0.1, S(2.0, 10));
        let e1 = log.push(Level::Info, Source::Ui, "Playing", 0.05, None).unwrap();
        let e2 = log
            .push(Level::Warn, Source::Psu, "PSU low for U1", 0.1, Some(0.1))
            .unwrap();
        log.link(e1, a);
        log.link(e2, b);
        // A link is kept: a repeat of the entry does not move it.
        log.link(e2, a);
        assert_eq!(resolve(&log, &ring, Some(e1)), Ok(Some(Pin { entry: e1, snap: a })));
        let pin = resolve(&log, &ring, Some(e2)).unwrap().unwrap();
        assert_eq!(ring.get(pin.snap).map(|s| s.value.0), Some(2.0));
    }

    #[test]
    fn pinning_follows_the_selection_and_reports_what_is_gone() {
        let mut log = log();
        let mut ring = SnapshotRing::new(25);
        let old = ring.push(0.0, 0.0, S(1.0, 10));
        let e = log
            .push(Level::Error, Source::Engine, "Simulation paused", 0.0, None)
            .unwrap();
        log.link(e, old);
        // Nothing selected: live.
        assert_eq!(resolve(&log, &ring, None), Ok(None));
        assert!(resolve(&log, &ring, Some(e)).unwrap().is_some());
        // Its snapshot evicted: an error that names the entry, not a pin.
        ring.push(1.0, 1.0, S(2.0, 10));
        ring.push(2.0, 2.0, S(3.0, 10));
        let err = resolve(&log, &ring, Some(e)).unwrap_err();
        assert!(err.contains(&format!("#{}", e.0)), "{err}");
        // An entry with no link, or cleared from the log.
        let f = log.push(Level::Info, Source::Ui, "Reset", 3.0, None).unwrap();
        assert!(resolve(&log, &ring, Some(f)).is_err());
        log.clear();
        assert!(
            resolve(&log, &ring, Some(f))
                .unwrap_err()
                .contains("no longer in the log")
        );
    }

    #[test]
    fn the_ring_counts_shared_parts_once() {
        #[derive(Clone)]
        struct Shared(usize, Vec<(usize, usize)>);
        impl Footprint for Shared {
            fn footprint(&self) -> usize {
                self.0
            }
            fn shared_parts(&self) -> Vec<(usize, usize)> {
                self.1.clone()
            }
        }
        let mut ring = SnapshotRing::new(10_000);
        ring.push(0.0, 0.0, Shared(10, vec![(1, 1000)]));
        ring.push(1.0, 1.0, Shared(10, vec![(1, 1000), (2, 500)]));
        assert_eq!(ring.used(), 10 + 10 + 1000 + 500);
        ring.set_budget(1_400);
        // The oldest (and its unique 10 + exclusive? chunk 1 is still used by the newest).
        // Budget 1400 < 1520, evict oldest: remaining unique 10 + shared 1000 + 500 = 1510
        // still over 1400 but we always keep the newest.
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.used(), 10 + 1000 + 500);
    }
}
