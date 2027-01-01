//! Snapshot/restore of scheduler and kernel state, and the replay log (#57).

use slabvolt_core::{
    Engine, EngineError, EngineId, Event, HOST, Kernel, KernelSnapshot, Scheduler, SchedulerSnapshot, SimTime,
    SnapshotError, Stop, SyncCtx,
};

fn us(n: u64) -> SimTime {
    SimTime::from_us(n)
}

/// Ticks every `period` ps, counts ticks, records delivered events, and on
/// each tick schedules a follow-up event to itself and, every third tick, a
/// host event.
#[derive(Debug, Clone, PartialEq)]
struct Ticker {
    name: &'static str,
    t: SimTime,
    period: u64,
    ticks: u64,
    got: Vec<(SimTime, u32)>,
}

impl Ticker {
    fn new(name: &'static str, period: u64) -> Self {
        Self {
            name,
            t: SimTime::ZERO,
            period,
            ticks: 0,
            got: Vec::new(),
        }
    }

    /// Engine state as bytes: time, ticks and received events.
    fn save(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.t.0.to_le_bytes());
        out.extend(self.ticks.to_le_bytes());
        out.extend((self.got.len() as u64).to_le_bytes());
        for (at, code) in &self.got {
            out.extend(at.0.to_le_bytes());
            out.extend(code.to_le_bytes());
        }
        out
    }

    fn load(&mut self, bytes: &[u8]) -> Result<(), String> {
        let n = bytes
            .get(16..24)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_le_bytes)
            .ok_or_else(|| "truncated ticker state".to_owned())?;
        if bytes.len() as u64 != 24 + n * 12 {
            return Err("ticker state has the wrong length".to_owned());
        }
        let word = |i: usize| -> Result<u64, String> {
            bytes
                .get(i..i + 8)
                .and_then(|b| b.try_into().ok())
                .map(u64::from_le_bytes)
                .ok_or_else(|| "truncated ticker state".to_owned())
        };
        self.t = SimTime(word(0)?);
        self.ticks = word(8)?;
        let n = word(16)? as usize;
        let mut got = Vec::with_capacity(n);
        for i in 0..n {
            let at = word(24 + i * 12)?;
            let code = bytes
                .get(32 + i * 12..36 + i * 12)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)
                .ok_or_else(|| "truncated ticker state".to_owned())?;
            got.push((SimTime(at), code));
        }
        self.got = got;
        Ok(())
    }
}

impl Engine for Ticker {
    fn name(&self) -> &str {
        self.name
    }
    fn local_time(&self) -> SimTime {
        self.t
    }
    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        let before = self.t.0 / self.period;
        let after = limit.0 / self.period;
        for k in before + 1..=after {
            let at = SimTime(k * self.period);
            cx.schedule(at, cx.id().0, 100 + k as u32);
            if k % 3 == 0 {
                cx.schedule(at, HOST, 200 + k as u32);
            }
        }
        self.ticks += after - before;
        self.t = limit;
        Ok(limit)
    }
    fn next_event(&self) -> Option<SimTime> {
        Some(SimTime((self.t.0 / self.period + 1) * self.period))
    }
    fn on_event(&mut self, ev: &Event, _cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        self.got.push((ev.at, ev.code));
        Ok(())
    }
    fn snapshot_state(&self) -> Option<Vec<u8>> {
        Some(self.save())
    }
    fn restore_state(&mut self, state: &[u8]) -> Result<(), String> {
        self.load(state)
    }
}

fn build() -> (Kernel, EngineId, EngineId) {
    let mut k = Kernel::new(us(1));
    let a = k.add_engine(Box::new(Ticker::new("a", 3_000_000)));
    let b = k.add_engine(Box::new(Ticker::new("b", 7_000_000)));
    k.schedule(us(4), a.0, 1);
    k.schedule(us(4), b.0, 2);
    k.schedule(us(9), HOST, 3);
    k.add_breakpoint(us(11));
    (k, a, b)
}

/// Everything observable about a kernel and its tickers.
#[derive(Debug, PartialEq)]
struct Trace {
    stops: Vec<Result<Stop, EngineError>>,
    now: SimTime,
    stats: slabvolt_core::KernelStats,
    a: (SimTime, u64, Vec<(SimTime, u32)>),
    b: (SimTime, u64, Vec<(SimTime, u32)>),
}

fn ticker_state(k: &Kernel, id: EngineId) -> (SimTime, u64, Vec<(SimTime, u32)>) {
    let t = k.engine_ref::<Ticker>(id).expect("ticker");
    (t.t, t.ticks, t.got.clone())
}

fn drive(k: &mut Kernel, script: &[SimTime]) -> Vec<Result<Stop, EngineError>> {
    script.iter().map(|&t| k.run_until(t)).collect()
}

fn finish(k: &Kernel, a: EngineId, b: EngineId, stops: Vec<Result<Stop, EngineError>>) -> Trace {
    Trace {
        stops,
        now: k.now(),
        stats: k.stats(),
        a: ticker_state(k, a),
        b: ticker_state(k, b),
    }
}

