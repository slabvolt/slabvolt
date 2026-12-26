//! Transient analysis with LTE-controlled adaptive steps and breakpoints.

use std::collections::{BTreeMap, VecDeque};

use crate::circuit::{Circuit, LoadParams, Mode, TranSpec};
use crate::integrate::{GAMMA, Integrator, Method, States, TRBDF2_ERROR};
use crate::results::{TranStats, Waveforms};

use super::dc::solve_op;
use super::newton::{NrOutcome, NrParams, newton, singular_error};
use super::{AnalysisError, Options};

/// Transient request (SPICE `.tran tstep tstop [tstart [tmax]] [uic]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TranRequest {
    /// Output step; also bounds the internal step unless `tmax` is set.
    pub tstep: f64,
    /// Stop time.
    pub tstop: f64,
    /// Results before this time are discarded.
    pub tstart: f64,
    /// Largest internal step (0 = `min(tstep, (tstop - tstart) / 50)`).
    pub tmax: f64,
    /// Skip the operating point; start from `.ic` and device `ic=` values.
    pub uic: bool,
    /// Node initial conditions (`.ic v(node)=...`) used with `uic`.
    pub ic: BTreeMap<String, f64>,
}

/// Most steps in a row [`Stepper::rescue`] may take before the run fails.
const MAX_RESCUES: u32 = 32;

fn load_params(mode: Mode, time: f64, tran: TranSpec) -> LoadParams {
    LoadParams {
        mode,
        init_junctions: false,
        src_factor: 1.0,
        gmin: 0.0,
        diag_gmin: 0.0,
        time,
        tran,
        tran_op: false,
        small_signal: false,
        freeze_switches: false,
    }
}

/// An accepted time point: solution and device states.
struct Point {
    t: f64,
    x: Vec<f64>,
    q: Vec<f64>,
}

/// Polynomial extrapolation through the newest `k + 1` history points to
/// time `t` (the Newton starting guess).
fn predict(hist: &VecDeque<Point>, k: usize, t: f64) -> Vec<f64> {
    let pts: Vec<&Point> = hist.iter().rev().take(k + 1).collect();
    let mut out = vec![0.0; pts[0].x.len()];
    for (i, pi) in pts.iter().enumerate() {
        let mut w = 1.0;
        for (j, pj) in pts.iter().enumerate() {
            if i != j {
                w *= (t - pj.t) / (pi.t - pj.t);
            }
        }
        for (o, v) in out.iter_mut().zip(&pi.x) {
            *o += w * v;
        }
    }
    out
}

/// Charge tolerance floor (SPICE `chgtol`).
const CHGTOL: f64 = 1e-14;

/// Largest step allowed by the truncation error of every integrated charge,
/// from the `(order + 1)`-th divided difference of the charge history
/// (the SPICE3 `CKTterr` estimate, in current units).
fn truncation_step(integ: &Integrator, t_new: f64, states: &States, hist: &VecDeque<Point>, opts: &Options) -> f64 {
    let order = integ.order as usize;
    let pts: Vec<(f64, &[f64])> = std::iter::once((t_new, states.now.as_slice()))
        .chain(hist.iter().rev().take(order + 1).map(|p| (p.t, p.q.as_slice())))
        .collect();
    if pts.len() < order + 2 {
        return f64::INFINITY;
    }
    let factor = integ.error_constant();
    let mut best = f64::INFINITY;
    let mut dd = vec![0.0; order + 2];
    for (k, _) in states.charges.iter().enumerate().filter(|(_, c)| **c) {
        for (d, p) in dd.iter_mut().zip(&pts) {
            *d = p.1[k];
        }
        for level in 1..=order + 1 {
            for i in 0..=order + 1 - level {
                dd[i] = (dd[i] - dd[i + 1]) / (pts[i].0 - pts[i + level].0);
            }
        }
        let (q0, q1) = (pts[0].1[k], pts[1].1[k]);
        let (i0, i1) = (pts[0].1[k + 1], pts[1].1[k + 1]);
        let volt_tol = opts.abstol + opts.reltol * i0.abs().max(i1.abs());
        let charge_tol = opts.reltol * q0.abs().max(q1.abs()).max(CHGTOL) / integ.h;
        let tol = volt_tol.max(charge_tol);
        let del = opts.trtol() * tol / opts.abstol.max(factor * dd[0].abs());
        let step = if order == 2 { del.sqrt() } else { del };
        best = best.min(step);
    }
    best
}

/// [`truncation_step`] for a TR-BDF2 step of `h`: Bank et al.'s estimate
/// from the derivatives at the step's start (`start`), its trapezoidal
/// stage (`stage`) and its end (`end`). Their second divided difference
/// over `t`, `t + GAMMA h`, `t + h` is `q''' / 2`, so the estimate needs no
/// history and holds on the first step after a corner. The error is put in
/// [`truncation_step`]'s (SPICE's) terms, the third divided difference
/// `q''' / 6`, so `trtol` means the same for every method.
fn truncation_step_trbdf2(h: f64, start: &[f64], stage: &[f64], end: &[f64], charges: &[bool], opts: &Options) -> f64 {
    let g = GAMMA;
    let mut best = f64::INFINITY;
    for (k, _) in charges.iter().enumerate().filter(|(_, c)| **c) {
        let (f0, fg, f1) = (start[k + 1], stage[k + 1], end[k + 1]);
        let q3 = 2.0 * (f0 / g - fg / (g * (1.0 - g)) + f1 / (1.0 - g)) / (h * h);
        let volt_tol = opts.abstol + opts.reltol * f0.abs().max(f1.abs());
        let charge_tol = opts.reltol * start[k].abs().max(end[k].abs()).max(CHGTOL) / h;
        let tol = volt_tol.max(charge_tol);
        let del = opts.trtol() * tol / opts.abstol.max(-TRBDF2_ERROR * (q3 / 6.0).abs());
        best = best.min(del.sqrt());
    }
    best
}

