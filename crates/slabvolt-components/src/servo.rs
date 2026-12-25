//! Standard RC PWM hobby servo on the mixed-signal boundary.
//!
//! The analog side (`analog::add_placement`, kind `servo`) stamps:
//! - `{name}.icc`: controlled supply current from `VCC` to `GND`,
//! - `{name}.rshunt`: 1 MΩ shunt between `VCC` and `GND`,
//! - `{name}.rin`: high-impedance pull-down from `SIG` to `GND`.
//!
//! This kernel engine watches `SIG` crossings at `v_thresh` to measure
//! incoming PWM pulse widths (standard 50 Hz, `pulse_min..pulse_max` ->
//! `angle_min..angle_max`), integrates shaft angle at the load-derated slew
//! rate `slew_rate * (1 - load / stall_torque)`, and updates the supply
//! current draw on `VCC`/`GND` across unpowered (UVLO), idle, slewing, and
//! stalled regimes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use slabvolt_analog::AnalogEngine;
use slabvolt_analog::engine::{Edge, SetParam};
use slabvolt_component_api::{
    AttachCtx, Component, ComponentEvent, ComponentInfo, DeviceRef, ElabCtx, ElabError, EventCtx, Health, SolutionView,
};
use slabvolt_core::{Engine, EngineError, Event, SimTime, SyncCtx};

use crate::LibraryComponent;

const WATCH_SIG_FALL: u32 = 0;
const WATCH_SIG_RISE: u32 = 1;
const WATCH_VCC_FALL: u32 = 2;
const WATCH_VCC_RISE: u32 = 3;

/// Valid RC PWM pulse acceptance window (seconds). Pulses outside this window
/// (DC high/low or narrow glitches) are ignored.
const MIN_VALID_PULSE_S: f64 = 0.4e-3;
const MAX_VALID_PULSE_S: f64 = 2.6e-3;

/// Operating regime of a PWM servo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServoMode {
    /// Supply voltage below `v_min` (under-voltage lockout).
    #[default]
    Unpowered,
    /// Powered and holding target angle (or no recent PWM signal).
    Idle,
    /// Actively slewing toward `target_deg`.
    Moving,
    /// Commanded to move, but external `load_nm >= stall_torque`.
    Stalled,
}

impl ServoMode {
    fn code(self) -> u32 {
        match self {
            Self::Unpowered => 0,
            Self::Idle => 1,
            Self::Moving => 2,
            Self::Stalled => 3,
        }
    }
}

fn action_code(engine: u32, mode: ServoMode) -> u32 {
    (1 << 30) | ((engine & 0xff) << 16) | mode.code()
}

/// Live state of a placed PWM servo (shared by the component and its engine).
#[derive(Debug, Clone, PartialEq)]
pub struct ServoState {
    /// Current shaft angle (degrees).
    pub angle_deg: f64,
    /// Most recently commanded target angle (degrees).
    pub target_deg: f64,
    /// Last valid PWM pulse width (µs), if any.
    pub last_pulse_us: Option<f64>,
    /// True while valid pulses are arriving within `signal_timeout`.
    pub signal_active: bool,
    /// True when `V(VCC) - V(GND) >= v_min`.
    pub powered: bool,
    /// Current operating regime.
    pub mode: ServoMode,
    /// Supply current drawn from `VCC` to `GND` (A).
    pub current_a: f64,
    /// External load torque opposing shaft motion (N·m).
    pub load_nm: f64,
}

