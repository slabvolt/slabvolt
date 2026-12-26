//! Electromechanical relay (SPST or SPDT) on the mixed-signal boundary.
//!
//! The analog side (`analog::add_placement`, kind `relay`) stamps the coil as
//! a series resistor (`{name}.rc`) and inductor (`{name}.lc`) between
//! `COIL+` and `COIL-`, plus finite contact resistances (`{name}.no` between
//! `COM` and `NO`, and `{name}.nc` between `COM` and `NC` on 5-pin SPDT
//! parts). Opening the coil driver therefore produces a real `L·di/dt`
//! inductive flyback spike that a clamp diode across the coil suppresses.
//!
//! This kernel engine watches the coil branch current `i({name}.lc)` at
//! symmetric pull-in (`±i_pull_in`) and drop-out (`±i_drop_out`) thresholds
//! for hysteresis, schedules the mechanical operate/release delay
//! (`t_operate`, `t_release`), and switches the contact resistances cleanly
//! between `r_on` and `r_off` without solver singularities.

use std::sync::{Arc, Mutex};

use slabvolt_analog::AnalogEngine;
use slabvolt_analog::engine::{Edge, SetParam};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentEvent, ComponentInfo, ElabCtx, ElabError, EventCtx, Health, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use crate::LibraryComponent;

/// Analog event code: bit 30 set, engine id in bits 23:16, energized in bit 0.
fn action_code(engine: u32, energized: bool) -> u32 {
    (1 << 30) | ((engine & 0xff) << 16) | u32::from(energized)
}

/// Self-timer code: bit 29 set, generation in bits 15:0.
fn timer_code(generation: u32) -> u32 {
    (1 << 29) | (generation & 0xffff)
}

const WATCH_PULL_POS: u32 = 0;
const WATCH_PULL_NEG: u32 = 1;
const WATCH_DROP_POS: u32 = 2;
const WATCH_DROP_NEG: u32 = 3;

/// Live state of a placed relay (shared by the component and its engine).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayState {
    /// True once `|i_coil|` has exceeded `i_pull_in` and not yet fallen
    /// below `i_drop_out`.
    pub coil_energized: bool,
    /// Actual mechanical armature state (after `t_operate` / `t_release`):
    /// `true` closes `COM-NO` and opens `COM-NC`.
    pub contacts_energized: bool,
}

struct RelayEngine {
    name: String,
    time: SimTime,
    analog: u32,
    id: u32,
    t_operate: SimTime,
    t_release: SimTime,
    generation: u32,
    state: Arc<Mutex<RelayState>>,
}

impl RelayEngine {
    fn set_coil(&mut self, at: SimTime, energized: bool, cx: &mut SyncCtx<'_>) {
        let mut st = self.state.lock().expect("relay state");
        if st.coil_energized == energized {
            return;
        }
        st.coil_energized = energized;
        self.generation = self.generation.wrapping_add(1);
        let delay = if energized { self.t_operate } else { self.t_release };
        let when = SimTime(at.0.saturating_add(delay.0));
        cx.schedule(when, self.id, timer_code(self.generation));
    }

    fn on_timer(&mut self, at: SimTime, generation: u32, cx: &mut SyncCtx<'_>) {
        if (self.generation & 0xffff) != generation {
            return;
        }
        let mut st = self.state.lock().expect("relay state");
        let want = st.coil_energized;
        if st.contacts_energized != want {
            st.contacts_energized = want;
            cx.schedule(at, self.analog, action_code(self.id, want));
        }
    }
}

impl Engine for RelayEngine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        self.time
    }

    fn advance_to(&mut self, limit: SimTime, _cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        self.time = self.time.max(limit);
        Ok(limit)
    }

    fn is_quiescent(&self) -> bool {
        true
    }

    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        if ev.code & (1 << 29) != 0 {
            self.on_timer(ev.at, ev.code & 0xffff, cx);
            return Ok(());
        }
        match ev.code {
            WATCH_PULL_POS | WATCH_PULL_NEG => self.set_coil(ev.at, true, cx),
            WATCH_DROP_POS | WATCH_DROP_NEG => self.set_coil(ev.at, false, cx),
            _ => {}
        }
        Ok(())
    }
}

/// A placed electromechanical relay: the library part's analog coil and
/// contacts plus its hysteretic delayed-armature engine.
pub struct Relay {
    inner: LibraryComponent,
    state: Arc<Mutex<RelayState>>,
    engine: Option<RelayEngine>,
}

impl Relay {
    /// Wrap a library part whose `[analog] kind` is `relay`.
    pub fn new(inner: LibraryComponent) -> Self {
        Self {
            inner,
            state: Arc::new(Mutex::new(RelayState::default())),
            engine: None,
        }
    }