/// A threshold watch: report when `x[var] - level` changes sign.
///
/// `level` is the constant [`Self::level`] when [`Self::ref_var`] is `None`,
/// otherwise `fraction * x[ref_var]` (so a GPIO V_IH can track a live VDD).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Crossing {
    pub var: usize,
    pub level: f64,
    pub ref_var: Option<usize>,
    pub fraction: f64,
    pub rising: bool,
    pub falling: bool,
}

impl Crossing {
    fn threshold(&self, x: &[f64]) -> f64 {
        match self.ref_var {
            Some(r) => self.fraction * x[r],
            None => self.level,
        }
    }

    fn signed(&self, x: &[f64]) -> f64 {
        x[self.var] - self.threshold(x)
    }

    fn crossed(&self, x0: &[f64], x1: &[f64]) -> bool {
        let (s0, s1) = (self.signed(x0), self.signed(x1));
        (self.rising && s0 < 0.0 && s1 >= 0.0) || (self.falling && s0 > 0.0 && s1 <= 0.0)
    }
}

/// How an accepted step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepEnd {
    /// An ordinary step.
    Free,
    /// Landed on a device breakpoint (source corner) or the horizon.
    Breakpoint,
    /// Landed on the caller's target time.
    Target,
    /// Landed on (just after) a watched threshold crossing.
    Crossing(usize),
}

/// The transient time-stepping state, shared by [`transient`] (one run to
/// `tstop`) and the scheduler engine (advanced slice by slice).
#[derive(Debug)]
pub(crate) struct Stepper {
    tran: TranSpec,
    /// Time of the last accepted point (s).
    pub t: f64,
    h: f64,
    h_prev: f64,
    order: u8,
    hist: VecDeque<Point>,
    /// Solution at `t`.
    pub x: Vec<f64>,
    x_new: Vec<f64>,
    states: States,
    max_step: f64,
    pub h_min: f64,
    bp: f64,
    horizon: f64,
    pub stats: TranStats,
    /// Last accepted step left the solution flat enough that the engine can
    /// jump time without re-solving until a parameter or breakpoint changes.
    pub quiescent: bool,
    /// Steps in a row that only [`Self::rescue`] could take.
    rescues: u32,
    /// Every watch that crossed in the last step that ended on a crossing
    /// ([`StepEnd::Crossing`] names the first): watches on the same node,
    /// or on nodes that cross within `resolution` of each other, all fire.
    pub fired: Vec<usize>,
    /// Integration coefficients of the last accepted step (none before the
    /// first), so a device's current at that point can be re-evaluated.
    last_integ: Option<Integrator>,
    /// Those of the step before it.
    prev_integ: Option<Integrator>,
    /// And the one before that.
    prev2_integ: Option<Integrator>,
    /// The states two points before the last accepted one: a Gear-2 step
    /// reads them (`States::prev2` while it was solved), and `rotate`
    /// drops them, so re-evaluating that step needs this copy.
    q_before_prev2: Vec<f64>,
}

/// Earlier steps and weights for reading currents out of a trapezoidal run.
struct Trail {
    /// Time, solution, history and coefficients of the points one and two
    /// steps back.
    steps: [(f64, Vec<f64>, States, Integrator); 2],
    weights: [f64; 3],
}

impl std::fmt::Debug for Point {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Point({})", self.t)
    }
}

impl Stepper {
    /// Operating point (or `uic` start), initial charges and history.
    /// `horizon` caps the breakpoint search (`tstop` of a `.tran`).
    pub fn start(ckt: &mut Circuit, opts: &Options, req: &TranRequest, horizon: f64) -> Result<Self, AnalysisError> {
        Self::start_at(ckt, opts, req, horizon, 0.0)
    }

    /// Like [`Self::start`], starting the transient clock at `t0` (s).
    pub fn start_at(
        ckt: &mut Circuit,
        opts: &Options,
        req: &TranRequest,
        horizon: f64,
        t0: f64,
    ) -> Result<Self, AnalysisError> {
        ckt.finalize()?;
        let tran = TranSpec {
            tstep: req.tstep,
            tstop: req.tstop,
        };
        let n = ckt.unknowns() + 1;
        let mut states = States::new(ckt.n_states);
        let mut x = vec![0.0; n];
        if req.uic {
            for (name, v) in &req.ic {
                if let Some(var) = ckt.find_node(name).or_else(|| ckt.var_named(name)) {
                    x[var] = *v;
                } else if let Some((var, _)) = ckt
                    .vars()
                    .iter()
                    .enumerate()
                    .skip(1)
                    .find(|(_, info)| info.name.eq_ignore_ascii_case(name))
                {
                    x[var] = *v;
                }
            }
            for d in ckt.devices() {
                d.initial_condition(&mut x);
            }
        } else {
            solve_op(ckt, &mut x, &mut states, opts, Some(tran), false)?;
        }
        // Initial charges, then seed the history.
        let mut rhs = vec![0.0; n];
        let mut lp = load_params(Mode::TranInit, t0, tran);
        lp.gmin = opts.gmin;
        ckt.load(&x, &mut rhs, &lp, &Integrator::default(), &mut states);
        states.seed();

        let span = req.tstop - req.tstart;
        let max_step = if req.tmax > 0.0 {
            req.tmax
        } else {
            req.tstep.min(span / 50.0)
        };
        let h_min = 1e-11 * max_step;
        let h = (req.tstop / 100.0).min(req.tstep) / 10.0;
        let hist = VecDeque::from([Point {
            t: t0,
            x: x.clone(),
            q: states.now.clone(),
        }]);
        let mut st = Self {
            tran,
            t: t0,
            h,
            h_prev: h,
            order: 1,
            hist,
            x_new: x.clone(),
            x,
            states,
            max_step,
            h_min,
            bp: horizon,
            horizon,
            stats: TranStats::default(),
            // The operating point is a DC solution; `uic` initial
            // conditions usually are not, so the first steps must run.
            quiescent: !req.uic,
            rescues: 0,
            fired: Vec::new(),
            last_integ: None,
            prev_integ: None,
            prev2_integ: None,
            q_before_prev2: Vec::new(),
        };
        st.q_before_prev2.clone_from(&st.states.prev2);
        st.bp = st.next_bp(ckt);
        Ok(st)
    }

