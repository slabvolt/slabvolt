//! Component stress states, first slice (V1, #143).
//!
//! Each placed component is checked every committed sample against the
//! limits its part pack gives: cited [interface.limits], [electrical]
//! ratings, and generic package ratings marked "assumed" when the pack has
//! none. The worst check sets the part's state: Normal (below 80 % of every
//! limit), Warning (80 % to 100 %), OverLimit (above a limit) and Damaged
//! (held over a limit for the damage time; latched until reset). Stress is
//! only observed: it never changes the simulation.
//!
//! Continuous limits (LED forward current, resistor power) are judged on a
//! windowed, period-aligned average so PWM does not raise false alarms;
//! voltage limits use the peak in the step.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use slabvolt_component_api::Health;
use slabvolt_engine::Session;
use slabvolt_instruments::stats::average_periods;
use slabvolt_parts::PartFile;

use crate::CircuitFile;
use crate::library::PartsIndex;

/// Fraction of a limit at which a part enters Warning.
pub const WARNING_RATIO: f64 = 0.8;

/// Time held over a limit before the part latches Damaged (s). A V1 default
/// for the design note's "simple time-above-abs-max rules".
pub const DAMAGE_AFTER_S: f64 = 10e-3;

/// Averaging window for continuous limits when no switching period is seen (s).
const AVG_WINDOW_S: f64 = 2e-3;

/// Samples older than this are dropped (s).
const HISTORY_S: f64 = 50e-3;

/// Assumed power rating of a chip resistor whose pack gives none (W): the
/// 0603 thick-film parts the demo boards use are rated 100 mW.
const ASSUMED_RESISTOR_POWER_W: f64 = 0.1;

/// Reverse voltage on a polarized capacitor above which it counts as
/// reversed (V); below it, solver noise around 0 V is ignored.
const REVERSE_NOISE_V: f64 = 0.1;

/// A component's stress state, ordered from least to most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StressState {
    /// Below 80 % of every limit.
    Normal,
    /// At least 80 % of a limit, or a Health warning from the part.
    Warning,
    /// Above a limit.
    OverLimit,
    /// Held over a limit for the damage time, or a Health damage report. Latched.
    Damaged,
}

impl StressState {
    /// Lower-case name used in summaries and the event log.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warning => "warning",
            Self::OverLimit => "over-limit",
            Self::Damaged => "damaged",
        }
    }
}

/// One quantity checked against one limit.
#[derive(Debug, Clone, PartialEq)]
pub struct StressCheck {
    /// What is checked, e.g. "forward current", "power", "reverse voltage".
    pub quantity: String,
    /// Pin, when the check is per pin (e.g. "GPIO8").
    pub pin: Option<String>,
    /// Present value in SI units (averaged for continuous limits).
    pub value: f64,
    /// The limit in SI units.
    pub limit: f64,
    /// Unit label ("A", "V", "W").
    pub unit: String,
    /// value / limit.
    pub ratio: f64,
    /// Where the limit comes from (datasheet citation, "[electrical] power", or "assumed").
    pub source: String,
    /// True when the limit is a generic package rating, not from the pack.
    pub assumed: bool,
}

/// The latest stress of one component.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentStress {
    /// Reference designator.
    pub refdes: String,
    /// Current state (Damaged stays latched).
    pub state: StressState,
    /// Every check evaluated at the latest sample.
    pub checks: Vec<StressCheck>,
    /// Health message from the part's own commit, if it reported one.
    pub health: Option<String>,
    /// Time spent over a limit since the last time it was within it (s).
    pub over_limit_s: f64,
}

impl ComponentStress {
    /// The check with the highest ratio, if any.
    #[must_use]
    pub fn worst(&self) -> Option<&StressCheck> {
        self.checks.iter().max_by(|a, b| a.ratio.total_cmp(&b.ratio))
    }
}

/// A change of a component's stress state.
#[derive(Debug, Clone, PartialEq)]
pub struct StressEvent {
    /// Virtual time (s).
    pub time: f64,
    /// Component.
    pub refdes: String,
    /// Previous state.
    pub from: StressState,
    /// New state.
    pub to: StressState,
    /// One line naming the component, the states and the rating involved.
    pub message: String,
}