    /// The relay state (shared with the running engine).
    pub fn state(&self) -> Arc<Mutex<RelayState>> {
        Arc::clone(&self.state)
    }
}

fn seconds(s: f64) -> SimTime {
    SimTime((s.max(0.0) * 1e12).round() as u64)
}

impl Component for Relay {
    fn info(&self) -> &ComponentInfo {
        self.inner.info()
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.inner.elaborate(cx)
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.inner.info().refdes.clone();
        let id = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for relay")))?;
        let analog_id = cx.analog_id();
        let name = self
            .inner
            .instance()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: not elaborated")))?
            .to_owned();
        let has_nc = self.inner.info().pins.len() >= 5;
        let p = self.inner.resolved_params().clone();
        let get = |k: &str, d: f64| p.get(k).copied().unwrap_or(d);

        let i_pull_in = get("i_pull_in", 0.060).abs().max(1e-6);
        let i_drop_out = get("i_drop_out", 0.008).abs().min(i_pull_in * 0.95).max(1e-7);
        let t_operate = seconds(get("t_operate", 7.0e-3));
        let t_release = seconds(get("t_release", 3.0e-3));
        let r_on = get("r_on", 0.05).max(1e-6);
        let r_off = get("r_off", 1.0e9).max(1.0);

        let coil_sig = format!("i({name}.lc)");
        let i0 = cx.op_value(&coil_sig).unwrap_or(0.0);
        let energized0 = i0.abs() >= i_pull_in;

        let analog: &mut AnalogEngine = cx.analog();
        for (level, edge, code) in [
            (i_pull_in, Edge::Rising, WATCH_PULL_POS),
            (-i_pull_in, Edge::Falling, WATCH_PULL_NEG),
            (i_drop_out, Edge::Falling, WATCH_DROP_POS),
            (-i_drop_out, Edge::Rising, WATCH_DROP_NEG),
        ] {
            analog
                .watch(&coil_sig, level, edge, id, code)
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        }

        let no_dev = format!("{name}.no");
        let nc_dev = format!("{name}.nc");
        let mut on_changes = vec![SetParam {
            device: no_dev.clone(),
            param: "r".into(),
            value: r_on,
        }];
        let mut off_changes = vec![SetParam {
            device: no_dev.clone(),
            param: "r".into(),
            value: r_off,
        }];
        if has_nc {
            on_changes.push(SetParam {
                device: nc_dev.clone(),
                param: "r".into(),
                value: r_off,
            });
            off_changes.push(SetParam {
                device: nc_dev.clone(),
                param: "r".into(),
                value: r_on,
            });
        }
        analog.on_code(action_code(id, true), on_changes);
        analog.on_code(action_code(id, false), off_changes);

        // Settle contacts straight into the DC operating point state at t = 0.
        analog
            .set(&no_dev, "r", if energized0 { r_on } else { r_off })
            .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        if has_nc {
            analog
                .set(&nc_dev, "r", if energized0 { r_off } else { r_on })
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        }

        *self.state.lock().expect("relay state") = RelayState {
            coil_energized: energized0,
            contacts_energized: energized0,
        };
        self.engine = Some(RelayEngine {
            name: format!("{refdes} Relay"),
            time: SimTime::ZERO,
            analog: analog_id,
            id,
            t_operate,
            t_release,
            generation: 0,
            state: Arc::clone(&self.state),
        });
        Ok(())
    }

    fn has_engine(&self) -> bool {
        true
    }

    fn take_engine(&mut self) -> Option<Box<dyn Engine>> {
        self.engine.take().map(|e| Box::new(e) as Box<dyn Engine>)
    }

    fn on_event(&mut self, ev: &ComponentEvent, cx: &mut dyn EventCtx) {
        self.inner.on_event(ev, cx);
    }

    fn commit(&mut self, _view: &dyn SolutionView, _t: SimTime) -> Health {
        Health::Ok
    }

    fn terminal_currents(&self, view: &dyn SolutionView, out: &mut [f64]) {
        self.inner.terminal_currents(view, out);
    }

    fn reports_terminal_currents(&self) -> bool {
        self.inner.reports_terminal_currents()
    }

    fn current_probe_root(&self) -> Option<String> {
        self.inner.current_probe_root()
    }

    fn readings(&self, view: &dyn SolutionView, out: &mut Vec<(String, f64)>) {
        let st = self.state.lock().expect("relay state");
        out.push(("energized".into(), if st.contacts_energized { 1.0 } else { 0.0 }));
        out.push(("coil_energized".into(), if st.coil_energized { 1.0 } else { 0.0 }));
        if let Some(name) = self.inner.instance()
            && let Some(ic) = view.value(&format!("i({name}.lc)"))
        {
            out.push(("coil_current".into(), ic));
        }
    }
}