impl Default for ServoState {
    fn default() -> Self {
        Self {
            angle_deg: 90.0,
            target_deg: 90.0,
            last_pulse_us: None,
            signal_active: false,
            powered: false,
            mode: ServoMode::Unpowered,
            current_a: 0.0,
            load_nm: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ServoParams {
    pulse_min: f64,
    pulse_max: f64,
    angle_min: f64,
    angle_max: f64,
    slew_rate: f64,
    deadband: f64,
    i_idle: f64,
    i_run: f64,
    i_stall: f64,
    stall_torque: f64,
    signal_timeout: SimTime,
}

struct ServoEngine {
    name: String,
    time: SimTime,
    analog: u32,
    id: u32,
    params: ServoParams,
    rise_at: Option<SimTime>,
    last_pulse_at: Option<SimTime>,
    last_sent_mode: ServoMode,
    applied_current: Arc<Mutex<f64>>,
    state: Arc<Mutex<ServoState>>,
}

impl ServoEngine {
    fn update(&mut self, at: SimTime, dt_s: f64, cx: &mut SyncCtx<'_>) {
        let p = self.params;
        let mut st = self.state.lock().expect("servo state");

        if st.signal_active
            && let Some(last) = self.last_pulse_at
            && at.0.saturating_sub(last.0) > p.signal_timeout.0
        {
            st.signal_active = false;
        }

        let (mode, want_i) = if !st.powered {
            (ServoMode::Unpowered, 0.0)
        } else if !st.signal_active {
            (ServoMode::Idle, p.i_idle)
        } else {
            let err = st.target_deg - st.angle_deg;
            let load_frac = (st.load_nm / p.stall_torque).clamp(0.0, 1.0);
            if err.abs() <= p.deadband {
                (ServoMode::Idle, p.i_idle + load_frac * (p.i_stall - p.i_idle))
            } else if st.load_nm >= p.stall_torque {
                (ServoMode::Stalled, p.i_stall)
            } else {
                let eff_rate = p.slew_rate * (1.0 - load_frac);
                let step = (eff_rate * dt_s).min(err.abs());
                st.angle_deg = (st.angle_deg + err.signum() * step).clamp(p.angle_min, p.angle_max);
                let rem = (st.target_deg - st.angle_deg).abs();
                if rem <= p.deadband {
                    (ServoMode::Idle, p.i_idle + load_frac * (p.i_stall - p.i_idle))
                } else {
                    (ServoMode::Moving, p.i_run + load_frac * (p.i_stall - p.i_run))
                }
            }
        };

        st.mode = mode;
        st.current_a = want_i;
        drop(st);

        if mode != self.last_sent_mode {
            self.last_sent_mode = mode;
            let discrete_i = match mode {
                ServoMode::Unpowered => 0.0,
                ServoMode::Idle => p.i_idle,
                ServoMode::Moving => p.i_run,
                ServoMode::Stalled => p.i_stall,
            };
            *self.applied_current.lock().expect("servo applied current") = discrete_i;
            cx.schedule(at, self.analog, action_code(self.id, mode));
        }
    }
}

impl Engine for ServoEngine {
    fn name(&self) -> &str {
        &self.name
    }

    fn local_time(&self) -> SimTime {
        self.time
    }

    fn advance_to(&mut self, limit: SimTime, cx: &mut SyncCtx<'_>) -> Result<SimTime, EngineError> {
        let dt_s = limit.0.saturating_sub(self.time.0) as f64 * 1e-12;
        self.time = self.time.max(limit);
        if dt_s > 0.0 {
            self.update(self.time, dt_s, cx);
        }
        Ok(limit)
    }

    fn is_quiescent(&self) -> bool {
        self.state.lock().expect("servo state").mode != ServoMode::Moving
    }

    fn on_event(&mut self, ev: &Event, cx: &mut SyncCtx<'_>) -> Result<(), EngineError> {
        let dt_s = ev.at.0.saturating_sub(self.time.0) as f64 * 1e-12;
        if dt_s > 0.0 {
            self.time = ev.at;
            self.update(ev.at, dt_s, cx);
        }
        match ev.code {
            WATCH_SIG_RISE => {
                self.rise_at = Some(ev.at);
            }
            WATCH_SIG_FALL => {
                if let Some(t0) = self.rise_at.take() {
                    let pw_s = ev.at.0.saturating_sub(t0.0) as f64 * 1e-12;
                    if (MIN_VALID_PULSE_S..=MAX_VALID_PULSE_S).contains(&pw_s) {
                        let p = self.params;
                        let frac = ((pw_s - p.pulse_min) / (p.pulse_max - p.pulse_min)).clamp(0.0, 1.0);
                        let target = p.angle_min + frac * (p.angle_max - p.angle_min);
                        {
                            let mut st = self.state.lock().expect("servo state");
                            st.target_deg = target;
                            st.last_pulse_us = Some(pw_s * 1e6);
                            st.signal_active = true;
                        }
                        self.last_pulse_at = Some(ev.at);
                        self.update(ev.at, 0.0, cx);
                    }
                }
            }
            WATCH_VCC_RISE => {
                self.state.lock().expect("servo state").powered = true;
                self.update(ev.at, 0.0, cx);
            }
            WATCH_VCC_FALL => {
                self.state.lock().expect("servo state").powered = false;
                self.update(ev.at, 0.0, cx);
            }
            _ => {}
        }
        Ok(())
    }
}

/// A placed PWM micro-servo: the library part's analog supply/input stage
/// plus the PWM decoder and angular-slew engine.
pub struct Servo {
    inner: LibraryComponent,
    nets: BTreeMap<String, String>,
    icc_ref: Option<DeviceRef>,
    angle_bounds: (f64, f64),
    applied_current: Arc<Mutex<f64>>,
    state: Arc<Mutex<ServoState>>,
    engine: Option<ServoEngine>,
}

impl Servo {
    /// Wrap a library part whose `[analog] kind` is `servo`.
    pub fn new(inner: LibraryComponent) -> Self {
        Self {
            inner,
            nets: BTreeMap::new(),
            icc_ref: None,
            angle_bounds: (0.0, 180.0),
            applied_current: Arc::new(Mutex::new(0.0)),
            state: Arc::new(Mutex::new(ServoState::default())),
            engine: None,
        }
    }

    /// The servo state (shared with the running engine).
    pub fn state(&self) -> Arc<Mutex<ServoState>> {
        Arc::clone(&self.state)
    }

    fn net(&self, pin: &str) -> Option<&str> {
        self.nets.get(pin).map(String::as_str)
    }
}

fn is_ground(net: &str) -> bool {
    net == "gnd" || net == "0"
}

fn seconds(s: f64) -> SimTime {
    SimTime((s.max(0.0) * 1e12).round() as u64)
}

impl Component for Servo {
    fn info(&self) -> &ComponentInfo {
        self.inner.info()
    }

    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        self.inner.elaborate(cx)?;
        self.nets = self.inner.pin_nets().clone();
        if let Some(name) = self.inner.instance() {
            self.icc_ref = cx.device_ref(&format!("{name}.icc"));
        }
        Ok(())
    }

    fn attach(&mut self, cx: &mut dyn AttachCtx) -> Result<(), ElabError> {
        let refdes = self.inner.info().refdes.clone();
        let id = cx
            .own_engine_id()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: no engine id for servo")))?;
        let analog_id = cx.analog_id();
        let name = self
            .inner
            .instance()
            .ok_or_else(|| ElabError::msg(format!("{refdes}: not elaborated")))?
            .to_owned();
        let p = self.inner.resolved_params().clone();
        let get = |k: &str, d: f64| p.get(k).copied().unwrap_or(d);

        let v_thresh = get("v_thresh", 1.5);
        let v_min = get("v_min", 3.0);
        let angle_min = get("angle_min", 0.0);
        let angle_max = get("angle_max", 180.0).max(angle_min + 1.0);
        let pulse_min = get("pulse_min", 1.0e-3);
        let pulse_max = get("pulse_max", 2.0e-3).max(pulse_min + 1e-6);

        let params = ServoParams {
            pulse_min,
            pulse_max,
            angle_min,
            angle_max,
            slew_rate: get("slew_rate", 600.0).max(1.0),
            deadband: get("deadband", 1.0).max(0.01),
            i_idle: get("i_idle", 6.0e-3).max(0.0),
            i_run: get("i_run", 120.0e-3).max(0.0),
            i_stall: get("i_stall", 650.0e-3).max(0.0),
            stall_torque: get("stall_torque", 0.1765).max(1e-6),
            signal_timeout: seconds(get("signal_timeout", 0.10)),
        };

        let init_angle = self
            .inner
            .placement_param("angle")
            .unwrap_or(0.5 * (angle_min + angle_max))
            .clamp(angle_min, angle_max);
        let init_load = self.inner.placement_param("load").unwrap_or(0.0).max(0.0);

        let vcc_net = self.net("VCC").unwrap_or("0").to_owned();
        let gnd_net = self.net("GND").unwrap_or("0").to_owned();
        let sig_net = self.net("SIG").unwrap_or("0").to_owned();
        let read_v = |cx: &mut dyn AttachCtx, net: &str| {
            if is_ground(net) {
                0.0
            } else {
                cx.op_value(&format!("v({net})")).unwrap_or(0.0)
            }
        };
        let vcc = read_v(cx, &vcc_net) - read_v(cx, &gnd_net);
        let powered = vcc >= v_min;
        let init_mode = if powered { ServoMode::Idle } else { ServoMode::Unpowered };
        let init_i = if powered { params.i_idle } else { 0.0 };

        let analog: &mut AnalogEngine = cx.analog();
        if !is_ground(&sig_net) {
            let sig = format!("v({sig_net})");
            analog
                .watch(&sig, v_thresh, Edge::Rising, id, WATCH_SIG_RISE)
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
            analog
                .watch(&sig, v_thresh, Edge::Falling, id, WATCH_SIG_FALL)
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        }
        if !is_ground(&vcc_net) {
            let vcc_sig = format!("v({vcc_net})");
            analog
                .watch(&vcc_sig, v_min, Edge::Rising, id, WATCH_VCC_RISE)
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
            analog
                .watch(&vcc_sig, v_min, Edge::Falling, id, WATCH_VCC_FALL)
                .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        }

        let icc_dev = format!("{name}.icc");
        for (mode, val) in [
            (ServoMode::Unpowered, 0.0),
            (ServoMode::Idle, params.i_idle),
            (ServoMode::Moving, params.i_run),
            (ServoMode::Stalled, params.i_stall),
        ] {
            analog.on_code(
                action_code(id, mode),
                vec![SetParam {
                    device: icc_dev.clone(),
                    param: "dc".into(),
                    value: val,
                }],
            );
        }

        analog
            .set(&icc_dev, "dc", init_i)
            .map_err(|e| ElabError::msg(format!("{refdes}: {e}")))?;
        self.angle_bounds = (angle_min, angle_max);
        *self.applied_current.lock().expect("servo applied current") = init_i;

        *self.state.lock().expect("servo state") = ServoState {
            angle_deg: init_angle,
            target_deg: init_angle,
            last_pulse_us: None,
            signal_active: false,
            powered,
            mode: init_mode,
            current_a: init_i,
            load_nm: init_load,
        };

        self.engine = Some(ServoEngine {
            name: format!("{refdes} Servo"),
            time: SimTime::ZERO,
            analog: analog_id,
            id,
            params,
            rise_at: None,
            last_pulse_at: None,
            last_sent_mode: init_mode,
            applied_current: Arc::clone(&self.applied_current),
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
        if let ComponentEvent::HostParam { name, value } = ev {
            match name.to_ascii_lowercase().as_str() {
                "load" if value.is_finite() => {
                    self.state.lock().expect("servo state").load_nm = value.max(0.0);
                }
                "angle" if value.is_finite() => {
                    let clamped = value.clamp(self.angle_bounds.0, self.angle_bounds.1);
                    let mut st = self.state.lock().expect("servo state");
                    st.angle_deg = clamped;
                    st.target_deg = clamped;
                }
                _ => {}
            }
        }
        self.inner.on_event(ev, cx);
    }

    fn commit_with(&mut self, _view: &dyn SolutionView, _t: SimTime, cx: &mut dyn EventCtx) -> Health {
        let want_i = self.state.lock().expect("servo state").current_a;
        let mut applied = self.applied_current.lock().expect("servo applied current");
        if (want_i - *applied).abs() > 1e-4
            && let Some(r) = self.icc_ref
        {
            let _ = cx.set(r, "dc", want_i);
            *applied = want_i;
        }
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

    fn readings(&self, _view: &dyn SolutionView, out: &mut Vec<(String, f64)>) {
        let st = self.state.lock().expect("servo state");
        out.push(("angle".into(), st.angle_deg));
        out.push(("target".into(), st.target_deg));
        out.push(("pulse_us".into(), st.last_pulse_us.unwrap_or(0.0)));
        out.push(("current".into(), st.current_a));
    }
}