/// How a limit is judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judgement {
    /// Windowed average (continuous rating).
    Average,
    /// Instantaneous value.
    Peak,
    /// Instantaneous, but exceeding the limit is only a Warning (a
    /// recommended operating range, not an absolute maximum).
    Recommended,
}

#[derive(Debug, Clone)]
struct Tracked {
    refdes: String,
    kind: String,
    part: Option<PartFile>,
}

#[derive(Debug, Default)]
struct History {
    samples: BTreeMap<String, Vec<(f64, f64)>>,
}

/// Tracks stress for every component of one circuit across samples.
#[derive(Debug)]
pub struct StressMonitor {
    ground: String,
    tracked: Vec<Tracked>,
    history: BTreeMap<String, History>,
    current: BTreeMap<String, ComponentStress>,
    events: Vec<StressEvent>,
    last_time: Option<f64>,
}

fn electrical(part: &PartFile, key: &str) -> Option<(Option<f64>, Option<f64>, Option<f64>)> {
    let t = part.electrical.get(key)?.as_table()?;
    let num = |k: &str| {
        t.get(k)
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
    };
    Some((num("min"), num("typ"), num("max")))
}

fn cited(
    part: &PartFile,
    pick: fn(&slabvolt_parts::interface::LimitsSpec) -> &Option<slabvolt_parts::interface::CitedValue>,
) -> Option<(f64, String)> {
    let cv = pick(part.interface.as_ref()?.limits.as_ref()?).as_ref()?;
    let v = cv.effective_value()?;
    let src = cv
        .source
        .as_ref()
        .map(|s| s.format_citation(part.part.datasheet.as_deref()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "part pack [interface.limits]".to_owned());
    Some((v, src))
}

fn pin_index(pins: &[String], names: &[&str]) -> Option<usize> {
    pins.iter()
        .position(|p| names.iter().any(|n| p.eq_ignore_ascii_case(n)))
}

impl StressMonitor {
    /// A monitor for file, taking limits from parts.
    #[must_use]
    pub fn new(file: &CircuitFile, parts: &PartsIndex) -> Self {
        let tracked = file
            .components
            .iter()
            .map(|c| {
                let part = parts.get(c.part_id()).cloned();
                let kind = part
                    .as_ref()
                    .and_then(|p| p.analog.as_ref().map(|a| a.kind.clone()))
                    .unwrap_or_default();
                Tracked {
                    refdes: c.reference().to_owned(),
                    kind,
                    part,
                }
            })
            .collect();
        Self {
            ground: file.circuit.ground.get_ref().to_lowercase(),
            tracked,
            history: BTreeMap::new(),
            current: BTreeMap::new(),
            events: Vec::new(),
            last_time: None,
        }
    }

    /// Forget latched damage, history and events (a reset run).
    pub fn reset(&mut self) {
        self.history.clear();
        self.current.clear();
        self.events.clear();
        self.last_time = None;
    }

    /// Evaluate every component at the session's current time, given the
    /// Health results of the latest Session::commit.
    pub fn observe(&mut self, session: &mut Session, health: &[(String, Health)]) {
        let now = session.now().as_secs_f64();
        let dt = self.last_time.map_or(0.0, |t| (now - t).max(0.0));
        self.last_time = Some(now);
        let placed: Vec<(String, BTreeMap<String, String>)> = session
            .components()
            .iter()
            .map(|c| (c.component.info().refdes.clone(), c.pin_nets.clone()))
            .collect();
        for t in self.tracked.clone() {
            let Some((_, pin_nets)) = placed.iter().find(|(r, _)| r.eq_ignore_ascii_case(&t.refdes)) else {
                continue;
            };
            let pins: Vec<String> = session
                .components()
                .iter()
                .find(|c| c.component.info().refdes.eq_ignore_ascii_case(&t.refdes))
                .map(|c| c.component.info().pins.iter().map(|p| p.name.clone()).collect())
                .unwrap_or_default();
            let volts: Vec<Option<f64>> = pins
                .iter()
                .map(|p| {
                    let net = pin_nets.get(p)?;
                    if net.is_empty() {
                        return None;
                    }
                    if net.to_lowercase() == self.ground {
                        Some(0.0)
                    } else {
                        session.value_averaged(&format!("v({net})"))
                    }
                })
                .collect();
            let currents = if session.reports_terminal_currents(&t.refdes) {
                session.terminal_currents(&t.refdes)
            } else {
                None
            };
            let h = health
                .iter()
                .find(|(r, _)| r.eq_ignore_ascii_case(&t.refdes))
                .map(|(_, h)| h);
            let checks = self.checks_for(&t, &pins, &volts, currents.as_deref(), now);
            self.update(&t.refdes, checks, h, now, dt);
        }
    }

    fn record(&mut self, refdes: &str, key: &str, now: f64, value: f64) -> Vec<(f64, f64)> {
        let h = self.history.entry(refdes.to_owned()).or_default();
        let s = h.samples.entry(key.to_owned()).or_default();
        if s.last().is_none_or(|(t, _)| now > *t) {
            s.push((now, value));
        }
        s.retain(|(t, _)| *t >= now - HISTORY_S);
        s.clone()
    }

    fn averaged(&mut self, refdes: &str, key: &str, now: f64, value: f64) -> f64 {
        let s = self.record(refdes, key, now, value);
        let swing = s.iter().map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max)
            - s.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
        let high = s.iter().map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max) - 0.5 * swing;
        average_periods(&s, &s, now, high, 2, AVG_WINDOW_S)
    }

    fn checks_for(
        &mut self,
        t: &Tracked,
        pins: &[String],
        volts: &[Option<f64>],
        currents: Option<&[f64]>,
        now: f64,
    ) -> Vec<(StressCheck, Judgement)> {
        let mut out = Vec::new();
        let Some(part) = t.part.as_ref() else {
            return out;
        };
        let v = |i: usize| volts.get(i).copied().flatten();
        let i_at = |i: usize| currents.and_then(|c| c.get(i).copied());
        let two_pin_v = || match (v(0), v(1)) {
            (Some(a), Some(b)) => Some(a - b),
            _ => None,
        };
        let push = |out: &mut Vec<(StressCheck, Judgement)>,
                    quantity: &str,
                    pin: Option<String>,
                    value: f64,
                    limit: f64,
                    unit: &str,
                    source: String,
                    assumed: bool,
                    j: Judgement| {
            if limit > 0.0 && value.is_finite() {
                out.push((
                    StressCheck {
                        quantity: quantity.to_owned(),
                        pin,
                        value,
                        limit,
                        unit: unit.to_owned(),
                        ratio: value / limit,
                        source,
                        assumed,
                    },
                    j,
                ));
            }
        };
        match t.kind.as_str() {
            "resistor" => {
                if let (Some(dv), Some(i)) = (two_pin_v(), i_at(0)) {
                    let p = (dv * i).abs();
                    let p = self.averaged(&t.refdes, "power", now, p);
                    let (limit, source, assumed) = match cited(part, |l| &l.p_max).or_else(|| {
                        electrical(part, "power")
                            .and_then(|(_, _, m)| m)
                            .map(|m| (m, "[electrical] power".to_owned()))
                    }) {
                        Some((l, s)) => (l, s, false),
                        None => (ASSUMED_RESISTOR_POWER_W, "assumed".to_owned(), true),
                    };
                    push(
                        &mut out,
                        "power",
                        None,
                        p,
                        limit,
                        "W",
                        source,
                        assumed,
                        Judgement::Average,
                    );
                }
            }
            "potentiometer" => {
                if let Some(c) = currents {
                    let p: f64 = c.iter().zip(volts).filter_map(|(i, v)| v.map(|v| v * i)).sum();
                    let p = self.averaged(&t.refdes, "power", now, p.abs());
                    if let Some((_, _, Some(limit))) = electrical(part, "power") {
                        push(
                            &mut out,
                            "power",
                            None,
                            p,
                            limit,
                            "W",
                            "[electrical] power".to_owned(),
                            false,
                            Judgement::Average,
                        );
                    }
                }
            }
            "led" | "diode" => {
                let pol = part.interface.as_ref().and_then(|i| i.polarity.as_ref());
                let a = pol
                    .map(|p| p.positive.as_str())
                    .and_then(|n| pin_index(pins, &[n]))
                    .or_else(|| pin_index(pins, &["A"]))
                    .unwrap_or(0);
                let k = pol
                    .map(|p| p.negative.as_str())
                    .and_then(|n| pin_index(pins, &[n]))
                    .or_else(|| pin_index(pins, &["K"]))
                    .unwrap_or(1);
                if let Some(i) = i_at(a) {
                    let fwd = self.averaged(&t.refdes, "forward current", now, i.max(0.0));
                    let limit = cited(part, |l| &l.if_max)
                        .or_else(|| {
                            electrical(part, "if_max")
                                .and_then(|(_, _, m)| m)
                                .map(|m| (m, "[electrical] if_max".to_owned()))
                        })
                        .or_else(|| {
                            electrical(part, "io")
                                .and_then(|(_, _, m)| m)
                                .map(|m| (m, "[electrical] io".to_owned()))
                        });
                    if let Some((limit, source)) = limit {
                        push(
                            &mut out,
                            "forward current",
                            None,
                            fwd,
                            limit,
                            "A",
                            source,
                            false,
                            Judgement::Average,
                        );
                    }
                }
                if let (Some(va), Some(vk)) = (v(a), v(k)) {
                    let rev = (vk - va).max(0.0);
                    let limit = cited(part, |l| &l.v_rev_max).or_else(|| {
                        electrical(part, "vrrm")
                            .and_then(|(_, _, m)| m)
                            .map(|m| (m, "[electrical] vrrm".to_owned()))
                    });
                    if let Some((limit, source)) = limit {
                        push(
                            &mut out,
                            "reverse voltage",
                            None,
                            rev,
                            limit,
                            "V",
                            source,
                            false,
                            Judgement::Peak,
                        );
                    }
                }
            }
            "capacitor" => {
                let pol = part
                    .interface
                    .as_ref()
                    .and_then(|i| i.polarity.as_ref())
                    .filter(|p| p.kind == "polarized_capacitor");
                let (p, n) = match pol {
                    Some(pol) => (
                        pin_index(pins, &[&pol.positive]).unwrap_or(0),
                        pin_index(pins, &[&pol.negative]).unwrap_or(1),
                    ),
                    None => (0, 1),
                };
                if let (Some(vp), Some(vn)) = (v(p), v(n)) {
                    let rated = cited(part, |l| &l.v_rev_max).or_else(|| {
                        electrical(part, "rated_voltage")
                            .and_then(|(_, ty, m)| m.or(ty))
                            .map(|m| (m, "[electrical] rated_voltage".to_owned()))
                    });
                    if let Some((limit, source)) = rated {
                        let applied = if pol.is_some() { vp - vn } else { (vp - vn).abs() };
                        push(
                            &mut out,
                            "voltage",
                            None,
                            applied.max(0.0),
                            limit,
                            "V",
                            source.clone(),
                            false,
                            Judgement::Peak,
                        );
                        if pol.is_some() {
                            let rev = (vn - vp).max(0.0);
                            // Polarized capacitors tolerate almost no reverse
                            // voltage; without a reverse rating, any reverse
                            // beyond noise is over the limit.
                            push(
                                &mut out,
                                "reverse polarity",
                                None,
                                rev,
                                REVERSE_NOISE_V,
                                "V",
                                "assumed".to_owned(),
                                true,
                                Judgement::Peak,
                            );
                        }
                    }
                }
            }
            "npn" | "pnp" => {
                let (Some(c), Some(e)) = (pin_index(pins, &["C"]), pin_index(pins, &["E"])) else {
                    return out;
                };
                if let Some(i) = i_at(c)
                    && let Some((_, _, Some(limit))) = electrical(part, "ic")
                {
                    let i = self.averaged(&t.refdes, "collector current", now, i.abs());
                    push(
                        &mut out,
                        "collector current",
                        None,
                        i,
                        limit,
                        "A",
                        "[electrical] ic".to_owned(),
                        false,
                        Judgement::Average,
                    );
                }
                if let (Some(vc), Some(ve)) = (v(c), v(e))
                    && let Some((_, _, Some(limit))) = electrical(part, "vceo")
                {
                    push(
                        &mut out,
                        "collector-emitter voltage",
                        None,
                        (vc - ve).abs(),
                        limit,
                        "V",
                        "[electrical] vceo".to_owned(),
                        false,
                        Judgement::Peak,
                    );
                }
                if let Some(c) = currents {
                    let p: f64 = c.iter().zip(volts).filter_map(|(i, v)| v.map(|v| v * i)).sum();
                    if let Some((_, _, Some(limit))) = electrical(part, "pd") {
                        let p = self.averaged(&t.refdes, "power", now, p.abs());
                        push(
                            &mut out,
                            "power",
                            None,
                            p,
                            limit,
                            "W",
                            "[electrical] pd".to_owned(),
                            false,
                            Judgement::Average,
                        );
                    }
                }
            }
            _ => {}
        }
        // Supply pins of ICs: recommended operating range from [electrical].
        if matches!(t.kind.as_str(), "subckt" | "hc_gates" | "hc595" | "")
            || t.kind.contains("esp32")
            || part.part.model.contains("esp32")
        {
            for key in ["vdd", "vcc"] {
                let Some((min, _, Some(max))) = electrical(part, key) else {
                    continue;
                };
                let names: &[&str] = if key == "vdd" { &["3V3", "VDD"] } else { &["VCC", "VDD"] };
                let Some(idx) = pin_index(pins, names) else {
                    continue;
                };
                let gnd = pin_index(pins, &["GND", "VSS"]).and_then(v).unwrap_or(0.0);
                if let Some(vs) = v(idx) {
                    let vs = vs - gnd;
                    if vs > 0.5 {
                        let source = format!("[electrical] {key}");
                        push(
                            &mut out,
                            "supply voltage",
                            Some(pins[idx].clone()),
                            vs,
                            max,
                            "V",
                            source.clone(),
                            false,
                            Judgement::Recommended,
                        );
                        if let Some(min) = min
                            && vs < min
                        {
                            // Below the recommended minimum: warning only.
                            push(
                                &mut out,
                                "supply voltage (low)",
                                Some(pins[idx].clone()),
                                min,
                                vs,
                                "V",
                                source,
                                false,
                                Judgement::Recommended,
                            );
                        }
                    }
                }
            }
        }
        // GPIO / output current limits.
        if let Some((limit, source)) = cited(part, |l| &l.i_out_max)
            && let Some(currents) = currents
        {
            for (idx, pin) in pins.iter().enumerate() {
                if !pin.to_uppercase().starts_with("GPIO") && pin != "OUT" {
                    continue;
                }
                if let Some(i) = currents.get(idx) {
                    let i = self.averaged(&t.refdes, &format!("pin {pin}"), now, i.abs());
                    push(
                        &mut out,
                        "pin current",
                        Some(pin.clone()),
                        i,
                        limit,
                        "A",
                        source.clone(),
                        false,
                        Judgement::Average,
                    );
                }
            }
        }
        out
    }

    fn update(
        &mut self,
        refdes: &str,
        checks: Vec<(StressCheck, Judgement)>,
        health: Option<&Health>,
        now: f64,
        dt: f64,
    ) {
        let mut level = StressState::Normal;
        for (c, j) in &checks {
            let s = match j {
                Judgement::Recommended => {
                    if c.ratio > 1.0 {
                        StressState::Warning
                    } else {
                        StressState::Normal
                    }
                }
                Judgement::Average | Judgement::Peak => {
                    if c.ratio > 1.0 {
                        StressState::OverLimit
                    } else if c.ratio >= WARNING_RATIO {
                        StressState::Warning
                    } else {
                        StressState::Normal
                    }
                }
            };
            level = level.max(s);
        }
        let mut health_msg = None;
        match health {
            Some(Health::Warning(m)) => {
                level = level.max(StressState::Warning);
                health_msg = Some(m.clone());
            }
            Some(Health::Damaged(m)) => {
                level = StressState::Damaged;
                health_msg = Some(m.clone());
            }
            _ => {}
        }
        let prev = self.current.get(refdes);
        let prev_state = prev.map_or(StressState::Normal, |p| p.state);
        let mut over = prev.map_or(0.0, |p| p.over_limit_s);
        if level >= StressState::OverLimit {
            over += dt;
        } else {
            over = 0.0;
        }
        if level == StressState::OverLimit && over >= DAMAGE_AFTER_S {
            level = StressState::Damaged;
        }
        if prev_state == StressState::Damaged {
            level = StressState::Damaged;
        }
        let checks: Vec<StressCheck> = checks.into_iter().map(|(c, _)| c).collect();
        let entry = ComponentStress {
            refdes: refdes.to_owned(),
            state: level,
            checks,
            health: health_msg,
            over_limit_s: over,
        };
        if level != prev_state {
            let message = transition_message(&entry, prev_state, now);
            self.events.push(StressEvent {
                time: now,
                refdes: refdes.to_owned(),
                from: prev_state,
                to: level,
                message,
            });
        }
        self.current.insert(refdes.to_owned(), entry);
    }

    /// Latest stress of refdes.
    #[must_use]
    pub fn component(&self, refdes: &str) -> Option<&ComponentStress> {
        self.current
            .iter()
            .find(|(r, _)| r.eq_ignore_ascii_case(refdes))
            .map(|(_, c)| c)
    }

    /// Latest stress of every observed component, in reference order.
    pub fn components(&self) -> impl Iterator<Item = &ComponentStress> {
        self.current.values()
    }

    /// Every state change so far, in time order.
    #[must_use]
    pub fn events(&self) -> &[StressEvent] {
        &self.events
    }

    /// The worst state of any component.
    #[must_use]
    pub fn worst_state(&self) -> StressState {
        self.current
            .values()
            .map(|c| c.state)
            .max()
            .unwrap_or(StressState::Normal)
    }

    /// A plain-text summary: one line per component with its state and
    /// worst check (value, limit, percentage and source).
    #[must_use]
    pub fn summary(&self) -> String {
        let mut s = String::from("stress summary:\n");
        let mut counts = [0usize; 4];
        for c in self.current.values() {
            counts[c.state as usize] += 1;
            let _ = write!(s, "  {:<6} {:<10}", c.refdes, c.state.name());
            if let Some(w) = c.worst() {
                let pin = w.pin.as_deref().map(|p| format!(" {p}")).unwrap_or_default();
                let _ = write!(
                    s,
                    " {}{pin} {} of {} ({:.0} %, {})",
                    w.quantity,
                    fmt_si(w.value, &w.unit),
                    fmt_si(w.limit, &w.unit),
                    w.ratio * 100.0,
                    w.source
                );
            } else if c.checks.is_empty() {
                let _ = write!(s, " no rated quantity modelled");
            }
            if let Some(h) = &c.health {
                let _ = write!(s, " [{}]", h.replace('\n', "; "));
            }
            s.push('\n');
        }
        let _ = writeln!(
            s,
            "  {} normal, {} warning, {} over-limit, {} damaged",
            counts[0], counts[1], counts[2], counts[3]
        );
        s
    }
}

