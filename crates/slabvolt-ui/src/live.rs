//! Simulation worker thread: the kernel never ticks on the UI thread.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use slabvolt_components::BounceSettings;
use slabvolt_soc_esp32c3::UartByte;

use slabvolt_circuit::CircuitFile;

use crate::editor::SimMode;
use crate::kind::DemoKind;
use slabvolt_instruments::{Multimeter, PartPins, Reading};

use crate::session_sim::{SessionSim, StartOptions};
use crate::supply::{SupplySettings, SupplyStatus};
use crate::trace::{self, DEFAULT_VISIBLE_WINDOW};

/// Slowest playback speed (simulation-seconds per wall-second).
pub(crate) const MIN_SPEED: f64 = 1e-6;
/// Fastest playback speed.
pub(crate) const MAX_SPEED: f64 = 10.0;

pub(crate) fn clamp_speed(s: f64) -> f64 {
    s.clamp(MIN_SPEED, MAX_SPEED)
}

/// Book `sim_adv / speed` wall time against `anchor` and return a park of at
/// most 16 ms, so very low speeds do not busy-spin and the worker can still
/// take commands.
fn park_after_slice(sim_adv: f64, speed: f64, now: Instant, anchor: &mut Instant) -> Option<Duration> {
    let speed = speed.max(MIN_SPEED);
    let secs = sim_adv / speed;
    if secs.is_finite() && secs > 0.0 {
        *anchor = anchor.checked_add(Duration::from_secs_f64(secs)).unwrap_or(*anchor);
    }
    anchor
        .checked_duration_since(now)
        .map(|d| d.min(Duration::from_millis(16)))
}

/// Commands the UI sends to the worker.
pub(crate) enum Command {
    SetKind(DemoKind),
    SetSpeed(f64),
    SetPlaying(bool),
    /// Advance a paused simulation to the next scope sample-grid instant
    /// (#197). Ignored while playing.
    Step,
    Reset,
    SetPot(f64),
    SetButton(bool),
    SetBounce(BounceSettings),
    SetSupply(SupplySettings),
    PushUart(Vec<u8>),
    /// Visible scope span in seconds (time/div x divisions).
    SetScopeWindow(f64),
    /// The placed meters (id, meter); replaces the previous set (E5c).
    SetMeters(Vec<(u64, Multimeter)>),
    /// Enable or disable live G2/G3 chip & memory snapshots (#74).
    SetInspectChip(bool),
    /// Update the G3 memory window / follow-PC / follow-SP request (#74).
    SetMemoryRequest(crate::signal_flow::MemoryViewRequest),
    /// Debugger byte poke into writable RAM (ignored while playing, #74).
    PokeMemory {
        addr: u32,
        byte: u8,
    },
    /// Re-elaborate the simulation from an edited schematic document (Editor E5, #168).
    LoadDocument {
        revision: u64,
        file: Box<CircuitFile>,
        src: String,
        base_dir: Option<PathBuf>,
        /// Whether to resume transient stepping if the build succeeds.
        play: bool,
    },
    /// Fail the running simulation with this error, as a failed step in
    /// the play loop does (tests: no supply setting fails any more).
    #[cfg(test)]
    Fail(String),
    Shutdown,
}

/// Latest values the UI can paint.
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub kind: DemoKind,
    pub booting: bool,
    pub error: Option<String>,
    pub time: f64,
    pub playing: bool,
    pub speed: f64,
    /// Achieved simulation-seconds per wall-second (1.0 = realtime).
    pub rt_factor: f64,
    pub lagging: bool,
    pub pot: f64,
    pub button: bool,
    pub bounce: BounceSettings,
    pub led_ma: f64,
    pub led_instant: f64,
    /// Each LED's own display current (refdes, mA) on the file boards,
    /// averaged as the meters are: every LED glows by its own current.
    pub led_glow: Vec<(String, f64)>,
    pub wiper_v: Option<f64>,
    pub button_v: Option<f64>,
    pub pwm_duty: Option<f64>,
    pub pwm_freq: Option<f64>,
    pub adc: Option<(u32, u32)>,
    pub supply: SupplySettings,
    pub supply_status: SupplyStatus,
    pub led_trace: Vec<(f64, f64)>,
    pub uart: Vec<UartByte>,
    pub uart_baud: Option<f64>,
    /// UART consoles and logic analysers the circuit file lists (E5g).
    pub consoles: Vec<crate::digital_ui::ConsoleView>,
    pub logic: Vec<(String, slabvolt_instruments::LogicAnalyser)>,
    /// Every part's pins and nets, for placing meters (E5c).
    pub layout: Vec<PartPins>,
    /// Each placed meter's reading, by meter id.
    pub meter_readings: Vec<(u64, Reading)>,
    /// The file's scopes and multimeters (the 555 demos; empty otherwise).
    pub file_scopes: crate::session_sim::ScopeTraces,
    /// Raw unit of each file-scope channel (voltage or current).
    pub file_scope_units: Vec<(String, Vec<(String, &'static str)>)>,
    pub file_meters: Vec<(String, String, String)>,
    /// Status-strip warning when the scope ring has dropped visible history.
    pub scope_warning: Option<String>,
    /// Bumped on every boot/reset so the UI can drop stale UART.
    pub generation: u64,
    /// Every net's voltage and every part's pin currents at `time` (time
    /// travel keeps them; moving-current wires will draw from them).
    pub circuit: CircuitState,
    /// Latest component stress states (#143).
    pub stress: Vec<slabvolt_circuit::stress::ComponentStress>,
    /// Every stress state change so far, oldest first (the UI logs new ones).
    pub stress_events: Vec<slabvolt_circuit::stress::StressEvent>,
    /// Document revision last elaborated via `Command::LoadDocument`, if any.
    pub doc_revision: Option<u64>,
    /// Normal simulation vs. DC operating point Preview fallback (M0 §7.1 #4).
    pub sim_mode: SimMode,
    /// Live ESP32-C3 chip-view snapshot when the Chip & Memory panel is open (#74).
    pub chip_flow: Option<slabvolt_soc_esp32c3::signal_flow::ChipFlowSnapshot>,
    /// Live ESP32-C3 memory map & hex snapshot when the Chip & Memory panel is open (#74).
    pub memory: Option<slabvolt_soc_esp32c3::signal_flow::MemorySnapshot>,
}

/// The solved circuit at one instant: node voltages and branch currents.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CircuitState {
    /// `(net, volts)`, sorted by net name.
    pub nodes: Vec<(String, f64)>,
    /// `(refdes, current into each pin in A)`, pins in the part's order.
    pub pin_currents: Vec<(String, Vec<f64>)>,
}

