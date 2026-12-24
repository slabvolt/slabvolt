//! The analog solver as an [`slabvolt_core::Engine`].
//!
//! [`AnalogEngine`] runs a transient analysis slice by slice under the
//! `slabvolt-core` [`Kernel`](slabvolt_core::Kernel): `advance_to(t)` integrates up to
//! exactly `t` (picoseconds, converted to seconds), keeping the integration
//! history across slice ends, so a run cut into slices matches one long
//! `.tran` run within the truncation-error tolerance.
//!
//! * **Stimulus:** events bound with [`AnalogEngine::on_code`] (or direct
//!   [`AnalogEngine::set`] calls) change device parameters such as a
//!   [`PinDriver`](crate::devices::PinDriver)'s `v`/`r` or a source's `dc`.
//!   A change is a discontinuity: the next step restarts with backward Euler
//!   and a small step, as after a source corner.
//! * **Threshold watches:** [`AnalogEngine::watch`] reports a node crossing
//!   a fixed level; [`AnalogEngine::watch_relative`] reports a node crossing
//!   a fraction of another node (for example a GPIO input at 0.75 VDD). The
//!   step that crosses is
//!   redone until it ends within `resolution` after the crossing; the engine
//!   then stops early there and posts the bound event, so the kernel shrinks
//!   the slice and the receiver sees the crossing time.
//! * **Sampling:** [`AnalogEngine::sample_on`] answers a request event
//!   with the present value of a signal, carried in the reply's code (a
//!   [`ValueCode`]) and sent at the same time; for example an ADC reading
//!   a node voltage.
//! * **Breakpoints:** device breakpoints (source corners) land exactly, as
//!   in `.tran`; kernel breakpoints and events end slices, which the solver
//!   also lands on exactly.

use std::collections::BTreeMap;

use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx, ValueCode};

use crate::analysis::tran::{Crossing, StepEnd, Stepper};
use crate::analysis::{AnalysisError, Options, TranRequest};
use crate::circuit::Circuit;
use crate::results::{TranStats, Waveforms};

/// Settings of an [`AnalogEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    /// Largest internal time step (s).
    pub max_step: f64,
    /// Crossing-time resolution of threshold watches (s).
    pub resolution: f64,
    /// Time scale for source defaults (PULSE period, SIN frequency) as the
    /// `tstop` of a `.tran` would be (s).
    pub horizon: f64,
    /// Start from initial conditions instead of an operating point.
    pub uic: bool,
    /// Node initial conditions for `uic`.
    pub ic: BTreeMap<String, f64>,
    /// Keep every accepted point (for plots and tests).
    pub record: bool,
    /// Initial simulation time (s); non-zero when resuming after mid-run re-elaboration.
    pub start_time: f64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_step: 10e-6,
            resolution: 100e-12,
            horizon: 1.0,
            uic: false,
            ic: BTreeMap::new(),
            record: false,
            start_time: 0.0,
        }
    }
}

/// Which direction of a threshold crossing to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// From below to at-or-above the level.
    Rising,
    /// From above to at-or-below the level.
    Falling,
    /// Either direction.
    Both,
}

/// A parameter change applied when an event code arrives.
#[derive(Debug, Clone, PartialEq)]
pub struct SetParam {
    /// Device name (lower-case, as in the circuit).
    pub device: String,
    /// Parameter, e.g. `v`, `r` or `dc`.
    pub param: String,
    /// New value.
    pub value: f64,
}

#[derive(Debug, Clone)]
struct Sample {
    signal: String,
    target: u32,
    reply: ValueCode,
}

#[derive(Debug, Clone)]
struct Watch {
    crossing: Crossing,
    target: u32,
    code: u32,
    enabled: bool,
}

/// Error from the engine's direct API.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineApiError {
    /// No device of that name.
    #[error("no device named '{0}'")]
    UnknownDevice(String),
    /// The device does not have that run-time parameter.
    #[error("'{0}' has no run-time parameter '{1}'")]
    UnknownParam(String, String),
    /// No unknown of that name.
    #[error("no signal named '{0}'")]
    UnknownSignal(String),
}

