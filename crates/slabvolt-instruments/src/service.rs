//! The measurement service (RFC 0004): watched signals sampled from a
//! [`Probeable`] source on a [`SamplePlan`] into bounded rings.
//!
//! The run loop owns time: after each engine step it calls
//! [`MeasurementService::on_step`], saying whether an exact event (an LEDC
//! edge today) was hit. A sample is recorded when the grid is due, or on the
//! event when the plan asks for events. Every channel is sampled at the same
//! instant, or none is (a failed probe records nothing).

use crate::ring::{
    EVENT_HEADROOM, SAMPLE_STEP, SampleClock, TRACE_WINDOW, TraceBuf, checked_event_headroom, retention_window,
    sample_step_for_window,
};
use crate::signal::Signal;

/// Why a signal could not be sampled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    /// The net, component, pin or reading is not in the circuit.
    #[error("`{0}` is not in this circuit")]
    Unresolved(Signal),
    /// The signal has no analog value (for example a digital pin state read as a number).
    #[error("`{0}` has no analog value")]
    NotAnalog(Signal),
}

/// A running circuit the service can sample. The engine `Session` implements
/// it from E5b; tests use a fake.
pub trait Probeable {
    /// Simulation time since the circuit started (seconds).
    fn now_secs(&self) -> f64;
    /// The value of `signal` at [`Self::now_secs`] (V, A or the reading's unit).
    fn sample(&mut self, signal: &Signal) -> Result<f64, ProbeError>;
    /// The voltage of the net `refdes.pin` is on (V), what a digital input
    /// such as a logic analyser channel sees. Sources without pins say
    /// [`ProbeError::Unresolved`].
    fn pin_volts(&mut self, refdes: &str, pin: &str) -> Result<f64, ProbeError> {
        Err(ProbeError::Unresolved(Signal::Digital {
            refdes: refdes.into(),
            pin: pin.into(),
        }))
    }
}

/// When the service records samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SamplePlan {
    /// A fixed grid with this spacing (seconds).
    Every(f64),
    /// The grid, plus every exact event instant the run loop reports.
    EveryAndEvents(f64),
}

impl SamplePlan {
    /// The grid spacing (seconds).
    pub fn step(self) -> f64 {
        match self {
            Self::Every(s) | Self::EveryAndEvents(s) => s,
        }
    }
}

impl Default for SamplePlan {
    /// Today's desktop scope: the 50 µs grid plus exact events.
    fn default() -> Self {
        Self::EveryAndEvents(SAMPLE_STEP)
    }
}

/// Handle to a watched signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId(usize);

/// One watched signal and its samples.
#[derive(Debug, Clone)]
pub struct Channel {
    /// What is sampled.
    pub signal: Signal,
    /// Recorded `(t, value)` samples.
    pub ring: TraceBuf,
}

/// Samples watched signals into bounded rings.
#[derive(Debug, Clone)]
pub struct MeasurementService {
    plan: SamplePlan,
    clock: SampleClock,
    channels: Vec<Option<Channel>>,
    event_headroom: usize,
}

impl MeasurementService {
    /// An empty service whose grid starts at `t = 0`.
    pub fn new(plan: SamplePlan) -> Self {
        Self::with_event_headroom(plan, EVENT_HEADROOM)
    }

    /// [`Self::new`] with a custom event-sample capacity multiplier
    /// ([`EVENT_HEADROOM`] by default; see [`checked_event_headroom`]).
    pub fn with_event_headroom(plan: SamplePlan, event_headroom: usize) -> Self {
        Self {
            plan,
            clock: SampleClock::new(0.0, plan.step()),
            channels: Vec::new(),
            event_headroom: checked_event_headroom(event_headroom).unwrap_or(EVENT_HEADROOM),
        }
    }

    /// The sampling plan.
    pub fn plan(&self) -> SamplePlan {
        self.plan
    }