impl Snapshot {
    pub(crate) fn empty(kind: DemoKind, supply: SupplySettings) -> Self {
        Self {
            kind,
            booting: false,
            error: None,
            time: 0.0,
            playing: false,
            speed: 1.0,
            rt_factor: 0.0,
            lagging: false,
            pot: 0.5,
            button: false,
            bounce: BounceSettings::default(),
            led_ma: 0.0,
            led_instant: 0.0,
            led_glow: Vec::new(),
            wiper_v: None,
            button_v: None,
            pwm_duty: None,
            pwm_freq: None,
            adc: None,
            supply,
            supply_status: SupplyStatus::default(),
            led_trace: Vec::new(),
            uart: Vec::new(),
            uart_baud: None,
            consoles: Vec::new(),
            logic: Vec::new(),
            layout: Vec::new(),
            meter_readings: Vec::new(),
            file_scopes: Vec::new(),
            file_scope_units: Vec::new(),
            file_meters: Vec::new(),
            scope_warning: None,
            generation: 0,
            circuit: CircuitState::default(),
            stress: Vec::new(),
            stress_events: Vec::new(),
            doc_revision: None,
            sim_mode: SimMode::Normal,
            chip_flow: None,
            memory: None,
        }
    }
}

/// UI-side handle to the live worker.
pub(crate) struct LiveSession {
    tx: Sender<Command>,
    shared: Arc<Mutex<Snapshot>>,
    thread: Option<JoinHandle<()>>,
}

impl LiveSession {
    /// Start `kind`, built from its embedded circuit file ([`SessionSim`]).
    #[cfg(test)]
    pub(crate) fn start(kind: DemoKind) -> Self {
        Self::start_with(kind, crate::trace::EVENT_HEADROOM)
    }

    /// [`Self::start`] with a `[scope] event_headroom` multiplier.
    pub(crate) fn start_with(kind: DemoKind, event_headroom: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Snapshot::empty(kind, SupplySettings::default())));
        let shared_w = Arc::clone(&shared);
        let thread = thread::spawn(move || worker(rx, shared_w, kind, event_headroom));
        Self {
            tx,
            shared,
            thread: Some(thread),
        }
    }

    pub(crate) fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Worker {
    kind: DemoKind,
    /// [session_sim::open_serial] when the worker last built.
    opened: u64,
    sim: Result<SessionSim, String>,
    playing: bool,
    speed: f64,
    pot: f64,
    button: bool,
    bounce: BounceSettings,
    supply: SupplySettings,
    rt_factor: f64,
    lagging: bool,
    booting: bool,
    generation: u64,
    scope_visible: f64,
    event_headroom: usize,
    meters: Vec<(u64, Multimeter)>,
    /// The last snapshot of a running simulation: the instruments keep
    /// showing it while an error has paused the run.
    last_good: Option<Snapshot>,
    /// Last edited document loaded via `Command::LoadDocument`.
    active_doc: Option<(u64, CircuitFile, String, Option<PathBuf>)>,
    /// Normal vs. Preview (DC-only) fallback mode.
    sim_mode: SimMode,
    /// Consecutive slices where transient stepping stalled (for Preview fallback).
    stall_slices: u32,
    /// Whether to populate G2/G3 chip & memory snapshots (#74).
    inspect_chip: bool,
    /// Active G3 memory window request.
    memory_req: crate::signal_flow::MemoryViewRequest,
    /// Sampled memory access heat tracker (zero bus hot-path overhead).
    memory_heat: slabvolt_soc_esp32c3::signal_flow::MemoryHeatTracker,
}

impl Worker {
    fn boot(&mut self, kind: DemoKind) {
        // Another circuit (or another file opened over the open one): its own
        // file's supply, nothing carried over.
        let opened = crate::session_sim::open_serial();
        if kind != self.kind || (kind == DemoKind::Open && opened != self.opened) {
            self.supply = crate::session_sim::file_supply(kind);
            self.last_good = None;
        }
        self.opened = opened;
        self.kind = kind;
        self.booting = kind.needs_rom();
        self.playing = false;
        self.button = false;
        if !kind.has_pot() {
            self.pot = 0.5;
        }
        self.active_doc = None;
        self.sim_mode = SimMode::Normal;
        self.stall_slices = 0;
        self.sim = Err("booting".into());
    }

    /// Build `kind` from its embedded circuit file (E4d: the only path).
    fn finish_boot(&mut self) {
        let opts = StartOptions {
            supply: Some(self.supply),
            position: self.pot,
            event_headroom: self.event_headroom,
            ..StartOptions::default()
        };
        self.sim = SessionSim::start(self.kind, opts);
        if self.kind.has_button()
            && let Ok(s) = &mut self.sim
            && let Err(e) = s.set_bounce(self.bounce)
        {
            self.sim = Err(e);
        }
        self.booting = false;
        self.playing = self.sim.is_ok();
        self.apply_scope_window();
        self.apply_meters();
        self.generation = self.generation.saturating_add(1);
        self.rt_factor = 0.0;
        self.lagging = false;
    }

    /// Re-elaborate the simulation from an edited `CircuitDocument` revision.
    fn load_document(&mut self, revision: u64, file: CircuitFile, src: String, base_dir: Option<PathBuf>, play: bool) {
        self.booting = false;
        self.sim_mode = SimMode::Normal;
        self.stall_slices = 0;
        let doc_supply = crate::session_sim::file_supply_for_doc(&file);
        self.supply = doc_supply;
        let opts = StartOptions {
            supply: Some(doc_supply),
            position: self.pot,
            event_headroom: self.event_headroom,
            ..StartOptions::default()
        };
        let res = SessionSim::start_document(self.kind, &file, &src, base_dir.as_deref(), opts);
        self.active_doc = Some((revision, file, src, base_dir));
        match res {
            Ok(sim) => {
                self.sim = Ok(sim);
                self.playing = play;
                self.apply_scope_window();
                self.apply_meters();
                self.generation = self.generation.saturating_add(1);
                self.rt_factor = 0.0;
                self.lagging = false;
            }
            Err(err) => {
                self.sim = Err(err);
                self.playing = false;
                self.rt_factor = 0.0;
                self.lagging = false;
            }
        }
    }

    /// Rebuild after a simulation error, keeping the user's settings (supply,
    /// pot, button, bounce). Returns whether it rebuilt.
    fn recover(&mut self) -> bool {
        if self.sim.is_ok() || self.booting {
            return false;
        }
        let button = self.button;
        self.boot(self.kind);
        self.finish_boot();
        self.button = button;
        if button && let Err(e) = self.apply_button() {
            self.sim = Err(e);
            self.playing = false;
        }
        true
    }

    fn time(&self) -> f64 {
        self.sim.as_ref().map_or(0.0, SessionSim::time)
    }

    fn advance(&mut self, t: f64) -> Result<(), String> {
        match &mut self.sim {
            Ok(s) => s.advance(t),
            Err(e) => Err(e.clone()),
        }
    }