/// A circuit under transient analysis, advanced by the `slabvolt-core` kernel.
#[derive(Debug)]
pub struct AnalogEngine {
    name: String,
    ckt: Circuit,
    opts: Options,
    st: Stepper,
    time: SimTime,
    resolution: f64,
    watches: Vec<Watch>,
    /// Reused across slices so a busy PWM/GPIO run does not allocate per step.
    active_watches: Vec<(usize, Crossing)>,
    /// Crossing list passed to the stepper (same lifetime as `active_watches`).
    crossing_buf: Vec<Crossing>,
    actions: BTreeMap<u32, Vec<SetParam>>,
    samples: BTreeMap<u32, Sample>,
    rec: Option<Waveforms>,
    changed: bool,
}

/// Index of a watch returned by [`AnalogEngine::watch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchId(pub usize);

impl AnalogEngine {
    /// Compute the operating point (or apply `uic`) and get ready to run.
    pub fn new(name: &str, mut ckt: Circuit, opts: Options, cfg: EngineConfig) -> Result<Self, AnalysisError> {
        if !(cfg.max_step > 0.0 && cfg.resolution > 0.0 && cfg.horizon > 0.0) {
            return Err(AnalysisError::Invalid(
                "engine max_step, resolution and horizon must be positive".into(),
            ));
        }
        let req = TranRequest {
            tstep: cfg.max_step,
            tstop: cfg.horizon,
            tstart: 0.0,
            tmax: cfg.max_step,
            uic: cfg.uic,
            ic: cfg.ic.clone(),
        };
        let t0 = cfg.start_time.max(0.0);
        let st = Stepper::start_at(&mut ckt, &opts, &req, f64::INFINITY, t0)?;
        let rec = cfg.record.then(|| {
            let mut w = Waveforms::new(&ckt, "time".into());
            w.push(&ckt, t0, &st.x);
            w
        });
        Ok(Self {
            name: name.to_owned(),
            ckt,
            opts,
            st,
            time: SimTime::from_secs_f64(t0),
            resolution: cfg.resolution,
            watches: Vec::new(),
            active_watches: Vec::new(),
            crossing_buf: Vec::new(),
            actions: BTreeMap::new(),
            samples: BTreeMap::new(),
            rec,
            changed: false,
        })
    }

    /// The circuit (read-only; change parameters through [`Self::set`]).
    pub fn circuit(&self) -> &Circuit {
        &self.ckt
    }