    /// What each device kept by `keep` draws from every node at the last
    /// accepted point (see `Circuit::device_currents`). The history is put
    /// back as it was while that step was solved, so capacitors and switches
    /// see what the step saw. Before any transient step has been taken (the
    /// engine holds the operating point) the DC equations at that point are
    /// used: capacitors then draw nothing.
    pub fn device_currents(&self, ckt: &mut Circuit, keep: &dyn Fn(&str) -> bool) -> Vec<(String, Vec<f64>)> {
        let mut s = self.states.clone();
        let (p, integ) = match self.last_integ {
            Some(integ) => {
                // `rotate` made `prev` the accepted point and left the point
                // before it in `prev2`: undo that.
                s.now.clone_from(&self.states.prev);
                s.prev.clone_from(&self.states.prev2);
                s.prev2.clone_from(&self.q_before_prev2);
                (load_params(Mode::Tran, self.t, self.tran), integ)
            }
            None => {
                let mut p = load_params(Mode::Dc, self.t, self.tran);
                p.tran_op = true;
                (p, Integrator::default())
            }
        };
        let Some(trail) = self.trail() else {
            return ckt.device_currents(&self.x, &p, &integ, &mut s, keep);
        };
        // The trapezoidal capacitor current flips sign each step once the
        // charge stops moving (i(n) = -i(n-1) + 2 dq / h), so one step's
        // value is not what a device carries. Report the ringing-free
        // combination of the last three steps (see [`Trail`]), re-evaluating
        // each device at the earlier points: the solution, history and step
        // control are not touched, only what is read out.
        let mut older = Vec::new();
        for (t, x, mut st, ig) in trail.steps {
            older.push(ckt.device_currents(&x, &load_params(Mode::Tran, t, self.tran), &ig, &mut st, keep));
        }
        let mut now = ckt.device_currents(&self.x, &p, &integ, &mut s, keep);
        let [w0, w1, w2] = trail.weights;
        for (d, (_, cur)) in now.iter_mut().enumerate() {
            for (v, c) in cur.iter_mut().enumerate() {
                *c = w0 * *c + w1 * older[0][d].1[v] + w2 * older[1][d].1[v];
            }
        }
        now
    }

    /// The two accepted steps before the last, with the history and
    /// coefficients each was solved with, and the weights `[w0, w1, w2]`
    /// that turn the currents at the last three points into the reported
    /// one, when the last step was a second-order trapezoidal one and the
    /// history still holds four points.
    ///
    /// With uniform steps the weights are `0.75, 0.5, -0.25`: the mean of
    /// two steps, `(i(n) + i(n-1)) / 2`, is exact for the rule (the sign
    /// flip cancels) but is the current half a step ago, so it is
    /// extrapolated back to the end of the step from the mean one step
    /// earlier. A flipping residue `r, -r, r` gets weight zero, a steady or
    /// linearly changing current is reproduced.
    fn trail(&self) -> Option<Trail> {
        let last = self.last_integ?;
        let n = self.hist.len();
        if last.method != Method::Trapezoidal || last.order < 2 || n < 4 {
            return None;
        }
        let (i1, i2) = (self.prev_integ?, self.prev2_integ?);
        let step = |k: usize, integ: Integrator| {
            let (pt, p1) = (&self.hist[n - 1 - k], &self.hist[n - 2 - k]);
            let mut s = self.states.clone();
            s.now.clone_from(&pt.q);
            s.prev.clone_from(&p1.q);
            // Only Gear-2 reads two points back; the trapezoidal rule does not.
            s.prev2.clone_from(&p1.q);
            (pt.t, pt.x.clone(), s, integ)
        };
        let (t0, t1, t2) = (self.hist[n - 1].t, self.hist[n - 2].t, self.hist[n - 3].t);
        let k = (t0 - t1) / (t0 - t2);
        let steps = [step(1, i1), step(2, i2)];
        Some(Trail {
            steps,
            weights: [(1.0 + k) / 2.0, 0.5, -k / 2.0],
        })
    }

    /// The solutions one and two accepted steps back with the weights of
    /// [`Self::trail`], when terminal currents are combined over them.
    pub fn averaging_points(&self) -> Option<([&[f64]; 2], [f64; 3])> {
        let t = self.trail()?;
        let n = self.hist.len();
        Some((
            [self.hist[n - 2].x.as_slice(), self.hist[n - 3].x.as_slice()],
            t.weights,
        ))
    }

