//! Shared scope-trace storage for time travel: each trace is stored once
//! as append-only chunks, and a snapshot keeps a view (overlapping
//! snapshots share the chunks in the overlap). The ring counts each
//! unique chunk once, so the snapshot budget holds far more history than
//! a full copy of every trace in every snapshot.

use std::collections::HashMap;
use std::sync::Arc;

/// Points in one immutable chunk of a trace.
const CHUNK: usize = 256;

/// A snapshot's view of one trace: a run of shared chunks, possibly
/// skipping a prefix of the first and a suffix of the last.
#[derive(Clone, Debug, Default)]
pub struct TraceSeg {
    chunks: Vec<Arc<[(f64, f64)]>>,
    first_skip: usize,
    /// Number of points used in the last chunk (`0` when empty).
    last_take: usize,
}

impl TraceSeg {
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub fn len(&self) -> usize {
        if self.chunks.is_empty() {
            return 0;
        }
        if self.chunks.len() == 1 {
            return self.last_take.saturating_sub(self.first_skip);
        }
        let mid: usize = self.chunks[1..self.chunks.len() - 1].iter().map(|c| c.len()).sum();
        self.chunks[0].len().saturating_sub(self.first_skip) + mid + self.last_take
    }

    pub fn materialize(&self) -> Vec<(f64, f64)> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.len());
        for (i, ch) in self.chunks.iter().enumerate() {
            let start = if i == 0 { self.first_skip } else { 0 };
            let end = if i + 1 == self.chunks.len() {
                self.last_take
            } else {
                ch.len()
            };
            if start < end && end <= ch.len() {
                out.extend_from_slice(&ch[start..end]);
            }
        }
        out
    }

    /// Unique chunk pointer and its heap bytes, for the snapshot budget.
    pub fn shared_parts(&self) -> Vec<(usize, usize)> {
        self.chunks
            .iter()
            .map(|c| {
                (
                    c.as_ptr() as usize,
                    c.len() * size_of::<(f64, f64)>() + size_of::<Arc<[(f64, f64)]>>(),
                )
            })
            .collect()
    }
}

/// Append-only store for one signal. Old snapshots hold [`TraceSeg`]s whose
/// `Arc`s keep evicted prefix chunks alive (a pinned view stays complete).
#[derive(Clone, Debug, Default)]
pub struct TraceLog {
    chunks: Vec<Arc<[(f64, f64)]>>,
    tail: Vec<(f64, f64)>,
    last_t: Option<f64>,
}

impl TraceLog {
    fn first_t(&self) -> Option<f64> {
        self.chunks
            .first()
            .and_then(|c| c.first())
            .or_else(|| self.tail.first())
            .map(|p| p.0)
    }

    fn flush_tail(&mut self) {
        if self.tail.is_empty() {
            return;
        }
        let chunk: Arc<[(f64, f64)]> = std::mem::take(&mut self.tail).into();
        self.chunks.push(chunk);
    }

    fn rewind_if_needed(&mut self, live: &[(f64, f64)]) {
        let Some(&(t_last, _)) = live.last() else {
            return;
        };
        let Some(held) = self.last_t else {
            return;
        };
        if t_last + 1e-9 < held && (self.first_t().is_some_and(|t0| live[0].0 + 1e-9 < t0) || live[0].0 + 1e-9 < held) {
            // A reset or a new run: leave existing Arcs to the segs that
            // hold them, and start a fresh log.
            self.chunks.clear();
            self.tail.clear();
            self.last_t = None;
        }
    }

    /// Remember any new points from `live` and return a view of that window.
    pub fn capture(&mut self, live: &[(f64, f64)]) -> TraceSeg {
        if live.is_empty() {
            return TraceSeg::default();
        }
        self.rewind_if_needed(live);
        // The archive only needs the current window. Older snapshots and
        // pinned views keep their own Arcs to the chunks dropped here.
        let t0 = live[0].0;
        let stale = self
            .chunks
            .iter()
            .take_while(|ch| ch.last().is_none_or(|&(t, _)| t + 1e-15 < t0))
            .count();
        self.chunks.drain(..stale);
        for &(t, v) in live {
            if self.last_t.is_some_and(|lt| t <= lt + 1e-15) {
                continue;
            }
            self.tail.push((t, v));
            self.last_t = Some(t);
            if self.tail.len() >= CHUNK {
                self.flush_tail();
            }
        }
        self.segment(live[0].0, live[live.len() - 1].0)
    }

    fn segment(&self, t0: f64, t1: f64) -> TraceSeg {
        // Include the tail as a temporary chunk so the view can reach now.
        let mut chunks = self.chunks.clone();
        if !self.tail.is_empty() {
            let tail: Arc<[(f64, f64)]> = self.tail.clone().into();
            chunks.push(tail);
        }
        if chunks.is_empty() {
            return TraceSeg::default();
        }
        let mut first_ci = 0;
        let mut first_skip = 0;
        let mut last_ci = chunks.len() - 1;
        let mut last_take = chunks[last_ci].len();
        let mut found_start = false;
        for (ci, ch) in chunks.iter().enumerate() {
            for (i, &(t, _)) in ch.iter().enumerate() {
                if !found_start && t + 1e-15 >= t0 {
                    first_ci = ci;
                    first_skip = i;
                    found_start = true;
                }
                if t <= t1 + 1e-15 {
                    last_ci = ci;
                    last_take = i + 1;
                }
            }
        }
        if !found_start {
            return TraceSeg::default();
        }
        let chunks: Vec<_> = chunks[first_ci..=last_ci].to_vec();
        if chunks.len() == 1 {
            last_take = last_take.saturating_sub(first_skip);
            // first_skip still applies; last_take is end index into this chunk
            last_take += first_skip;
        }
        TraceSeg {
            chunks,
            first_skip,
            last_take,
        }
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.tail.clear();
        self.last_t = None;
    }
}