    /// Watch `signal`, keeping `window` seconds of samples at the plan's step.
    /// Watching a signal that is already watched returns the same channel.
    pub fn watch(&mut self, signal: Signal, window: f64) -> ChannelId {
        if let Some((id, _)) = self.channels().find(|(_, c)| c.signal == signal) {
            return id;
        }
        self.channels.push(Some(Channel {
            signal,
            ring: TraceBuf::with_headroom(window, self.clock.step(), self.ring_headroom()),
        }));
        ChannelId(self.channels.len() - 1)
    }

    /// Ring capacity multiplier: event samples land between grid samples.
    fn ring_headroom(&self) -> usize {
        match self.plan {
            SamplePlan::Every(_) => 1,
            SamplePlan::EveryAndEvents(_) => self.event_headroom,
        }
    }

    /// Event-sample capacity multiplier used by [`SamplePlan::EveryAndEvents`] rings.
    pub fn event_headroom(&self) -> usize {
        self.event_headroom
    }

    /// Resize every event-sampled ring for a new multiplier.
    pub fn set_event_headroom(&mut self, event_headroom: usize) {
        let event_headroom = checked_event_headroom(event_headroom).unwrap_or(EVENT_HEADROOM);
        self.event_headroom = event_headroom;
        if !matches!(self.plan, SamplePlan::EveryAndEvents(_)) {
            return;
        }
        for c in self.channels.iter_mut().flatten() {
            c.ring.set_headroom(event_headroom);
        }
    }