    /// The shortest step worth taking at the current time: `h_min`, or 64
    /// ulps of `t` once time is large enough that a step of a few ulps
    /// would be mostly rounding. Such a sliver (a slice end a couple of
    /// ulps past the last point) has an `h` known only to tens of percent,
    /// so every capacitor's companion conductance `C/h` turns rounding in
    /// its voltage into amps: with microfarads on a rail Newton then never
    /// settles the source currents. The time it would cover is below the
    /// clock's resolution, so it is skipped rather than solved.
    pub fn h_floor(&self) -> f64 {
        self.h_min.max(self.t.abs() * 64.0 * f64::EPSILON)
    }

    /// The shortest step taken to reach a slice end (the caller's target):
    /// [`Self::h_floor`], or SPICE's minimum breakpoint spacing,
    /// 5e-5 · `max_step` (ngspice `CKTminBreak`), within which a slice end
    /// counts as reached, as ngspice merges breakpoints that close. The
    /// next step starts from the last point, so no time is lost; what
    /// happens at the slice end (a pin or parameter change) acts at most
    /// that much early. A step of a few picoseconds is stiff for no gain:
    /// at 1 ps a 4.7 µF regulator output has a companion conductance of
    /// 10^7 S, and the regulator's high-gain error amplifier then turns the
    /// LU's rounding into a two-cycle Newton cannot leave.
    pub fn min_slice(&self) -> f64 {
        self.h_floor().max(5e-5 * self.max_step)
    }

    fn next_bp(&self, ckt: &Circuit) -> f64 {
        let (t, h_min) = (self.t, self.h_floor());
        ckt.devices()
            .filter_map(|d| d.next_breakpoint(t, &self.tran))
            .filter(|&b| b > t + h_min)
            .fold(self.horizon, f64::min)
    }

    /// The circuit changed at the current time (a source or parameter was
    /// set from outside): restart the history like after a breakpoint.
    pub fn discontinuity(&mut self, ckt: &Circuit) {
        self.hist.retain(|p| p.t == self.t);
        if self.hist.is_empty() {
            self.hist.push_back(Point {
                t: self.t,
                x: self.x.clone(),
                q: self.states.prev.clone(),
            });
        }
        self.order = 1;
        self.h = (0.1 * self.h).max(10.0 * self.h_min);
        self.bp = self.next_bp(ckt);
        self.quiescent = false;
    }

    /// The solution is flat and nothing is due before `target`, so the engine
    /// may jump time without taking Newton steps.
    pub fn can_hold(&self, ckt: &Circuit, target: f64) -> bool {
        self.quiescent
            && self.next_bp(ckt) > target - self.h_min
            && !ckt.devices().any(|d| d.is_changing(self.t, &self.tran))
    }

    /// Advance time to `target` keeping the current solution (a DC hold).
    pub fn hold_to(&mut self, target: f64) {
        if target <= self.t {
            return;
        }
        self.t = target;
        // The solution is unchanged, so only the timestamp moves. Avoid
        // cloning `x`/`q` on every quiet kernel slice.
        if let Some(last) = self.hist.back_mut() {
            last.t = target;
        } else {
            self.hist.push_back(Point {
                t: self.t,
                x: self.x.clone(),
                q: self.states.now.clone(),
            });
        }
    }