const SCRIPT: [SimTime; 7] = [
    SimTime(5_000_000),
    SimTime(12_000_000),
    SimTime(12_000_000),
    SimTime(12_000_000),
    SimTime(20_000_000),
    SimTime(25_000_000),
    SimTime(40_000_000),
];

#[test]
fn scheduler_snapshot_round_trips_through_json_and_keeps_order() {
    let mut s = Scheduler::new();
    s.schedule(SimTime::from_ns(5), 1, 10);
    s.schedule(SimTime::from_ns(1), 2, 20);
    s.schedule(SimTime::from_ns(5), 3, 30);
    s.schedule(SimTime::from_ns(5), 4, 40);
    s.next_event();

    let snap = s.snapshot();
    let json = serde_json::to_string(&snap).unwrap();
    let back: SchedulerSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(back, snap);
    assert_eq!(serde_json::to_string(&back).unwrap(), json, "canonical bytes");

    let mut r = Scheduler::new();
    r.schedule(SimTime::from_ns(99), 9, 9);
    r.restore(&back).unwrap();
    assert_eq!(r.snapshot(), snap);

    let drain = |s: &mut Scheduler| std::iter::from_fn(|| s.next_event()).collect::<Vec<_>>();
    let want = drain(&mut s);
    assert_eq!(want.iter().map(|e| e.target).collect::<Vec<_>>(), vec![1, 3, 4]);
    assert_eq!(drain(&mut r), want);
    assert_eq!(r.now(), s.now());

    // Sequence numbers continue from the restored counter.
    r.schedule(SimTime::from_ns(7), 5, 50);
    s.schedule(SimTime::from_ns(7), 5, 50);
    assert_eq!(r.snapshot(), s.snapshot());
    assert_eq!(drain(&mut r), drain(&mut s));
}

#[test]
fn scheduler_restore_rejects_inconsistent_snapshots() {
    let mut s = Scheduler::new();
    s.schedule(SimTime::from_ns(5), 1, 0);
    let mut r = Scheduler::new();

    let mut snap = s.snapshot();
    snap.seq = 0;
    assert!(matches!(r.restore(&snap), Err(SnapshotError::Inconsistent(_))));
    assert_eq!(r.pending(), 0, "a rejected restore leaves the scheduler unchanged");

    let mut snap = s.snapshot();
    snap.events[0].at = SimTime::ZERO;
    snap.now = SimTime::from_ns(1);
    assert!(r.restore(&snap).is_err(), "event before now");

    let mut snap = s.snapshot();
    let dup = snap.events[0].clone();
    snap.events.push(dup);
    snap.seq = 5;
    assert!(r.restore(&snap).is_err(), "duplicate sequence number");
}

#[test]
fn kernel_snapshot_round_trips_through_json() {
    let (mut k, _, _) = build();
    k.run_until(us(5)).unwrap();
    let snap = k.snapshot().unwrap();
    let json = serde_json::to_string(&snap).unwrap();
    let back: KernelSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(back, snap);
    assert_eq!(serde_json::to_string(&back).unwrap(), json);
    assert_eq!(
        snap.engines.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}

#[test]
fn stopped_run_restored_and_continued_matches_original() {
    let (mut k, a, b) = build();
    let mut stops = drive(&mut k, &SCRIPT[..2]);
    let snap_json = serde_json::to_string(&k.snapshot().unwrap()).unwrap();
    stops.extend(drive(&mut k, &SCRIPT[2..]));
    let original = finish(&k, a, b, stops);

    // A fresh kernel with fresh engines, restored from the saved state.
    let (mut r, ra, rb) = build();
    let snap: KernelSnapshot = serde_json::from_str(&snap_json).unwrap();
    r.restore(&snap).unwrap();
    assert_eq!(r.snapshot().unwrap(), snap, "restore reproduces the snapshot exactly");
    let stops = drive(&mut r, &SCRIPT[2..]);
    let restored = finish(&r, ra, rb, stops);
    assert_eq!(restored.stops, original.stops[2..]);
    assert_eq!(restored.now, original.now);
    assert_eq!(restored.stats, original.stats);
    assert_eq!(restored.a, original.a);
    assert_eq!(restored.b, original.b);
}

#[test]
fn kernel_restore_rejects_other_engines_and_unsupported_engines() {
    let (mut k, _, _) = build();
    k.run_until(us(5)).unwrap();
    let snap = k.snapshot().unwrap();

    let mut other = Kernel::new(us(1));
    other.add_engine(Box::new(Ticker::new("b", 7_000_000)));
    other.add_engine(Box::new(Ticker::new("a", 3_000_000)));
    assert!(matches!(
        other.restore(&snap),
        Err(SnapshotError::EngineMismatch { .. })
    ));

    struct Plain;
    impl Engine for Plain {
        fn name(&self) -> &str {
            "plain"
        }
        fn local_time(&self) -> SimTime {
            SimTime::ZERO
        }
        fn advance_to(&mut self, limit: SimTime, _cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
            Ok(limit)
        }
    }
    let mut p = Kernel::new(us(1));
    p.add_engine(Box::new(Plain));
    assert!(matches!(p.snapshot(), Err(SnapshotError::EngineNotSnapshotable { .. })));
}

// ---- replay log ----

use slabvolt_core::{Recorder, ReplayError, ReplayLog, RunInputs};

fn inputs() -> RunInputs {
    RunInputs {
        circuit: "sha256:circuit".to_owned(),
        firmware: "sha256:firmware".to_owned(),
        corner: "tt".to_owned(),
        seeds: vec![42],
    }
}

/// Record a scripted run: host calls between `run_until` calls included.
fn record() -> (Recorder, EngineId, EngineId) {
    let (k, a, b) = build();
    let mut rec = Recorder::new(k, inputs()).unwrap();
    rec.run_until(us(5)).unwrap();
    rec.schedule(us(15), a.0, 77);
    rec.add_breakpoint(us(18));
    rec.run_until(us(12)).unwrap();
    rec.run_until(us(12)).unwrap();
    rec.set_quantum(SimTime::from_ns(500));
    rec.run_until(us(20)).unwrap();
    rec.remove_breakpoint(us(30));
    rec.run_until(us(40)).unwrap();
    (rec, a, b)
}

#[test]
fn replay_log_round_trips_through_json() {
    let (rec, _, _) = record();
    let json = serde_json::to_string(rec.log()).unwrap();
    let back: ReplayLog = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, rec.log());
    assert_eq!(serde_json::to_string(&back).unwrap().into_bytes(), json.into_bytes());
    assert_eq!(back.inputs(), &inputs());
}