    /// Snapshot every unknown (node voltages, device-internal nodes such as
    /// capacitor ESR/ESL nodes, and branch currents) for mid-run re-elaboration `ic`.
    pub fn node_voltages(&self) -> BTreeMap<String, f64> {
        self.ckt
            .vars()
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, info)| (info.name.clone(), self.st.x[i]))
            .collect()
    }

    /// A node voltage `v(n)` (or bare node name) or branch current `i(x)`
    /// at the engine's current time; device probes such as `i(gpio)` of a
    /// pin driver or `popt(d1)` of an LED are also found.
    pub fn value(&self, name: &str) -> Option<f64> {
        if let Some(v) = self.ckt.var_named(name) {
            return Some(self.st.x[v]);
        }
        let key = name.to_ascii_lowercase();
        crate::results::probes(&self.ckt, &self.st.x)
            .into_iter()
            .find(|(n, _)| *n == key)
            .map(|(_, v)| v)
    }

    /// [`Self::value`] as terminal currents read it: under the trapezoidal
    /// rule the same ringing-free combination of the last three accepted
    /// points as [`Self::device_currents`] (voltages, branch currents and
    /// device probes alike), so the two agree; otherwise the plain value.
    pub fn value_averaged(&self, name: &str) -> Option<f64> {
        let Some(([x1, x2], [w0, w1, w2])) = self.st.averaging_points() else {
            return self.value(name);
        };
        let at = |x: &[f64]| -> Option<f64> {
            if let Some(v) = self.ckt.var_named(name) {
                return Some(x[v]);
            }
            let key = name.to_ascii_lowercase();
            crate::results::probes(&self.ckt, x)
                .into_iter()
                .find(|(n, _)| *n == key)
                .map(|(_, v)| v)
        };
        let now = at(&self.st.x)?;
        Some(w0 * now + w1 * at(x1).unwrap_or(now) + w2 * at(x2).unwrap_or(now))
    }

    /// The current each device kept by `keep` draws from each node at the
    /// last accepted point: per device its name and `(node, amps into the
    /// device)` for every node it touches (`"0"` is ground). Before the first transient
    /// step these are the DC equations at the operating point. Devices are
    /// re-loaded one at a time, so the cost is that of one assembly of the
    /// chosen devices.
    pub fn device_currents(&mut self, keep: &dyn Fn(&str) -> bool) -> Vec<(String, Vec<(String, f64)>)> {
        let all = self.st.device_currents(&mut self.ckt, keep);
        let names: Vec<String> = self
            .ckt
            .vars()
            .iter()
            .map(|v| {
                v.name
                    .strip_prefix("v(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or(&v.name)
                    .to_owned()
            })
            .collect();
        all.into_iter()
            .map(|(dev, cur)| {
                let into = cur
                    .iter()
                    .enumerate()
                    .filter(|&(v, &i)| {
                        i != 0.0 && (v == 0 || self.ckt.vars()[v].kind == crate::circuit::VarKind::Voltage)
                    })
                    .map(|(v, &i)| (names[v].clone(), i))
                    .collect();
                (dev, into)
            })
            .collect()
    }

    /// Set a device's run-time parameter now (a discontinuity).
    pub fn set(&mut self, device: &str, param: &str, value: f64) -> Result<(), EngineApiError> {
        let before = self.ckt.device(device).and_then(|d| d.get_param(param));
        let d = self
            .ckt
            .device_mut(device)
            .ok_or_else(|| EngineApiError::UnknownDevice(device.to_owned()))?;
        if !d.set_param(param, value) {
            return Err(EngineApiError::UnknownParam(device.to_owned(), param.to_owned()));
        }
        let after = d.get_param(param);
        if before != after {
            self.changed = true;
        }
        Ok(())
    }

    /// The last accepted analog step left a flat DC solution.
    pub fn is_quiescent(&self) -> bool {
        self.st.quiescent && !self.changed
    }

    /// Apply `changes` whenever an event with `code` arrives.
    pub fn on_code(&mut self, code: u32, changes: Vec<SetParam>) {
        self.actions.insert(code, changes);
    }

    /// Whenever an event with `code` arrives, send `target` the value of
    /// `signal` (as [`Self::value`] names it) at that moment, encoded with
    /// `reply`, at the same time. Parameter changes arriving at the same
    /// time are not yet solved for, so the value is the one just before
    /// them.
    pub fn sample_on(&mut self, code: u32, signal: &str, target: u32, reply: ValueCode) -> Result<(), EngineApiError> {
        self.value(signal)
            .ok_or_else(|| EngineApiError::UnknownSignal(signal.to_owned()))?;
        self.samples.insert(
            code,
            Sample {
                signal: signal.to_owned(),
                target,
                reply,
            },
        );
        Ok(())
    }

    /// Report crossings of `signal` through `level` as event `(target,
    /// code)` at the crossing time; the engine stops there.
    pub fn watch(
        &mut self,
        signal: &str,
        level: f64,
        edge: Edge,
        target: u32,
        code: u32,
    ) -> Result<WatchId, EngineApiError> {
        let var = self
            .ckt
            .var_named(signal)
            .ok_or_else(|| EngineApiError::UnknownSignal(signal.to_owned()))?;
        self.watches.push(Watch {
            crossing: Crossing {
                var,
                level,
                ref_var: None,
                fraction: 0.0,
                rising: edge != Edge::Falling,
                falling: edge != Edge::Rising,
            },
            target,
            code,
            enabled: true,
        });
        Ok(WatchId(self.watches.len() - 1))
    }

    /// Report crossings of `signal` through `fraction * reference` as event
    /// `(target, code)` at the crossing time; the engine stops there.
    ///
    /// Use this when the threshold itself should track a live node (for
    /// example GPIO `V_IH` = 0.75 VDD) so a Vset change does not need Reset.
    pub fn watch_relative(
        &mut self,
        signal: &str,
        reference: &str,
        fraction: f64,
        edge: Edge,
        target: u32,
        code: u32,
    ) -> Result<WatchId, EngineApiError> {
        let var = self
            .ckt
            .var_named(signal)
            .ok_or_else(|| EngineApiError::UnknownSignal(signal.to_owned()))?;
        let ref_var = self
            .ckt
            .var_named(reference)
            .ok_or_else(|| EngineApiError::UnknownSignal(reference.to_owned()))?;
        self.watches.push(Watch {
            crossing: Crossing {
                var,
                level: 0.0,
                ref_var: Some(ref_var),
                fraction,
                rising: edge != Edge::Falling,
                falling: edge != Edge::Rising,
            },
            target,
            code,
            enabled: true,
        });
        Ok(WatchId(self.watches.len() - 1))
    }

    /// Enable or disable a watch.
    pub fn enable_watch(&mut self, id: WatchId, on: bool) {
        if let Some(w) = self.watches.get_mut(id.0) {
            w.enabled = on;
        }
    }

    /// Recorded waveforms (with [`EngineConfig::record`]).
    pub fn waveforms(&self) -> Option<&Waveforms> {
        self.rec.as_ref()
    }

    /// Step statistics so far.
    pub fn stats(&self) -> TranStats {
        self.st.finish_stats(&self.ckt)
    }

    fn error(&self, e: impl std::fmt::Display) -> EngineError {
        EngineError {
            engine: self.name.clone(),
            at: self.time,
            message: e.to_string(),
        }
    }
}