    /// Signals whose rings no longer reach the left edge of the visible plot ending at `now`.
    pub fn dropping_visible(&self, now: f64) -> impl Iterator<Item = &crate::signal::Signal> + '_ {
        self.channels()
            .filter_map(move |(_, c)| c.ring.drops_visible_history(now).then_some(&c.signal))
    }

    /// Watch `signal` with the default scope retention ([`TRACE_WINDOW`]).
    pub fn watch_default(&mut self, signal: Signal) -> ChannelId {
        self.watch(signal, TRACE_WINDOW)
    }

    /// Stop watching a channel; its id is not reused.
    pub fn unwatch(&mut self, id: ChannelId) {
        if let Some(c) = self.channels.get_mut(id.0) {
            *c = None;
        }
    }

    /// The channel for `id`, if it is still watched.
    pub fn channel(&self, id: ChannelId) -> Option<&Channel> {
        self.channels.get(id.0).and_then(Option::as_ref)
    }

    /// Watched channels in watch order.
    pub fn channels(&self) -> impl Iterator<Item = (ChannelId, &Channel)> + '_ {
        self.channels
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.as_ref().map(|c| (ChannelId(i), c)))
    }

    /// Record one sample on every channel now, whatever the grid says (the
    /// caller keeps its own sample clock). Every channel or none.
    pub fn record<P: Probeable + ?Sized>(&mut self, src: &mut P) -> Result<(), ProbeError> {
        let now = src.now_secs();
        let mut values = Vec::with_capacity(self.channels.len());
        for c in self.channels.iter().flatten() {
            values.push(src.sample(&c.signal)?);
        }
        for (c, v) in self.channels.iter_mut().flatten().zip(values) {
            c.ring.push(now, v);
        }
        Ok(())
    }

    /// Re-size every ring for a visible plot span (as
    /// [`TraceBuf::set_visible_window`]) and move the grid to the new step.
    pub fn set_visible_window(&mut self, visible: f64, now: f64) {
        for c in self.channels.iter_mut().flatten() {
            c.ring.set_visible_window(visible);
        }
        let step = sample_step_for_window(visible, retention_window(visible));
        self.clock.set_step(step, now);
    }

    /// Spacing of the sample grid (seconds).
    pub fn grid_step(&self) -> f64 {
        self.clock.step()
    }

    /// Time of the next grid sample (seconds), for run loops that step to it.
    pub fn next_due(&self) -> f64 {
        self.clock.next()
    }

    /// Whether the grid is due at `now`; if so, advance it (the run loop
    /// then calls [`Self::record`]). Same rule as [`SampleClock::take`].
    pub fn take_due(&mut self, now: f64) -> bool {
        self.clock.take(now)
    }

    /// Call after each engine step. Records one sample on every channel when
    /// the grid is due, or when `event_hit` and the plan samples events.
    /// Returns whether a sample was recorded.
    pub fn on_step<P: Probeable + ?Sized>(&mut self, src: &mut P, event_hit: bool) -> Result<bool, ProbeError> {
        let now = src.now_secs();
        let grid = self.clock.take(now);
        let event = event_hit && matches!(self.plan, SamplePlan::EveryAndEvents(_));
        if !(grid || event) {
            return Ok(false);
        }
        self.record(src)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E5d: the service's grid is the run loop's `SampleClock`, sample for
    /// sample, including after a zoom (`set_visible_window`).
    #[test]
    fn the_grid_matches_a_sample_clock_through_zoom() {
        use crate::ring::{TraceBuf, retention_window, sample_step_for_window};
        let mut svc = MeasurementService::new(SamplePlan::default());
        let mut clock = SampleClock::new(0.0, SAMPLE_STEP);
        let mut ring = TraceBuf::default_scope();
        let mut t = 0.0;
        for k in 0..20_000 {
            if k == 7_000 || k == 13_000 {
                let visible = if k == 7_000 { 2e-3 } else { 50e-3 };
                svc.set_visible_window(visible, t);
                ring.set_visible_window(visible);
                clock.set_step(ring.sample_step(), t);
                assert_eq!(
                    ring.sample_step(),
                    sample_step_for_window(visible, retention_window(visible))
                );
            }
            assert_eq!(svc.next_due(), clock.next(), "at {t}");
            assert_eq!(svc.take_due(t), clock.take(t), "at {t}");
            t += 7.3e-6;
        }
    }
    use std::collections::BTreeMap;

    /// A fake circuit: fixed values per signal at a settable time.
    struct Fake {
        t: f64,
        values: BTreeMap<Signal, f64>,
    }

    impl Probeable for Fake {
        fn now_secs(&self) -> f64 {
            self.t
        }
        fn sample(&mut self, signal: &Signal) -> Result<f64, ProbeError> {
            self.values
                .get(signal)
                .copied()
                .ok_or_else(|| ProbeError::Unresolved(signal.clone()))
        }
    }

    fn sig(s: &str) -> Signal {
        s.parse().expect("signal")
    }

    fn fake() -> Fake {
        let mut values = BTreeMap::new();
        values.insert(sig("i(R1)"), 4e-3);
        values.insert(sig("v(vdd)"), 3.3);
        Fake { t: 0.0, values }
    }

    #[test]
    fn samples_every_channel_on_the_grid_only() {
        let mut svc = MeasurementService::new(SamplePlan::Every(50e-6));
        let i = svc.watch_default(sig("i(R1)"));
        let v = svc.watch_default(sig("v(vdd)"));
        let mut src = fake();
        // t = 0 is on the grid.
        assert!(svc.on_step(&mut src, false).unwrap());
        // 10 µs later: not due, and events are not sampled by this plan.
        src.t = 10e-6;
        assert!(!svc.on_step(&mut src, true).unwrap());
        src.t = 50e-6;
        assert!(svc.on_step(&mut src, false).unwrap());
        let ci = svc.channel(i).unwrap();
        assert_eq!(ci.ring.to_vec(), vec![(0.0, 4e-3), (50e-6, 4e-3)]);
        assert_eq!(svc.channel(v).unwrap().ring.to_vec(), vec![(0.0, 3.3), (50e-6, 3.3)]);
    }

    #[test]
    fn events_are_sampled_when_the_plan_asks() {
        let mut svc = MeasurementService::new(SamplePlan::EveryAndEvents(50e-6));
        let i = svc.watch_default(sig("i(R1)"));
        let mut src = fake();
        assert!(svc.on_step(&mut src, false).unwrap());
        src.t = 12e-6;
        assert!(!svc.on_step(&mut src, false).unwrap());
        assert!(svc.on_step(&mut src, true).unwrap());
        assert_eq!(svc.channel(i).unwrap().ring.len(), 2);
    }

    #[test]
    fn grid_matches_the_desktop_sample_clock() {
        // Same decisions as `SampleClock` on the same times (what SessionSim does today).
        let mut svc = MeasurementService::new(SamplePlan::Every(SAMPLE_STEP));
        svc.watch_default(sig("v(vdd)"));
        let mut clock = SampleClock::new(0.0, SAMPLE_STEP);
        let mut src = fake();
        for k in 0..2000 {
            src.t = k as f64 * 7.3e-6;
            assert_eq!(
                svc.on_step(&mut src, false).unwrap(),
                clock.take(src.t),
                "t = {}",
                src.t
            );
        }
    }

    #[test]
    fn watching_twice_shares_a_channel_and_unwatch_drops_it() {
        let mut svc = MeasurementService::new(SamplePlan::default());
        assert_eq!(svc.plan(), SamplePlan::EveryAndEvents(SAMPLE_STEP));
        let a = svc.watch_default(sig("v(vdd)"));
        let b = svc.watch(sig("v( vdd )"), 1.0);
        assert_eq!(a, b);
        let c = svc.watch_default(sig("i(R1)"));
        assert_ne!(a, c);
        svc.unwatch(a);
        assert!(svc.channel(a).is_none());
        assert_eq!(svc.channels().map(|(id, _)| id).collect::<Vec<_>>(), vec![c]);
        // A new watch gets a fresh id.
        let d = svc.watch_default(sig("v(vdd)"));
        assert_ne!(d, a);
    }

    #[test]
    fn retention_follows_the_requested_window() {
        let mut svc = MeasurementService::new(SamplePlan::Every(1e-3));
        let id = svc.watch(sig("v(vdd)"), 0.010);
        let mut src = fake();
        for k in 0..100 {
            src.t = k as f64 * 1e-3;
            svc.on_step(&mut src, false).unwrap();
        }
        let ring = &svc.channel(id).unwrap().ring;
        let pts = ring.to_vec();
        assert!(pts.first().unwrap().0 >= 0.099 - 0.010 - 1e-12, "{pts:?}");
        assert_eq!(pts.last().unwrap().0, 0.099);
    }

    #[test]
    fn record_samples_now_regardless_of_the_grid() {
        let mut svc = MeasurementService::new(SamplePlan::Every(1.0));
        let i = svc.watch_default(sig("i(R1)"));
        let mut src = fake();
        src.t = 3e-6;
        svc.record(&mut src).unwrap();
        src.t = 4e-6;
        svc.record(&mut src).unwrap();
        assert_eq!(svc.channel(i).unwrap().ring.to_vec(), vec![(3e-6, 4e-3), (4e-6, 4e-3)]);
        svc.watch_default(sig("v(nowhere)"));
        assert!(svc.record(&mut src).is_err());
        assert_eq!(svc.channel(i).unwrap().ring.len(), 2);
    }

    #[test]
    fn set_visible_window_resizes_every_ring_like_trace_buf() {
        let mut svc = MeasurementService::new(SamplePlan::default());
        let a = svc.watch_default(sig("i(R1)"));
        let b = svc.watch_default(sig("v(vdd)"));
        let mut want = TraceBuf::with_headroom(TRACE_WINDOW, SAMPLE_STEP, EVENT_HEADROOM);
        want.set_visible_window(1e-3);
        svc.set_visible_window(1e-3, 0.0);
        for id in [a, b] {
            let ring = &svc.channel(id).unwrap().ring;
            assert_eq!(ring.sample_step(), want.sample_step());
            assert_eq!(ring.window(), want.window());
            assert_eq!(ring.capacity(), want.capacity());
        }
        // The grid follows the finer step.
        let mut src = fake();
        src.t = want.sample_step();
        assert!(svc.on_step(&mut src, false).unwrap());
    }

    /// Event samples (every PWM edge, here 5 kHz) between the grid samples
    /// must not evict history that is still inside the retention window.
    #[test]
    fn event_samples_do_not_evict_the_visible_window() {
        let mut svc = MeasurementService::new(SamplePlan::default());
        let id = svc.watch_default(sig("i(R1)"));
        let mut src = fake();
        let visible = crate::ring::DEFAULT_VISIBLE_WINDOW;
        let end = 0.3;
        let mut k = 0u32;
        loop {
            let t = f64::from(k) * 50e-6;
            if t >= end {
                break;
            }
            src.t = t;
            svc.on_step(&mut src, false).unwrap();
            if k.is_multiple_of(2) {
                // A 5 kHz PWM: an edge every 100 us, 7 us off the grid.
                src.t = t + 7e-6;
                svc.record(&mut src).unwrap();
            }
            k += 1;
        }
        let ring = &svc.channel(id).unwrap().ring;
        let first = ring.to_vec()[0].0;
        let last = ring.last().unwrap().0;
        assert!(first <= last - visible, "ring starts {first}, last {last}");
        assert!(ring.len() <= ring.capacity());
        assert!(!ring.drops_visible_history(last));
    }

    #[test]
    fn a_tight_event_ring_reports_dropped_visible_history() {
        let mut svc = MeasurementService::with_event_headroom(SamplePlan::default(), 1);
        let id = svc.watch_default(sig("i(R1)"));
        svc.set_visible_window(crate::ring::DEFAULT_VISIBLE_WINDOW, 0.0);
        let mut src = fake();
        let end = 0.3;
        let mut k = 0u32;
        loop {
            let t = f64::from(k) * 50e-6;
            if t >= end {
                break;
            }
            src.t = t;
            svc.on_step(&mut src, false).unwrap();
            if k.is_multiple_of(2) {
                src.t = t + 7e-6;
                svc.record(&mut src).unwrap();
            }
            k += 1;
        }
        let last = svc.channel(id).unwrap().ring.last().unwrap().0;
        assert!(svc.channel(id).unwrap().ring.drops_visible_history(last));
        assert_eq!(svc.dropping_visible(last).count(), 1);
    }

    #[test]
    fn event_headroom_names_the_setting_when_out_of_range() {
        use crate::ring::{EVENT_HEADROOM, EVENT_HEADROOM_MAX, EVENT_HEADROOM_MIN, checked_event_headroom};
        assert_eq!(checked_event_headroom(EVENT_HEADROOM).unwrap(), EVENT_HEADROOM);
        assert_eq!(checked_event_headroom(EVENT_HEADROOM_MIN).unwrap(), 1);
        assert_eq!(checked_event_headroom(EVENT_HEADROOM_MAX).unwrap(), EVENT_HEADROOM_MAX);
        for bad in [0_usize, EVENT_HEADROOM_MAX + 1] {
            let err = checked_event_headroom(bad).unwrap_err();
            assert!(err.contains("[scope] event_headroom"), "{err}");
            assert!(err.contains(&bad.to_string()), "{err}");
        }
        // Out of range falls back to the default rather than panicking.
        let svc = MeasurementService::with_event_headroom(SamplePlan::default(), 0);
        assert_eq!(svc.event_headroom(), EVENT_HEADROOM);
    }

    #[test]
    fn an_unresolved_signal_records_nothing() {
        let mut svc = MeasurementService::new(SamplePlan::Every(50e-6));
        let i = svc.watch_default(sig("i(R1)"));
        svc.watch_default(sig("v(nowhere)"));
        let mut src = fake();
        assert_eq!(
            svc.on_step(&mut src, false),
            Err(ProbeError::Unresolved(sig("v(nowhere)")))
        );
        assert!(svc.channel(i).unwrap().ring.is_empty());
    }
}