#[test]
fn replayed_run_is_byte_identical_to_the_original() {
    let (rec, a, b) = record();
    let original_log = serde_json::to_vec(rec.log()).unwrap();
    let original_state = serde_json::to_vec(&rec.kernel().snapshot().unwrap()).unwrap();
    let original_tickers = (ticker_state(rec.kernel(), a), ticker_state(rec.kernel(), b));

    let log: ReplayLog = serde_json::from_slice(&original_log).unwrap();
    let (k, ra, rb) = build();
    let replayed = log.replay(k, &inputs()).unwrap();

    assert_eq!(
        serde_json::to_vec(replayed.log()).unwrap(),
        original_log,
        "replay log bytes"
    );
    assert_eq!(
        serde_json::to_vec(&replayed.kernel().snapshot().unwrap()).unwrap(),
        original_state,
        "final kernel state bytes"
    );
    assert_eq!(
        (ticker_state(replayed.kernel(), ra), ticker_state(replayed.kernel(), rb)),
        original_tickers
    );
}

#[test]
fn replay_refuses_different_inputs_and_detects_divergence() {
    let (rec, _, _) = record();
    let log = rec.log().clone();

    let (k, _, _) = build();
    let mut other = inputs();
    other.corner = "ss".to_owned();
    assert!(matches!(log.replay(k, &other), Err(ReplayError::InputsMismatch { .. })));

    // A kernel that starts differently diverges from the recording.
    let mut k = Kernel::new(us(1));
    let a = k.add_engine(Box::new(Ticker::new("a", 3_000_000)));
    k.add_engine(Box::new(Ticker::new("b", 7_000_000)));
    k.schedule(us(4), a.0, 1);
    assert!(matches!(log.replay(k, &inputs()), Err(ReplayError::Diverged { .. })));

    // A tampered recorded outcome is reported at its entry.
    let log_json = serde_json::to_string(&log).unwrap();
    assert!(log_json.contains(r#""Removed":false"#), "{log_json}");
    let tampered: ReplayLog =
        serde_json::from_str(&log_json.replacen(r#""Removed":false"#, r#""Removed":true"#, 1)).unwrap();
    let i = log
        .entries()
        .iter()
        .position(|e| matches!(e.outcome, slabvolt_core::Outcome::Removed(false)))
        .expect("remove_breakpoint(30) recorded");
    let (k, _, _) = build();
    match tampered.replay(k, &inputs()) {
        Err(ReplayError::Diverged { entry, .. }) => assert_eq!(entry, Some(i)),
        other => panic!("expected divergence at entry {i}, got {other:?}"),
    }
}

#[test]
fn failed_kernel_restore_leaves_the_kernel_unchanged() {
    let (mut k, _, _) = build();
    k.run_until(us(5)).unwrap();
    let mut snap = k.snapshot().unwrap();
    // Engine "b" rejects a state that does not have its fixed length.
    snap.engines[1].state.push(0);

    let (mut r, ra, rb) = build();
    r.run_until(us(2)).unwrap();
    let before = r.snapshot().unwrap();
    let before_tickers = (ticker_state(&r, ra), ticker_state(&r, rb));
    assert!(matches!(r.restore(&snap), Err(SnapshotError::EngineRejected { .. })));
    assert_eq!(r.snapshot().unwrap(), before);
    assert_eq!((ticker_state(&r, ra), ticker_state(&r, rb)), before_tickers);
}