    fn apply_pot(&mut self) -> Result<(), String> {
        match &mut self.sim {
            // Every demo with a pot (the ESP32-C3 dimmer and the 555 PWM dimmer).
            Ok(s) if s.kind().has_pot() => s.set_position(self.pot),
            _ => Ok(()),
        }
    }

    fn apply_button(&mut self) -> Result<(), String> {
        match &mut self.sim {
            Ok(s) if s.kind().has_button() => s.set_closed(self.button),
            _ => Ok(()),
        }
    }

    fn apply_bounce(&mut self) -> Result<(), String> {
        match &mut self.sim {
            Ok(s) if s.kind().has_button() => s.set_bounce(self.bounce),
            _ => Ok(()),
        }
    }

    fn apply_supply(&mut self) -> Result<(), String> {
        match &mut self.sim {
            Ok(s) => s.set_supply(self.supply),
            Err(_) => Ok(()),
        }
    }

    fn push_uart(&mut self, bytes: &[u8]) {
        if let Ok(s) = &mut self.sim {
            s.push_uart_rx(bytes);
        }
    }

    /// Sample the placed meters' signals (and only those).
    fn apply_meters(&mut self) {
        if let Ok(s) = &mut self.sim {
            let keep: Vec<Multimeter> = self.meters.iter().map(|(_, m)| m.clone()).collect();
            s.retain_meters(&keep);
            for m in &keep {
                s.watch_meter(m);
            }
        }
    }

    fn apply_scope_window(&mut self) {
        let visible = self.scope_visible.max(trace::visible_window(trace::TIME_DIVS[0]));
        if let Ok(s) = &mut self.sim {
            s.set_scope_window(visible);
        }
    }

    fn snapshot(&mut self) -> Snapshot {
        // A paused (errored) run keeps its last readings on the instruments.
        let mut snap = match (&self.sim, &self.last_good) {
            (Err(_), Some(last)) if !self.booting => last.clone(),
            _ => Snapshot::empty(self.kind, self.supply),
        };
        snap.booting = self.booting;
        snap.playing = self.playing;
        snap.speed = self.speed;
        snap.rt_factor = self.rt_factor;
        snap.lagging = self.lagging;
        snap.pot = self.pot;
        snap.button = self.button;
        snap.bounce = self.bounce;
        snap.supply = self.supply;
        snap.generation = self.generation;
        snap.doc_revision = self.active_doc.as_ref().map(|(rev, _, _, _)| *rev);
        snap.sim_mode = self.sim_mode.clone();
        match &mut self.sim {
            Err(_) if self.booting => {}
            Err(e) => snap.error = Some(e.clone()),
            Ok(s) => {
                file_snapshot(s, &mut snap);
                snap.meter_readings = self.meters.iter().map(|(id, m)| (*id, s.read_meter(m))).collect();
                if self.inspect_chip {
                    snap.chip_flow = s.chip_flow_snapshot();
                    snap.memory = s.memory_snapshot(&self.memory_req, &mut self.memory_heat);
                }
                self.last_good = Some(snap.clone());
            }
        }
        snap
    }
}

/// A [`Snapshot`] of a running demo: the fields each kind fills.
fn file_snapshot(s: &mut SessionSim, snap: &mut Snapshot) {
    let kind = s.kind();
    snap.time = s.time();
    snap.supply_status = s.supply_status();
    snap.led_trace = s.trace();
    match kind {
        DemoKind::Dimmer | DemoKind::Fade => {
            snap.led_ma = s.average_ma();
            snap.led_instant = snap.led_ma;
            let (d, f) = s.pwm_duty_freq();
            snap.pwm_duty = d;
            snap.pwm_freq = f;
            if kind == DemoKind::Dimmer {
                snap.pot = s.position();
                snap.wiper_v = s.wiper_volts().ok();
                snap.adc = s.last_adc_uart();
            }
        }
        DemoKind::Blink => {
            snap.led_instant = s.current_ma().unwrap_or(0.0);
            snap.led_ma = s.average_ma();
            let (d, f) = s.pwm_duty_freq();
            snap.pwm_duty = d;
            snap.pwm_freq = f;
        }
        DemoKind::ButtonPoll | DemoKind::ButtonIrq => {
            snap.led_instant = s.current_ma().unwrap_or(0.0);
            snap.led_ma = s.average_ma();
            snap.button = s.closed();
            snap.bounce = s.bounce();
            snap.button_v = s.button_volts().ok();
        }
        DemoKind::Clock555 => {
            snap.led_instant = s.current_ma().unwrap_or(0.0);
            snap.led_ma = s.average_ma();
            snap.file_scopes = s.file_scope_traces();
            snap.file_scope_units = s.file_scope_units();
            snap.file_meters = s.file_meter_readings();
            snap.led_glow = s.led_glow();
        }
        DemoKind::Ne555Astable | DemoKind::Ne555Monostable | DemoKind::Ne555Pwm | DemoKind::Open => {
            snap.led_instant = s.current_ma().unwrap_or(0.0);
            snap.led_ma = s.average_ma();
            let (d, f) = s.pwm_duty_freq();
            snap.pwm_duty = d;
            snap.pwm_freq = f;
            if kind.has_pot() {
                snap.pot = s.position();
            }
            if kind.has_button() {
                snap.button = s.closed();
            }
            snap.file_scopes = s.file_scope_traces();
            snap.file_scope_units = s.file_scope_units();
            snap.file_meters = s.file_meter_readings();
            snap.led_glow = s.led_glow();
        }
    }
    snap.uart = s.uart_bytes().to_vec();
    snap.uart_baud = s.uart_baud();
    snap.consoles = s.consoles();
    snap.logic = s.logic();
    snap.layout = s.layout();
    snap.circuit = s.circuit_state(&snap.layout);
    snap.stress = s.stress();
    snap.stress_events = s.stress_events();
    snap.scope_warning = s.scope_history_warning();
}