/// All traces in a demo: the LED current scope and each file-scope channel.
#[derive(Clone, Debug, Default)]
pub struct TraceArchive {
    led: TraceLog,
    files: HashMap<String, TraceLog>,
}

impl TraceArchive {
    pub fn capture_led(&mut self, pts: &[(f64, f64)]) -> TraceSeg {
        self.led.capture(pts)
    }

    #[cfg(feature = "gui")]
    pub fn capture_file_scopes(
        &mut self,
        traces: &crate::session_sim::ScopeTraces,
    ) -> Vec<(String, Vec<(String, TraceSeg)>)> {
        traces
            .iter()
            .map(|(name, chans)| {
                let segs = chans
                    .iter()
                    .map(|(ch, pts)| {
                        let key = format!("{name}\u{1f}{ch}");
                        let seg = self.files.entry(key).or_default().capture(pts);
                        (ch.clone(), seg)
                    })
                    .collect();
                (name.clone(), segs)
            })
            .collect()
    }

    pub fn clear(&mut self) {
        self.led.clear();
        self.files.clear();
    }
}

#[cfg(feature = "gui")]
pub fn materialize_file_scopes(segs: &[(String, Vec<(String, TraceSeg)>)]) -> crate::session_sim::ScopeTraces {
    segs.iter()
        .map(|(name, chans)| {
            (
                name.clone(),
                chans.iter().map(|(ch, seg)| (ch.clone(), seg.materialize())).collect(),
            )
        })
        .collect()
}

pub fn file_scope_parts(segs: &[(String, Vec<(String, TraceSeg)>)]) -> Vec<(usize, usize)> {
    segs.iter()
        .flat_map(|(_, chans)| chans.iter().flat_map(|(_, s)| s.shared_parts()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{CHUNK, TraceLog};

    fn window(start: usize, n: usize, step: f64) -> Vec<(f64, f64)> {
        (0..n)
            .map(|i| {
                let k = start + i;
                (k as f64 * step, k as f64 * 0.01)
            })
            .collect()
    }

    fn unique_bytes(segs: &[&super::TraceSeg]) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut n = 0;
        for s in segs {
            for (id, b) in s.shared_parts() {
                if seen.insert(id) {
                    n += b;
                }
            }
        }
        n
    }

    #[test]
    fn a_captured_window_round_trips() {
        let mut log = TraceLog::default();
        let pts = window(0, 1_000, 50e-6);
        let seg = log.capture(&pts);
        assert_eq!(seg.materialize(), pts);
        assert_eq!(seg.len(), pts.len());
    }

    #[test]
    fn overlapping_windows_share_chunks_and_keep_only_new_points() {
        let mut log = TraceLog::default();
        let n = CHUNK * 4; // 1024
        let shift = CHUNK * 3; // 768 new, 256 overlap
        let a = window(0, n, 50e-6);
        let b = window(shift, n, 50e-6);
        let s1 = log.capture(&a);
        let s2 = log.capture(&b);
        assert_eq!(s1.materialize(), a);
        assert_eq!(s2.materialize(), b);
        let one = unique_bytes(&[&s1]);
        let two = unique_bytes(&[&s1, &s2]);
        let naive = (a.len() + b.len()) * size_of::<(f64, f64)>();
        assert!(two < naive, "shared {two} should be less than two full copies {naive}");
        // The second window adds about `shift` points, not a whole copy.
        let added = two.saturating_sub(one);
        let new_pts = shift * size_of::<(f64, f64)>();
        assert!(
            added < new_pts + 2 * CHUNK * size_of::<(f64, f64)>(),
            "added {added} bytes, expected about {new_pts} plus a chunk or two"
        );
    }

    #[test]
    fn old_chunks_are_kept_only_by_the_snapshots_that_use_them() {
        let mut log = TraceLog::default();
        let first = window(0, CHUNK * 4, 50e-6);
        let pinned = log.capture(&first);
        for k in 1..=100 {
            let live = window(k * CHUNK, CHUNK * 4, 50e-6);
            let seg = log.capture(&live);
            assert_eq!(seg.materialize(), live, "window {k}");
            assert!(
                log.chunks.len() <= 5,
                "archive holds {} chunks at window {k}",
                log.chunks.len()
            );
        }
        assert_eq!(pinned.materialize(), first, "pinned view lost its trace");
    }

    #[test]
    fn a_reset_starts_a_new_run_without_rewriting_the_old_view() {
        let mut log = TraceLog::default();
        let a = window(10_000, 400, 50e-6);
        let s1 = log.capture(&a);
        let b = window(0, 400, 50e-6);
        let s2 = log.capture(&b);
        assert_eq!(s1.materialize(), a);
        assert_eq!(s2.materialize(), b);
    }
}