fn transition_message(c: &ComponentStress, from: StressState, now: f64) -> String {
    let mut m = format!(
        "{}: stress {} -> {} at {:.3} ms",
        c.refdes,
        from.name(),
        c.state.name(),
        now * 1e3
    );
    if let Some(w) = c.worst() {
        let pin = w.pin.as_deref().map(|p| format!(" {p}")).unwrap_or_default();
        let verb = if w.ratio > 1.0 { "exceeds" } else { "of" };
        let _ = write!(
            m,
            ": {}{pin} {} {verb} {} limit {} ({:.0} %, {})",
            w.quantity,
            fmt_si(w.value, &w.unit),
            if w.ratio > 1.0 { "its" } else { "" },
            fmt_si(w.limit, &w.unit),
            w.ratio * 100.0,
            w.source
        );
    }
    if let Some(h) = &c.health {
        let _ = write!(m, " [{}]", h.replace('\n', "; "));
    }
    m
}

/// Format a value with an SI prefix for display.
#[must_use]
pub fn fmt_si(v: f64, unit: &str) -> String {
    let a = v.abs();
    if a >= 1.0 || a == 0.0 {
        format!("{v:.3} {unit}")
    } else if a >= 1e-3 {
        format!("{:.2} m{unit}", v * 1e3)
    } else {
        format!("{:.2} u{unit}", v * 1e6)
    }
}