impl Engine for AnalogEngine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        self.time
    }

    fn is_quiescent(&self) -> bool {
        AnalogEngine::is_quiescent(self)
    }

    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        if limit <= self.time {
            return Ok(self.time.max(limit));
        }
        if std::mem::take(&mut self.changed) {
            self.st.discontinuity(&self.ckt);
        }
        let target = limit.as_secs_f64();
        if self.st.can_hold(&self.ckt, target) {
            self.st.hold_to(target);
            self.time = limit;
            return Ok(limit);
        }
        self.active_watches.clear();
        self.crossing_buf.clear();
        for (i, w) in self.watches.iter().enumerate() {
            if w.enabled {
                self.active_watches.push((i, w.crossing));
                self.crossing_buf.push(w.crossing);
            }
        }
        while self.st.t < target - self.st.min_slice() {
            let end = self
                .st
                .step(&mut self.ckt, &self.opts, target, &self.crossing_buf, self.resolution)
                .map_err(|e| self.error(e))?;
            if let Some(w) = self.rec.as_mut() {
                w.push(&self.ckt, self.st.t, &self.st.x);
            }
            if let StepEnd::Crossing(_) = end {
                let at = SimTime::from_secs_f64(self.st.t).clamp(SimTime(cx.now().0 + 1), limit);
                // Every watch that crossed in this step, in registration
                // order (two parts watching one clock net both see it).
                for &k in &self.st.fired {
                    let w = &self.watches[self.active_watches[k].0];
                    cx.schedule(at, w.target, w.code);
                }
                self.time = at;
                return Ok(at);
            }
        }
        self.time = limit;
        Ok(limit)
    }

    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        if let Some(s) = self.samples.get(&ev.code) {
            let v = self.value(&s.signal).unwrap_or(0.0);
            cx.schedule(ev.at, s.target, s.reply.encode(v));
        }
        let Some(changes) = self.actions.get(&ev.code).cloned() else {
            return Ok(());
        };
        for c in changes {
            self.set(&c.device, &c.param, c.value).map_err(|e| self.error(e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use slabvolt_core::{Kernel, SimTime};

    use super::{AnalogEngine, EngineConfig};
    use crate::analysis::Options;
    use crate::circuit::{Circuit, GROUND};
    use crate::devices::{Capacitor, PinDriver, Resistor, SourceValue, VoltageSource};
    use crate::integrate::Method;

    fn dc_divider() -> AnalogEngine {
        let mut ckt = Circuit::new();
        let n1 = ckt.node("out");
        ckt.add(VoltageSource::new("v1", n1, GROUND, SourceValue::dc(1.0)))
            .unwrap();
        ckt.add(Resistor::new("r1", n1, GROUND, 1_000.0)).unwrap();
        AnalogEngine::new(
            "analog",
            ckt,
            Options::default(),
            EngineConfig {
                max_step: 5e-6,
                record: false,
                ..EngineConfig::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn two_watches_on_one_node_both_fire() {
        // One clock net watched twice (two parts, or two pins tied
        // together): both events arrive at the crossing.
        let mut ckt = Circuit::new();
        let a = ckt.node("a");
        let w = crate::waveform::Wave::Pwl(vec![(0.0, 0.0), (100e-9, 0.0), (106e-9, 5.0)]);
        ckt.add(VoltageSource::new("v1", a, GROUND, SourceValue::wave(w)))
            .unwrap();
        ckt.add(Resistor::new("r1", a, GROUND, 1e3)).unwrap();
        let mut eng = AnalogEngine::new(
            "analog",
            ckt,
            Options::default(),
            EngineConfig {
                max_step: 20e-9,
                record: false,
                ..EngineConfig::default()
            },
        )
        .unwrap();
        eng.watch("v(a)", 2.5, crate::engine::Edge::Rising, slabvolt_core::HOST, 1)
            .unwrap();
        eng.watch("v(a)", 2.5, crate::engine::Edge::Rising, slabvolt_core::HOST, 2)
            .unwrap();
        let mut k = Kernel::new(SimTime::from_ns(50));
        k.add_engine(Box::new(eng));
        let mut codes = Vec::new();
        while let slabvolt_core::Stop::Host(ev) = k.run_until(SimTime::from_ns(300)).unwrap() {
            assert!((ev.at.as_secs_f64() - 103e-9).abs() < 0.2e-9, "{ev:?}");
            codes.push(ev.code);
        }
        assert_eq!(codes, [1, 2]);
    }

    #[test]
    fn a_hold_that_ends_on_a_source_corner_steps_on_from_it() {
        // An RC settled at DC until a PWL corner at 500 ns: the quiet slices
        // hold up to the corner, and the next step must start from there
        // (a stale breakpoint at the current time once gave h = 0).
        let mut ckt = Circuit::new();
        let a = ckt.node("a");
        let b = ckt.node("b");
        let w = crate::waveform::Wave::Pwl(vec![(0.0, 0.0), (500e-9, 0.0), (506e-9, 5.0)]);
        ckt.add(VoltageSource::new("v1", a, GROUND, SourceValue::wave(w)))
            .unwrap();
        ckt.add(Resistor::new("r1", a, b, 1e3)).unwrap();
        ckt.add(Capacitor::new("c1", b, GROUND, 10e-12, None)).unwrap();
        let eng = AnalogEngine::new(
            "analog",
            ckt,
            Options::default(),
            EngineConfig {
                max_step: 20e-9,
                record: false,
                ..EngineConfig::default()
            },
        )
        .unwrap();
        let mut k = Kernel::new(SimTime::from_ns(100));
        let id = k.add_engine(Box::new(eng));
        k.run_until(SimTime::from_ns(1000)).unwrap();
        let v = k.engine_as::<AnalogEngine>(id).unwrap().value("v(b)").unwrap();
        assert!((v - 5.0).abs() < 1e-3, "{v}");
    }

    #[test]
    fn set_same_value_is_not_a_discontinuity() {
        let mut k = Kernel::new(SimTime::from_us(50));
        let id = k.add_engine(Box::new(dc_divider()));
        k.run_until(SimTime::from_us(100)).unwrap();
        let before = k.engine_as::<AnalogEngine>(id).unwrap().stats().accepted;
        k.engine_as::<AnalogEngine>(id).unwrap().set("v1", "dc", 1.0).unwrap();
        k.run_until(SimTime::from_us(200)).unwrap();
        let eng = k.engine_as::<AnalogEngine>(id).unwrap();
        let after = eng.stats().accepted;
        let v = eng.value("v(out)").unwrap();
        assert_eq!(after, before, "no-op set caused {} extra analog steps", after - before);
        assert!((v - 1.0).abs() < 1e-9, "{v}");
    }

    #[test]
    fn quiescent_dc_network_holds_across_tiny_slices() {
        let mut k = Kernel::new(SimTime::from_ns(50));
        let id = k.add_engine(Box::new(dc_divider()));
        k.run_until(SimTime::from_us(100)).unwrap();
        let eng = k.engine_as::<AnalogEngine>(id).unwrap();
        let accepted = eng.stats().accepted;
        let v = eng.value("v(out)").unwrap();
        assert!((v - 1.0).abs() < 1e-9, "{v}");
        assert!(
            accepted <= 2,
            "expected a DC hold, took {accepted} analog steps in 100 µs"
        );
        assert!(eng.is_quiescent());
    }

    #[test]
    fn charging_capacitor_is_not_held() {
        let mut ckt = Circuit::new();
        let out = ckt.node("out");
        // tau = 50 Ω × 1 µF = 50 µs, so 20 µs is mid-charge and 400 µs is settled.
        ckt.add(PinDriver::new("drv", out, GROUND, 0.0, 50.0)).unwrap();
        ckt.add(Capacitor::new("c1", out, GROUND, 1e-6, None)).unwrap();
        let mut eng = AnalogEngine::new(
            "analog",
            ckt,
            Options::default(),
            EngineConfig {
                max_step: 5e-6,
                record: false,
                ..EngineConfig::default()
            },
        )
        .unwrap();
        eng.set("drv", "v", 1.0).unwrap();
        let mut k = Kernel::new(SimTime::from_us(50));
        let id = k.add_engine(Box::new(eng));
        k.run_until(SimTime::from_us(20)).unwrap();
        let mid = k.engine_as::<AnalogEngine>(id).unwrap().value("v(out)").unwrap();
        assert!(mid > 0.1 && mid < 0.95, "cap should still be charging, got {mid} V");
        k.run_until(SimTime::from_us(400)).unwrap();
        let eng = k.engine_as::<AnalogEngine>(id).unwrap();
        let end = eng.value("v(out)").unwrap();
        let accepted = eng.stats().accepted;
        assert!((end - 1.0).abs() < 1e-3, "cap should have settled, got {end} V");
        assert!(accepted > 5, "charging cap was skipped ({accepted} steps)");
    }

    /// Mid-charge, the capacitor draws what the 50 Ω driver delivers
    /// ((1 V - v) / 50 Ω, C dv/dt), the resistor-free node balances, and
    /// the ground side of each device is the opposite of its other end.
    #[test]
    fn device_currents_match_the_circuit_equations() {
        let mut ckt = Circuit::new();
        let out = ckt.node("out");
        let r_load = ckt.node("load");
        ckt.add(PinDriver::new("drv", out, GROUND, 0.0, 50.0)).unwrap();
        ckt.add(Capacitor::new("c1", out, GROUND, 1e-6, None)).unwrap();
        ckt.add(Resistor::new("rl", out, r_load, 1_000.0)).unwrap();
        ckt.add(Resistor::new("rg", r_load, GROUND, 1_000.0)).unwrap();
        let mut eng = AnalogEngine::new(
            "analog",
            ckt,
            Options::default(),
            EngineConfig {
                max_step: 5e-6,
                ..EngineConfig::default()
            },
        )
        .unwrap();
        // Before the first step: the operating point's DC equations.
        let first = eng.device_currents(&|n| n == "c1" || n == "rl");
        let c1 = first.iter().find(|(d, _)| d == "c1").expect("c1");
        assert!(c1.1.is_empty(), "no DC current in a capacitor: {c1:?}");
        eng.set("drv", "v", 1.0).unwrap();
        let mut k = Kernel::new(SimTime::from_us(50));
        let id = k.add_engine(Box::new(eng));
        k.run_until(SimTime::from_us(60)).unwrap();
        let eng = k.engine_as::<AnalogEngine>(id).unwrap();
        let v = eng.value("v(out)").unwrap();
        let vl = eng.value("v(load)").unwrap();
        let all = eng.device_currents(&|n| n == "c1" || n == "rl" || n == "rg");
        let at = |dev: &str, node: &str| -> f64 {
            all.iter()
                .find(|(d, _)| d == dev)
                .and_then(|(_, n)| n.iter().find(|(name, _)| name == node))
                .map_or(0.0, |(_, i)| *i)
        };
        let driver = (1.0 - v) / 50.0;
        let r_in = (v - vl) / 1_000.0;
        // The driver feeds the capacitor and the divider.
        let cap = at("c1", "out");
        assert!(
            (cap - (driver - r_in)).abs() < 0.02 * driver,
            "c1 {cap} vs {}",
            driver - r_in
        );
        assert!(cap > 1e-3, "still charging: {cap}");
        // Currents are read out as a combination of the last three steps
        // (second order, no lag), so they sit within a few parts in a
        // thousand of the end-of-step value, and exactly balance each other.
        let close = |a: f64, b: f64| (a - b).abs() < 5e-3 * b.abs();
        assert!(close(at("rl", "out"), r_in), "rl {}", at("rl", "out"));
        assert!((at("rl", "load") + at("rl", "out")).abs() < 1e-12);
        assert!(close(at("rg", "load"), vl / 1_000.0));
        assert!((at("rg", "0") + at("rg", "load")).abs() < 1e-12, "ground end");
        assert!((at("c1", "0") + cap).abs() < 1e-12, "capacitor ground end");
        // Only the asked-for devices are loaded.
        assert_eq!(all.len(), 3);
    }

    /// A stiff RC (RC = 1 ns against 5 µs steps) after a voltage jump: the
    /// trapezoidal capacitor current flips sign every step without decaying
    /// (i(n+1) = -i(n)), but the reported device current is the ringing-free
    /// combination of three steps and settles to zero. The node voltage
    /// itself rings by about a millivolt here, unchanged.
    #[test]
    fn reported_capacitor_current_is_ringing_free_under_trapezoidal() {
        for method in [Method::Trapezoidal, Method::Gear2] {
            let mut ckt = Circuit::new();
            let out = ckt.node("out");
            ckt.add(PinDriver::new("drv", out, GROUND, 0.0, 1.0)).unwrap();
            ckt.add(Capacitor::new("c1", out, GROUND, 1e-9, None)).unwrap();
            let mut eng = AnalogEngine::new(
                "analog",
                ckt,
                Options {
                    method,
                    ..Options::default()
                },
                EngineConfig {
                    max_step: 5e-6,
                    ..EngineConfig::default()
                },
            )
            .unwrap();
            eng.set("drv", "v", 1.0).unwrap();
            let mut k = Kernel::new(SimTime::from_us(50));
            let id = k.add_engine(Box::new(eng));
            for step in 0..4u64 {
                k.run_until(SimTime::from_us(500 + 5 * step)).unwrap();
                let eng = k.engine_as::<AnalogEngine>(id).unwrap();
                let v = eng.value("v(out)").unwrap();
                assert!((v - 1.0).abs() < 5e-3, "{method:?} v {v}");
                // The averaged voltage (what pin currents are computed from)
                // sits closer to the settled value than the ringing one.
                if method == Method::Trapezoidal {
                    let avg = eng.value_averaged("v(out)").unwrap();
                    assert!((avg - 1.0).abs() < 0.2 * (v - 1.0).abs(), "{avg} vs {v}");
                } else {
                    assert_eq!(eng.value_averaged("v(out)"), eng.value("v(out)"));
                }
                let c1 = eng.device_currents(&|n| n == "c1");
                let i = c1[0].1.iter().find(|(n, _)| n == "out").map_or(0.0, |(_, i)| *i);
                // Raw trapezoidal reads about 1 mA (the driver's share of the
                // 1 mV voltage ringing); the average is C dv / h, under 1 µA.
                assert!(i.abs() < 1e-5, "{method:?} step {step}: capacitor current {i}");
            }
        }
    }

    /// Under Gear-2 and TR-BDF2 a step reads the states two points back
    /// (TR-BDF2's BDF2 stage: its stage point and the step's start), so the
    /// re-evaluated device currents need that history too: a capacitor with
    /// ESR (an internal node) charging through 1 kΩ must draw at its plate
    /// what the resistor delivers, and nothing may be left at its internal
    /// node (the pins sum to zero).
    #[test]
    fn l_stable_device_currents_keep_kcl_on_a_charging_capacitor() {
        for method in [Method::Gear2, Method::TrBdf2] {
            kcl_on_a_charging_capacitor(method);
        }
    }

    fn kcl_on_a_charging_capacitor(method: Method) {
        let mut ckt = Circuit::new();
        let src = ckt.node("src");
        let out = ckt.node("out");
        ckt.add(PinDriver::new("drv", src, GROUND, 0.0, 1e-3)).unwrap();
        ckt.add(Resistor::new("r1", src, out, 1_000.0)).unwrap();
        ckt.add(Capacitor::new("c1", out, GROUND, 1e-6, None).with_parasitics(0.5, 0.0))
            .unwrap();
        let mut eng = AnalogEngine::new(
            "analog",
            ckt,
            Options {
                method,
                ..Options::default()
            },
            EngineConfig {
                max_step: 20e-6,
                ..EngineConfig::default()
            },
        )
        .unwrap();
        eng.set("drv", "v", 5.0).unwrap();
        let mut k = Kernel::new(SimTime::from_us(50));
        let id = k.add_engine(Box::new(eng));
        for step in 1..=10u64 {
            // RC = 1 ms: still charging, about 5 mA down to 3 mA.
            k.run_until(SimTime::from_us(50 * step)).unwrap();
            let eng = k.engine_as::<AnalogEngine>(id).unwrap();
            let cur = eng.device_currents(&|n| n == "c1" || n == "r1");
            let at = |dev: &str, node: &str| {
                cur.iter()
                    .find(|(d, _)| d == dev)
                    .and_then(|(_, c)| c.iter().find(|(n, _)| n == node))
                    .map_or(0.0, |(_, i)| *i)
            };
            let (into_c, from_r, back) = (at("c1", "out"), -at("r1", "out"), at("c1", "0"));
            assert!(into_c > 1e-3, "{method:?} step {step}: capacitor current {into_c}");
            assert!(
                (into_c - from_r).abs() < 1e-9 * from_r,
                "{method:?} step {step}: c1 {into_c} vs r1 {from_r}"
            );
            assert!(
                (into_c + back).abs() < 1e-9 * into_c,
                "{method:?} step {step}: c1 pins {into_c} and {back}"
            );
        }
    }
}