fn worker(rx: Receiver<Command>, shared: Arc<Mutex<Snapshot>>, start: DemoKind, event_headroom: usize) {
    let mut w = Worker {
        kind: start,
        opened: 0,
        sim: Err("starting".into()),
        playing: false,
        speed: 1.0,
        pot: 0.5,
        button: false,
        bounce: BounceSettings::default(),
        supply: crate::session_sim::file_supply(start),
        rt_factor: 0.0,
        lagging: false,
        booting: true,
        generation: 0,
        scope_visible: DEFAULT_VISIBLE_WINDOW,
        event_headroom,
        meters: Vec::new(),
        last_good: None,
        active_doc: None,
        sim_mode: SimMode::Normal,
        stall_slices: 0,
        inspect_chip: false,
        memory_req: crate::signal_flow::MemoryViewRequest::default(),
        memory_heat: slabvolt_soc_esp32c3::signal_flow::MemoryHeatTracker::new(),
    };
    // Publish a booting/starting snapshot, then build the first sim.
    publish(&shared, w.snapshot());
    w.boot(start);
    publish(&shared, w.snapshot());
    w.finish_boot();
    publish(&shared, w.snapshot());

    let mut anchor = Instant::now();
    loop {
        let timeout = if w.playing && w.sim.is_ok() {
            Duration::from_millis(0)
        } else {
            Duration::from_millis(16)
        };
        match rx.recv_timeout(timeout) {
            Ok(Command::Shutdown) => break,
            Ok(cmd) => {
                let cmd = coalesce_load_document(cmd, &rx);
                if !handle(&mut w, cmd, &shared) {
                    break;
                }
                if w.playing {
                    anchor = Instant::now();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if w.playing && w.sim.is_ok() {
            let now = Instant::now();
            let wall = now.saturating_duration_since(anchor).as_secs_f64().min(0.05);
            let speed = w.speed.max(1e-6);
            let want = w.time() + wall * speed;
            let t0 = Instant::now();
            let sim0 = w.time();
            let deadline = t0 + Duration::from_millis(8);
            let mut err = None;
            while w.time() < want && Instant::now() < deadline {
                let step = (want - w.time()).min(200e-6);
                if let Err(e) = w.advance(w.time() + step) {
                    err = Some(e);
                    break;
                }
            }
            let wall_work = t0.elapsed().as_secs_f64().max(1e-9);
            let sim_adv = (w.time() - sim0).max(0.0);
            let capacity = sim_adv / wall_work;
            const ALPHA: f64 = 0.2;
            w.rt_factor = if w.rt_factor == 0.0 {
                capacity
            } else {
                ALPHA * capacity + (1.0 - ALPHA) * w.rt_factor
            };
            if let Some(e) = err {
                if w.active_doc.is_some() && w.time() == 0.0 {
                    // DC operating point succeeded on load, but transient stepping stalled:
                    // fall back to a labelled DC preview instead of blanking readings.
                    w.sim_mode = SimMode::Preview {
                        reason: format!("DC preview only: transient step failed ({e}) — press Play to retry"),
                    };
                    w.playing = false;
                } else {
                    w.sim = Err(e);
                    w.playing = false;
                }
                publish(&shared, w.snapshot());
                continue;
            }
            if w.time() >= want - 1e-9 {
                w.lagging = false;
                w.stall_slices = 0;
                if let Some(sleep) = park_after_slice(sim_adv, speed, Instant::now(), &mut anchor) {
                    thread::sleep(sleep);
                }
            } else {
                // Could not catch up in this slice: drop leftover debt so we
                // run as fast as we can without skipping simulated time.
                w.lagging = true;
                if w.active_doc.is_some() && sim_adv < 1e-9 {
                    w.stall_slices = w.stall_slices.saturating_add(1);
                    if w.stall_slices >= 8 {
                        w.sim_mode = SimMode::Preview {
                            reason: "DC preview only: transient step limit reached — press Play to retry".into(),
                        };
                        w.playing = false;
                    }
                } else {
                    w.stall_slices = 0;
                }
                anchor = Instant::now();
            }
            publish(&shared, w.snapshot());
        }
    }
}

/// When multiple `LoadDocument` commands are already queued in `rx`, drop stale
/// intermediate revisions and elaborate only the latest (M0 §7.1 #2).
fn coalesce_load_document(cmd: Command, rx: &Receiver<Command>) -> Command {
    let mut latest = match cmd {
        c @ Command::LoadDocument { .. } => c,
        other => return other,
    };
    loop {
        match rx.try_recv() {
            Ok(c @ Command::LoadDocument { .. }) => latest = c,
            Ok(Command::Shutdown) => return Command::Shutdown,
            Ok(_) | Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
        }
    }
    latest
}

fn handle(w: &mut Worker, cmd: Command, shared: &Arc<Mutex<Snapshot>>) -> bool {
    match cmd {
        Command::Shutdown => return false,
        Command::SetKind(kind) => {
            // A file opened over the open one is the same kind, a new circuit.
            let reopened = kind == DemoKind::Open && crate::session_sim::open_serial() != w.opened;
            if kind != w.kind || reopened {
                // Meters belong to one circuit.
                w.meters.clear();
                w.boot(kind);
                publish(shared, w.snapshot());
                w.finish_boot();
                publish(shared, w.snapshot());
            }
        }
        #[cfg(test)]
        Command::Fail(e) => {
            w.sim = Err(e);
            w.playing = false;
            publish(shared, w.snapshot());
        }
        Command::Reset => {
            if let Some((rev, file, src, base_dir)) = w.active_doc.clone() {
                w.load_document(rev, file, src, base_dir, true);
                publish(shared, w.snapshot());
            } else {
                w.boot(w.kind);
                publish(shared, w.snapshot());
                w.finish_boot();
                publish(shared, w.snapshot());
            }
        }
        Command::Step => {
            // One step is the next scope sample-grid instant (#197). While
            // playing the run already advances, so Step does nothing.
            if !w.playing && !w.booting && w.sim.is_ok() {
                if let Ok(sim) = &mut w.sim
                    && let Err(e) = sim.step_to_next_sample()
                {
                    w.sim = Err(e);
                }
                publish(shared, w.snapshot());
            }
        }
        Command::SetSpeed(s) => w.speed = clamp_speed(s),
        Command::SetScopeWindow(visible) => {
            w.scope_visible = visible.max(trace::visible_window(trace::TIME_DIVS[0]));
            w.apply_scope_window();
        }
        Command::SetPlaying(p) => {
            if p && matches!(w.sim_mode, SimMode::Preview { .. }) {
                w.sim_mode = SimMode::Normal;
                w.stall_slices = 0;
            }
            w.playing = p && w.sim.is_ok();
            // Publish now: a paused worker steps no more, so nothing else would
            // tell the UI (its Play/Pause buttons read this snapshot).
            publish(shared, w.snapshot());
        }
        Command::SetPot(p) => {
            w.pot = p.clamp(0.0, 1.0);
            if !w.recover()
                && let Err(e) = w.apply_pot()
            {
                w.sim = Err(e);
                w.playing = false;
            }
            publish(shared, w.snapshot());
        }
        Command::SetButton(c) => {
            w.button = c;
            if !w.recover()
                && let Err(e) = w.apply_button()
            {
                w.sim = Err(e);
                w.playing = false;
            }
            publish(shared, w.snapshot());
        }
        Command::SetBounce(b) => {
            w.bounce = b;
            if !w.recover()
                && let Err(e) = w.apply_bounce()
            {
                w.sim = Err(e);
                w.playing = false;
            }
            publish(shared, w.snapshot());
        }
        Command::SetSupply(s) => {
            w.supply = s.sanitized();
            if !w.recover()
                && let Err(e) = w.apply_supply()
            {
                w.sim = Err(e);
                w.playing = false;
            }
            publish(shared, w.snapshot());
        }
        Command::PushUart(bytes) => w.push_uart(&bytes),
        Command::SetMeters(meters) => {
            w.meters = meters;
            w.apply_meters();
            publish(shared, w.snapshot());
        }
        Command::SetInspectChip(on) => {
            w.inspect_chip = on;
            publish(shared, w.snapshot());
        }
        Command::SetMemoryRequest(req) => {
            w.memory_req = req;
            publish(shared, w.snapshot());
        }
        Command::PokeMemory { addr, byte } => {
            if !w.playing {
                if let Ok(sim) = &mut w.sim {
                    let _ = sim.poke_memory(addr, byte);
                }
                publish(shared, w.snapshot());
            }
        }
        Command::LoadDocument {
            revision,
            file,
            src,
            base_dir,
            play,
        } => {
            w.load_document(revision, *file, src, base_dir, play);
            publish(shared, w.snapshot());
        }
    }
    true
}

fn publish(shared: &Arc<Mutex<Snapshot>>, snap: Snapshot) {
    if let Ok(mut g) = shared.lock() {
        *g = snap;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{DemoKind, MAX_SPEED, MIN_SPEED, SessionSim, StartOptions, clamp_speed, park_after_slice};

    fn report(name: &str, sim_s: f64, run: impl FnOnce()) {
        let t0 = Instant::now();
        run();
        let wall = t0.elapsed().as_secs_f64().max(1e-9);
        eprintln!(
            "RT capacity {name}: {sim_s:.3} s sim in {wall:.3} s wall ({:.1}× realtime)",
            sim_s / wall
        );
    }

    fn skip_without_rom(e: &impl std::fmt::Display) -> bool {
        let msg = e.to_string();
        if msg.contains("fetch-esp-rom-elfs") || msg.contains("not bundled") {
            assert!(
                slabvolt_core::env::env_var("REQUIRE_ESP_ROM").is_none(),
                "OF_REQUIRE_ESP_ROM is set but the ROM was not found: {msg}"
            );
            true
        } else {
            false
        }
    }

    /// Start `kind` from its circuit file, or `None` without the fetched ROM.
    fn file_sim(kind: DemoKind) -> Option<SessionSim> {
        match SessionSim::start(kind, StartOptions::default()) {
            Ok(sim) => Some(sim),
            Err(e) if skip_without_rom(&e) => None,
            Err(e) => panic!("{kind:?}: {e}"),
        }
    }

    fn report_counters(name: &str, before: crate::stats::PerfSnapshot, after: crate::stats::PerfSnapshot, wall: f64) {
        let d = before.delta(after);
        let rt = d.time / wall.max(1e-9);
        eprintln!(
            "RT {name}: {:.3} s sim in {wall:.3} s wall ({rt:.3}x realtime); analog accepted={} newton={} fact={} lte_rej={} bp={}; hart minstret={} mcycle={}; samples={}",
            d.time,
            d.accepted,
            d.newton_iterations,
            d.factorisations,
            d.rejected_lte,
            d.breakpoints,
            d.minstret,
            d.mcycle,
            d.samples
        );
    }

    #[test]
    fn realtime_capacity_report() {
        report("blink 20 ms", 0.020, || {
            file_sim(DemoKind::Blink).expect("blink").advance(0.020).unwrap();
        });
        const SPAN: f64 = 0.100;
        for (label, kind) in [
            ("blink 100 ms", DemoKind::Blink),
            ("dimmer 100 ms", DemoKind::Dimmer),
            ("fade 100 ms", DemoKind::Fade),
            ("button-poll 100 ms", DemoKind::ButtonPoll),
            ("button-irq 100 ms", DemoKind::ButtonIrq),
        ] {
            let Some(mut sim) = file_sim(kind) else { continue };
            let s0 = sim.perf_snapshot();
            let t0 = Instant::now();
            sim.advance(sim.time() + SPAN).unwrap();
            report_counters(label, s0, sim.perf_snapshot(), t0.elapsed().as_secs_f64());
        }
    }

    /// Dedicated dimmer realtime-factor report (release builds are the
    /// meaningful number; debug is accepted so CI still exercises the path).
    #[test]
    fn dimmer_realtime_factor_report() {
        const SPAN: f64 = 0.200;
        let Some(mut sim) = file_sim(DemoKind::Dimmer) else {
            return;
        };
        // Warm the ROM/boot path and the decode cache before timing.
        sim.advance(sim.time() + 0.020).unwrap();
        let s0 = sim.perf_snapshot();
        let t0 = Instant::now();
        sim.advance(sim.time() + SPAN).unwrap();
        let wall = t0.elapsed().as_secs_f64().max(1e-9);
        let d = s0.delta(sim.perf_snapshot());
        let rt = d.time / wall;
        eprintln!(
            "dimmer realtime factor: {rt:.3}× ({:.3} s sim in {wall:.3} s wall; minstret={} analog_steps={})",
            d.time, d.minstret, d.accepted
        );
        assert!(
            d.time > SPAN * 0.95,
            "expected about {SPAN} s of sim progress, got {}",
            d.time
        );
        assert!(rt > 0.0, "realtime factor must be positive");
        // Release floor from #44 / #61 (interpreter-bound; ~0.22× typical).
        #[cfg(not(debug_assertions))]
        assert!(
            rt > 0.15,
            "dimmer release realtime regressed below the #44 floor: {rt:.3}×"
        );
    }

    #[test]
    fn long_run_keeps_the_scope_bounded() {
        // button-irq sleeps in wfi, so several simulated minutes are cheap
        // after the analog hold optimisation.
        let Some(mut sim) = file_sim(DemoKind::ButtonIrq) else {
            return;
        };
        let cap = sim.trace_capacity();
        sim.advance(sim.time() + 180.0).unwrap();
        let n = sim.trace().len();
        assert!(n <= cap, "trace grew past the ring capacity: {n} > {cap}");
        assert!(n > 8, "trace should still hold a window of samples, got {n}");
        assert!(cap <= crate::trace::MAX_TRACE_SAMPLES * slabvolt_instruments::ring::EVENT_HEADROOM);
    }

    /// At 1x the LED blink demo keeps pace with the wall clock, so its
    /// 500 ms on, 500 ms off shows as a 1 Hz blink on screen. Release
    /// builds check the pace; debug builds only report it.
    #[test]
    fn blink_plays_at_wall_clock_speed() {
        use super::Command;

        let live = super::LiveSession::start(DemoKind::Blink);
        live.send(Command::SetPlaying(true));
        let first = wait_for(&live, |s| s.time > 0.05);
        assert_eq!(first.error, None);
        let (t0, w0) = (live.snapshot().time, Instant::now());
        std::thread::sleep(Duration::from_millis(1500));
        let snap = live.snapshot();
        let rate = (snap.time - t0) / w0.elapsed().as_secs_f64();
        eprintln!(
            "blink live: {rate:.3} sim-s per wall-s (capacity {:.2}x, lagging {})",
            snap.rt_factor, snap.lagging
        );
        assert!(rate > 0.0, "blink did not advance");
        #[cfg(not(debug_assertions))]
        {
            assert!((0.9..1.1).contains(&rate), "blink plays at {rate:.3}x, not 1x");
            assert!(!snap.lagging, "blink lags the wall clock at 1x");
        }
    }

    /// Wait (up to 60 s wall) for `done`, returning the last snapshot.
    fn wait_for(live: &super::LiveSession, done: impl Fn(&super::Snapshot) -> bool) -> super::Snapshot {
        let t0 = Instant::now();
        loop {
            let snap = live.snapshot();
            // `Some("booting")` is the worker's placeholder until the boot ends.
            let failed = snap.error.as_deref().is_some_and(|e| e != "booting");
            if done(&snap) || failed || t0.elapsed() > Duration::from_secs(60) {
                return snap;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The live worker boots each demo from its circuit file, runs it, and
    /// switches demos.
    #[test]
    fn the_worker_runs_the_demos_from_their_circuit_files() {
        use super::Command;
        use crate::kind::DemoKind;

        let live = super::LiveSession::start(DemoKind::Blink);
        live.send(Command::SetSpeed(0.1));
        live.send(Command::SetPlaying(true));
        let snap = wait_for(&live, |s| s.time > 2e-3);
        assert_eq!(snap.error, None);
        assert!(snap.time > 2e-3, "blink stalled at {} s", snap.time);
        assert!(!snap.led_trace.is_empty());
        assert!(
            (3.2..3.31).contains(&snap.supply_status.volts),
            "{:?}",
            snap.supply_status
        );
        let mut parts: Vec<_> = snap.layout.iter().map(|p| p.refdes.as_str()).collect();
        parts.sort_unstable();
        assert_eq!(parts, ["D1", "PSU", "R1", "U1"], "{parts:?}");

        // A placed voltmeter reads the rail; an ammeter through PSU its current.
        let psu = slabvolt_instruments::candidates(&snap.layout, "vdd", "0")
            .unwrap()
            .into_iter()
            .find(|c| c.refdes == "PSU")
            .expect("PSU joins vdd and ground");
        live.send(Command::SetMeters(vec![
            (1, slabvolt_instruments::Multimeter::voltmeter("vdd", "0")),
            (2, slabvolt_instruments::Multimeter::ammeter(&psu)),
        ]));
        let t = snap.time;
        let snap = wait_for(&live, |s| s.time > t + 1e-3 && s.meter_readings.len() == 2);
        match &snap.meter_readings[..] {
            [
                (1, slabvolt_instruments::Reading::Volts(v)),
                (2, slabvolt_instruments::Reading::Amps { amps, part }),
            ] => {
                assert!((3.2..3.31).contains(v), "{v}");
                assert!((-30e-3..-15e-3).contains(amps), "{amps}");
                assert_eq!(part, "PSU");
            }
            other => panic!("{other:?}"),
        }

        live.send(Command::SetKind(DemoKind::ButtonIrq));
        let snap = wait_for(&live, |s| s.kind == DemoKind::ButtonIrq && !s.booting && s.time > 1e-3);
        if let Some(e) = &snap.error {
            assert!(skip_without_rom(e), "{e}");
            return;
        }
        assert!(snap.time > 1e-3, "button-irq stalled at {} s", snap.time);
        assert!(snap.button_v.is_some());
        assert!(snap.layout.iter().any(|p| p.refdes == "SW1"));
        assert!(snap.meter_readings.is_empty(), "meters are cleared with the circuit");
    }

    /// Each demo starts on its own file's supply through the live worker and
    /// a demo switch takes the new file's (the 555 boards' 5 V, the ESP32-C3
    /// boards' 3.3 V): no 3.3 V left over on a 555 board.
    #[test]
    fn the_worker_starts_each_demo_on_its_file_supply() {
        use super::Command;
        use crate::kind::DemoKind;

        let live = super::LiveSession::start(DemoKind::Ne555Monostable);
        for kind in [
            DemoKind::Ne555Monostable,
            DemoKind::Ne555Pwm,
            DemoKind::Clock555,
            DemoKind::Ne555Astable,
            DemoKind::Blink,
        ] {
            live.send(Command::SetKind(kind));
            let snap = wait_for(&live, |s| s.kind == kind && !s.booting && s.time > 1e-3);
            assert_eq!(snap.error, None, "{kind:?}");
            let file = crate::session_sim::file_supply(kind);
            assert_eq!(snap.supply, file, "{kind:?}");
            assert!(
                (snap.supply_status.volts - file.volts).abs() < 0.1,
                "{kind:?}: {:?} vs {file:?}",
                snap.supply_status
            );
        }
    }

    /// The pot slider reaches the 555 PWM dimmer's RV1 through the worker:
    /// moving it moves the measured duty (52.99 % at 0.5, 18.00 % at 0.1).
    #[test]
    fn the_worker_moves_the_555_pwm_pot() {
        use super::Command;
        use crate::kind::DemoKind;

        let live = super::LiveSession::start(DemoKind::Ne555Pwm);
        live.send(Command::SetSpeed(MAX_SPEED));
        let s0 = wait_for(&live, |s| !s.booting && s.time > 40e-3 && s.pwm_duty.is_some());
        assert_eq!(s0.error, None);
        let d0 = s0.pwm_duty.expect("a duty at 0.5");
        assert!((d0 - 52.99).abs() < 1.0, "duty {d0} % at 0.5");
        live.send(Command::SetPot(0.1));
        // The worker applies commands between slices; at MAX_SPEED the sim
        // can pass t + 40 ms before it pops SetPot, so wait for the pot
        // itself before timing the new duty from that moment.
        let applied = wait_for(&live, |s| (s.pot - 0.1).abs() < 1e-9);
        assert!((applied.pot - 0.1).abs() < 1e-9, "pot {}", applied.pot);
        let t = applied.time;
        let s1 = wait_for(&live, |s| s.time > t + 40e-3);
        assert_eq!(s1.error, None);
        assert!((s1.pot - 0.1).abs() < 1e-9, "pot {}", s1.pot);
        let d1 = s1.pwm_duty.expect("a duty at 0.1");
        assert!((d1 - 18.0).abs() < 1.5, "duty {d1} % at 0.1 (was {d0} % at 0.5)");
    }

    /// SW1 on the 555 monostable through the worker: a press starts one
    /// 1.1 RC (about 110 ms) pulse on the LED.
    #[test]
    fn the_worker_presses_the_monostable_button() {
        use super::Command;
        use crate::kind::DemoKind;

        let live = super::LiveSession::start(DemoKind::Ne555Monostable);
        // Run at 1x real time (~220 ms total): at MAX_SPEED (10x), 10-15 ms of
        // CI thread scheduling jitter advances past the 110 ms monostable pulse
        // before the test checks `lit`.
        live.send(Command::SetSpeed(1.0));
        let idle = wait_for(&live, |s| !s.booting && s.time > 20e-3);
        assert_eq!(idle.error, None);
        assert!(idle.led_instant < 0.01, "idle {} mA", idle.led_instant);
        live.send(Command::SetButton(true));
        // The worker applies commands between slices; at MAX_SPEED the sim
        // can pass idle.time + 20 ms before it pops SetButton(true), so wait
        // for the switch itself and time the pulse from the press.
        let pressed = wait_for(&live, |s| s.button);
        assert!(pressed.button, "the switch is closed");
        let t = pressed.time;
        let held = wait_for(&live, |s| s.time > t + 20e-3);
        assert!(held.button, "the switch is closed");
        live.send(Command::SetButton(false));
        let released = wait_for(&live, |s| !s.button);
        assert!(!released.button, "the switch is open again");
        let lit = wait_for(&live, |s| s.time > t + 60e-3);
        assert!(
            lit.led_instant > 5.0,
            "lit {} mA 60 ms after the press",
            lit.led_instant
        );
        let after = wait_for(&live, |s| s.time > t + 200e-3);
        assert!(after.led_instant < 0.01, "after {} mA", after.led_instant);
    }

    /// A run that fails pauses with the error and keeps the last good
    /// readings and circuit for the panels; changing a setting rebuilds it.
    /// The failure is injected as the play loop's failed step: since the
    /// NE555 undervoltage lockout, the supply settings this used (the clock
    /// at 5 V, 10 milliohms and 60 mA) start and run (`session_sim`'s
    /// out-of-range test).
    #[test]
    fn a_failed_run_keeps_its_last_readings_and_recovers() {
        use super::Command;
        use crate::kind::DemoKind;

        let kind = DemoKind::Clock555;
        let file = crate::session_sim::file_supply(kind);
        let live = super::LiveSession::start(kind);
        let good = wait_for(&live, |s| !s.booting && s.time > 2e-3);
        assert_eq!(good.error, None);
        let error = "invariant: kernel: analog at 1 ms: time step too small (injected)";
        live.send(Command::Fail(error.into()));
        let failed = wait_for(&live, |s| s.error.as_deref().is_some_and(|e| e != "booting"));
        assert_eq!(failed.error.as_deref(), Some(error));
        assert!(!failed.playing);
        assert!(!failed.layout.is_empty(), "the panels keep the last good circuit");
        assert!(failed.time > 2e-3, "the last good readings stay: {}", failed.time);
        assert_eq!(failed.supply, file);
        live.send(Command::SetSupply(file));
        // `wait_for` stops at an error, so poll for the rebuilt run here.
        let t0 = Instant::now();
        let back = loop {
            let s = live.snapshot();
            if (s.generation > failed.generation && s.error.is_none() && s.time > 1e-3)
                || t0.elapsed() > Duration::from_secs(60)
            {
                break s;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(back.error, None);
        assert!(back.generation > failed.generation, "rebuilt");
        assert!(back.playing);
    }

    #[test]
    fn clamp_speed_includes_micro_realtime() {
        assert_eq!(clamp_speed(1e-9), MIN_SPEED);
        assert_eq!(clamp_speed(MIN_SPEED), MIN_SPEED);
        assert_eq!(clamp_speed(1.0), 1.0);
        assert_eq!(clamp_speed(100.0), MAX_SPEED);
    }

    #[test]
    fn slow_pacing_parks_instead_of_spinning() {
        let mut anchor = Instant::now();
        let now = anchor;
        // 1 us of sim at 1e-6x is 1 s of wall; a single park is capped at 16 ms.
        let sleep = park_after_slice(1e-6, 1e-6, now, &mut anchor);
        assert_eq!(sleep, Some(Duration::from_millis(16)));
        assert!(anchor.duration_since(now) >= Duration::from_millis(990));

        let now2 = Instant::now();
        let sleep2 = park_after_slice(0.0, 1e-6, now2, &mut anchor);
        assert!(sleep2.is_some(), "should park while still ahead of the clock");
        let d = sleep2.unwrap();
        assert!(d > Duration::ZERO);
        assert!(d <= Duration::from_millis(16));
    }

    #[test]
    fn load_document_re_elaborates_live_and_updates_readings() {
        use super::Command;

        let circuit_for_r = |r_ohms: f64| {
            let src = format!(
                r#"format = 1
[circuit]
name = "Live LED"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 5.0
series_r = 0.05
current_limit = 0.5
on = true

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = {r_ohms}

[[component]]
ref = "D1"
part = "generic.led-red-0603"

[[net]]
name = "vcc"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "led_a"
pins = ["R1.2", "D1.A"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "D1.K"]
"#
            );
            let file = slabvolt_circuit::parse(&src).expect("parse");
            (file, src)
        };

        let live = super::LiveSession::start(DemoKind::Ne555Astable);
        let _ = wait_for(&live, |s| !s.booting);

        let (file1, src1) = circuit_for_r(330.0);
        live.send(Command::LoadDocument {
            revision: 1,
            file: Box::new(file1),
            src: src1,
            base_dir: None,
            play: true,
        });
        let s1 = wait_for(&live, |s| s.doc_revision == Some(1) && s.time > 1e-4);
        assert_eq!(s1.error, None, "rev 1 should build cleanly");
        assert!(
            s1.led_instant > 5.0,
            "expected >5 mA with 330 ohm, got {}",
            s1.led_instant
        );

        // Increase R1 to 3300 ohm: current should drop sharply without clicking Run.
        let (file2, src2) = circuit_for_r(3300.0);
        live.send(Command::LoadDocument {
            revision: 2,
            file: Box::new(file2),
            src: src2,
            base_dir: None,
            play: true,
        });
        let s2 = wait_for(&live, |s| s.doc_revision == Some(2) && s.time > 1e-4);
        assert_eq!(s2.error, None, "rev 2 should build cleanly");
        assert!(
            s2.led_instant < s1.led_instant * 0.25,
            "expected current to drop with 10x resistance: r1={} mA, r2={} mA",
            s1.led_instant,
            s2.led_instant
        );
    }

    #[test]
    fn load_document_surfaces_error_and_recovers_on_fix() {
        use super::Command;

        let live = super::LiveSession::start(DemoKind::Ne555Astable);
        let _ = wait_for(&live, |s| !s.booting);

        // Invalid circuit (unknown part id) -> build error, never panics.
        let bad_src = r#"format = 1
[circuit]
name = "Broken"
ground = "gnd"

[[component]]
ref = "U99"
part = "nonexistent.part"

[[net]]
name = "gnd"
kind = "ground"
pins = ["U99.1"]
"#;
        let bad_file = slabvolt_circuit::parse(bad_src).expect("parse bad");
        live.send(Command::LoadDocument {
            revision: 10,
            file: Box::new(bad_file),
            src: bad_src.to_owned(),
            base_dir: None,
            play: true,
        });
        let err_snap = wait_for(&live, |s| s.doc_revision == Some(10) && s.error.is_some());
        assert!(err_snap.error.is_some(), "expected build error for unknown part");

        // Fix the circuit -> error clears automatically.
        let good_src = r#"format = 1
[circuit]
name = "Fixed"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 3.3
on = true

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[net]]
name = "vcc"
pins = ["PSU.+", "R1.1"]

[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R1.2"]
"#;
        let good_file = slabvolt_circuit::parse(good_src).expect("parse good");
        live.send(Command::LoadDocument {
            revision: 11,
            file: Box::new(good_file),
            src: good_src.to_owned(),
            base_dir: None,
            play: true,
        });
        let ok_snap = {
            let t0 = Instant::now();
            loop {
                let s = live.snapshot();
                if s.doc_revision == Some(11) || t0.elapsed() > Duration::from_secs(10) {
                    break s;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(ok_snap.error, None, "expected error to clear after fix");
    }

    #[test]
    fn load_document_simulates_e6_opamp_and_comparator_parts() {
        use super::Command;

        let live = super::LiveSession::start(DemoKind::Ne555Astable);
        let _ = wait_for(&live, |s| !s.booting);

        let src = r#"format = 1
[circuit]
name = "E6 OpAmp & Comparator"
ground = "gnd"

[[component]]
ref = "PSU"
part = "bench.psu"
[component.params]
volts = 5.0
on = true

[[component]]
ref = "R_DIV1"
part = "generic.resistor"
[component.params]
resistance = 4000.0

[[component]]
ref = "R_DIV2"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[component]]
ref = "U1"
part = "ti.lm358"

[[component]]
ref = "R1"
part = "generic.resistor"
[component.params]
resistance = 10000.0

[[component]]
ref = "R2"
part = "generic.resistor"
[component.params]
resistance = 20000.0

[[component]]
ref = "U2"
part = "ti.lm393"
nc = ["OUT2"]

[[component]]
ref = "RPU"
part = "generic.resistor"
[component.params]
resistance = 1000.0

[[component]]
ref = "L1"
part = "bourns.srr1260"
[component.params]
inductance = 100e-6

[[net]]
name = "vcc"
pins = ["PSU.+", "L1.1", "U1.VCC", "U2.VCC", "RPU.1"]

[[net]]
name = "div_top"
pins = ["L1.2", "R_DIV1.1"]

[[net]]
name = "vin"
pins = ["R_DIV1.2", "R_DIV2.1", "U1.IN1+", "U1.IN2+", "U2.IN1-", "U2.IN2+"]

[[net]]
name = "fb1"
pins = ["U1.IN1-", "R1.1", "R2.1"]

[[net]]
name = "vout"
pins = ["U1.OUT1", "R2.2", "U2.IN1+"]

[[net]]
name = "u1_2out"
pins = ["U1.OUT2", "U1.IN2-"]

[[net]]
name = "cmp1"
pins = ["U2.OUT1", "RPU.2"]


[[net]]
name = "gnd"
kind = "ground"
pins = ["PSU.-", "R_DIV2.2", "U1.GND", "R1.2", "U2.GND", "U2.IN2-"]
"#;
        let file = slabvolt_circuit::parse(src).expect("parse e6 circuit");
        live.send(Command::LoadDocument {
            revision: 20,
            file: Box::new(file),
            src: src.to_owned(),
            base_dir: None,
            play: true,
        });
        let snap = wait_for(&live, |s| s.doc_revision == Some(20) && s.time > 1e-4);
        assert_eq!(snap.error, None, "E6 parts should elaborate and simulate cleanly");
        // vin = 1.0 V, U1 is 3x non-inverting amp -> vout ~ 3.0 V, U2 has IN1+ (3V) > IN1- (1V) -> cmp1 ~ 5.0 V
        let vout = snap
            .circuit
            .nodes
            .iter()
            .find(|(n, _)| n == "vout")
            .map_or(0.0, |(_, v)| *v);
        let cmp1 = snap
            .circuit
            .nodes
            .iter()
            .find(|(n, _)| n == "cmp1")
            .map_or(0.0, |(_, v)| *v);
        assert!((vout - 3.0).abs() < 0.15, "expected LM358 vout ~3.0 V, got {vout:.3} V");
        assert!(cmp1 > 4.5, "expected LM393 open-collector high ~5.0 V, got {cmp1:.3} V");
    }

    /// #197: while paused, each Step moves the simulation to the next scope
    /// sample-grid instant (50 µs on the default grid) and publishes it;
    /// while playing, Step does nothing.
    #[test]
    fn step_advances_one_sample_grid_step_while_paused_and_nothing_while_playing() {
        use super::Command;

        let live = super::LiveSession::start(DemoKind::Blink);
        live.send(Command::SetPlaying(true));
        wait_for(&live, |s| !s.booting && s.time > 1e-3);
        live.send(Command::SetPlaying(false));
        let paused = wait_for(&live, |s| !s.playing);
        assert!(!paused.playing && paused.error.is_none());

        let grid = 50e-6;
        let mut before = paused.time;
        for n in 0..3 {
            live.send(Command::Step);
            let after = wait_for(&live, |s| s.time > before);
            assert!(after.time > before, "step {n} did not advance from {before}");
            let on_grid = (after.time / grid - (after.time / grid).round()).abs() < 1e-6;
            assert!(on_grid, "step {n} ended at {} s, off the 50 µs grid", after.time);
            assert!(
                after.time - before <= grid + 1e-9,
                "step {n} advanced {} s, more than one grid step",
                after.time - before
            );
            assert!(!after.playing, "step must leave the simulation paused");
            before = after.time;
        }

        live.send(Command::SetSpeed(MIN_SPEED));
        live.send(Command::SetPlaying(true));
        let playing = wait_for(&live, |s| s.playing);
        let t0 = playing.time;
        live.send(Command::Step);
        std::thread::sleep(Duration::from_millis(100));
        let end = live.snapshot();
        assert!(end.playing, "Step must not pause a playing simulation");
        assert!(
            end.time - t0 < grid / 2.0,
            "Step while playing advanced {} s",
            end.time - t0
        );
    }
}