    /// Take one accepted step, never beyond `target` (which must be after
    /// `t`). With `watches`, a step that crosses a threshold is redone so
    /// that it ends within `resolution` seconds after the crossing.
    /// Last resort before giving up on a step the solver could not shrink
    /// further: damped Newton with more iterations, then a diagonal-gmin
    /// ramp from 1e-2 S down to nothing, each from the predicted point. It
    /// only runs where the step would otherwise fail, so converging runs
    /// are untouched. Leaves the solution in `x_new` on success.
    fn rescue(&mut self, ckt: &mut Circuit, opts: &Options, integ: &Integrator, t_new: f64, x_pred: &[f64]) -> bool {
        let params = |diag_gmin: f64| {
            let mut load = load_params(Mode::Tran, t_new, self.tran);
            load.diag_gmin = diag_gmin;
            // After the plain damped try, hold the switches where the step
            // started: a latch built from switches (a 555's, inside its
            // hysteresis band near VCC = 0) can flip every iteration.
            load.freeze_switches = true;
            NrParams {
                load,
                max_iter: 4 * opts.itl4,
                damping: Some(opts.damping_step),
                lu_tag: None,
            }
        };
        self.x_new.copy_from_slice(x_pred);
        self.x_new[0] = 0.0;
        let mut p = params(0.0);
        p.load.freeze_switches = false;
        if let NrOutcome::Converged(k) = newton(ckt, &mut self.x_new, &mut self.states, integ, opts, p) {
            self.stats.newton_iterations += k;
            return true;
        }
        let p = params(0.0);
        self.x_new.copy_from_slice(x_pred);
        self.x_new[0] = 0.0;
        if let NrOutcome::Converged(k) = newton(ckt, &mut self.x_new, &mut self.states, integ, opts, p) {
            self.stats.newton_iterations += k;
            return true;
        }
        self.x_new.copy_from_slice(x_pred);
        self.x_new[0] = 0.0;
        let mut g = 1e-2;
        loop {
            let p = params(g);
            match newton(ckt, &mut self.x_new, &mut self.states, integ, opts, p) {
                NrOutcome::Converged(k) => self.stats.newton_iterations += k,
                _ => break,
            }
            if g == 0.0 {
                return true;
            }
            g = if g / 10.0 < opts.gmin.max(1e-15) { 0.0 } else { g / 10.0 };
        }
        // Source stepping at this time point: the independent sources ramp
        // from zero to their value in adaptive steps, each solve starting
        // from the last; the final solve is the step's own equations.
        self.x_new.fill(0.0);
        let mut good = self.x_new.clone();
        let (mut src, mut ds, mut first) = (0.0f64, 0.1f64, true);
        while first || src < 1.0 {
            let next = if first { 0.0 } else { (src + ds).min(1.0) };
            let mut p = params(0.0);
            p.load.src_factor = next;
            match newton(ckt, &mut self.x_new, &mut self.states, integ, opts, p) {
                NrOutcome::Converged(k) => {
                    self.stats.newton_iterations += k;
                    good.copy_from_slice(&self.x_new);
                    src = next;
                    first = false;
                    ds = (ds * 2.0).min(0.25);
                }
                _ if first => return false,
                _ => {
                    self.x_new.copy_from_slice(&good);
                    ds *= 0.25;
                    if ds < 1e-4 {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub fn step(
        &mut self,
        ckt: &mut Circuit,
        opts: &Options,
        target: f64,
        watches: &[Crossing],
        resolution: f64,
    ) -> Result<StepEnd, AnalysisError> {
        let h_min = self.h_min;
        if target - self.t < self.min_slice() && target < self.bp {
            // A sliver to the caller's target: nothing to solve (see
            // `min_slice`), the target counts as reached.
            return Ok(StepEnd::Target);
        }
        if self.bp <= self.t + self.h_floor() {
            // A hold (`hold_to`) ended on this corner without a step: treat
            // it as reached, as a step that hit it would have, rather than
            // stepping by zero towards it.
            self.stats.breakpoints += 1;
            let t = self.t;
            self.hist.retain(|p| p.t == t);
            self.order = 1;
            self.bp = self.next_bp(ckt);
            self.h = (0.1 * self.h.min(self.bp - self.t)).max(10.0 * h_min);
        }
        let mut clip: Option<f64> = None;
        // A TR-BDF2 step's trapezoidal stage moves `prev`/`prev2` to the
        // stage point; a retried step puts them back first.
        let mut staged: Option<(Vec<f64>, Vec<f64>)> = None;
        let mut redo = 0;
        let mut sw_redo = 0;
        let h0 = self.h;
        loop {
            if let Some((p, p2)) = staged.take() {
                self.states.prev = p;
                self.states.prev2 = p2;
            }
            let mut h = self.h.min(self.max_step);
            let h_free = h;
            let mut hit = false;
            let bp = self.bp;
            let t = self.t;
            if t + h >= bp - h_min {
                h = bp - t;
                hit = true;
            } else if t + 2.0 * h > bp {
                h = (bp - t) / 2.0;
            }
            // Caller's target or a crossing estimate, whichever is earlier.
            let stop = clip.map_or(target, |c| c.min(target));
            let mut at_target = false;
            if t + h >= stop - h_min && stop < bp - h_min {
                h = stop - t;
                hit = false;
                at_target = true;
            }
            let t_new = if hit {
                bp
            } else if at_target {
                stop
            } else {
                t + h
            };
            let k_pred = (self.order as usize).min(self.hist.len() - 1);
            let integ = if opts.method == Method::TrBdf2 && self.order == 2 {
                // Trapezoidal stage to t + GAMMA h.
                let h1 = GAMMA * h;
                let t_g = t + h1;
                let tr = Integrator::new(Method::Trapezoidal, 2, h1, self.h_prev);
                self.x_new.copy_from_slice(&predict(&self.hist, k_pred, t_g));
                self.x_new[0] = 0.0;
                let p = NrParams {
                    load: load_params(Mode::Tran, t_g, self.tran),
                    max_iter: opts.itl4,
                    damping: None,
                    // Both stages share the coefficient 2 / (GAMMA h): one
                    // factorisation can serve several stages and steps.
                    lu_tag: Some(tr.ag0),
                };
                match newton(ckt, &mut self.x_new, &mut self.states, &tr, opts, p) {
                    NrOutcome::Converged(k) => self.stats.newton_iterations += k,
                    NrOutcome::Singular(v) => return Err(singular_error(ckt, Some(v))),
                    NrOutcome::NoConvergence => {
                        self.stats.newton_iterations += opts.itl4;
                        self.stats.rejected_newton += 1;
                        // Backward Euler from here, as after any failed step.
                        self.h = h / 8.0;
                        self.order = 1;
                        if self.h < h_min {
                            return Err(AnalysisError::TimestepTooSmall {
                                time: t,
                                reason: "Newton did not converge".into(),
                            });
                        }
                        continue;
                    }
                }
                // BDF2 stage from t and the stage point: `prev2` is the
                // step's start, `prev` the stage.
                let stage = self.states.now.clone();
                let start = std::mem::replace(&mut self.states.prev, stage);
                let before = std::mem::replace(&mut self.states.prev2, start);
                staged = Some((self.states.prev2.clone(), before));
                Integrator::new(Method::TrBdf2, 2, h - h1, h1)
            } else {
                Integrator::new(opts.method, self.order, h, self.h_prev)
            };
            let x_pred = match &staged {
                // The BDF2 stage starts from the line through the step's
                // start and its stage point: fresher than the history.
                Some(_) => {
                    let r = (t_new - t) / (GAMMA * h) - 1.0;
                    self.x_new.iter().zip(&self.x).map(|(g, s)| g + r * (g - s)).collect()
                }
                None => predict(&self.hist, k_pred, t_new),
            };
            self.x_new.copy_from_slice(&x_pred);
            self.x_new[0] = 0.0;
            let p = NrParams {
                load: load_params(Mode::Tran, t_new, self.tran),
                max_iter: opts.itl4,
                damping: None,
                lu_tag: staged.is_some().then_some(integ.ag0),
            };
            match newton(ckt, &mut self.x_new, &mut self.states, &integ, opts, p) {
                NrOutcome::Converged(k) => {
                    self.stats.newton_iterations += k;
                    self.rescues = 0;
                }
                NrOutcome::Singular(v) => return Err(singular_error(ckt, Some(v))),
                NrOutcome::NoConvergence if sw_redo > 0 && sw_redo < 60 => {
                    // Chasing a switch crossing made Newton fail: take the
                    // step without the chase (the old end-of-step flip).
                    self.stats.newton_iterations += opts.itl4;
                    self.stats.rejected_newton += 1;
                    sw_redo = 60;
                    clip = None;
                    self.h = h0;
                    continue;
                }
                NrOutcome::NoConvergence => {
                    self.stats.newton_iterations += opts.itl4;
                    self.stats.rejected_newton += 1;
                    // Bounded: a run of rescued steps at the minimum step
                    // is a crawl, not progress, so it ends in the error.
                    if h / 8.0 < h_min && self.rescues < MAX_RESCUES && self.rescue(ckt, opts, &integ, t_new, &x_pred) {
                        // Damped Newton, a gmin ramp or source stepping
                        // converged where shrinking the step could not.
                        self.rescues += 1;
                    } else {
                        self.h = h / 8.0;
                        self.order = 1;
                        if self.h < h_min {
                            return Err(AnalysisError::TimestepTooSmall {
                                time: t,
                                reason: "Newton did not converge".into(),
                            });
                        }
                        continue;
                    }
                }
            }

            // Charge-based truncation error (SPICE CKTterr), skipped on the
            // first step after a breakpoint where there is no usable history.
            // A TR-BDF2 step's `prev` is its stage point; switches compare
            // their state with the step's start, so put that back while they
            // are asked.
            let start_prev = |st: &mut States, staged: &mut Option<(Vec<f64>, Vec<f64>)>| {
                if let Some((p, _)) = staged.as_mut() {
                    std::mem::swap(&mut st.prev, p);
                }
            };
            start_prev(&mut self.states, &mut staged);
            let switched = ckt
                .devices()
                .any(|d| d.state_crossing(&self.x, &self.x_new, &self.states).is_some());
            start_prev(&mut self.states, &mut staged);
            let mut h_lte = f64::INFINITY;
            if staged.is_some() && switched {
                // A switch flipped inside the step: the error estimate
                // spans the jump, and the switch handling below cuts the
                // step at the flip and restarts the history there.
            } else if staged.is_some() {
                h_lte = truncation_step_trbdf2(
                    h,
                    &self.states.prev2,
                    &self.states.prev,
                    &self.states.now,
                    &self.states.charges,
                    opts,
                );
                if h_lte < 0.9 * h {
                    self.stats.rejected_lte += 1;
                    self.h = h_lte.max(h / 8.0);
                    if self.h < h_min {
                        return Err(AnalysisError::TimestepTooSmall {
                            time: t,
                            reason: "truncation error above tolerance".into(),
                        });
                    }
                    continue;
                }
            } else if self.hist.len() > self.order as usize {
                h_lte = truncation_step(&integ, t_new, &self.states, &self.hist, opts);
                if h_lte < 0.9 * h {
                    self.stats.rejected_lte += 1;
                    self.h = h_lte.max(h / 8.0);
                    self.order = 1.max(self.order.min(self.hist.len() as u8 - 1));
                    if self.h < h_min {
                        return Err(AnalysisError::TimestepTooSmall {
                            time: t,
                            reason: "truncation error above tolerance".into(),
                        });
                    }
                    continue;
                }
            }

            // Threshold crossings: shorten the step to the (linearly
            // interpolated) crossing until it lands within `resolution`.
            let mut fired = None;
            let mut all = Vec::new();
            for (k, w) in watches.iter().enumerate() {
                if w.crossed(&self.x, &self.x_new) {
                    let s0 = w.signed(&self.x);
                    let s1 = w.signed(&self.x_new);
                    let tc = t + (t_new - t) * s0 / (s0 - s1);
                    if t_new - tc > resolution && redo < 12 && t_new - t > resolution {
                        let c = clip.map_or(tc, |c: f64| c.min(tc));
                        clip = Some(c.max(t + 0.5 * resolution.min(t_new - t)));
                        fired = Some(usize::MAX);
                        break;
                    }
                    fired.get_or_insert(k);
                    all.push(k);
                }
            }
            // Switch events: a switch that flipped inside the step acted
            // over all of it, so redo the step to end within `sw_res` after
            // the control crossed its threshold (independent of max_step).
            let mut flipped = false;
            start_prev(&mut self.states, &mut staged);
            if fired != Some(usize::MAX) {
                let sw_res = (1e-4 * self.max_step).max(10.0 * h_min);
                for d in ckt.devices() {
                    let Some((s0, s1)) = d.state_crossing(&self.x, &self.x_new, &self.states) else {
                        continue;
                    };
                    flipped = true;
                    if s0 * s1 < 0.0 && t_new - t > sw_res && sw_redo < 60 {
                        let tc = t + (t_new - t) * s0 / (s0 - s1);
                        if t_new - tc > sw_res {
                            let c = clip.map_or(tc, |c: f64| c.min(tc));
                            clip = Some(c.max(t + 0.5 * sw_res.min(t_new - t)));
                            fired = Some(usize::MAX);
                            sw_redo += 1;
                            break;
                        }
                    }
                }
            }
            start_prev(&mut self.states, &mut staged);
            if fired == Some(usize::MAX) {
                redo += 1;
                self.h = h;
                continue;
            }

            // Accept.
            // A sliver step (a slice end a few ulps past the last point) moves
            // nothing measurable, so it cannot show the solution is flat: it
            // keeps the verdict of the step before it. Judged on its own, a
            // 1e-16 s step would call a spinning motor's shaft "quiet" and the
            // engine would then hold it at that speed.
            let sliver = t_new - t < 1e-3 * self.max_step;
            let quiet = fired.is_none() && !hit && (!sliver || self.quiescent) && {
                let dt = (t_new - t).max(self.h_min);
                let mut max_dx: f64 = 0.0;
                for (a, b) in self.x.iter().zip(self.x_new.iter()) {
                    max_dx = max_dx.max((b - a).abs());
                }
                max_dx / dt * self.max_step <= opts.vntol
            };
            self.t = t_new;
            self.prev2_integ = self.prev_integ;
            self.prev_integ = self.last_integ;
            self.last_integ = Some(integ);
            self.q_before_prev2.clone_from(&self.states.prev2);
            self.states.rotate();
            self.x.copy_from_slice(&self.x_new);
            self.stats.accepted += 1;
            self.quiescent = quiet;
            // A TR-BDF2 step was last solved as its BDF2 stage.
            self.h_prev = integ.h;
            let mut h_next = (2.0 * h).min(h_lte);
            let end = if hit {
                self.stats.breakpoints += 1;
                self.hist.clear();
                self.bp = self.next_bp(ckt);
                // Restart gently after a corner (as SPICE does).
                h_next = (0.1 * h.min(self.bp - self.t)).max(10.0 * h_min);
                StepEnd::Breakpoint
            } else if at_target {
                // A slice end is not a discontinuity: keep the history and
                // carry on with the step the error control wanted.
                h_next = h_free.min(h_lte).max(h);
                StepEnd::Target
            } else {
                StepEnd::Free
            };
            if flipped && !hit {
                // A switch flipped: the circuit is discontinuous here, so
                // restart the history and the step size like at a corner.
                self.hist.clear();
                h_next = (0.1 * h).max(10.0 * h_min);
            }
            self.hist.push_back(Point {
                t: self.t,
                x: self.x.clone(),
                q: self.states.now.clone(),
            });
            while self.hist.len() > 4 {
                self.hist.pop_front();
            }
            // Second order needs three history points for its error estimate;
            // TR-BDF2's needs none, only a backward Euler step after a corner.
            let need = if opts.method == Method::TrBdf2 { 2 } else { 3 };
            self.order = if self.hist.len() >= need { 2 } else { 1 };
            self.h = h_next;
            self.fired = all;
            return Ok(match fired {
                Some(k) => StepEnd::Crossing(k),
                None if at_target && clip.is_some_and(|c| c < target) => StepEnd::Free,
                None => end,
            });
        }
    }

    /// Final statistics.
    pub fn finish_stats(&self, ckt: &Circuit) -> TranStats {
        let mut s = self.stats;
        s.factorisations = ckt.system.as_ref().map_or(0, |s| s.stats().factorisations);
        s
    }
}

/// Run a transient analysis.
pub fn transient(ckt: &mut Circuit, opts: &Options, req: &TranRequest) -> Result<Waveforms, AnalysisError> {
    let (tstep, tstop) = (req.tstep, req.tstop);
    if !(tstep > 0.0 && tstop > 0.0 && req.tstart >= 0.0 && req.tstart < tstop) {
        return Err(AnalysisError::Invalid(format!(
            ".tran needs 0 < tstep, 0 <= tstart < tstop (got {tstep}, {tstop}, {})",
            req.tstart
        )));
    }
    let mut st = Stepper::start(ckt, opts, req, tstop)?;
    let mut out = Waveforms::new(ckt, "time".into());
    if req.tstart <= 0.0 {
        out.push(ckt, 0.0, &st.x);
    }
    while st.t < tstop - st.h_min {
        st.step(ckt, opts, f64::INFINITY, &[], 0.0)?;
        if st.t >= req.tstart {
            out.push(ckt, st.t, &st.x);
        }
    }
    out.stats = st.finish_stats(ckt);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slice end two ulps past the last point, on a moving rail with
    /// microfarads across an ideal source: solving that step turns
    /// rounding into capacitor current (it moved the source's current by
    /// 15 %). It is below the clock's resolution, so it is a reached
    /// target, not a step.
    #[test]
    fn a_sliver_to_the_target_is_not_solved() {
        let deck = slabvolt_netlist::spice::parse_str(
            "rail\nV1 rail 0 SIN(3.3 0.05 1k)\nC1 rail 0 4.7u\nC2 rail 0 1u\nR1 rail out 10k\nC3 out 0 50p\n.tran 200n 20m\n.end\n",
        )
        .unwrap();
        let mut b = crate::netlist::build(&deck).unwrap();
        let req = b.tran_request(&b.analyses[0]).unwrap();
        let mut st = Stepper::start(&mut b.circuit, &b.options, &req, 20e-3).unwrap();
        let t_end = 15.629062337e-3;
        while st.t < t_end - st.min_slice() {
            st.step(&mut b.circuit, &b.options, t_end, &[], 0.0).unwrap();
        }
        let (t, x) = (st.t, st.x.clone());
        let sliver = t + 2.0 * f64::EPSILON * t;
        assert!(sliver > t && sliver - t > st.h_min, "a real sliver: {:e}", sliver - t);
        let end = st.step(&mut b.circuit, &b.options, sliver, &[], 0.0).unwrap();
        assert!(matches!(end, StepEnd::Target), "{end:?}");
        assert_eq!((st.t, &st.x), (t, &x), "nothing was solved");
        // So is a slice end 1 ps on (below 5e-5 · 200 ns = 10 ps), as
        // ngspice merges breakpoints that close; 20 ps on is a step.
        let end = st.step(&mut b.circuit, &b.options, t + 1e-12, &[], 0.0).unwrap();
        assert!(matches!(end, StepEnd::Target) && st.t == t, "{end:?}");
        st.step(&mut b.circuit, &b.options, t + 20e-12, &[], 0.0).unwrap();
        assert_eq!(st.t, t + 20e-12);
        // The run carries on normally from there.
        st.step(&mut b.circuit, &b.options, 16e-3, &[], 0.0).unwrap();
        assert!(st.t > t);
    }

    /// `v(out)` minus the exact `1 - exp(-t / tau)` at every accepted step of
    /// a 1 V step into R1-C1 (`tau`), run to `t_end` at steps of `h` (the
    /// error control is switched off with a huge `trtol`).
    fn rc_errors(method: &str, tau: f64, h: f64, t_end: f64) -> Vec<(f64, f64)> {
        let deck = slabvolt_netlist::spice::parse_str(&format!(
            "rc\nV1 in 0 DC 1\nR1 in out 1k\nC1 out 0 {c} IC=0\n.options trtol=1e12 method={method}\n.tran {h} {t_end} 0 {h} uic\n.end\n",
            c = tau / 1e3
        ))
        .unwrap();
        let mut b = crate::netlist::build(&deck).unwrap();
        let req = b.tran_request(&b.analyses[0]).unwrap();
        let mut st = Stepper::start(&mut b.circuit, &b.options, &req, t_end).unwrap();
        let out = b.circuit.find_node("out").unwrap();
        let mut errs = Vec::new();
        while st.t < t_end - st.min_slice() {
            st.step(&mut b.circuit, &b.options, t_end, &[], 0.0).unwrap();
            errs.push((st.t, st.x[out] - (1.0 - (-st.t / tau).exp())));
        }
        errs
    }

    /// TR-BDF2 on an RC step: the error at a fixed time falls four-fold
    /// when the step halves (second order) and keeps one sign from step to
    /// step (no flips). With the step 20 time constants long the start-up error dies
    /// within a few steps (L-stability), where the trapezoidal rule's
    /// flips sign every step and barely shrinks.
    #[test]
    fn trbdf2_is_second_order_and_does_not_ring() {
        let at = |h: f64| rc_errors("trbdf2", 1e-3, h, 2e-3).last().unwrap().1;
        let (e1, e2, e3) = (at(40e-6), at(20e-6), at(10e-6));
        for (a, b) in [(e1, e2), (e2, e3)] {
            assert!((3.5..4.5).contains(&(a / b)), "order: {e1:e} {e2:e} {e3:e}");
        }
        // Smooth, not ringing: the start-up steps' error (backward Euler
        // after the corner) crosses zero once into the method's own.
        let e = rc_errors("trbdf2", 1e-3, 20e-6, 2e-3);
        let flips = e.windows(2).filter(|w| w[0].1 * w[1].1 < 0.0).count();
        assert!(flips <= 1, "{flips} sign changes: {e:?}");
        // Settled error after 10 steps of 20 us on a 1 us RC.
        let residue = |method: &str| rc_errors(method, 1e-6, 20e-6, 1e-3)[12].1.abs();
        assert!(residue("trbdf2") < 1e-9, "trbdf2 {:e}", residue("trbdf2"));
        assert!(residue("trap") > 1e-3, "trap {:e}", residue("trap"));
    }

    /// TR-BDF2's two stages share one Jacobian scale (`2 / (GAMMA h)`), so
    /// at a steady step its Newton solves reuse one factorisation (modified
    /// Newton) for most iterations, and a diode circuit stays as close to a
    /// much tighter Newton tolerance's waveform as plain Newton does (0.2 mV
    /// here; a remainder of a tenth of the tolerance per step gave 0.8 mV).
    #[test]
    fn trbdf2_reuses_its_factorisation() {
        let run = |reltol: &str| {
            let deck = slabvolt_netlist::spice::parse_str(&format!(
                "rect\nV1 in 0 SIN(0 2 1k)\nR1 in out 1k\nD1 out 0 dm\nC1 out 0 100n\n.model dm D(is=1e-14)\n\
                 .options method=trbdf2 reltol={reltol}\n.tran 5u 2m 0 5u\n.end\n"
            ))
            .unwrap();
            let mut b = crate::netlist::build(&deck).unwrap();
            let req = b.tran_request(&b.analyses[0]).unwrap();
            let mut st = Stepper::start(&mut b.circuit, &b.options, &req, 2e-3).unwrap();
            let out = b.circuit.find_node("out").unwrap();
            let mut v = Vec::new();
            while st.t < 2e-3 - st.min_slice() {
                st.step(&mut b.circuit, &b.options, 2e-3, &[], 0.0).unwrap();
                v.push((st.t, st.x[out]));
            }
            let f = b.circuit.system.as_ref().unwrap().stats().factorisations;
            (v, st.stats.newton_iterations as u64, f)
        };
        let (v, iters, factors) = run("1e-3");
        let (tight, _, _) = run("1e-7");
        let at = |w: &[(f64, f64)], t: f64| {
            crate::results::interpolate(
                &w.iter().map(|p| p.0).collect::<Vec<_>>(),
                &w.iter().map(|p| p.1).collect::<Vec<_>>(),
                t,
            )
        };
        for k in 1..20 {
            let t = k as f64 * 1e-4;
            let (a, b) = (at(&v, t), at(&tight, t));
            assert!((a - b).abs() < 1e-3 * b.abs().max(0.1), "t {t:e}: {a} vs {b}");
        }
        assert!(factors * 10 < iters, "{factors} factorisations for {iters} iterations");
    }
}
