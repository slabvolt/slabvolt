//! Demo picker, live playback and instruments for the bundled ESP32-C3 firmware.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align2, ComboBox, Event, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Shape, Slider, Stroke, Ui, pos2, vec2,
};
use slabvolt_core::SimTime;
use slabvolt_instruments::{Candidate, Delivery, Multimeter, PartPins, SerialMonitor, candidates};

use crate::SerialMonitorPanel;
use crate::adc_pwm;
use crate::blink;
use crate::boards;
use crate::button;
use crate::kind::DemoKind;
use crate::live::{self, Command, LiveSession, Snapshot};
use crate::meters::{MeterKind, PlacedMeter, ProbeRef};
use slabvolt_instruments::profile;

use crate::bench::BenchProfiles;
use crate::meters_ui::{MeterView, SchematicHit, reading_text};
use slabvolt_components::BounceSettings;

use crate::console::Console;
use crate::console::log::{EntryId, Level, Source};
use crate::console::snapshots::{self, Pin, SnapshotRing};
use crate::console::traces::TraceArchive;
use crate::kit::{SegDial, Status};
use crate::prefs::{Layout, ThemeKind};
use crate::status::{Message, StatusLog};
use crate::supply::{self, SupplySettings};
use crate::theme::LED_RED;
use crate::time_travel::ViewFrame;
use crate::trace::{self, DEFAULT_TIME_DIV, TIME_DIVS};
use slabvolt_circuit::library::RailPart;

/// Current that counts as a fully-on LED for the on-screen glow (display only).
const LED_FULL_MA: f64 = 4.0;

/// The snapshot memory budget in bytes.
fn budget_bytes(mb: u32) -> usize {
    usize::try_from(mb).unwrap_or(usize::MAX).saturating_mul(1 << 20)
}

/// How long a change in the real-time lag must hold before the log reports it
/// (s); busy demos hover at the threshold and would log every few frames.
const LAG_LOG_HOLD_S: f64 = 2.0;

/// Playback controls and live instruments for the bundled firmware demos.
pub struct SlabvoltDemo {
    kind: DemoKind,
    session: LiveSession,
    monitor: SerialMonitor,
    /// Stress state changes already written to the log console (#143).
    stress_logged: usize,
    serial_panel: SerialMonitorPanel,
    uart_cursor: usize,
    pot: f64,
    button: bool,
    bounce: BounceSettings,
    speed: f64,
    supply: SupplySettings,
    generation: u64,
    arm: Option<MeterKind>,
    pending_a: Option<ProbeRef>,
    meters: Vec<PlacedMeter>,
    /// An ammeter whose two points several parts join: the user picks one.
    choosing: Option<(ProbeRef, ProbeRef, Vec<Candidate>)>,
    next_meter: u64,
    meter_message: Option<String>,
    time_div: f64,
    scope_hold: bool,
    held_scope: Option<HeldScope>,
    show_startup_animation: bool,
    /// Real-world profiles of the meters, scope and PSU readout (ideal by default).
    bench: BenchProfiles,
    /// The parts on the bench supply's + rail that state a supply range.
    rail: Vec<RailPart>,
    /// Latched warnings and errors for the status strip.
    status: StatusLog,
    /// The `~` log console.
    console: Console,
    /// UART bytes since the last newline (the log takes whole lines).
    uart_line: Vec<u8>,
    /// App time of this frame (s), for log entries.
    now: f64,
    was_booting: bool,
    /// The real-time lag state the log last reported, and since when the
    /// snapshots have said otherwise (it must hold [`LAG_LOG_HOLD_S`]).
    was_lagging: bool,
    /// Time travel: state snapshots, entries logged this frame (linked to a
    /// snapshot at the end of it), and the entry the view is pinned to.
    snapshots: SnapshotRing<Arc<ViewFrame>>,
    /// Shared scope traces; snapshots keep views into this store.
    traces: TraceArchive,
    pending_links: Vec<(EntryId, Level)>,
    pin: Option<(Pin, f64, Arc<ViewFrame>)>,
    last_selected: Option<EntryId>,
    /// Last committed control values, so a slider drag or typed edit logs once.
    logged_pot: Option<f64>,
    logged_speed: Option<f64>,
    logged_volts: Option<f64>,
    logged_rs: Option<f64>,
    logged_ilimit: Option<f64>,
    /// Test-only: applied after widgets sync, as a slider change is, so a
    /// warning logged in that frame can be checked against the next snapshot.
    #[cfg(test)]
    test_supply: Option<SupplySettings>,
    lag_changed_at: Option<f64>,
    /// The cached schematic fit is from another demo (reset next frame).
    fits_stale: bool,
    /// Moving-current wires on the schematic (COD-13; off by default).
    show_current_flow: bool,
    /// The user's Reduce motion choice (#200); `None` follows the system.
    reduce_motion: Option<bool>,
    /// The system reduce-motion preference, read once at startup.
    system_reduce_motion: bool,
    /// The reduce-motion state last applied to the context and theme.
    applied_reduce_motion: Option<bool>,
    /// Click-to-inspect part or net card (#199), run view only.
    inspect: crate::inspect_card::Inspect,
    /// DC values written on the schematic (#213; off by default).
    show_dc_values: bool,
    show_signal_flow: bool,
    signal_flow_threshold_hz: u32,
    signal_flow_mode: crate::signal_flow::SignalFlowMode,
    signal_flow_panel: crate::signal_flow::SignalFlowPanelState,
    /// Part references, values and net labels hidden on the schematic (#201).
    hide_labels: bool,
    /// The look (saved; Classic by default) and the theme last applied to
    /// the egui context.
    theme: ThemeKind,
    layout: Layout,
    applied_theme: Option<ThemeKind>,
    /// Schematic theme id and symbol style (#144; saved), and the pair last
    /// applied to the egui context.
    schematic_theme: String,
    symbol_style: crate::canvas_theme::SymbolStyle,
    applied_canvas: Option<(String, crate::canvas_theme::SymbolStyle)>,
    /// Dashboard nav rail: the entry selected last (#144).
    nav_selected: usize,
    /// Dashboard nav rail: scroll the centre column back to the top once.
    nav_scroll_top: bool,
    /// Dashboard: the BOM of the current demo and the parts library.
    bom: Option<BomView>,
    parts: Option<PartsLibrary>,
    /// Dashboard panel rectangles of the last frame (layout tests).
    #[cfg_attr(not(test), allow(dead_code))]
    dash_rects: Option<DashRects>,
    /// The Open circuit... dialog, while it is showing.
    open_rx: Option<std::sync::mpsc::Receiver<crate::open::Pick>>,
    /// Why the last file could not be opened (shown in the status strip).
    open_error: Option<String>,
    /// The About dialog is open (an egui Window over the page).
    about_open: bool,
    /// Operating envelope view window & background sweep worker (#146).
    envelope: crate::envelope::EnvelopeState,
    /// The files opened before (saved).
    open_prefs: crate::prefs::OpenPrefs,
    /// Editable circuit document (single source of truth for E1 file lifecycle & undo/redo).
    doc: crate::editor::CircuitDocument,
    /// The Save As dialog, while it is showing.
    save_rx: Option<std::sync::mpsc::Receiver<crate::open::Pick>>,
    /// Non-blocking confirmation bar waiting for Save / Discard / Cancel.
    pending_discard: Option<PendingDiscard>,
    /// Action to run automatically once an in-flight Save As finishes.
    save_then_continue: Option<PendingDiscard>,
    /// Set once the user explicitly confirms discarding changes on window close.
    allow_close: bool,
    /// Last window title pushed to the native viewport (to avoid redundant cmds).
    last_window_title: String,
    /// Interactive schematic editor state (palette & canvas tool, E2).
    editor: crate::editor::EditorState,
    /// Last non-blocking editor canvas/command error (naming the component).
    editor_error: Option<String>,
    /// File revision history window (git commits + local snapshots, #218).
    #[cfg(not(target_arch = "wasm32"))]
    file_history: crate::editor::diff_ui::FileHistoryState,
    /// Open visual schematic diff window (Overlay / Side-by-side, #218).
    diff_view: Option<crate::editor::diff_ui::DiffViewState>,
    /// Native file picker receiver for "Compare with file...".
    diff_pick_rx: Option<std::sync::mpsc::Receiver<crate::open::Pick>>,
    /// Live re-simulation debounce/commit scheduler (Editor E5, #168).
    live_sim: crate::editor::LiveSimScheduler,
    /// Last `doc.revision` observed by `sync_live_editor`.
    last_observed_doc_rev: u64,
    /// Whether the previous frame had an active drag or focused text edit.
    was_debouncing_input: bool,
    /// Cached ERC findings keyed by `(doc.revision, supply_centivolts, op_fingerprint)`.
    erc_cache: (u64, i64, u64, Vec<crate::editor::CheckFinding>),
    /// One-shot DC operating point requested while paused.
    pending_dc_op: bool,
    /// First-launch welcome & quick-start onboarding state (Editor E7, #170).
    onboarding: crate::editor::OnboardingState,
    /// Skippable three-step first-run prompt, shown once (#226).
    first_run: crate::first_run::FirstRun,
    /// Unified Ctrl+K / Cmd+K command and part search palette (#207).
    command_palette: crate::command_palette::PaletteState,
    /// Keys the palette consumed this frame.
    palette_keys: crate::command_palette::PaletteKeys,
    /// Instrument the palette asked to bring into view.
    palette_scroll: Option<crate::command_palette::Instrument>,
    /// `doc.revision` the canvas view shift belongs to.
    palette_view_rev: u64,
    /// Active circuit view mode: Schematic (default), Breadboard, or Split (#134).
    view_mode: crate::breadboard_ui::CircuitViewMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingDiscard {
    New,
    OpenDialog,
    OpenPath(std::path::PathBuf),
    OpenExample(&'static crate::editor::ExampleEntry),
    SwitchDemo(DemoKind),
    Close,
}

struct HeldScope {
    time: f64,
    trace: Vec<(f64, f64)>,
}

impl Default for SlabvoltDemo {
    fn default() -> Self {
        Self::new()
    }
}

impl SlabvoltDemo {
    /// Start on the LED blink demo, which needs no fetched ROM. Every demo's
    /// schematic and simulation are built from its embedded circuit file
    /// (`circuits/demos`).
    pub fn new() -> Self {
        let mut monitor = SerialMonitor::new();
        monitor.set_delivery(Delivery::Attached);
        let prefs = crate::prefs::load();
        // Tests always start Classic, whatever this machine has saved.
        let appearance = if cfg!(test) {
            crate::prefs::AppearancePrefs::default()
        } else {
            prefs.appearance.clone()
        };
        let mut demo = Self {
            kind: DemoKind::Blink,
            session: LiveSession::start_with(DemoKind::Blink, prefs.scope.event_headroom()),
            monitor,
            stress_logged: 0,
            serial_panel: SerialMonitorPanel::default(),
            uart_cursor: 0,
            pot: 0.5,
            button: false,
            bounce: BounceSettings::default(),
            speed: 1.0,
            supply: SupplySettings::default(),
            generation: 0,
            arm: None,
            pending_a: None,
            meters: Vec::new(),
            choosing: None,
            next_meter: 0,
            meter_message: None,
            time_div: DEFAULT_TIME_DIV,
            scope_hold: false,
            held_scope: None,
            bench: BenchProfiles::default(),
            rail: crate::session_sim::rail_parts(DemoKind::Blink),
            status: StatusLog::default(),
            console: Console::new(prefs.console.settings(), prefs.console.width()),
            uart_line: Vec::new(),
            now: 0.0,
            was_booting: false,
            was_lagging: false,
            snapshots: SnapshotRing::new(budget_bytes(prefs.console.settings().snapshot_budget_mb)),
            traces: TraceArchive::default(),
            pending_links: Vec::new(),
            pin: None,
            last_selected: None,
            logged_pot: None,
            logged_speed: None,
            logged_volts: None,
            logged_rs: None,
            logged_ilimit: None,
            #[cfg(test)]
            test_supply: None,
            lag_changed_at: None,
            fits_stale: true,
            show_startup_animation: prefs.show_startup_animation,
            show_current_flow: prefs.show_current_flow,
            // Tests always start with motion on, whatever this machine has saved.
            reduce_motion: if cfg!(test) { None } else { prefs.reduce_motion },
            system_reduce_motion: !cfg!(test) && crate::prefs::system_prefers_reduced_motion(),
            applied_reduce_motion: None,
            inspect: crate::inspect_card::Inspect::default(),
            show_dc_values: prefs.show_dc_values,
            show_signal_flow: prefs.show_signal_flow,
            signal_flow_threshold_hz: prefs.signal_flow_threshold_hz,
            signal_flow_mode: crate::signal_flow::SignalFlowMode::Auto,
            signal_flow_panel: crate::signal_flow::SignalFlowPanelState::default(),
            hide_labels: prefs.hide_labels,
            theme: appearance.theme(),
            layout: appearance.layout(),
            applied_theme: None,
            schematic_theme: appearance.schematic_theme.clone(),
            symbol_style: crate::canvas_theme::SymbolStyle::from_name(&appearance.symbol_style).unwrap_or_default(),
            applied_canvas: None,
            nav_selected: 1,
            nav_scroll_top: false,
            bom: None,
            parts: None,
            dash_rects: None,
            open_rx: None,
            open_error: None,
            about_open: false,
            envelope: crate::envelope::EnvelopeState::new(),
            open_prefs: if cfg!(test) {
                crate::prefs::OpenPrefs::default()
            } else {
                prefs.open.clone()
            },
            doc: crate::session_sim::parsed(DemoKind::Blink)
                .map(|f| crate::editor::CircuitDocument::from_demo(f.clone()))
                .unwrap_or_else(|_| crate::editor::CircuitDocument::new_empty()),
            save_rx: None,
            pending_discard: None,
            save_then_continue: None,
            allow_close: false,
            last_window_title: String::new(),
            editor: crate::editor::EditorState::default(),
            editor_error: None,
            #[cfg(not(target_arch = "wasm32"))]
            file_history: crate::editor::diff_ui::FileHistoryState::default(),
            diff_view: None,
            diff_pick_rx: None,
            live_sim: crate::editor::LiveSimScheduler::new(0),
            last_observed_doc_rev: 0,
            was_debouncing_input: false,
            erc_cache: (u64::MAX, i64::MIN, u64::MAX, Vec::new()),
            pending_dc_op: false,
            onboarding: crate::editor::OnboardingState::from_pref(if cfg!(test) {
                true
            } else {
                prefs.onboarding_dismissed
            }),
            // Tests start with the prompt closed, like the editor welcome.
            first_run: crate::first_run::FirstRun::from_pref(cfg!(test) || prefs.first_run_completed),
            command_palette: crate::command_palette::PaletteState::default(),
            palette_keys: crate::command_palette::PaletteKeys::default(),
            palette_scroll: None,
            palette_view_rev: 0,
            view_mode: crate::breadboard_ui::CircuitViewMode::Schematic,
        };
        demo.log_loaded();
        demo
    }

    /// Log a message at this frame's time (and the simulated time when given).
    fn log(&mut self, level: Level, source: Source, text: impl Into<String>, sim: Option<f64>) {
        if let Some(id) = self.console.push(level, source, text, self.now, sim) {
            self.pending_links.push((id, level));
        }
    }

    fn part_ref(&self, needle: &str) -> Option<&'static str> {
        crate::session_sim::parsed(self.kind).ok().and_then(|f| {
            f.components
                .iter()
                .find(|c| c.part_id().contains(needle))
                .map(|c| c.reference())
        })
    }

    fn pot_ref(&self) -> &'static str {
        self.part_ref("ptv09a")
            .or_else(|| self.part_ref("pot"))
            .unwrap_or("pot")
    }

    fn switch_ref(&self) -> &'static str {
        self.part_ref("pushbutton")
            .or_else(|| self.part_ref("switch"))
            .unwrap_or("SW1")
    }

    /// Send a pot change now; log one Info line naming the part only when
    /// the gesture finishes (`commit`).
    fn apply_pot(&mut self, pot: f64, commit: bool, sim: Option<f64>) {
        self.pot = pot.clamp(0.0, 1.0);
        self.session.send(Command::SetPot(self.pot));
        if !commit {
            return;
        }
        let pct = (self.pot * 100.0).round();
        if self.logged_pot.is_some_and(|v| (v * 100.0).round() == pct) {
            return;
        }
        self.log(
            Level::Info,
            Source::Ui,
            format!("{} pot set to {pct:.0} %", self.pot_ref()),
            sim,
        );
        self.logged_pot = Some(self.pot);
    }

    fn apply_speed(&mut self, speed: f64, commit: bool, sim: Option<f64>) {
        self.speed = speed.clamp(live::MIN_SPEED, live::MAX_SPEED);
        self.session.send(Command::SetSpeed(self.speed));
        if !commit {
            return;
        }
        if self.logged_speed.is_some_and(|v| (v - self.speed).abs() < 1e-12) {
            return;
        }
        self.log(
            Level::Info,
            Source::Ui,
            format!("Speed set to {}", trace::format_multiplier(self.speed)),
            sim,
        );
        self.logged_speed = Some(self.speed);
    }

    fn apply_supply_volts(&mut self, volts: f64, commit: bool, sim: Option<f64>) {
        self.supply.volts = volts;
        self.session.send(Command::SetSupply(self.supply));
        if !commit {
            return;
        }
        if self.logged_volts.is_some_and(|v| (v - self.supply.volts).abs() < 5e-3) {
            return;
        }
        self.log(
            Level::Info,
            Source::Psu,
            format!("PSU set to {:.2} V", self.supply.volts),
            sim,
        );
        self.logged_volts = Some(self.supply.volts);
    }

    fn apply_supply_rs(&mut self, series_r: f64, commit: bool, sim: Option<f64>) {
        self.supply.series_r = series_r;
        self.session.send(Command::SetSupply(self.supply));
        if !commit {
            return;
        }
        if self.logged_rs.is_some_and(|v| (v - self.supply.series_r).abs() < 5e-3) {
            return;
        }
        self.log(
            Level::Info,
            Source::Psu,
            format!("PSU Rs set to {:.2} Ω", self.supply.series_r),
            sim,
        );
        self.logged_rs = Some(self.supply.series_r);
    }

    fn apply_supply_ilimit(&mut self, amps: f64, commit: bool, sim: Option<f64>) {
        self.supply.current_limit = amps;
        self.session.send(Command::SetSupply(self.supply));
        if !commit {
            return;
        }
        if self
            .logged_ilimit
            .is_some_and(|v| ((v - self.supply.current_limit) * 1e3).abs() < 0.05)
        {
            return;
        }
        self.log(
            Level::Info,
            Source::Psu,
            format!("PSU Ilim set to {:.1} mA", self.supply.current_limit * 1e3),
            sim,
        );
        self.logged_ilimit = Some(self.supply.current_limit);
    }

    fn apply_supply_on(&mut self, on: bool, sim: Option<f64>) {
        if self.supply.on == on {
            return;
        }
        self.supply.on = on;
        self.session.send(Command::SetSupply(self.supply));
        let text = if on { "Supply on" } else { "Supply off" };
        self.log(Level::Info, Source::Psu, text, sim);
    }

    fn apply_button(&mut self, pressed: bool, sim: Option<f64>) {
        if self.button == pressed {
            return;
        }
        self.button = pressed;
        self.session.send(Command::SetButton(pressed));
        let text = if pressed {
            format!("{} pressed", self.switch_ref())
        } else {
            format!("{} released", self.switch_ref())
        };
        self.log(Level::Info, Source::Ui, text, sim);
    }

    fn apply_meter_profile(
        &mut self,
        profile: Option<&'static slabvolt_instruments::profile::DmmProfile>,
        sim: Option<f64>,
    ) {
        if self.bench.meter == profile {
            return;
        }
        let old = self.bench.meter.map_or("Ideal", |p| p.name.as_str());
        let new = profile.map_or("Ideal", |p| p.name.as_str());
        self.bench.meter = profile;
        self.log(
            Level::Info,
            Source::Meters,
            format!("Meters profile set from {old} to {new}"),
            sim,
        );
    }

    fn apply_scope_profile(
        &mut self,
        profile: Option<&'static slabvolt_instruments::profile::ScopeProfile>,
        sim: Option<f64>,
    ) {
        if self.bench.scope == profile {
            return;
        }
        let old = self.bench.scope.map_or("Ideal", |p| p.name.as_str());
        let new = profile.map_or("Ideal", |p| p.name.as_str());
        self.bench.scope = profile;
        self.log(
            Level::Info,
            Source::Meters,
            format!("Scope profile set from {old} to {new}"),
            sim,
        );
    }

    fn apply_psu_profile(
        &mut self,
        profile: Option<&'static slabvolt_instruments::profile::PsuProfile>,
        sim: Option<f64>,
    ) {
        if self.bench.psu == profile {
            return;
        }
        let old = self.bench.psu.map_or("Ideal", |p| p.name.as_str());
        let new = profile.map_or("Ideal", |p| p.name.as_str());
        self.bench.psu = profile;
        self.log(
            Level::Info,
            Source::Psu,
            format!("PSU profile set from {old} to {new}"),
            sim,
        );
    }

    fn apply_show_startup(&mut self, show: bool, sim: Option<f64>) {
        if self.show_startup_animation == show {
            return;
        }
        self.show_startup_animation = show;
        let text = if show {
            "Startup animation on"
        } else {
            "Startup animation off"
        };
        self.log(Level::Info, Source::Ui, text, sim);
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn apply_scope_time_div(&mut self, new: f64, sim: Option<f64>) {
        let new = trace::snap_time_div(new);
        if (new - self.time_div).abs() < 1e-15 {
            return;
        }
        let old = trace::format_time_div(self.time_div);
        apply_time_div(&self.session, &mut self.time_div, new);
        self.log(
            Level::Info,
            Source::Meters,
            format!(
                "Scope time/div set from {old} to {}",
                trace::format_time_div(self.time_div)
            ),
            sim,
        );
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn apply_scope_hold(&mut self, hold: bool, sim: Option<f64>) {
        if self.scope_hold == hold {
            return;
        }
        self.scope_hold = hold;
        let text = if hold { "Scope hold on" } else { "Scope hold off" };
        self.log(Level::Info, Source::Meters, text, sim);
    }

    fn apply_meter_arm(&mut self, arm: Option<MeterKind>, sim: Option<f64>) {
        if self.arm == arm {
            return;
        }
        let old = self.arm;
        self.arm = arm;
        self.pending_a = None;
        self.meter_message = None;
        self.choosing = None;
        if let Some(kind) = arm {
            self.log(Level::Info, Source::Meters, format!("{} armed", kind.label()), sim);
        } else if let Some(kind) = old {
            self.log(Level::Info, Source::Meters, format!("{} disarmed", kind.label()), sim);
        }
    }

    /// End of a frame: take a snapshot when one is due or a warning or error
    /// was logged, link this frame's entries to it, and pin the view to the
    /// console's selected entry (or go back to live).
    fn time_travel(&mut self, snap: &Snapshot, psu_band: Option<slabvolt_instruments::profile::Readback>) {
        let s = self.console.log.settings();
        let budget = budget_bytes(s.snapshot_budget_mb);
        if self.snapshots.budget() != budget {
            self.snapshots.set_budget(budget);
        }
        // A warning or error is snapshotted when first logged (a repeat folds
        // into the same entry, which keeps its first snapshot), but only once
        // the live snapshot has the settings that were sent — otherwise a
        // Vset warning would pin to the previous voltage.
        let applied = self.snap_matches_settings(snap);
        let urgent = applied
            && self
                .pending_links
                .iter()
                .any(|(id, l)| *l >= Level::Warn && self.console.log.get(*id).is_some_and(|e| e.snapshot.is_none()));
        let interval = f64::from(s.snapshot_interval_ms) / 1e3;
        if snap.kind == self.kind && !snap.booting && (urgent || self.snapshots.due(self.now, interval)) {
            let frame = Arc::new(ViewFrame::capture(snap, psu_band, &mut self.traces));
            self.snapshots.push(self.now, snap.time, frame);
        }
        if let Some(latest) = self.snapshots.latest().map(|l| l.id) {
            self.pending_links.retain(|(id, _)| {
                if !applied && self.console.log.get(*id).is_some_and(|e| e.snapshot.is_none()) {
                    return true;
                }
                self.console.log.link(*id, latest);
                false
            });
        }
        let selected = self.console.selected();
        match snapshots::resolve(&self.console.log, &self.snapshots, selected) {
            Ok(Some(pin)) => {
                if self.pin.as_ref().is_none_or(|(p, _, _)| *p != pin)
                    && let Some(s) = self.snapshots.get(pin.snap)
                {
                    self.pin = Some((pin, s.sim, s.value.clone()));
                }
            }
            Ok(None) => self.pin = None,
            Err(e) => {
                // Keep a pin the user is already looking at even if the ring
                // has since dropped that snapshot; only a fresh selection
                // (or Live / Esc) should leave it.
                let holding = self.pin.as_ref().is_some_and(|(p, _, _)| Some(p.entry) == selected);
                if !holding {
                    self.pin = None;
                    if selected != self.last_selected {
                        self.console.notice(e);
                    }
                }
            }
        }
        self.last_selected = selected;
    }

    /// True when this frame's snapshot already has the settings the UI sent
    /// (so a warning about a new set point can be linked to those readings).
    fn snap_matches_settings(&self, snap: &Snapshot) -> bool {
        snap.kind == self.kind
            && !snap.booting
            && snap.supply == self.supply.sanitized()
            && (snap.pot - self.pot).abs() < 1e-12
            && (snap.speed - self.speed).abs() < 1e-12
    }

    /// The demo that was just loaded, and its circuit file if it fails to parse.
    fn log_loaded(&mut self) {
        let path = crate::session_sim::source_path(self.kind);
        self.log(
            Level::Info,
            Source::Ui,
            format!("Loaded {} ({path})", self.kind.title()),
            None,
        );
        if self.kind == DemoKind::Open
            && let Some(o) = crate::session_sim::opened()
        {
            let from = o.parts_dir.as_ref().map_or_else(
                || "the built-in parts".to_owned(),
                |d| format!("the parts folder {}", d.display()),
            );
            self.log(Level::Info, Source::Parts, format!("Parts from {from}"), None);
        }
        if let Err(e) = crate::session_sim::parsed(self.kind) {
            self.log(Level::Error, Source::Parts, format!("{path}: {e}"), None);
        }
    }

    /// Play or pause the simulation: the main Play/Pause and the console's
    /// Pause sim / Resume sim both come here, and both read the state from
    /// the same snapshot, so they stay in sync.
    fn toggle_play(&mut self, snap: &Snapshot) {
        let next_paused = snap.playing;
        self.live_sim.set_paused(next_paused, Instant::now());
        self.session.send(Command::SetPlaying(!next_paused));
        let text = if snap.playing { "Paused" } else { "Playing" };
        self.log(Level::Info, Source::Ui, text, Some(snap.time));
    }

    /// Save the console's settings without touching the other preferences.
    /// The header's "Current flow" box: saved, and logged on a change.
    fn current_flow_toggle(&mut self, ui: &mut Ui, sim: f64) {
        let mut on = self.show_current_flow;
        let r = ui.checkbox(&mut on, "Current flow").on_hover_text(
            "Tint each wire by its voltage and move dots along it with the conventional current; hover a wire for V and I",
        );
        if !r.changed() {
            return;
        }
        self.show_current_flow = on;
        let text = if on {
            "Current flow view on"
        } else {
            "Current flow view off"
        };
        self.log(Level::Info, Source::Ui, text, Some(sim));
        self.save_prefs(|p| p.show_current_flow = on);
    }

    /// The DC values overlay for the snapshot being drawn, when it is on.
    fn dc_overlay(&self, view_snap: &Snapshot) -> Option<crate::dc_values::DcOverlay> {
        if !self.show_dc_values {
            return None;
        }
        let pinned = self.pin.is_some();
        if self.is_editor_active() {
            Some(crate::dc_values::DcOverlay::from_file(
                &self.doc.file,
                view_snap,
                pinned,
            ))
        } else {
            crate::dc_values::DcOverlay::new(self.kind, view_snap, pinned)
        }
    }

    /// The header's "DC values" box: saved, and logged on a change.
    fn dc_values_toggle(&mut self, ui: &mut Ui, sim: f64) {
        let mut on = self.show_dc_values;
        let r = ui.checkbox(&mut on, "DC values").on_hover_text(
            "Write each net's voltage, each pin's current and each part's power on the schematic; a current the model does not give reads 'not modelled'",
        );
        if !r.changed() {
            return;
        }
        self.show_dc_values = on;
        let text = if on {
            "DC values overlay on"
        } else {
            "DC values overlay off"
        };
        self.log(Level::Info, Source::Ui, text, Some(sim));
        self.save_prefs(|p| p.show_dc_values = on);
    }

    /// The G1 signal-flow overlay, when enabled (#74).
    fn signal_flow_overlay(&self, view_snap: &Snapshot) -> Option<crate::signal_flow::SignalFlowOverlay> {
        if !self.show_signal_flow {
            return None;
        }
        let pinned = self.pin.is_some();
        let thresh = f64::from(self.signal_flow_threshold_hz.max(1));
        if self.is_editor_active() {
            Some(crate::signal_flow::SignalFlowOverlay::from_file(
                &self.doc.file,
                view_snap,
                pinned || !view_snap.playing,
                thresh,
                self.reduce_motion_on(),
                self.signal_flow_mode,
            ))
        } else {
            crate::signal_flow::SignalFlowOverlay::new(
                self.kind,
                view_snap,
                pinned,
                thresh,
                self.reduce_motion_on(),
                self.signal_flow_mode,
            )
        }
    }

    /// Header toggle for the G1 Signal flow overlay (#74).
    fn signal_flow_toggle(&mut self, ui: &mut Ui, sim: f64) {
        let mut on = self.show_signal_flow;
        let r = ui.checkbox(&mut on, "Signal flow").on_hover_text(
            "Colour digital nets by logic level and summarise fast signals automatically (ideal nets; motion is a visual metaphor)",
        );
        if r.changed() {
            self.show_signal_flow = on;
            let text = if on {
                "Signal flow overlay on"
            } else {
                "Signal flow overlay off"
            };
            self.log(Level::Info, Source::Ui, text, Some(sim));
            self.save_prefs(|p| p.show_signal_flow = on);
        }
        if self.show_signal_flow {
            egui::ComboBox::from_id_salt("signal_flow_mode")
                .selected_text(self.signal_flow_mode.label())
                .width(86.0)
                .show_ui(ui, |ui| {
                    for m in crate::signal_flow::SignalFlowMode::ALL {
                        ui.selectable_value(&mut self.signal_flow_mode, m, m.label());
                    }
                });
        }
    }

    /// Header button to open/close the dockable G2/G3 Chip & Memory panel (#74).
    fn chip_panel_toggle(&mut self, ui: &mut Ui) {
        if !self.kind.has_mcu() {
            return;
        }
        let label = if self.signal_flow_panel.open {
            "Chip & Memory *"
        } else {
            "Chip & Memory"
        };
        if ui
            .small_button(label)
            .on_hover_text("Toggle ESP32-C3 Chip view (G2) and Memory / Hex view (G3)")
            .clicked()
        {
            self.signal_flow_panel.open = !self.signal_flow_panel.open;
            self.session.send(Command::SetInspectChip(self.signal_flow_panel.open));
            if self.signal_flow_panel.open {
                self.session
                    .send(Command::SetMemoryRequest(self.signal_flow_panel.memory.req.clone()));
            }
        }
    }

    /// Render the dockable G2/G3 Chip & Memory panel when open.
    fn show_signal_flow_panel(&mut self, ui: &mut Ui, view_snap: &Snapshot) {
        if !self.signal_flow_panel.open {
            return;
        }
        let was_open = self.signal_flow_panel.open;
        let action = crate::theme::panel(ui)
            .show(ui, |ui| {
                self.signal_flow_panel.ui(ui, view_snap, self.reduce_motion_on())
            })
            .inner;
        if was_open && !self.signal_flow_panel.open {
            self.session.send(Command::SetInspectChip(false));
        }
        if action.request_changed {
            self.session
                .send(Command::SetMemoryRequest(self.signal_flow_panel.memory.req.clone()));
        }
        if let Some((addr, byte)) = action.poke {
            self.session.send(Command::PokeMemory { addr, byte });
        }
    }

    /// The header's "Hide labels" box: saved, and logged on a change.
    fn hide_labels_toggle(&mut self, ui: &mut Ui, sim: f64) {
        let mut hide = self.hide_labels;
        let r = ui
            .checkbox(&mut hide, "Hide labels")
            .on_hover_text("Hide part references, values and net labels on the schematic for a clean view");
        if !r.changed() {
            return;
        }
        self.hide_labels = hide;
        crate::labels::set_hidden(ui.ctx(), hide);
        let text = if hide {
            "Schematic labels hidden"
        } else {
            "Schematic labels shown"
        };
        self.log(Level::Info, Source::Ui, text, Some(sim));
        self.save_prefs(|p| p.hide_labels = hide);
    }

    /// The wires draw the same snapshot as the rest of the view. With
    /// reduce motion on, the dots stand still as in a pinned view.
    fn wire_overlay(&self, view_snap: &Snapshot) -> Option<crate::wire_flow::Overlay> {
        if !self.show_current_flow {
            return None;
        }
        let mut overlay = if self.is_editor_active() {
            crate::wire_flow::Overlay::from_file(&self.doc.file, view_snap, self.pin.is_some() || !view_snap.playing)
        } else {
            crate::wire_flow::Overlay::new(self.kind, view_snap, self.pin.is_some())?
        };
        if self.reduce_motion_on() {
            overlay.stand_still();
        }
        Some(overlay)
    }

    /// Whether reduce motion is on now.
    fn reduce_motion_on(&self) -> bool {
        crate::prefs::resolve_reduce_motion(self.reduce_motion, self.system_reduce_motion)
    }

    /// The header's "Reduce motion" box: saved, applied at once, and logged
    /// on a change.
    fn reduce_motion_toggle(&mut self, ui: &mut Ui, sim: f64) {
        let mut on = self.reduce_motion_on();
        let r = ui.checkbox(&mut on, "Reduce motion").on_hover_text(
            "Keep current-flow dots still, skip the startup animation and make view transitions instant; follows the system setting until changed",
        );
        if !r.changed() {
            return;
        }
        self.reduce_motion = Some(on);
        let text = if on { "Reduce motion on" } else { "Reduce motion off" };
        self.log(Level::Info, Source::Ui, text, Some(sim));
        self.save_prefs(|p| p.reduce_motion = Some(on));
    }

    fn save_console_prefs(&mut self) {
        let mut prefs = crate::prefs::load();
        prefs.console = crate::prefs::ConsolePrefs::from_settings(self.console.log.settings(), self.console.width());
        if let Err(err) = crate::prefs::save(&prefs) {
            self.log(
                Level::Error,
                Source::Ui,
                format!("Could not save preferences: {err}"),
                None,
            );
        }
    }

    fn reset_monitor(&mut self) {
        self.monitor.clear();
        self.monitor.set_delivery(Delivery::Attached);
        self.uart_cursor = 0;
        self.uart_line.clear();
        self.serial_panel = SerialMonitorPanel::default();
    }

    fn restart(&mut self) {
        self.reset_monitor();
        self.session.send(Command::Reset);
    }

    fn select(&mut self, kind: DemoKind) {
        if kind == self.kind {
            return;
        }
        if self.doc.is_dirty() {
            self.pending_discard = Some(PendingDiscard::SwitchDemo(kind));
            return;
        }
        self.switch_to(kind);
    }

    /// Request a New empty circuit (prompting in the top strip if dirty).
    fn request_new(&mut self) {
        if self.doc.is_dirty() {
            self.pending_discard = Some(PendingDiscard::New);
            return;
        }
        self.perform_new();
    }

    fn perform_new(&mut self) {
        let fresh = crate::editor::CircuitDocument::new_empty();
        if let Err(e) = crate::session_sim::open_document(fresh.file.clone(), None) {
            self.report_open_error(e);
            return;
        }
        self.doc = fresh;
        self.reset_live_sim();
        self.bom = None;
        self.switch_to(DemoKind::Open);
        self.editor.palette_open = true;
        self.editor.cancel_tool();
        self.editor_error = None;
    }

    /// Request the Open circuit... dialog (prompting if dirty).
    fn request_open(&mut self, ctx: &egui::Context) {
        if self.doc.is_dirty() {
            self.pending_discard = Some(PendingDiscard::OpenDialog);
            return;
        }
        self.start_open(ctx);
    }

    /// Request opening one of the five bundled editor examples (prompting if dirty).
    fn request_open_example(&mut self, ex: &'static crate::editor::ExampleEntry) {
        if self.doc.is_dirty() {
            self.pending_discard = Some(PendingDiscard::OpenExample(ex));
            return;
        }
        self.perform_open_example(ex);
    }

    fn perform_open_example(&mut self, ex: &'static crate::editor::ExampleEntry) {
        let parsed = match slabvolt_circuit::parse(ex.text) {
            Ok(file) => file,
            Err(e) => {
                self.report_open_error(format!("{}: {e}", ex.path));
                return;
            }
        };
        if let Err(e) = crate::session_sim::open_document(parsed.clone(), None) {
            self.report_open_error(e);
            return;
        }
        self.doc = crate::editor::CircuitDocument::from_demo(parsed);
        self.reset_live_sim();
        self.bom = None;
        self.switch_to(DemoKind::Open);
        self.editor.palette_open = true;
        self.editor.cancel_tool();
        self.editor_error = None;
        self.log(
            Level::Info,
            Source::Ui,
            format!("Opened example: {} (edit to fork an unsaved copy)", ex.title),
            None,
        );
    }

    /// Show the skippable first-run prompt (#226) and apply its outcome.
    fn show_first_run_window(&mut self, ctx: &egui::Context) {
        use crate::first_run::{FirstRunOutcome, Starter};
        match crate::first_run::show(ctx, &mut self.first_run) {
            FirstRunOutcome::None => return,
            FirstRunOutcome::Skipped => {}
            FirstRunOutcome::Start(starter) => {
                let kind = match starter {
                    Starter::Blink => DemoKind::Blink,
                    Starter::Ne555Astable => DemoKind::Ne555Astable,
                    Starter::Ne555Monostable => DemoKind::Ne555Monostable,
                };
                self.select(kind);
                // Starter circuits start running; resume one the user paused.
                if !self.session.snapshot().playing {
                    self.session.send(Command::SetPlaying(true));
                }
            }
            FirstRunOutcome::OpenFile => self.request_open(ctx),
        }
        let completed = self.first_run.completed;
        // The first-run prompt replaces the editor welcome on a fresh install,
        // so the welcome does not pop up on the next start. The Examples menu
        // still reopens it.
        self.onboarding.dismiss(true);
        self.save_prefs(|p| {
            p.first_run_completed = completed;
            p.onboarding_dismissed = true;
        });
    }

    /// Show the first-launch welcome / quick-start onboarding window and handle its action.
    fn show_onboarding_window(&mut self, ctx: &egui::Context) {
        let action = crate::editor::ui::show_onboarding(ctx, &mut self.onboarding);
        match action {
            crate::editor::OnboardingAction::None => {}
            crate::editor::OnboardingAction::NewBlankCircuit => {
                self.onboarding.close_on_launch();
                let dismissed = self.onboarding.dismissed;
                self.save_prefs(|p| p.onboarding_dismissed = dismissed);
                self.request_new();
            }
            crate::editor::OnboardingAction::OpenExample(ex) => {
                self.onboarding.close_on_launch();
                let dismissed = self.onboarding.dismissed;
                self.save_prefs(|p| p.onboarding_dismissed = dismissed);
                self.request_open_example(ex);
            }
            crate::editor::OnboardingAction::OpenCircuitFile => {
                self.onboarding.close_on_launch();
                let dismissed = self.onboarding.dismissed;
                self.save_prefs(|p| p.onboarding_dismissed = dismissed);
                self.request_open(ctx);
            }
            crate::editor::OnboardingAction::Dismiss { dont_show_again } => {
                self.onboarding.dismiss(dont_show_again);
                let dismissed = self.onboarding.dismissed;
                self.save_prefs(|p| p.onboarding_dismissed = dismissed);
            }
        }
    }

    /// Request opening a specific file path (e.g. from Recent), prompting if dirty.
    fn request_open_path(&mut self, path: std::path::PathBuf) {
        if self.doc.is_dirty() {
            self.pending_discard = Some(PendingDiscard::OpenPath(path));
            return;
        }
        self.open_file(&path);
    }

    /// Show the Open circuit... dialog (one at a time).
    fn start_open(&mut self, ctx: &egui::Context) {
        if self.open_rx.is_some() {
            return;
        }
        match crate::open::pick_circuit(ctx, self.open_prefs.start_dir()) {
            Ok(rx) => self.open_rx = Some(rx),
            Err(e) => self.report_open_error(format!("Could not show the Open dialog: {e}")),
        }
    }

    /// Save the active document to its path, or open Save As when untitled.
    /// Returns `true` when saved immediately.
    fn save_current(&mut self, ctx: &egui::Context) -> bool {
        if let Some(path) = self.doc.path.clone() {
            self.save_to_path(&path)
        } else {
            self.start_save_as(ctx);
            false
        }
    }

    /// Show the Save As dialog (one at a time).
    fn start_save_as(&mut self, ctx: &egui::Context) {
        if self.save_rx.is_some() {
            return;
        }
        let suggested = self.doc.suggested_filename();
        match crate::open::save_circuit(ctx, self.open_prefs.start_dir(), &suggested) {
            Ok(rx) => self.save_rx = Some(rx),
            Err(e) => self.report_open_error(format!("Could not show the Save dialog: {e}")),
        }
    }

    fn save_to_path(&mut self, raw_path: &std::path::Path) -> bool {
        let path = if raw_path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(".toml"))
        {
            raw_path.to_owned()
        } else {
            let mut s = raw_path.as_os_str().to_os_string();
            s.push(slabvolt_circuit::fs::SUFFIX);
            std::path::PathBuf::from(s)
        };
        let parts_index = crate::session_sim::opened().map(|o| &o.index);
        slabvolt_circuit::library::normalize(&mut self.doc.file, parts_index);
        if let Err(e) = self.doc.save_to_path(&path) {
            self.report_open_error(format!("Could not save circuit: {e}"));
            return false;
        }
        self.open_error = None;
        if !cfg!(test) {
            self.open_prefs.remember(&path);
            let open = self.open_prefs.clone();
            self.save_prefs(|p| p.open = open);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !cfg!(test) {
            let canonical = slabvolt_circuit::save(&self.doc.file);
            if let Err(e) = slabvolt_circuit::history::record_snapshot(
                &path,
                &canonical,
                slabvolt_circuit::history::DEFAULT_SNAPSHOT_CAP,
            ) {
                self.log(
                    Level::Warn,
                    Source::Ui,
                    format!("Could not record local snapshot: {e}"),
                    None,
                );
            }
            if self.file_history.open {
                self.file_history.refresh(Some(&path));
            }
        }
        let _ = crate::session_sim::open_document(self.doc.file.clone(), Some(path.clone()));
        self.log(Level::Info, Source::Ui, format!("Saved {}", path.display()), None);
        true
    }

    fn run_pending_discard(&mut self, action: PendingDiscard, ctx: &egui::Context) {
        match action {
            PendingDiscard::New => self.perform_new(),
            PendingDiscard::OpenDialog => self.start_open(ctx),
            PendingDiscard::OpenPath(path) => self.open_file(&path),
            PendingDiscard::OpenExample(ex) => self.perform_open_example(ex),
            PendingDiscard::SwitchDemo(kind) => self.switch_to(kind),
            PendingDiscard::Close => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn perform_undo(&mut self) {
        if let Some(label) = self.doc.undo_label().map(str::to_owned)
            && self.doc.undo()
        {
            self.log(Level::Debug, Source::Ui, format!("Undo: {label}"), None);
        }
    }

    fn perform_redo(&mut self) {
        if let Some(label) = self.doc.redo_label().map(str::to_owned)
            && self.doc.redo()
        {
            self.log(Level::Debug, Source::Ui, format!("Redo: {label}"), None);
        }
    }

    /// Take the dialog's pick when it has come back.
    fn poll_open(&mut self) {
        let Some(rx) = &self.open_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(path)) => {
                self.open_rx = None;
                self.open_file(&path);
            }
            // Cancelled, or the dialog thread is gone.
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => self.open_rx = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Take the Save As dialog's pick when it has come back.
    fn poll_save(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.save_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(path)) => {
                self.save_rx = None;
                if self.save_to_path(&path)
                    && let Some(action) = self.save_then_continue.take()
                {
                    self.run_pending_discard(action, ctx);
                }
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.save_rx = None;
                self.save_then_continue = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Start a native file picker to compare the current circuit against another file.
    fn start_diff_pick(&mut self, ctx: &egui::Context) {
        if self.diff_pick_rx.is_some() {
            return;
        }
        match crate::open::pick_circuit(ctx, self.open_prefs.start_dir()) {
            Ok(rx) => self.diff_pick_rx = Some(rx),
            Err(e) => self.report_open_error(format!("Could not show the Compare dialog: {e}")),
        }
    }

    /// Poll the "Compare with file..." picker and open the visual schematic diff view.
    fn poll_diff_pick(&mut self) {
        let Some(rx) = &self.diff_pick_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(path)) => {
                self.diff_pick_rx = None;
                match std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))
                    .and_then(|src| slabvolt_circuit::parse(&src).map_err(|e| format!("{}", e.with_path(&path))))
                {
                    Ok(other) => {
                        let label = path
                            .file_name()
                            .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                        self.diff_view = Some(crate::editor::diff_ui::DiffViewState::new(
                            label,
                            other,
                            format!("{} (working)", self.doc.title()),
                            self.doc.file.clone(),
                        ));
                    }
                    Err(e) => self.report_open_error(format!("Could not diff file: {e}")),
                }
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => self.diff_pick_rx = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn handle_history_action(&mut self, ctx: &egui::Context, action: crate::editor::diff_ui::HistoryAction) {
        use crate::editor::diff_ui::{DiffViewState, HistoryAction, RevisionChoice};

        match action {
            HistoryAction::Refresh => {
                self.file_history.refresh(self.doc.path.as_deref());
            }
            HistoryAction::CompareFileDialog => {
                self.start_diff_pick(ctx);
            }
            HistoryAction::ComparePair { before, after } => {
                let Some(path) = self.doc.path.clone() else {
                    self.file_history.error = Some("Save the circuit first to load file revisions.".to_owned());
                    return;
                };
                let load_choice = |choice: &RevisionChoice| -> Result<(String, slabvolt_circuit::CircuitFile), String> {
                    match choice {
                        RevisionChoice::WorkingCopy => Ok(("Working copy".to_owned(), self.doc.file.clone())),
                        RevisionChoice::Revision(entry) => {
                            let text =
                                slabvolt_circuit::history::load_revision(&path, entry).map_err(|e| e.to_string())?;
                            let file = slabvolt_circuit::parse(&text).map_err(|e| e.to_string())?;
                            Ok((format!("{} ({})", entry.short_id, entry.source.label()), file))
                        }
                    }
                };
                match (load_choice(&before), load_choice(&after)) {
                    (Ok((a_label, a_file)), Ok((b_label, b_file))) => {
                        self.file_history.error = None;
                        self.diff_view = Some(DiffViewState::new(a_label, a_file, b_label, b_file));
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        self.file_history.error = Some(format!("Could not load revision: {e}"));
                    }
                }
            }
            HistoryAction::Restore(entry) => {
                let Some(path) = self.doc.path.clone() else {
                    self.file_history.error = Some("Save the circuit first to restore revisions.".to_owned());
                    return;
                };
                match slabvolt_circuit::history::load_revision(&path, &entry)
                    .map_err(|e| e.to_string())
                    .and_then(|text| slabvolt_circuit::parse(&text).map_err(|e| e.to_string()))
                {
                    Ok(restored) => {
                        let label = format!("Restore {}", entry.short_id);
                        if let Err(e) = self.doc.apply(crate::editor::EditCommand::ReplaceFile {
                            label: label.clone(),
                            file: Box::new(restored),
                        }) {
                            self.file_history.error = Some(format!("Restore failed: {e}"));
                        } else {
                            self.file_history.error = None;
                            self.editor.palette_open = true;
                            self.log(
                                Level::Info,
                                Source::Ui,
                                format!("{label} (undoable with {})", crate::theme::shortcut_label("Z")),
                                None,
                            );
                        }
                    }
                    Err(e) => {
                        self.file_history.error = Some(format!("Could not load revision: {e}"));
                    }
                }
            }
        }
    }

    fn report_open_error(&mut self, text: String) {
        self.log(Level::Error, Source::Parts, text.clone(), None);
        self.open_error = Some(text);
    }

    /// Open the circuit file at `path` in place of the running circuit. A
    /// file that cannot be read, parsed or matched to its parts is reported
    /// (status strip and log) and the running circuit carries on; one that
    /// reads but cannot be built (missing firmware, a model that is not
    /// registered) shows the schematic with the run halted and the reason.
    fn open_file(&mut self, path: &std::path::Path) {
        let opened = match crate::session_sim::open(path) {
            Ok(o) => o,
            Err(e) => {
                self.report_open_error(e);
                return;
            }
        };
        self.doc = crate::editor::CircuitDocument::from_file(opened.file.clone(), Some(opened.path.clone()));
        #[cfg(not(target_arch = "wasm32"))]
        if self.file_history.open {
            self.file_history.refresh(self.doc.path.as_deref());
        }
        self.reset_live_sim();
        // Not under test: it would overwrite this machine's saved list.
        if !cfg!(test) {
            self.open_prefs.remember(path);
            let open = self.open_prefs.clone();
            self.save_prefs(|p| p.open = open);
        }
        // The same kind again is a different file: its BOM and view are new.
        self.bom = None;
        self.switch_to(DemoKind::Open);
    }

    /// Switch to `kind` (also to another file opened over the open one).
    fn switch_to(&mut self, kind: DemoKind) {
        self.open_error = None;
        self.pending_discard = None;
        self.save_then_continue = None;
        self.editor.cancel_tool();
        self.editor.palette_reveal_canvas = false;
        self.editor.view_shift = [0.0, 0.0];
        self.editor_error = None;
        if kind != DemoKind::Open
            && let Ok(file) = crate::session_sim::parsed(kind)
        {
            self.doc = crate::editor::CircuitDocument::from_demo(file.clone());
            self.reset_live_sim();
            self.editor.palette_open = false;
        }
        self.kind = kind;
        self.rail = crate::session_sim::rail_parts(kind);
        self.status.clear();
        // Snapshots belong to one circuit.
        self.snapshots.clear();
        self.traces.clear();
        self.pin = None;
        self.console.reset_for_circuit();
        self.log_loaded();
        self.fits_stale = true;
        if !kind.has_pot() {
            self.pot = 0.5;
        }
        self.button = false;
        self.arm = None;
        self.pending_a = None;
        self.meters.clear();
        self.choosing = None;
        self.meter_message = None;
        self.sync_meters();
        self.reset_monitor();
        self.session.send(Command::SetKind(kind));
    }

    fn sync_serial(&mut self, snap: &Snapshot) {
        let pending = self.monitor.drain_tx_queue();
        if !pending.is_empty() {
            self.session.send(Command::PushUart(pending));
        }
        self.monitor.set_baud(snap.uart_baud);
        while self.uart_cursor < snap.uart.len() {
            let b = snap.uart[self.uart_cursor];
            self.monitor.push_rx(b.at, &[b.byte]);
            self.uart_cursor += 1;
            // Whole lines go to the log (a runaway line is cut at 256 bytes).
            if b.byte == b'\n' || self.uart_line.len() >= 256 {
                let line = String::from_utf8_lossy(&self.uart_line).trim_end().to_owned();
                self.uart_line.clear();
                if !line.is_empty() {
                    self.log(Level::Info, Source::Firmware, line, Some(b.at.as_secs_f64()));
                }
            }
            if b.byte != b'\n' && b.byte != b'\r' {
                self.uart_line.push(b.byte);
            }
        }
    }

    /// Tell the worker which meters to sample.
    fn sync_meters(&self) {
        let meters = self.meters.iter().map(|m| (m.id, m.meter.clone())).collect();
        self.session.send(Command::SetMeters(meters));
    }

    fn place(&mut self, kind: MeterKind, a: ProbeRef, b: ProbeRef, meter: Multimeter) {
        self.next_meter = self.next_meter.saturating_add(1);
        self.meters.push(PlacedMeter {
            id: self.next_meter,
            kind,
            a,
            b,
            meter,
        });
        self.arm = None;
        self.choosing = None;
        self.meter_message = None;
        self.sync_meters();
        if let Some(m) = self.meters.last() {
            let through = m.meter.part.as_deref().map(|p| format!(" via {p}")).unwrap_or_default();
            let text = format!("Placed {} {} to {}{through}", m.kind.label(), m.a.label, m.b.label);
            self.log(Level::Info, Source::Meters, text, None);
        }
    }

    fn on_probe(&mut self, probe: ProbeRef, layout: &[PartPins]) {
        let Some(kind) = self.arm else {
            return;
        };
        match self.pending_a.take() {
            None => {
                self.pending_a = Some(probe);
                self.choosing = None;
                self.meter_message = None;
            }
            Some(a) => match kind {
                MeterKind::Volt => {
                    let meter = Multimeter::voltmeter(&a.node, &probe.node);
                    self.place(kind, a, probe, meter);
                }
                MeterKind::Amp => match candidates(layout, &a.node, &probe.node) {
                    Err(e) => {
                        self.log(Level::Warn, Source::Meters, e.message().to_owned(), None);
                        self.meter_message = Some(e.message().to_owned());
                    }
                    Ok(mut c) if c.len() == 1 => {
                        let meter = Multimeter::ammeter(&c.remove(0));
                        self.place(kind, a, probe, meter);
                    }
                    Ok(c) => {
                        self.choosing = Some((a, probe, c));
                        self.meter_message = None;
                    }
                },
            },
        }
    }
    /// Ideal or a real-world profile for the meters, the scope and the PSU readout.
    fn profile_bar(&mut self, ui: &mut Ui, sim: Option<f64>) {
        let mut meter = self.bench.meter;
        let mut scope = self.bench.scope;
        let mut psu = self.bench.psu;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Profiles").strong());
            profile_combo(ui, "profile_meter", "meters", &mut meter, profile::multimeters(), |p| {
                &p.name
            });
            profile_combo(ui, "profile_scope", "scope", &mut scope, profile::scopes(), |p| &p.name);
            profile_combo(ui, "profile_psu", "PSU", &mut psu, profile::supplies(), |p| &p.name);
        });
        if meter != self.bench.meter {
            self.apply_meter_profile(meter, sim);
        }
        if scope != self.bench.scope {
            self.apply_scope_profile(scope, sim);
        }
        if psu != self.bench.psu {
            self.apply_psu_profile(psu, sim);
        }
        if let Some(note) = self.bench.scope_note(scope_scale(self.kind).2, "mA") {
            ui.weak(note);
        }
    }

    fn meter_bar(&mut self, ui: &mut Ui, snap: &Snapshot, sim: Option<f64>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Meters").strong());
            let volt = self.arm == Some(MeterKind::Volt);
            if ui.selectable_label(volt, "Voltmeter").clicked() {
                self.apply_meter_arm(if volt { None } else { Some(MeterKind::Volt) }, sim);
            }
            let amp = self.arm == Some(MeterKind::Amp);
            if ui.selectable_label(amp, "Ammeter").clicked() {
                self.apply_meter_arm(if amp { None } else { Some(MeterKind::Amp) }, sim);
            }
            if self.arm.is_some() && self.choosing.is_none() {
                let step = if self.pending_a.is_none() {
                    "click point A, then point B"
                } else {
                    "click point B"
                };
                ui.weak(step);
            }
        });
        // Several parts join the two points: pick the one the ammeter goes through.
        let mut picked = None;
        let mut cancel = false;
        if let Some((a, b, cands)) = &self.choosing {
            ui.horizontal(|ui| {
                ui.weak(format!("{} to {}: through", a.label, b.label));
                for (i, c) in cands.iter().enumerate() {
                    if ui.selectable_label(false, c.refdes.as_str()).clicked() {
                        picked = Some(i);
                    }
                }
                if ui.small_button("Cancel").clicked() {
                    cancel = true;
                }
            });
        }
        if let Some(i) = picked
            && let Some((a, b, cands)) = self.choosing.take()
        {
            let meter = Multimeter::ammeter(&cands[i]);
            self.place(MeterKind::Amp, a, b, meter);
        } else if cancel {
            self.apply_meter_arm(None, sim);
        }
        if let Some(msg) = &self.meter_message {
            ui.colored_label(LED_RED, msg);
        }
        let mut remove = None;
        for meter in &self.meters {
            ui.horizontal(|ui| {
                let reading = reading_text(&snap.meter_readings, meter.id, &self.bench);
                let through = meter
                    .meter
                    .part
                    .as_deref()
                    .map(|p| format!(" via {p}"))
                    .unwrap_or_default();
                ui.monospace(format!(
                    "{}  {} to {}{through}  {reading}",
                    meter.kind.label(),
                    meter.a.label,
                    meter.b.label
                ));
                if ui.small_button("Remove").clicked() {
                    remove = Some(meter.id);
                }
            });
        }
        if let Some(id) = remove {
            if let Some(m) = self.meters.iter().find(|m| m.id == id) {
                let text = format!("Removed {} {} to {}", m.kind.label(), m.a.label, m.b.label);
                self.log(Level::Info, Source::Meters, text, None);
            }
            self.meters.retain(|m| m.id != id);
            self.sync_meters();
        }
    }

    /// Draw the demo. The kernel runs on the worker thread.
    pub fn ui(&mut self, ui: &mut Ui) {
        crate::labels::set_hidden(ui.ctx(), self.hide_labels);
        self.now = ui.input(|i| i.time);
        let ctx = ui.ctx().clone();
        self.poll_open();
        self.poll_save(&ctx);
        self.poll_diff_pick();
        // Esc closes an open inspect card before it reaches time travel or the editor.
        if self.inspect.is_open()
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.inspect.close();
        }
        self.palette_keys = crate::command_palette::handle_keys(&ctx, &mut self.command_palette);
        if !self.command_palette.open {
            self.handle_document_shortcuts(&ctx);
            self.handle_transport_shortcuts(&ctx);
        }
        self.handle_close_guard(&ctx);
        self.sync_window_title(&ctx);
        let mut snap = self.session.snapshot();
        // Real-world profiles: the scope's 8-bit trace and the PSU's readback.
        self.bench.scope_trace(&mut snap.led_trace, scope_scale(self.kind).2);
        let psu_band = self.bench.supply(&mut snap.supply_status);
        // Time travel: the circuit view (schematic, meters, PSU, scope, clock,
        // serial, logic, pot and supply readouts, status) draws the pinned
        // snapshot when a log entry is selected. Play, Reset and Speed stay
        // live: they control the simulation running underneath.
        let pinned = self.pin.as_ref().map(|(p, t, f)| (*p, *t, Arc::clone(f)));
        let pinned_view = pinned.as_ref().map(|(_, _, f)| f.display_snap());
        let (view_snap, view_band) = match (&pinned, &pinned_view) {
            (Some((_, _, f)), Some(s)) => (s, f.psu_band),
            _ => (&snap, psu_band),
        };
        if snap.generation != self.generation {
            self.generation = snap.generation;
            self.stress_logged = 0;
            self.reset_monitor();
        }
        if snap.kind == self.kind && !snap.booting {
            // Keep local widgets in sync after a Reset/rebuild.
            self.supply = snap.supply;
            self.bounce = snap.bounce;
        }
        self.sync_serial(&snap);
        if snap.kind == self.kind {
            // Engine state changes, once each.
            if snap.booting != self.was_booting {
                self.was_booting = snap.booting;
                let text = if snap.booting {
                    "Booting the ESP32-C3 from the fetched ROM and bootloader"
                } else {
                    "Boot finished"
                };
                self.log(Level::Info, Source::Engine, text, Some(snap.time));
            }
            if snap.lagging == self.was_lagging {
                self.lag_changed_at = None;
            } else if self.now - *self.lag_changed_at.get_or_insert(self.now) >= LAG_LOG_HOLD_S {
                self.lag_changed_at = None;
                self.was_lagging = snap.lagging;
                let text = if snap.lagging {
                    format!(
                        "Running behind real time ({}); catching up",
                        trace::format_multiplier(snap.rt_factor)
                    )
                } else {
                    "Back at the requested speed".to_owned()
                };
                self.log(Level::Debug, Source::Engine, text, Some(snap.time));
            }
        }

        // Keep the look in step with the setting (once per change).
        let reduced = self.reduce_motion_on();
        if self.applied_reduce_motion != Some(reduced) {
            crate::motion::set(ui.ctx(), reduced);
            self.applied_reduce_motion = Some(reduced);
            self.applied_theme = None;
        }
        if self.applied_theme != Some(self.theme) {
            crate::theme::apply(ui.ctx(), self.theme);
            self.applied_theme = Some(self.theme);
        }
        let canvas = (self.schematic_theme.clone(), self.symbol_style);
        if self.applied_canvas.as_ref() != Some(&canvas) {
            crate::canvas_theme::apply(ui.ctx(), &canvas.0, canvas.1);
            self.applied_canvas = Some(canvas);
        }
        match self.layout {
            Layout::Classic => self.classic_page(ui, &snap, view_snap, view_band),
            Layout::Dashboard => self.dashboard(ui, &snap, view_snap, view_band),
        }

        // The console draws over the page (nothing underneath moves).
        let sim = crate::console::SimState {
            playing: snap.playing,
            can_play: snap.error.is_none() && !snap.booting,
        };
        // About takes Esc first, so the console does not also react.
        crate::about::show(ui.ctx(), &mut self.about_open);
        let env_ctx = crate::envelope::SweepContext {
            kind: self.kind,
            doc_rev: self.doc.revision,
            open_serial: crate::session_sim::open_serial(),
            file: &self.doc.file,
            base_dir: self.doc.path.as_ref(),
            supply: self.supply,
            pot: self.pot,
            rail: &self.rail,
        };
        if let Some(jump) = self.envelope.show(ui.ctx(), &env_ctx) {
            self.apply_envelope_jump(jump, Some(snap.time));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(action) =
            crate::editor::diff_ui::show_history_window(ui.ctx(), &mut self.file_history, self.doc.path.as_deref())
        {
            self.handle_history_action(&ctx, action);
        }
        if let Some(diff_state) = &mut self.diff_view {
            crate::editor::diff_ui::show_diff_window(ui.ctx(), diff_state);
            if !diff_state.open {
                self.diff_view = None;
            }
        }
        let shown = self.console.show(ui.ctx(), sim);
        if shown.toggle_sim && sim.can_play {
            self.toggle_play(&snap);
        }
        if shown.save_prefs {
            self.save_console_prefs();
        }
        if let Some((pin, at, _)) = &pinned {
            let text = self
                .console
                .log
                .get(pin.entry)
                .map(|e| e.text.as_str())
                .unwrap_or_default();
            if crate::time_travel::banner(ui.ctx(), *at, pin.entry.0, text) {
                self.console.clear_selection();
            }
        }
        let was = self.pin.as_ref().map(|(p, _, _)| *p);
        self.time_travel(&snap, psu_band);
        if self.pin.as_ref().map(|(p, _, _)| *p) != was {
            ui.ctx().request_repaint();
        }

        self.sync_live_editor(&ctx, &snap);
        // The editor welcome waits until the first-run prompt is done, so a
        // fresh install never stacks two welcome windows.
        if self.first_run.open {
            self.show_first_run_window(&ctx);
        } else {
            self.show_onboarding_window(&ctx);
        }
        self.show_command_palette(&ctx);

        if snap.playing || snap.booting {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }

        crate::focus_ring::paint(&ctx);
    }

    /// The page margin the app frame should leave (the dashboard runs
    /// closer to the window edge).
    pub fn page_margin(&self) -> i8 {
        match self.layout {
            Layout::Classic => 20,
            Layout::Dashboard => 8,
        }
    }

    fn reset_live_sim(&mut self) {
        self.live_sim.reset(self.doc.revision);
        self.last_observed_doc_rev = self.doc.revision;
        self.was_debouncing_input = false;
        self.erc_cache = (u64::MAX, i64::MIN, u64::MAX, Vec::new());
        self.pending_dc_op = false;
    }

    fn refresh_erc(&mut self, circuit: &crate::live::CircuitState) {
        use std::hash::{Hash, Hasher};
        let supply_cv = (self.supply.volts * 100.0).round() as i64;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (n, v) in &circuit.nodes {
            n.hash(&mut hasher);
            ((*v * 100.0).round() as i64).hash(&mut hasher);
        }
        for (r, cs) in &circuit.pin_currents {
            r.hash(&mut hasher);
            for c in cs {
                ((*c * 1e4).round() as i64).hash(&mut hasher);
            }
        }
        let op_fp = hasher.finish();
        if self.erc_cache.0 == self.doc.revision && self.erc_cache.1 == supply_cv && self.erc_cache.2 == op_fp {
            return;
        }
        let override_v = self.supply.on.then_some(self.supply.volts);
        let op = (!circuit.nodes.is_empty() || !circuit.pin_currents.is_empty())
            .then(|| crate::editor::OperatingPoint::from_slices(&circuit.nodes, &circuit.pin_currents));
        let findings = crate::editor::run_checks_with_op(&self.doc.file, override_v, op.as_ref());
        self.erc_cache = (self.doc.revision, supply_cv, op_fp, findings);
    }

    fn sync_live_editor(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        if let Some(rev) = snap.doc_revision {
            self.live_sim.mark_synced(rev);
        }
        let now = Instant::now();
        let active_drag = matches!(
            self.editor.tool,
            crate::editor::CanvasTool::DragMove { .. } | crate::editor::CanvasTool::SegmentDrag { .. }
        );
        let debouncing_input = active_drag || ctx.egui_wants_keyboard_input();

        if self.doc.revision != self.last_observed_doc_rev {
            let kind = if debouncing_input {
                crate::editor::EditKind::Debounced
            } else {
                crate::editor::EditKind::Committed
            };
            self.live_sim.note_edit(self.doc.revision, kind, now);
            self.last_observed_doc_rev = self.doc.revision;
        } else if self.was_debouncing_input && !debouncing_input && self.live_sim.has_pending() {
            // Pointer-up, Enter, or blur commits any pending debounced edit immediately.
            self.live_sim
                .note_edit(self.doc.revision, crate::editor::EditKind::Committed, now);
        }
        self.was_debouncing_input = debouncing_input;

        if self.pending_dc_op {
            self.pending_dc_op = false;
            if let Some(rev) = self.live_sim.request_dc_op() {
                let src = slabvolt_circuit::save(&self.doc.file);
                self.session.send(Command::LoadDocument {
                    revision: rev,
                    file: Box::new(self.doc.file.clone()),
                    src,
                    base_dir: self.doc.path.clone(),
                    play: false,
                });
            }
        } else if let Some(rev) = self.live_sim.poll_dispatch(now) {
            let src = slabvolt_circuit::save(&self.doc.file);
            self.session.send(Command::LoadDocument {
                revision: rev,
                file: Box::new(self.doc.file.clone()),
                src,
                base_dir: self.doc.path.clone(),
                play: !self.live_sim.is_paused(),
            });
        }

        if let Some(wake) = self.live_sim.next_wake_in(now) {
            ctx.request_repaint_after(wake.max(Duration::from_millis(1)));
        }
    }

    fn is_editor_active(&self) -> bool {
        self.kind == DemoKind::Open
            || !self.doc.is_demo()
            || self.editor.palette_open
            || self.editor.palette_reveal_canvas
    }

    /// The Classic layout: one scrolling page per demo.
    fn classic_page(
        &mut self,
        ui: &mut Ui,
        snap: &Snapshot,
        view_snap: &Snapshot,
        view_band: Option<profile::Readback>,
    ) {
        if self.editor.palette_open {
            egui::Panel::left("editor_palette_classic")
                .resizable(true)
                .default_size(210.0)
                .min_size(170.0)
                .max_size(320.0)
                .show(ui, |ui| crate::editor::ui::show_palette(ui, &mut self.editor));
        }
        if self.is_editor_active() {
            self.refresh_erc(&view_snap.circuit);
            let sim_status = self
                .live_sim
                .status(snap.playing, snap.error.as_deref(), &snap.sim_mode);
            egui::Panel::right("editor_inspector_classic")
                .resizable(true)
                .default_size(250.0)
                .min_size(210.0)
                .max_size(340.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("editor_inspector_classic_scroll")
                        .show(ui, |ui| {
                            crate::editor::ui::show_inspector(
                                ui,
                                &mut self.doc,
                                &mut self.editor,
                                &mut self.editor_error,
                            );
                            ui.add_space(8.0);
                            crate::editor::ui::show_checks(
                                ui,
                                &mut self.doc,
                                &mut self.editor,
                                &self.erc_cache.3,
                                &sim_status,
                                &mut self.pending_dc_op,
                            );
                        });
                });
        }
        // One page scroll per demo, so a switch starts at the top.
        egui::ScrollArea::vertical()
            .id_salt(("demo-page", self.kind.label()))
            .show(ui, |ui| {
                ui.add_space(8.0);
                self.unsaved_changes_bar(ui);
                ui.horizontal_wrapped(|ui| {
                    let heading = if self.doc.is_dirty() {
                        format!("{} *", self.kind.title())
                    } else {
                        self.kind.title().to_owned()
                    };
                    ui.heading(RichText::new(heading).size(30.0).strong());
                    ui.add_space(12.0);
                    self.demo_picker(ui);
                    ui.add_space(12.0);
                    self.startup_checkbox(ui, Some(snap.time));
                    ui.add_space(12.0);
                    self.appearance_controls(ui);
                    ui.add_space(12.0);
                    self.current_flow_toggle(ui, snap.time);
                    self.dc_values_toggle(ui, snap.time);
                    self.hide_labels_toggle(ui, snap.time);
                    self.reduce_motion_toggle(ui, snap.time);
                    self.envelope_button(ui);
                    self.about_button(ui);
                    ui.add_space(12.0);
                });
                ui.add_space(4.0);
                ui.weak(self.kind.hint());
                ui.add_space(12.0);

                self.transport(ui, snap, view_snap);
                self.pot_control(ui, snap, view_snap);

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let viewing = self.pin.is_some();
                    let mut on = if viewing { view_snap.supply.on } else { self.supply.on };
                    if ui
                        .add_enabled(!viewing, egui::Checkbox::new(&mut on, "Supply on"))
                        .changed()
                    {
                        self.set_supply_on(on, snap);
                    }
                    self.supply_sliders(ui, snap, view_snap);
                    ui.add_space(12.0);
                    self.signal_flow_toggle(ui, snap.time);
                    self.chip_panel_toggle(ui);
                });
                psu_readout(ui, view_snap, view_band);
                self.update_status(snap);
                ui.add_space(4.0);
                crate::status_sentence::show(ui, view_snap, crate::status_sentence::Run::of(snap));
                ui.add_space(4.0);
                self.status_strip(ui, view_snap);

                self.bounce_controls(ui, snap, view_snap);

                ui.add_space(8.0);
                self.profile_bar(ui, Some(snap.time));
                self.palette_scroll_here(ui, crate::command_palette::Instrument::Meters);
                self.meter_bar(ui, view_snap, Some(snap.time));

                ui.add_space(8.0);
                readouts(ui, view_snap);

                ui.add_space(14.0);
                if view_snap.booting {
                    ui.label("Booting the ESP32-C3 from the fetched ROM and bootloader…");
                }
                // The panels draw whether or not the simulation runs: an error
                // pauses it and shows in the status strip; the instruments keep
                // the last good readings.
                let prev = (self.time_div, self.scope_hold);
                self.palette_scroll_here(ui, crate::command_palette::Instrument::Scope);
                let hit = {
                    let wires = self.wire_overlay(view_snap);
                    let dc = self.dc_overlay(view_snap);
                    let sflow = self.signal_flow_overlay(view_snap);
                    let view = MeterView {
                        arm: self.arm,
                        pending_a: self.pending_a.as_ref().map(|p| p.id.as_str()),
                        meters: &self.meters,
                        readings: &view_snap.meter_readings,
                        bench: self.bench,
                        wires: wires.as_ref(),
                        dc: dc.as_ref(),
                        signal_flow: sflow.as_ref(),
                    };
                    let editor_active = self.is_editor_active();
                    // While pinned, don't feed or update the live Hold
                    // buffer: the plot must stay on the snapshot.
                    let mut frozen_hold = None;
                    let held = if self.pin.is_some() {
                        &mut frozen_hold
                    } else {
                        &mut self.held_scope
                    };
                    crate::breadboard_ui::view_mode_toggle(ui, &mut self.view_mode);
                    ui.add_space(6.0);
                    let led_glow = brightness(shown_ma(view_snap));
                    match self.view_mode {
                        crate::breadboard_ui::CircuitViewMode::Breadboard => {
                            if let Ok(lib) = crate::session_sim::parts_index(self.kind) {
                                crate::breadboard_ui::show_breadboard_editor_panel(
                                    ui,
                                    &mut self.doc,
                                    &mut self.editor,
                                    lib,
                                    view_snap,
                                    led_glow,
                                    &mut self.editor_error,
                                );
                            }
                            ui.add_space(12.0);
                            scope_panel(
                                ui,
                                view_snap,
                                self.kind,
                                &mut self.time_div,
                                &mut self.scope_hold,
                                held,
                                &self.session,
                            );
                            SchematicHit {
                                button: view_snap.button,
                                probe: None,
                                focused_pin: None,
                            }
                        }
                        mode => {
                            let hit = if editor_active {
                                crate::editor::ui::show_editor_canvas(
                                    ui,
                                    &mut self.doc,
                                    &mut self.editor,
                                    view_snap.supply_status,
                                    &self.erc_cache.3,
                                    wires.as_ref(),
                                    dc.as_ref(),
                                    &mut self.editor_error,
                                );
                                ui.add_space(12.0);
                                scope_panel(
                                    ui,
                                    view_snap,
                                    self.kind,
                                    &mut self.time_div,
                                    &mut self.scope_hold,
                                    held,
                                    &self.session,
                                );
                                SchematicHit {
                                    button: view_snap.button,
                                    probe: None,
                                    focused_pin: None,
                                }
                            } else {
                                instruments(
                                    ui,
                                    view_snap,
                                    self.kind,
                                    &view,
                                    &mut self.time_div,
                                    &mut self.scope_hold,
                                    held,
                                    &self.session,
                                )
                            };
                            if mode == crate::breadboard_ui::CircuitViewMode::Split
                                && let Ok(lib) = crate::session_sim::parts_index(self.kind)
                            {
                                ui.add_space(12.0);
                                crate::breadboard_ui::show_breadboard_editor_panel(
                                    ui,
                                    &mut self.doc,
                                    &mut self.editor,
                                    lib,
                                    view_snap,
                                    led_glow,
                                    &mut self.editor_error,
                                );
                            }
                            hit
                        }
                    }
                };
                self.log_scope_changes(prev, snap);
                if !self.is_editor_active() {
                    crate::stress::overlay(ui, self.kind, Some(view_snap.pot), &view_snap.stress);
                }
                self.update_inspect(ui, view_snap, &hit);
                if let Some(pin) = hit.focused_pin {
                    self.signal_flow_panel.focus_pin(pin);
                    self.session.send(Command::SetInspectChip(true));
                }
                self.apply_hit(hit, snap, view_snap);
                if self.signal_flow_panel.open {
                    ui.add_space(10.0);
                    self.show_signal_flow_panel(ui, view_snap);
                }
                ui.add_space(12.0);
                self.serial_and_logic(ui, snap, view_snap);
            });
    }

    /// The Dashboard layout: fixed, non-overlapping panels. Every panel has
    /// a fixed size, so nothing moves when a warning appears or clears.
    fn dashboard(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot, view_band: Option<profile::Readback>) {
        let pal = crate::theme::current(ui.ctx());
        self.update_status(snap);
        let gap = DASH_GAP as i8;
        let bar = Frame::new()
            .fill(pal.panel_fill)
            .stroke(pal.rule)
            .corner_radius(pal.radius.min(4))
            .inner_margin(Margin::symmetric(10, 4));
        let top = egui::Panel::top(("dash-top", 0))
            .resizable(false)
            .exact_size(DASH_TOP_H)
            .frame(bar)
            .show(ui, |ui| self.top_bar(ui, snap, view_snap))
            .response
            .rect;
        let bottom = egui::Panel::bottom(("dash-status", 0))
            .resizable(false)
            .exact_size(crate::status::STRIP_HEIGHT + DASH_GAP + DASH_FOOTER_H + crate::status_sentence::ROW_HEIGHT)
            .frame(Frame::NONE.inner_margin(Margin {
                top: gap,
                ..Margin::ZERO
            }))
            .show(ui, |ui| {
                crate::status_sentence::show(ui, view_snap, crate::status_sentence::Run::of(snap));
                self.status_strip(ui, view_snap);
                // Facts only: version, demo, run state and speed.
                let state = if snap.booting {
                    "booting"
                } else if snap.playing {
                    "running"
                } else {
                    "paused"
                };
                let footer = [
                    concat!("Slabvolt™ v", env!("CARGO_PKG_VERSION")).to_owned(),
                    self.kind.label().to_owned(),
                    format!("sim {state}"),
                    format!("{} realtime", trace::format_multiplier(snap.rt_factor)),
                ];
                ui.allocate_ui(vec2(ui.available_width(), DASH_FOOTER_H), |ui| {
                    crate::kit::status_bar(ui, &footer);
                });
            })
            .response
            .rect;
        let right_w = (ui.available_width() * 0.3).clamp(DASH_RIGHT_MIN, DASH_RIGHT_MAX);
        let side = |left: bool| {
            Frame::NONE.inner_margin(Margin {
                left: if left { 0 } else { gap },
                right: if left { gap } else { 0 },
                top: gap,
                bottom: 0,
            })
        };
        // Left nav rail (#144): jumps the centre column to a panel.
        egui::Panel::left(("dash-nav", 0))
            .resizable(false)
            .exact_size(crate::kit::NAV_RAIL_W)
            .frame(side(true))
            .show(ui, |ui| {
                if let Some(i) = crate::kit::nav_rail(ui, &NAV_ENTRIES, self.nav_selected) {
                    self.nav_selected = i;
                    self.palette_scroll = match i {
                        2 => Some(crate::command_palette::Instrument::Scope),
                        3 => Some(crate::command_palette::Instrument::Meters),
                        4 => Some(crate::command_palette::Instrument::SerialConsole),
                        // Parts and Schematic need no instrument scroll.
                        _ => None,
                    };
                    if i == 1 {
                        self.nav_scroll_top = true;
                    }
                }
            });
        let left = egui::Panel::left(("dash-parts", 0))
            .resizable(false)
            .exact_size(DASH_LEFT_W)
            .frame(side(true))
            .show(ui, |ui| {
                crate::kit::framed(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    if self.is_editor_active() {
                        crate::editor::ui::show_palette(ui, &mut self.editor);
                    } else {
                        self.parts_library(ui);
                    }
                });
            })
            .response
            .rect;
        let right = egui::Panel::right(("dash-right", 0))
            .resizable(false)
            .exact_size(right_w)
            .frame(side(false))
            .show(ui, |ui| {
                // The BOM keeps a fixed slot at the foot of the column, so it
                // is always in view, and the PSU one above it; the scope scrolls on top.
                egui::Panel::bottom(("dash-bom", 0))
                    .resizable(false)
                    .exact_size(DASH_BOM_H)
                    .frame(Frame::NONE.inner_margin(Margin {
                        top: gap,
                        ..Margin::ZERO
                    }))
                    .show(ui, |ui| self.bom_panel(ui));
                egui::Panel::bottom(("dash-psu", 0))
                    .resizable(false)
                    .exact_size(DASH_PSU_H)
                    .frame(Frame::NONE.inner_margin(Margin {
                        top: gap,
                        ..Margin::ZERO
                    }))
                    .show(ui, |ui| self.psu_panel(ui, snap, view_snap, view_band));
                egui::ScrollArea::vertical()
                    .id_salt(("dash-right", self.kind.label()))
                    .show(ui, |ui| {
                        if self.is_editor_active() {
                            self.refresh_erc(&view_snap.circuit);
                            let sim_status = self
                                .live_sim
                                .status(snap.playing, snap.error.as_deref(), &snap.sim_mode);
                            crate::editor::ui::show_inspector(
                                ui,
                                &mut self.doc,
                                &mut self.editor,
                                &mut self.editor_error,
                            );
                            ui.add_space(DASH_GAP);
                            crate::editor::ui::show_checks(
                                ui,
                                &mut self.doc,
                                &mut self.editor,
                                &self.erc_cache.3,
                                &sim_status,
                                &mut self.pending_dc_op,
                            );
                            ui.add_space(DASH_GAP);
                        }
                        let live = if view_snap.playing {
                            pal.ok
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        self.palette_scroll_here(ui, crate::command_palette::Instrument::Scope);
                        crate::kit::Panel::new("Waveform viewer").dot(live).show(ui, |ui| {
                            let prev = (self.time_div, self.scope_hold);
                            // While pinned, don't feed or update the live Hold
                            // buffer: the plot must stay on the snapshot.
                            let mut frozen_hold = None;
                            let held = if self.pin.is_some() {
                                &mut frozen_hold
                            } else {
                                &mut self.held_scope
                            };
                            scope_contents(
                                ui,
                                view_snap,
                                self.kind,
                                &mut self.time_div,
                                &mut self.scope_hold,
                                held,
                                &self.session,
                                DASH_SCOPE_H,
                            );
                            self.log_scope_changes(prev, snap);
                            // Sparkline (#144): the whole recorded trace at a glance.
                            if !view_snap.led_trace.is_empty() {
                                let values: Vec<f64> = view_snap.led_trace.iter().map(|&(_, v)| v).collect();
                                let colour =
                                    crate::canvas_theme::channel(ui.ctx(), 0, crate::theme::current(ui.ctx()).data);
                                crate::kit::sparkline(ui, &values, colour, egui::vec2(ui.available_width(), 28.0))
                                    .on_hover_text("The whole recorded trace");
                            }
                        });
                    });
            })
            .response
            .rect;
        let centre = egui::CentralPanel::default()
            .frame(Frame::NONE.inner_margin(Margin {
                top: gap,
                ..Margin::ZERO
            }))
            .show(ui, |ui| {
                let mut centre = egui::ScrollArea::vertical().id_salt(("dash-centre", self.kind.label()));
                if std::mem::take(&mut self.nav_scroll_top) {
                    centre = centre.vertical_scroll_offset(0.0);
                }
                centre.show(ui, |ui| {
                    ui.weak(self.kind.hint());
                    ui.add_space(8.0);
                    self.transport(ui, snap, view_snap);
                    self.pot_control(ui, snap, view_snap);
                    self.bounce_controls(ui, snap, view_snap);
                    ui.add_space(8.0);
                    self.profile_bar(ui, Some(snap.time));
                    self.palette_scroll_here(ui, crate::command_palette::Instrument::Meters);
                    self.meter_bar(ui, view_snap, Some(snap.time));
                    ui.add_space(8.0);
                    readouts(ui, view_snap);
                    ui.add_space(10.0);
                    if view_snap.booting {
                        ui.label("Booting the ESP32-C3 from the fetched ROM and bootloader…");
                    }
                    let current = shown_ma(view_snap);
                    let pos = self.kind.has_pot().then_some(view_snap.pot);
                    let hit = {
                        let wires = self.wire_overlay(view_snap);
                        let dc = self.dc_overlay(view_snap);
                        let sflow = self.signal_flow_overlay(view_snap);
                        let view = MeterView {
                            arm: self.arm,
                            pending_a: self.pending_a.as_ref().map(|p| p.id.as_str()),
                            meters: &self.meters,
                            readings: &view_snap.meter_readings,
                            bench: self.bench,
                            wires: wires.as_ref(),
                            dc: dc.as_ref(),
                            signal_flow: sflow.as_ref(),
                        };
                        crate::breadboard_ui::view_mode_toggle(ui, &mut self.view_mode);
                        ui.add_space(6.0);
                        let led_glow = brightness(current);
                        match self.view_mode {
                            crate::breadboard_ui::CircuitViewMode::Breadboard => {
                                if let Ok(lib) = crate::session_sim::parts_index(self.kind) {
                                    crate::breadboard_ui::show_breadboard_editor_panel(
                                        ui,
                                        &mut self.doc,
                                        &mut self.editor,
                                        lib,
                                        view_snap,
                                        led_glow,
                                        &mut self.editor_error,
                                    );
                                }
                                SchematicHit {
                                    button: view_snap.button,
                                    probe: None,
                                    focused_pin: None,
                                }
                            }
                            mode => {
                                let hit = if self.is_editor_active() {
                                    crate::editor::ui::show_editor_canvas(
                                        ui,
                                        &mut self.doc,
                                        &mut self.editor,
                                        view_snap.supply_status,
                                        &self.erc_cache.3,
                                        wires.as_ref(),
                                        dc.as_ref(),
                                        &mut self.editor_error,
                                    );
                                    SchematicHit {
                                        button: view_snap.button,
                                        probe: None,
                                        focused_pin: None,
                                    }
                                } else {
                                    schematic(ui, self.kind, current, led_glow, pos, view_snap, &view)
                                };
                                if mode == crate::breadboard_ui::CircuitViewMode::Split
                                    && let Ok(lib) = crate::session_sim::parts_index(self.kind)
                                {
                                    ui.add_space(10.0);
                                    crate::breadboard_ui::show_breadboard_editor_panel(
                                        ui,
                                        &mut self.doc,
                                        &mut self.editor,
                                        lib,
                                        view_snap,
                                        led_glow,
                                        &mut self.editor_error,
                                    );
                                }
                                hit
                            }
                        }
                    };
                    if !self.is_editor_active() {
                        crate::stress::overlay(ui, self.kind, Some(view_snap.pot), &view_snap.stress);
                    }
                    self.update_inspect(ui, view_snap, &hit);
                    if let Some(pin) = hit.focused_pin {
                        self.signal_flow_panel.focus_pin(pin);
                        self.session.send(Command::SetInspectChip(true));
                    }
                    self.apply_hit(hit, snap, view_snap);
                    if self.signal_flow_panel.open {
                        ui.add_space(10.0);
                        self.show_signal_flow_panel(ui, view_snap);
                    }
                    ui.add_space(12.0);
                    self.serial_and_logic(ui, snap, view_snap);
                });
            })
            .response
            .rect;
        self.dash_rects = Some(DashRects {
            top,
            bottom,
            left,
            right,
            centre,
        });
    }

    /// The dashboard's top bar: logo and version, the project (demo), the
    /// simulated clock, and the look settings. No user name is shown.
    fn top_bar(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        self.unsaved_changes_bar(ui);
        let pal = crate::theme::current(ui.ctx());
        ui.horizontal_centered(|ui| {
            // The Cyber-brutalist header carries the horizontal lockup; Classic keeps its text label.
            match pal.kind {
                ThemeKind::Classic => {
                    ui.label(RichText::new("SLABVOLT").strong().size(18.0).color(pal.data));
                }
                ThemeKind::CyberBrutalist => {
                    crate::brand::header_lockup(ui, pal.data_alt);
                }
            }
            ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
            ui.separator();
            ui.label(RichText::new(pal.caps("Project")).weak());
            self.demo_picker(ui);
            ui.separator();
            // The simulated clock (units keep their case: ms is not MS).
            ui.label(
                RichText::new(format!("t = {:.3} s", view_snap.time))
                    .monospace()
                    .color(pal.data),
            );
            ui.separator();
            let (state, label) = if snap.error.is_some() && !snap.booting {
                (Status::Fail, "Halted")
            } else if snap.booting {
                (Status::Warn, "Boot")
            } else if snap.playing {
                (Status::Ok, "Run")
            } else {
                (Status::Idle, "Pause")
            };
            crate::kit::status_pill(ui, state, label);
            let (warnings, errors) = self.status.counts();
            let (state, label) = match (errors, warnings) {
                (0, 0) => (Status::Ok, "Sys ok".to_owned()),
                (0, w) => (Status::Warn, format!("{w} warn")),
                (e, _) => (Status::Fail, format!("{e} fail")),
            };
            crate::kit::status_pill(ui, state, &label);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.about_button(ui);
                ui.add_space(8.0);
                self.appearance_controls(ui);
                ui.add_space(8.0);
                self.startup_checkbox(ui, Some(snap.time));
                ui.add_space(8.0);
                self.current_flow_toggle(ui, snap.time);
                ui.add_space(8.0);
                self.dc_values_toggle(ui, snap.time);
                ui.add_space(8.0);
                self.hide_labels_toggle(ui, snap.time);
                ui.add_space(8.0);
                self.reduce_motion_toggle(ui, snap.time);
                ui.add_space(8.0);
                self.envelope_button(ui);
                ui.add_space(8.0);
                self.signal_flow_toggle(ui, snap.time);
                ui.add_space(8.0);
                self.chip_panel_toggle(ui);
            });
        });
    }

    /// The demo picker. A new demo measures its schematic afresh (nothing
    /// cached from the one before), this frame.
    fn demo_picker(&mut self, ui: &mut Ui) {
        let mut kind = self.kind;
        ComboBox::from_id_salt("demo_kind")
            .selected_text(kind.label())
            .show_ui(ui, |ui| {
                for k in crate::kind::PICKER {
                    ui.selectable_value(&mut kind, k, k.label());
                }
            });
        if kind != self.kind {
            self.select(kind);
        }
        self.open_controls(ui);
        if std::mem::take(&mut self.fits_stale) {
            crate::schematic::reset_fits(ui.ctx());
        }
    }

    /// Rows for the Ctrl+K palette, built from the open circuit and app state.
    fn command_palette_entries(&self) -> Vec<crate::command_palette::PaletteEntry> {
        use crate::command_palette::{AppCommand, Instrument, PaletteAction, PaletteEntry, PaletteKind};
        let mut out = Vec::new();
        let cat = crate::editor::catalog();
        let param_text = |v: &slabvolt_circuit::ParamValue| match v {
            slabvolt_circuit::ParamValue::Number(n) => format!("{n}"),
            slabvolt_circuit::ParamValue::Bool(b) => b.to_string(),
            slabvolt_circuit::ParamValue::Text(t) => t.clone(),
            slabvolt_circuit::ParamValue::List(l) => l.join(" "),
        };
        for c in &self.doc.file.components {
            let reference = c.reference().to_owned();
            let part_id = c.part.get_ref().clone();
            let part_name = cat
                .parts()
                .get(&part_id)
                .map_or_else(|| part_id.clone(), |p| p.part.name.clone());
            let values: Vec<String> = c.params.values().map(param_text).collect();
            let mut fields = vec![reference.clone(), part_name.clone(), part_id.clone()];
            fields.extend(values.iter().cloned());
            let mut detail = part_name;
            if !values.is_empty() {
                detail = format!("{detail}  {}", values.join(" "));
            }
            out.push(PaletteEntry {
                kind: PaletteKind::Component,
                title: reference.clone(),
                detail,
                shortcut: None,
                fields,
                action: PaletteAction::SelectComponent(reference),
            });
        }
        for sym in &self.doc.file.symbols {
            let reference = sym.reference().to_owned();
            let kind = sym.kind.get_ref().clone();
            let mut fields = vec![reference.clone(), kind.clone()];
            if let Some(net) = &sym.net {
                fields.push(net.clone());
            }
            out.push(PaletteEntry {
                kind: PaletteKind::Component,
                title: reference.clone(),
                detail: kind,
                shortcut: None,
                fields,
                action: PaletteAction::SelectComponent(reference),
            });
        }
        for net in &self.doc.file.nets {
            let name = net.name().to_owned();
            let mut fields = vec![name.clone()];
            if let Some(label) = &net.label {
                fields.push(label.clone());
            }
            out.push(PaletteEntry {
                kind: PaletteKind::Net,
                title: name.clone(),
                detail: net.label.clone().unwrap_or_default(),
                shortcut: None,
                fields,
                action: PaletteAction::SelectNet(name),
            });
        }
        let instruments = [
            (Instrument::Scope, "Scope"),
            (Instrument::LogicAnalyser, "Logic analyser"),
            (Instrument::Meters, "Meters"),
            (Instrument::SerialConsole, "Serial console"),
            (Instrument::LogConsole, "Log console"),
        ];
        for (inst, name) in instruments {
            out.push(PaletteEntry {
                kind: PaletteKind::Instrument,
                title: name.to_owned(),
                detail: String::new(),
                shortcut: (inst == Instrument::LogConsole).then_some("`"),
                fields: vec![name.to_owned()],
                action: PaletteAction::Instrument(inst),
            });
        }
        for k in crate::kind::PICKER {
            out.push(PaletteEntry {
                kind: PaletteKind::Circuit,
                title: k.label().to_owned(),
                detail: "Demo".to_owned(),
                shortcut: None,
                fields: vec![k.label().to_owned(), k.title().to_owned()],
                action: PaletteAction::Demo(k),
            });
        }
        for ex in crate::editor::EXAMPLES {
            out.push(PaletteEntry {
                kind: PaletteKind::Circuit,
                title: ex.title.to_owned(),
                detail: "Example".to_owned(),
                shortcut: None,
                fields: vec![ex.title.to_owned(), ex.id.to_owned()],
                action: PaletteAction::Example(ex.id),
            });
        }
        for path in &self.open_prefs.recent {
            let name = std::path::Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            out.push(PaletteEntry {
                kind: PaletteKind::Circuit,
                title: name.clone(),
                detail: format!("Recent  {path}"),
                shortcut: None,
                fields: vec![name, path.clone()],
                action: PaletteAction::Recent(std::path::PathBuf::from(path)),
            });
        }
        let commands: [(AppCommand, &str, Option<&'static str>); 23] = [
            (AppCommand::New, "New circuit", Some("Ctrl+N")),
            (AppCommand::Open, "Open circuit", Some("Ctrl+O")),
            (AppCommand::Save, "Save", Some("Ctrl+S")),
            (AppCommand::SaveAs, "Save as", Some("Ctrl+Shift+S")),
            (AppCommand::Undo, "Undo", Some("Ctrl+Z")),
            (AppCommand::Redo, "Redo", Some("Ctrl+Y")),
            (AppCommand::PartsPalette, "Place part (show parts palette)", None),
            (AppCommand::Wire, "Wire tool", Some("W")),
            (AppCommand::Label, "Net label tool", Some("L")),
            (AppCommand::RotateClockwise, "Rotate clockwise", Some("R")),
            (
                AppCommand::RotateCounterClockwise,
                "Rotate counter-clockwise",
                Some("Shift+R"),
            ),
            (AppCommand::Duplicate, "Duplicate selection", Some("Ctrl+D")),
            (AppCommand::Delete, "Delete selection", Some("Delete")),
            (AppCommand::PlayPause, "Run / pause simulation", None),
            (AppCommand::Reset, "Reset simulation", None),
            (AppCommand::ToggleTheme, "Switch theme", None),
            (AppCommand::ToggleLayout, "Switch layout", None),
            (AppCommand::ViewSchematic, "View: Schematic", None),
            (AppCommand::ViewBreadboard, "View: Breadboard (2.54 mm)", None),
            (AppCommand::ViewSplit, "View: Split (Schematic + Breadboard)", None),
            (AppCommand::LogConsole, "Toggle log console", Some("`")),
            (AppCommand::OperatingEnvelope, "Operating envelope", None),
            (AppCommand::About, "About Slabvolt", None),
        ];
        for (cmd, title, shortcut) in commands {
            out.push(PaletteEntry {
                kind: PaletteKind::Command,
                title: title.to_owned(),
                detail: String::new(),
                shortcut,
                fields: vec![title.to_owned()],
                action: PaletteAction::Command(cmd),
            });
        }
        out
    }

    /// Draw the Ctrl+K palette and run the chosen row.
    fn show_command_palette(&mut self, ctx: &egui::Context) {
        if self.doc.revision != self.palette_view_rev {
            self.palette_view_rev = self.doc.revision;
            self.editor.view_shift = [0.0, 0.0];
        }
        if !self.command_palette.open {
            return;
        }
        let entries = self.command_palette_entries();
        let keys = self.palette_keys;
        if let Some(action) = crate::command_palette::show(ctx, &mut self.command_palette, keys, &entries) {
            self.run_palette_action(action, ctx);
        }
    }

    /// Select a component or net and bring it into view on the canvas.
    fn reveal_on_canvas(&mut self, target: crate::editor::canvas::RevealTarget) {
        self.editor.palette_reveal_canvas = true;
        self.editor.cancel_tool();
        self.doc.selection.clear();
        match &target {
            crate::editor::canvas::RevealTarget::Component(r) => self.doc.selection.refs.push(r.clone()),
            crate::editor::canvas::RevealTarget::Net(n) => self.doc.selection.nets.push(n.clone()),
        }
        self.editor.reveal = Some(target);
    }

    /// Run what the user chose in the Ctrl+K palette.
    fn run_palette_action(&mut self, action: crate::command_palette::PaletteAction, ctx: &egui::Context) {
        use crate::command_palette::{AppCommand, Instrument, PaletteAction};
        match action {
            PaletteAction::SelectComponent(r) => {
                self.reveal_on_canvas(crate::editor::canvas::RevealTarget::Component(r));
            }
            PaletteAction::SelectNet(n) => {
                self.reveal_on_canvas(crate::editor::canvas::RevealTarget::Net(n));
            }
            PaletteAction::Instrument(inst) => {
                if inst == Instrument::LogConsole {
                    self.console.open();
                }
                self.palette_scroll = Some(inst);
            }
            PaletteAction::Demo(kind) => self.select(kind),
            PaletteAction::Example(id) => {
                if let Some(ex) = crate::editor::example(id) {
                    self.request_open_example(ex);
                }
            }
            PaletteAction::Recent(path) => self.request_open_path(path),
            PaletteAction::Command(cmd) => match cmd {
                AppCommand::New => self.request_new(),
                AppCommand::Open => self.request_open(ctx),
                AppCommand::Save => {
                    self.save_current(ctx);
                }
                AppCommand::SaveAs => self.start_save_as(ctx),
                AppCommand::Undo => self.perform_undo(),
                AppCommand::Redo => self.perform_redo(),
                AppCommand::PartsPalette => self.editor.palette_open = true,
                AppCommand::Wire => self.editor.arm_wire(),
                AppCommand::Label => self.editor.arm_label(""),
                AppCommand::RotateClockwise | AppCommand::RotateCounterClockwise => {
                    let delta = if cmd == AppCommand::RotateCounterClockwise {
                        -90
                    } else {
                        90
                    };
                    if !self.editor.rotate_ghost(delta)
                        && self.is_editor_active()
                        && let Err(e) = crate::editor::rotate_selected(&mut self.doc, delta)
                    {
                        self.editor_error = Some(e.to_string());
                    }
                }
                AppCommand::Duplicate => {
                    if self.is_editor_active()
                        && let Err(e) = crate::editor::duplicate_selected(&mut self.doc)
                    {
                        self.editor_error = Some(e.to_string());
                    }
                }
                AppCommand::Delete => {
                    if self.is_editor_active()
                        && let Err(e) = crate::editor::delete_selected(&mut self.doc)
                    {
                        self.editor_error = Some(e.to_string());
                    }
                }
                AppCommand::PlayPause => {
                    let snap = self.session.snapshot();
                    if snap.error.is_none() && !snap.booting {
                        self.toggle_play(&snap);
                    }
                }
                AppCommand::Reset => self.restart(),
                AppCommand::ToggleTheme => {
                    self.theme = match self.theme {
                        ThemeKind::Classic => ThemeKind::CyberBrutalist,
                        ThemeKind::CyberBrutalist => ThemeKind::Classic,
                    };
                    let (theme, layout) = (self.theme, self.layout);
                    let (schematic_theme, symbol_style) = (self.schematic_theme.clone(), self.symbol_style);
                    self.save_prefs(|p| {
                        p.appearance.theme = theme.name().to_owned();
                        p.appearance.layout = layout.name().to_owned();
                        p.appearance.schematic_theme = schematic_theme;
                        p.appearance.symbol_style = symbol_style.name().to_owned();
                    });
                }
                AppCommand::ViewSchematic => {
                    self.view_mode = crate::breadboard_ui::CircuitViewMode::Schematic;
                }
                AppCommand::ViewBreadboard => {
                    self.view_mode = crate::breadboard_ui::CircuitViewMode::Breadboard;
                }
                AppCommand::ViewSplit => {
                    self.view_mode = crate::breadboard_ui::CircuitViewMode::Split;
                }
                AppCommand::ToggleLayout => {
                    self.layout = match self.layout {
                        Layout::Classic => Layout::Dashboard,
                        Layout::Dashboard => Layout::Classic,
                    };
                    let (theme, layout) = (self.theme, self.layout);
                    let (schematic_theme, symbol_style) = (self.schematic_theme.clone(), self.symbol_style);
                    self.save_prefs(|p| {
                        p.appearance.theme = theme.name().to_owned();
                        p.appearance.layout = layout.name().to_owned();
                        p.appearance.schematic_theme = schematic_theme;
                        p.appearance.symbol_style = symbol_style.name().to_owned();
                    });
                }
                AppCommand::LogConsole => self.console.open(),
                AppCommand::OperatingEnvelope => self.envelope.open = !self.envelope.open,
                AppCommand::About => self.about_open = true,
            },
        }
    }

    /// Scroll an instrument chosen in the palette into view (once).
    fn palette_scroll_here(&mut self, ui: &egui::Ui, inst: crate::command_palette::Instrument) {
        if self.palette_scroll == Some(inst) {
            self.palette_scroll = None;
            let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 40.0));
            ui.scroll_to_rect_animation(
                rect,
                Some(egui::Align::TOP),
                egui::style::ScrollAnimation {
                    points_per_second: f32::INFINITY,
                    duration: egui::Rangef::new(0.0, 0.0),
                },
            );
        }
    }

    /// Toggles the Operating Envelope view window (#146).
    fn envelope_button(&mut self, ui: &mut Ui) {
        let label = if self.envelope.open {
            RichText::new("Envelope").color(crate::theme::BRAND_ORANGE).strong()
        } else {
            RichText::new("Envelope")
        };
        if ui
            .button(label)
            .on_hover_text(
                "Operating envelope: two-axis feasibility map (shmoo plot) over the schematic's adjustable settings",
            )
            .clicked()
        {
            self.envelope.open = !self.envelope.open;
        }
    }

    /// Apply a clicked operating-envelope cell to the live schematic's settings (#146).
    fn apply_envelope_jump(&mut self, jump: crate::envelope::JumpTarget, sim: Option<f64>) {
        self.apply_envelope_knob(&jump.x_knob, jump.x_value, sim);
        self.apply_envelope_knob(&jump.y_knob, jump.y_value, sim);
    }

    fn apply_envelope_knob(&mut self, knob: &crate::envelope::Knob, value: f64, sim: Option<f64>) {
        match knob {
            crate::envelope::Knob::SupplyVolts => {
                if !self.supply.on {
                    self.apply_supply_on(true, sim);
                }
                self.apply_supply_volts(value, true, sim);
            }
            crate::envelope::Knob::SupplyCurrentLimit => {
                self.apply_supply_ilimit(value, true, sim);
            }
            crate::envelope::Knob::SupplySeriesR => {
                self.apply_supply_rs(value, true, sim);
            }
            crate::envelope::Knob::PotPosition => {
                self.apply_pot(value, true, sim);
            }
            crate::envelope::Knob::Resistor { refdes } => {
                let cmd = crate::editor::EditCommand::SetParam {
                    refdes: refdes.clone(),
                    key: "resistance".to_owned(),
                    value: Some(slabvolt_circuit::ParamValue::Number(value.max(1e-3))),
                };
                if let Err(e) = self.doc.apply_coalesced(cmd, None) {
                    self.editor_error = Some(format!("{refdes}: {e}"));
                } else {
                    self.envelope.note_jump_doc_rev(self.doc.revision);
                    self.log(
                        Level::Info,
                        Source::Parts,
                        format!("{refdes} set to {}", knob.format_value(value)),
                        sim,
                    );
                }
            }
        }
    }

    /// Opens the About dialog.
    fn about_button(&mut self, ui: &mut Ui) {
        if ui
            .button("About")
            .on_hover_text("About Slabvolt: version, licence and trademark")
            .clicked()
        {
            self.about_open = true;
        }
    }
    /// Handle document keyboard shortcuts (Ctrl+N/O/S/Shift+S/Z/Y/Shift+Z).
    fn handle_document_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let (new, open, save, save_as, undo, redo, rot_cw, rot_ccw, del, dup, esc, wire_key, label_key) =
            ctx.input(|i| {
                let cmd = i.modifiers.command;
                let shift = i.modifiers.shift;
                (
                    cmd && !shift && i.key_pressed(egui::Key::N),
                    cmd && !shift && i.key_pressed(egui::Key::O),
                    cmd && !shift && i.key_pressed(egui::Key::S),
                    cmd && shift && i.key_pressed(egui::Key::S),
                    !typing && cmd && !shift && i.key_pressed(egui::Key::Z),
                    !typing
                        && ((cmd && !shift && i.key_pressed(egui::Key::Y))
                            || (cmd && shift && i.key_pressed(egui::Key::Z))),
                    !typing && !cmd && !shift && i.key_pressed(egui::Key::R),
                    !typing && !cmd && shift && i.key_pressed(egui::Key::R),
                    !typing && !cmd && (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)),
                    !typing && cmd && !shift && i.key_pressed(egui::Key::D),
                    !typing && i.key_pressed(egui::Key::Escape),
                    !typing && !cmd && !shift && i.key_pressed(egui::Key::W),
                    !typing && !cmd && !shift && i.key_pressed(egui::Key::L),
                )
            });
        if save_as {
            self.start_save_as(ctx);
        } else if save {
            self.save_current(ctx);
        } else if new {
            self.request_new();
        } else if open {
            self.request_open(ctx);
        } else if undo {
            self.perform_undo();
        } else if redo {
            self.perform_redo();
        } else if esc {
            if self.editor.breadboard.tool != crate::editor::BreadboardTool::Select {
                self.editor.breadboard.cancel_tool();
            } else if self.editor.tool != crate::editor::CanvasTool::Select {
                self.editor.cancel_tool();
            } else {
                self.doc.selection.clear();
                self.editor.breadboard.clear_selection();
            }
        } else if rot_cw || rot_ccw {
            let delta = if rot_ccw { -90 } else { 90 };
            if !self.editor.rotate_ghost(delta) && !self.editor.breadboard.rotate_ghost(delta) {
                if self.view_mode == crate::breadboard_ui::CircuitViewMode::Breadboard {
                    if let Err(e) = crate::editor::rotate_selected_on_breadboard(&mut self.doc, delta) {
                        self.editor_error = Some(e.to_string());
                    }
                } else if self.is_editor_active()
                    && let Err(e) = crate::editor::rotate_selected(&mut self.doc, delta)
                {
                    self.editor_error = Some(e.to_string());
                }
            }
        } else if del
            && (self.is_editor_active()
                || self.view_mode == crate::breadboard_ui::CircuitViewMode::Breadboard
                || !self.editor.breadboard.selected_jumpers.is_empty())
        {
            if let Err(e) = crate::editor::delete_breadboard_selection(&mut self.doc, &mut self.editor.breadboard) {
                self.editor_error = Some(e.to_string());
            }
        } else if dup
            && self.is_editor_active()
            && let Err(e) = crate::editor::duplicate_selected(&mut self.doc)
        {
            self.editor_error = Some(e.to_string());
        } else if wire_key {
            if self.view_mode == crate::breadboard_ui::CircuitViewMode::Breadboard {
                self.editor.cancel_tool();
                self.editor.breadboard.arm_jumper();
            } else if self.is_editor_active() {
                self.editor.arm_wire();
            }
        } else if label_key && self.is_editor_active() {
            self.editor.arm_label("");
        }
    }

    /// Transport shortcuts (#197): `Space` plays or pauses, `.` steps a
    /// paused simulation by one scope sample-grid step. Ignored while a
    /// text field has focus. The keys are consumed so a focused button does
    /// not also take `Space` as a click.
    fn handle_transport_shortcuts(&mut self, ctx: &egui::Context) {
        use crate::transport::{KeyPress, TransportAction, transport_action};

        let typing = ctx.egui_wants_keyboard_input();
        let action = ctx.input_mut(|i| {
            let mut action = None;
            for e in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = e
                {
                    let press = KeyPress {
                        key: *key,
                        modifiers: *modifiers,
                        repeat: *repeat,
                    };
                    if let Some(a) = transport_action(press, typing) {
                        action = Some((a, *key, *modifiers));
                        break;
                    }
                }
            }
            // Consume the press so a focused button does not also take
            // `Space` as a click.
            action.map(|(a, key, modifiers)| {
                i.consume_key(modifiers, key);
                a
            })
        });
        let snap = self.session.snapshot();
        match action {
            Some(TransportAction::TogglePlay) if snap.error.is_none() && !snap.booting => {
                self.toggle_play(&snap);
            }
            Some(TransportAction::Step) => self.step_once(&snap),
            _ => {}
        }
    }

    /// Step (#197): while paused, advance the simulation to the next scope
    /// sample-grid instant and show that instant (a pinned log entry is
    /// released so the views follow). While playing, Step does nothing.
    fn step_once(&mut self, snap: &Snapshot) {
        if snap.playing || snap.booting || snap.error.is_some() {
            return;
        }
        if self.pin.is_some() {
            self.console.clear_selection();
            self.pin = None;
        }
        self.session.send(Command::Step);
        self.log(Level::Info, Source::Ui, "Step", Some(snap.time));
    }

    /// Guard window close when the active document has unsaved changes.
    fn handle_close_guard(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && self.doc.is_dirty() && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending_discard = Some(PendingDiscard::Close);
        }
    }

    /// Keep the native window title in sync with the document name and dirty flag.
    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = if self.doc.is_dirty() {
            format!("Slabvolt — {}*", self.doc.title())
        } else {
            "Slabvolt".to_owned()
        };
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
    }

    /// Non-blocking inline confirmation bar when discarding unsaved changes.
    fn unsaved_changes_bar(&mut self, ui: &mut Ui) {
        let Some(action) = self.pending_discard.clone() else {
            return;
        };
        let pal = crate::theme::current(ui.ctx());
        egui::Frame::new()
            .fill(pal.panel_fill)
            .stroke(egui::Stroke::new(1.0, pal.warn))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Unsaved changes in {}", self.doc.title()))
                            .strong()
                            .color(pal.warn),
                    );
                    if ui.button("Save").clicked() {
                        let ctx = ui.ctx().clone();
                        self.pending_discard = None;
                        if self.save_current(&ctx) {
                            self.run_pending_discard(action.clone(), &ctx);
                        } else {
                            self.save_then_continue = Some(action.clone());
                        }
                    }
                    if ui.button("Discard").clicked() {
                        let ctx = ui.ctx().clone();
                        self.pending_discard = None;
                        self.run_pending_discard(action.clone(), &ctx);
                    }
                    if ui.button("Cancel").clicked() {
                        self.pending_discard = None;
                    }
                });
            });
        ui.add_space(4.0);
    }

    /// Document file controls (New, Open, Recent, Save, Save As) and Undo/Redo.
    fn open_controls(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if ui
            .button("New")
            .on_hover_text(format!(
                "Create a new empty circuit ({})",
                crate::theme::shortcut_label("N")
            ))
            .clicked()
        {
            self.request_new();
        }
        let open_busy = self.open_rx.is_some();
        if ui
            .add_enabled(!open_busy, egui::Button::new("Open circuit..."))
            .on_hover_text(format!(
                "Run any .circuit.toml file, not just the bundled demos ({})",
                crate::theme::shortcut_label("O")
            ))
            .clicked()
        {
            self.request_open(&ctx);
        }
        if !self.open_prefs.recent.is_empty() {
            let mut chosen = None;
            ui.menu_button("Recent", |ui| {
                for path in &self.open_prefs.recent {
                    let name = std::path::Path::new(path)
                        .file_name()
                        .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
                    if ui.button(name).on_hover_text(path).clicked() {
                        chosen = Some(std::path::PathBuf::from(path));
                        ui.close();
                    }
                }
            });
            if let Some(path) = chosen {
                self.request_open_path(path);
            }
        }
        let mut chosen_example = None;
        let mut reopen_welcome = false;
        ui.menu_button("Examples", |ui| {
            for ex in crate::editor::EXAMPLES {
                let label = format!("{} [{}]", ex.title, ex.difficulty.label());
                if ui.button(label).on_hover_text(ex.summary).clicked() {
                    chosen_example = Some(ex);
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button("Welcome & quick start...")
                .on_hover_text("Open the 0.2 editor welcome and quick-start guide")
                .clicked()
            {
                reopen_welcome = true;
                ui.close();
            }
        });
        if let Some(ex) = chosen_example {
            self.request_open_example(ex);
        }
        if reopen_welcome {
            self.onboarding.reopen();
        }
        let save_busy = self.save_rx.is_some();
        let save_label = if self.doc.is_dirty() { "Save*" } else { "Save" };
        if ui
            .add_enabled(!save_busy, egui::Button::new(save_label))
            .on_hover_text(format!(
                "Save circuit in canonical .circuit.toml format ({})",
                crate::theme::shortcut_label("S")
            ))
            .clicked()
        {
            self.save_current(&ctx);
        }
        if ui
            .add_enabled(!save_busy, egui::Button::new("Save As..."))
            .on_hover_text(format!(
                "Save circuit to a new file ({})",
                crate::theme::shortcut_label("Shift+S")
            ))
            .clicked()
        {
            self.start_save_as(&ctx);
        }
        let undo_tip = self.doc.undo_label().map_or_else(
            || format!("Undo ({})", crate::theme::shortcut_label("Z")),
            |l| format!("Undo {l} ({})", crate::theme::shortcut_label("Z")),
        );
        if ui
            .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
            .on_hover_text(undo_tip)
            .clicked()
        {
            self.perform_undo();
        }
        let redo_tip = self.doc.redo_label().map_or_else(
            || format!("Redo ({})", crate::theme::shortcut_label("Y")),
            |l| format!("Redo {l} ({})", crate::theme::shortcut_label("Y")),
        );
        if ui
            .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
            .on_hover_text(redo_tip)
            .clicked()
        {
            self.perform_redo();
        }
        if ui
            .selectable_label(self.editor.palette_open, "Parts")
            .on_hover_text("Toggle the parts palette to place analog and logic parts")
            .clicked()
        {
            self.editor.palette_open = !self.editor.palette_open;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ui
            .selectable_label(self.file_history.open, "History")
            .on_hover_text("Show git commits and local save snapshots for this circuit")
            .clicked()
        {
            self.file_history.open = !self.file_history.open;
            if self.file_history.open {
                self.file_history.refresh(self.doc.path.as_deref());
            }
        }
        if ui
            .add_enabled(self.diff_pick_rx.is_none(), egui::Button::new("Diff..."))
            .on_hover_text("Compare the current schematic against another .circuit.toml file")
            .clicked()
        {
            self.start_diff_pick(&ctx);
        }
    }

    /// Save the preferences after `edit`, logging a failure.
    fn save_prefs(&mut self, edit: impl FnOnce(&mut crate::prefs::AppPrefs)) {
        let mut prefs = crate::prefs::load();
        edit(&mut prefs);
        if let Err(err) = crate::prefs::save(&prefs) {
            eprintln!("Slabvolt preferences: {err}");
            self.log(
                Level::Error,
                Source::Ui,
                format!("Could not save preferences: {err}"),
                None,
            );
        }
    }

    fn startup_checkbox(&mut self, ui: &mut Ui, sim: Option<f64>) {
        if !crate::splash::ENABLED {
            return;
        }
        let mut show = self.show_startup_animation;
        if ui.checkbox(&mut show, "Show startup animation").changed() {
            self.apply_show_startup(show, sim);
            let shown = self.show_startup_animation;
            self.save_prefs(|p| p.show_startup_animation = shown);
        }
    }

    /// Theme and Layout pickers (saved; Classic is the default for both).
    fn appearance_controls(&mut self, ui: &mut Ui) {
        let (mut theme, mut layout) = (self.theme, self.layout);
        ComboBox::from_id_salt("of-theme")
            .selected_text(format!("Theme: {}", theme.label()))
            .show_ui(ui, |ui| {
                for t in ThemeKind::ALL {
                    ui.selectable_value(&mut theme, t, t.label());
                }
            });
        ComboBox::from_id_salt("of-layout")
            .selected_text(format!("Layout: {}", layout.label()))
            .show_ui(ui, |ui| {
                for l in Layout::ALL {
                    ui.selectable_value(&mut layout, l, l.label());
                }
            });
        // Schematic theme and symbol style (#144): separate from the chrome theme.
        let themes = slabvolt_circuit::schematic_theme::built_ins();
        let mut schematic_theme = self.schematic_theme.clone();
        let current_name = themes
            .iter()
            .find(|t| t.id == schematic_theme)
            .map_or("Slabvolt", |t| t.name.as_str());
        let mut symbol_style = self.symbol_style;
        ui.menu_button("Canvas", |ui| {
            ui.label(RichText::new("Schematic theme").weak());
            for t in &themes {
                let findings = slabvolt_circuit::schematic_theme::check(t);
                let text = if findings.is_empty() {
                    t.name.clone()
                } else {
                    format!("{} (low contrast)", t.name)
                };
                ui.selectable_value(&mut schematic_theme, t.id.clone(), text);
            }
            ui.separator();
            ui.label(RichText::new("Symbol style").weak());
            for s in crate::canvas_theme::SymbolStyle::ALL {
                ui.selectable_value(&mut symbol_style, s, s.label());
            }
        })
        .response
        .on_hover_text(format!(
            "Schematic theme: {current_name}. Symbols: {}",
            symbol_style.label()
        ));
        if (schematic_theme.as_str(), symbol_style) != (self.schematic_theme.as_str(), self.symbol_style) {
            self.schematic_theme = schematic_theme;
            self.symbol_style = symbol_style;
            let (schematic_theme, symbol_style) = (self.schematic_theme.clone(), self.symbol_style);
            self.save_prefs(|p| {
                p.appearance.schematic_theme = schematic_theme;
                p.appearance.symbol_style = symbol_style.name().to_owned();
            });
            crate::schematic::reset_fits(ui.ctx());
            ui.ctx().request_repaint();
        }
        if (theme, layout) != (self.theme, self.layout) {
            if theme != self.theme {
                self.log(Level::Info, Source::Ui, format!("Theme set to {}", theme.label()), None);
            }
            if layout != self.layout {
                self.log(
                    Level::Info,
                    Source::Ui,
                    format!("Layout set to {}", layout.label()),
                    None,
                );
            }
            self.theme = theme;
            self.layout = layout;
            let (schematic_theme, symbol_style) = (self.schematic_theme.clone(), self.symbol_style);
            self.save_prefs(|p| {
                p.appearance.theme = theme.name().to_owned();
                p.appearance.layout = layout.name().to_owned();
                p.appearance.schematic_theme = schematic_theme;
                p.appearance.symbol_style = symbol_style.name().to_owned();
            });
            ui.ctx().request_repaint();
        }
    }

    /// Play/Pause, Reset, the clock and the speed slider. The clock follows
    /// the pinned view; Play, Reset and Speed stay live.
    fn transport(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        let accent = crate::theme::current(ui.ctx()).data;
        ui.horizontal(|ui| {
            let action = if snap.booting {
                "Booting"
            } else if snap.playing {
                "Pause"
            } else {
                "Play"
            };
            let play = egui::Button::new(RichText::new(action).strong().color(crate::theme::ON_ACCENT_INK))
                .fill(accent)
                .min_size(vec2(86.0, 32.0));
            let can_play = snap.error.is_none() && !snap.booting;
            if ui
                .add_enabled(can_play, play)
                .on_hover_text("Play or pause the simulation (Space)")
                .clicked()
            {
                self.toggle_play(snap);
            }
            let can_step = can_play && !snap.playing;
            if ui
                .add_enabled(can_step, egui::Button::new("Step").min_size(vec2(64.0, 32.0)))
                .on_hover_text(
                    "Advance one step while paused: the next scope sample-grid instant, 50 µs on the default grid (.). Does nothing while playing.",
                )
                .on_disabled_hover_text("Step works while paused (.)")
                .clicked()
            {
                self.step_once(snap);
            }
            if ui
                .add(egui::Button::new("Reset").min_size(vec2(64.0, 32.0)))
                .on_hover_text("Restart the simulation from t = 0")
                .clicked()
            {
                self.restart();
                self.log(Level::Info, Source::Ui, "Reset", Some(snap.time));
            }
            ui.monospace(format!("{:.3} ms", view_snap.time * 1e3));
            ui.weak(format!("{} requested", trace::format_multiplier(snap.speed)));
            let rt = format!("{} realtime", trace::format_multiplier(snap.rt_factor));
            if snap.lagging {
                ui.colored_label(LED_RED, format!("{rt} (catching up)"));
            } else {
                ui.weak(rt);
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let mut speed = self.speed;
            let slider = Slider::new(&mut speed, live::MIN_SPEED..=live::MAX_SPEED)
                .logarithmic(true)
                .text("Speed")
                .custom_formatter(|n, _| trace::format_multiplier(n));
            let resp = ui.add(slider);
            if resp.changed() {
                self.apply_speed(speed, false, Some(snap.time));
            }
            if control_committed(&resp) {
                self.apply_speed(self.speed, true, Some(snap.time));
            }
        });
    }

    /// The pot slider; while a log entry is pinned it shows the pinned value
    /// and is disabled.
    fn pot_control(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        if !self.kind.has_pot() {
            return;
        }
        ui.add_space(8.0);
        let viewing = self.pin.is_some();
        let mut pot = if viewing { view_snap.pot } else { self.pot };
        let slider = Slider::new(&mut pot, 0.0..=1.0)
            .text("Potentiometer")
            .custom_formatter(|n, _| format!("{:.0}%", n * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0));
        let resp = ui.add_enabled(!viewing, slider);
        if !viewing {
            if resp.changed() {
                self.apply_pot(pot, false, Some(snap.time));
            }
            if control_committed(&resp) {
                self.apply_pot(self.pot, true, Some(snap.time));
            }
        }
    }

    fn set_supply_on(&mut self, on: bool, snap: &Snapshot) {
        self.apply_supply_on(on, Some(snap.time));
    }

    /// Vset, Rs and Ilim, laid out by the caller's `ui`. While a log entry
    /// is pinned they show the pinned values and are disabled.
    fn supply_sliders(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        let viewing = self.pin.is_some();
        let shown_supply = if viewing { view_snap.supply } else { self.supply };
        let mut v = shown_supply.volts;
        let resp = ui.add_enabled(
            !viewing,
            Slider::new(&mut v, 0.0..=5.0).text("Vset").suffix(" V").min_decimals(2),
        );
        if !viewing {
            if resp.changed() {
                self.apply_supply_volts(v, false, Some(snap.time));
            }
            if control_committed(&resp) {
                self.apply_supply_volts(self.supply.volts, true, Some(snap.time));
            }
        }
        #[cfg(test)]
        if let Some(s) = self.test_supply.take() {
            self.supply = s;
            self.session.send(Command::SetSupply(s));
            self.apply_supply_volts(s.volts, true, Some(snap.time));
        }
        let mut rs = shown_supply.series_r;
        let resp = ui.add_enabled(
            !viewing,
            Slider::new(&mut rs, 0.01..=10.0)
                .logarithmic(true)
                .text("Rs")
                .suffix(" Ω"),
        );
        if !viewing {
            if resp.changed() {
                self.apply_supply_rs(rs, false, Some(snap.time));
            }
            if control_committed(&resp) {
                self.apply_supply_rs(self.supply.series_r, true, Some(snap.time));
            }
        }
        let mut lim = shown_supply.current_limit * 1e3;
        let resp = ui.add_enabled(
            !viewing,
            Slider::new(&mut lim, ILIM_MIN_A * 1e3..=ILIM_MAX_A * 1e3)
                .logarithmic(true)
                .text("Ilim")
                .suffix(" mA"),
        );
        if !viewing {
            if resp.changed() {
                self.apply_supply_ilimit(lim / 1e3, false, Some(snap.time));
            }
            if control_committed(&resp) {
                self.apply_supply_ilimit(self.supply.current_limit, true, Some(snap.time));
            }
        }
    }

    /// Warnings and errors from the loaded circuit, latched for the status
    /// strip (so nothing pops in and out per frame), and logged as they
    /// appear and clear.
    fn status_messages(&self, snap: &Snapshot) -> Vec<Message> {
        let mut current = Vec::new();
        if let Some(warn) = supply::rating_warning(&snap.supply_status, &self.supply, &self.rail) {
            current.push(Message::warning(Source::Psu, warn));
        }
        // `booting` is the worker's placeholder while it builds the first sim, not an error.
        if let Some(error) = snap.error.as_ref().filter(|e| !snap.booting && e.as_str() != "booting") {
            current.push(Message::error(
                Source::Engine,
                format!("Simulation paused: {error}. Change a setting or press Reset to rebuild."),
            ));
        }
        if let Some(warn) = snap.scope_warning.as_ref() {
            current.push(Message::warning(Source::Meters, warn.clone()));
        }
        if let Some(e) = &self.open_error {
            current.push(Message::error(Source::Parts, e.clone()));
        }
        current
    }

    fn update_status(&mut self, snap: &Snapshot) {
        let current = self.status_messages(snap);
        // Only the selected demo's own snapshots speak: the first ones
        // after a switch still carry the previous demo's supply.
        if snap.kind == self.kind && !snap.booting {
            let changes = self.status.update(self.now, &current);
            for m in changes.appeared {
                let level = match m.level {
                    crate::status::Level::Error => Level::Error,
                    crate::status::Level::Warning => Level::Warn,
                };
                self.log(level, m.source, m.text, Some(snap.time));
            }
            for m in changes.cleared {
                self.log(Level::Debug, m.source, format!("Cleared: {}", m.text), Some(snap.time));
            }
            // A rebuilt run starts its event list again.
            if snap.stress_events.len() < self.stress_logged {
                self.stress_logged = 0;
            }
            for e in snap.stress_events.iter().skip(self.stress_logged) {
                let (level, source, text) = crate::stress::log_entry(e);
                self.log(level, source, text, Some(e.time));
            }
            self.stress_logged = snap.stress_events.len();
        }
    }

    fn bounce_controls(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        if !self.kind.has_button() {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let viewing = self.pin.is_some();
            let shown = if viewing { view_snap.bounce } else { self.bounce };
            let mut on = shown.enabled;
            let sw = self.switch_ref();
            if ui
                .add_enabled(!viewing, egui::Checkbox::new(&mut on, format!("{sw} bounce")))
                .changed()
            {
                self.bounce.enabled = on;
                self.session.send(Command::SetBounce(self.bounce));
                let text = if on {
                    format!("{sw} bounce on")
                } else {
                    format!("{sw} bounce off")
                };
                self.log(Level::Info, Source::Ui, text, Some(snap.time));
            }
            let mut seed = shown.seed;
            let resp = ui.add_enabled(!viewing, egui::DragValue::new(&mut seed).prefix("seed ").speed(1.0));
            if !viewing {
                if resp.changed() {
                    self.bounce.seed = seed;
                    self.session.send(Command::SetBounce(self.bounce));
                }
                if control_committed(&resp) {
                    self.log(
                        Level::Info,
                        Source::Ui,
                        format!("{sw} bounce seed set to {}", self.bounce.seed),
                        Some(snap.time),
                    );
                }
            }
            if self.kind.has_mcu() {
                ui.weak("seed 0 is the firmware bounce test train");
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn select_for_test(&mut self, kind: DemoKind) {
        self.select(kind);
    }

    #[cfg(test)]
    pub(crate) fn kind_for_test(&self) -> DemoKind {
        self.kind
    }

    #[cfg(test)]
    pub(crate) fn session_snapshot_time(&self) -> f64 {
        self.session.snapshot().time
    }

    #[cfg(test)]
    pub(crate) fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }

    #[cfg(test)]
    pub(crate) fn pin_latest_for_test(&mut self) {
        if let Some(id) = self.console.log.entries().last().map(|e| e.id) {
            self.console.select(id);
        }
    }

    #[cfg(test)]
    pub(crate) fn pinned_time_for_test(&self) -> Option<f64> {
        self.pin.as_ref().map(|(_, t, _)| *t)
    }

    #[cfg(test)]
    pub(crate) fn open_editor_for_test(&mut self) {
        self.editor.palette_open = true;
    }

    #[cfg(test)]
    pub(crate) fn inspect_open_for_test(&self) -> bool {
        self.inspect.is_open()
    }

    #[cfg(test)]
    pub(crate) fn editor_selection_for_test(&self) -> Vec<String> {
        self.doc.selection.refs.clone()
    }

    /// Click-to-inspect (#199): open, switch or close the part/net card from
    /// this frame's clicks, then paint it from the snapshot being drawn.
    fn update_inspect(&mut self, ui: &Ui, view_snap: &Snapshot, hit: &SchematicHit) {
        let editor = self.is_editor_active();
        let board = if editor {
            crate::wiring::Schematic::default()
        } else {
            let pos = self.kind.has_pot().then_some(view_snap.pot);
            boards::board(self.kind, pos)
        };
        crate::inspect_card::update_and_show(
            ui,
            &mut self.inspect,
            self.kind,
            &board,
            view_snap,
            self.pin.is_some(),
            editor,
            self.arm.is_some(),
            hit.probe.is_some(),
        );
    }

    /// A press on the schematic's button (live only), or a probe click for a
    /// meter (placed on the pinned layout while a log entry is selected).
    fn apply_hit(&mut self, hit: SchematicHit, snap: &Snapshot, view_snap: &Snapshot) {
        if self.pin.is_none() && self.kind.has_button() && hit.button != self.button {
            self.apply_button(hit.button, Some(snap.time));
        }
        if let Some(probe) = hit.probe {
            self.on_probe(probe, &view_snap.layout);
        }
    }

    /// Log a scope time/div or Hold change made through the scope's own
    /// controls this frame (`prev` is the pair before they drew).
    fn log_scope_changes(&mut self, prev: (f64, bool), snap: &Snapshot) {
        let (prev_div, prev_hold) = prev;
        if (self.time_div - prev_div).abs() > 1e-15 {
            self.log(
                Level::Info,
                Source::Meters,
                format!(
                    "Scope time/div set from {} to {}",
                    trace::format_time_div(prev_div),
                    trace::format_time_div(self.time_div)
                ),
                Some(snap.time),
            );
        }
        if self.scope_hold != prev_hold {
            let text = if self.scope_hold {
                "Scope hold on"
            } else {
                "Scope hold off"
            };
            self.log(Level::Info, Source::Meters, text, Some(snap.time));
        }
    }

    /// The status strip. While a log entry is pinned it follows the pinned
    /// snapshot, so a later live warning does not contradict the frozen PSU
    /// and schematic.
    fn status_strip(&mut self, ui: &mut Ui, view_snap: &Snapshot) {
        let clicked = if self.pin.is_some() {
            let mut shown = Vec::new();
            if let Some(warn) = supply::rating_warning(&view_snap.supply_status, &view_snap.supply, &self.rail) {
                shown.push(Message::warning(Source::Psu, warn));
            }
            if let Some(error) = view_snap
                .error
                .as_ref()
                .filter(|e| !view_snap.booting && e.as_str() != "booting")
            {
                shown.push(Message::error(
                    Source::Engine,
                    format!("Simulation paused: {error}. Change a setting or press Reset to rebuild."),
                ));
            }
            if let Some(warn) = view_snap.scope_warning.as_ref() {
                shown.push(Message::warning(Source::Meters, warn.clone()));
            }
            let mut strip = StatusLog::default();
            strip.update(0.0, &shown);
            crate::status::strip(ui, &strip)
        } else {
            crate::status::strip(ui, &self.status)
        };
        if clicked {
            self.console.open();
        }
    }

    /// UART and logic panels: live, or the pinned snapshot's bytes and
    /// traces while a log entry is selected.
    fn serial_and_logic(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot) {
        if self.pin.is_some() {
            let mut frozen = SerialMonitor::new();
            frozen.set_delivery(Delivery::Attached);
            frozen.set_baud(view_snap.uart_baud);
            for b in &view_snap.uart {
                frozen.push_rx(b.at, &[b.byte]);
            }
            self.palette_scroll_here(ui, crate::command_palette::Instrument::SerialConsole);
            self.serial_panel
                .show(ui, &mut frozen, "UART0", SimTime::from_secs_f64(view_snap.time));
            self.palette_scroll_here(ui, crate::command_palette::Instrument::LogicAnalyser);
            crate::digital_ui::show(ui, &view_snap.consoles, &view_snap.logic, view_snap.time);
        } else {
            let now = SimTime::from_secs_f64(snap.time);
            self.palette_scroll_here(ui, crate::command_palette::Instrument::SerialConsole);
            self.serial_panel.show(ui, &mut self.monitor, "UART0", now);
            self.palette_scroll_here(ui, crate::command_palette::Instrument::LogicAnalyser);
            crate::digital_ui::show(ui, &snap.consoles, &snap.logic, snap.time);
        }
    }

    /// The dashboard's bench PSU: big live readouts (the same numbers as
    /// the Classic PSU line), the current-limit dial, the output toggle and
    /// the Vset, Rs and Ilim sliders.
    fn psu_panel(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot, view_band: Option<profile::Readback>) {
        crate::kit::panel(ui, "Bench PSU control", |ui| {
            egui::ScrollArea::vertical()
                .id_salt("dash-psu-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| self.psu_body(ui, snap, view_snap, view_band));
        });
    }

    fn psu_body(&mut self, ui: &mut Ui, snap: &Snapshot, view_snap: &Snapshot, view_band: Option<profile::Readback>) {
        {
            let pal = crate::theme::current(ui.ctx());
            let shown = view_snap.supply_status;
            ui.horizontal(|ui| {
                crate::kit::big_readout(ui, &format!("{:.2}", shown.volts), "V", pal.data);
                ui.add_space(10.0);
                crate::kit::big_readout(ui, &format!("{:.2}", shown.display_amps() * 1e3), "mA", pal.data);
                ui.add_space(10.0);
                let mode = match shown.mode {
                    supply::SupplyMode::Off => Status::Idle,
                    supply::SupplyMode::Cv => Status::Ok,
                    // Current limiting: the load wants more than the limit.
                    supply::SupplyMode::Cc => Status::Warn,
                };
                crate::kit::status_pill(ui, mode, supply::mode_label(shown.mode));
            });
            // Always one line, so the panel does not grow when a profile is picked.
            let band = view_band
                .map(|b| format!("\u{b1} {:.3} V, \u{b1} {:.1} mA", b.volts_band, b.amps_band * 1e3))
                .unwrap_or_else(|| "ideal readout".to_owned());
            ui.weak(band);
            ui.add_space(6.0);
            // While a log entry is pinned the panel shows its values, read-only.
            let viewing = self.pin.is_some();
            let shown_supply = if viewing { view_snap.supply } else { self.supply };
            ui.horizontal(|ui| {
                let mut frac = dial_fraction(shown_supply.current_limit);
                let limit = format_limit(shown_supply.current_limit);
                let spec = SegDial {
                    size: 112.0,
                    text: &limit,
                    caption: "limit",
                    segments: DIAL_SEGMENTS,
                    ..SegDial::default()
                };
                let resp = ui
                    .add_enabled_ui(!viewing, |ui| {
                        crate::kit::seg_dial(ui, &mut frac, &spec)
                            .on_hover_text("Current limit: drag up or down, or scroll")
                    })
                    .inner;
                if !viewing {
                    if resp.changed() {
                        self.apply_supply_ilimit(dial_amps(frac), false, Some(snap.time));
                    }
                    if control_committed(&resp) {
                        self.apply_supply_ilimit(self.supply.current_limit, true, Some(snap.time));
                    }
                }
                // Load: the output current as a share of the limit (a reading).
                let load = load_fraction(shown.display_amps(), shown_supply.current_limit);
                let load_text = format!("{:.0}%", load * 100.0);
                let gauge = SegDial {
                    size: 112.0,
                    text: &load_text,
                    caption: "load",
                    colour: Some(if load >= 0.999 { pal.warn } else { pal.data_alt }),
                    ..SegDial::default()
                };
                crate::kit::seg_gauge(ui, load, &gauge).on_hover_text("Output current as a share of the limit");
            });
            ui.add_space(4.0);
            crate::kit::channel_card(ui, pal.data, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(pal.caps("Output")).monospace().strong());
                    let on = shown_supply.on;
                    let pill = ui
                        .add_enabled_ui(!viewing, |ui| {
                            crate::kit::on_off_pill(ui, on).on_hover_text("Switch the supply output")
                        })
                        .inner;
                    if !viewing && pill.clicked() {
                        self.set_supply_on(!on, snap);
                    }
                });
                // Settings and the delivered power (V x I of the readout).
                let rows = [
                    ("Set", format!("{:.2} V", shown_supply.volts)),
                    ("Limit", format_limit(shown_supply.current_limit)),
                    ("Rs", format!("{:.2} \u{3a9}", shown_supply.series_r)),
                    ("Pwr", format!("{:.1} mW", shown.volts * shown.display_amps() * 1e3)),
                ];
                crate::kit::kv_column(ui, "dash-psu-kv", &rows);
            });
            ui.add_space(4.0);
            self.supply_sliders(ui, snap, view_snap);
        }
    }

    /// The dashboard's BOM, from the current demo's circuit file and the
    /// bundled part library, with a tick box per line (this session only).
    fn bom_panel(&mut self, ui: &mut Ui) {
        let live_rev = self.is_editor_active().then_some(self.doc.revision);
        let stale = self.bom.as_ref().map(|b| (b.kind, b.doc_revision)) != Some((self.kind, live_rev));
        if stale {
            self.bom = Some(if let Some(rev) = live_rev {
                BomView::from_document(self.kind, &self.doc.file, rev)
            } else if self.kind == DemoKind::Open {
                BomView::opened(self.kind)
            } else {
                BomView::build(self.kind)
            });
        }
        let Some(bom) = self.bom.as_mut() else {
            return;
        };
        let copy = crate::kit::Panel::new("BOM / checklist")
            .action("Copy CSV")
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("dash-bom-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| bom.show(ui));
            })
            .action_clicked;
        if copy && !bom.csv.is_empty() {
            ui.ctx().copy_text(bom.csv.clone());
            let text = format!("Copied the {} BOM as CSV", self.kind.label());
            self.log(Level::Info, Source::Ui, text, None);
        }
    }

    /// The dashboard's parts library: the bundled parts by category, in an
    /// accordion that snaps open and shut. Read-only.
    fn parts_library(&mut self, ui: &mut Ui) {
        ui.label(crate::theme::title(ui, "Parts library"));
        ui.add_space(4.0);
        let used = used_parts(self.kind);
        let lib = self.parts.get_or_insert_with(|| PartsLibrary::build(&used));
        egui::ScrollArea::vertical()
            .id_salt("dash-parts-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| lib.show(ui, &used));
    }
}

/// A slider or drag-value gesture has finished: the pointer was released,
/// the field lost focus (typed values), Enter confirmed a typed value, or
/// a click changed it in one frame.
fn control_committed(resp: &egui::Response) -> bool {
    let enter = resp.has_focus() && resp.ctx.input(|i| i.key_pressed(egui::Key::Enter));
    resp.drag_stopped() || resp.lost_focus() || enter || (resp.changed() && !resp.dragged() && !resp.has_focus())
}

/// The current a schematic footer prints and its LED glows with: what the
/// LED draws now on the firmware demos (on the blink, the 2 ms display
/// average lagged each edge: 0.35 mA just after the LED came on at
/// 3.96 mA), the whole-period average on the 555 boards (their footer says
/// "avg"); the PWM dimmers' instant is already their average.
fn shown_ma(snap: &Snapshot) -> f64 {
    if snap.kind.file_bench() {
        snap.led_ma
    } else {
        snap.led_instant
    }
}

pub(crate) fn brightness(ma: f64) -> f32 {
    (ma / LED_FULL_MA).clamp(0.0, 1.0) as f32
}

/// The PSU line under the supply controls (Classic layout).
fn psu_readout(ui: &mut Ui, view_snap: &Snapshot, view_band: Option<profile::Readback>) {
    let shown_psu = view_snap.supply_status;
    ui.horizontal(|ui| {
        let band = view_band
            .map(|b| format!("  (\u{b1} {:.3} V, \u{b1} {:.1} mA)", b.volts_band, b.amps_band * 1e3))
            .unwrap_or_default();
        ui.monospace(format!(
            "PSU  {:.2} V  {:.2} mA  {}{band}",
            shown_psu.volts,
            shown_psu.display_amps() * 1e3,
            supply::mode_label(shown_psu.mode)
        ));
    });
}

/// Dashboard sizes (points).
/// Dashboard left nav rail entries (#144).
const NAV_ENTRIES: [&str; 5] = ["Parts", "Schematic", "Scope", "Meters", "Serial"];
const DASH_TOP_H: f32 = 36.0;
const DASH_LEFT_W: f32 = 230.0;
const DASH_RIGHT_MIN: f32 = 360.0;
const DASH_RIGHT_MAX: f32 = 500.0;
const DASH_GAP: f32 = 4.0;
/// The thin status bar under the status strip.
const DASH_FOOTER_H: f32 = 18.0;
const DASH_BOM_H: f32 = 250.0;
/// The bench PSU's fixed slot above the BOM.
const DASH_PSU_H: f32 = 340.0;
/// The scope plot height in the dashboard (the Classic page uses
/// [`SCOPE_H`]).
const DASH_SCOPE_H: f32 = 180.0;
/// The scope plot height on the Classic page.
const SCOPE_H: f32 = 242.0;

/// Dashboard panel rectangles of one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
struct DashRects {
    top: Rect,
    bottom: Rect,
    left: Rect,
    right: Rect,
    centre: Rect,
}

/// The bench PSU's current-limit range (A), shared by the Ilim slider and
/// the dial.
const ILIM_MIN_A: f64 = 1e-4;
const ILIM_MAX_A: f64 = 1.0;
/// Segments on the current-limit dial.
const DIAL_SEGMENTS: usize = 24;

/// Where `amps` sits on the dial, 0..=1 (logarithmic, like the slider).
fn dial_fraction(amps: f64) -> f64 {
    ((amps / ILIM_MIN_A).ln() / (ILIM_MAX_A / ILIM_MIN_A).ln()).clamp(0.0, 1.0)
}

/// The limit at dial position `frac` (A).
fn dial_amps(frac: f64) -> f64 {
    ILIM_MIN_A * (ILIM_MAX_A / ILIM_MIN_A).powf(frac.clamp(0.0, 1.0))
}

/// Segments lit on the dial for a limit of `amps`.
#[cfg(test)]
fn dial_lit(amps: f64) -> usize {
    crate::kit::lit_segments(dial_fraction(amps), DIAL_SEGMENTS)
}

/// Output current as a share of the limit, 0..=1 (0 with no limit).
fn load_fraction(amps: f64, limit: f64) -> f64 {
    if limit > 0.0 {
        (amps.abs() / limit).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The limit as the dial prints it.
fn format_limit(amps: f64) -> String {
    let ma = amps * 1e3;
    if amps >= 1.0 {
        format!("{amps:.2} A")
    } else if ma >= 10.0 {
        format!("{ma:.0} mA")
    } else if ma >= 1.0 {
        format!("{ma:.1} mA")
    } else {
        format!("{ma:.2} mA")
    }
}

/// The library part ids the demo's circuit file places.
fn used_parts(kind: DemoKind) -> std::collections::BTreeSet<String> {
    crate::session_sim::parsed(kind)
        .map(|f| f.components.iter().map(|c| c.part_id().to_owned()).collect())
        .unwrap_or_default()
}

impl BomView {
    /// The panel for an opened file: the bundled demos' costed parts do not
    /// cover its parts, so it points at the command that does.
    fn opened(kind: DemoKind) -> Self {
        Self {
            kind,
            doc_revision: None,
            rows: Vec::new(),
            ticked: Vec::new(),
            notes: vec![format!(
                "No BOM here for an opened circuit; run `slabvolt bom {}` for it.",
                crate::session_sim::source_path(kind)
            )],
            total: String::new(),
            csv: String::new(),
        }
    }
}

/// One BOM row as shown.
struct BomRow {
    references: String,
    mpn: String,
    quantity: u32,
    price: String,
}

/// The current demo's BOM for the dashboard.
struct BomView {
    kind: DemoKind,
    doc_revision: Option<u64>,
    rows: Vec<BomRow>,
    ticked: Vec<bool>,
    /// Parts left off, each naming its component (for example
    /// `R1: no generic.resistor variant has resistance = 1k (...)`).
    notes: Vec<String>,
    total: String,
    /// The BOM as CSV (slabvolt-bom's export), for the copy action.
    csv: String,
}

impl BomView {
    /// Build live from the editable `CircuitFile` and the editor's bundled parts catalog.
    fn from_document(kind: DemoKind, file: &slabvolt_circuit::CircuitFile, revision: u64) -> Self {
        let lib = match slabvolt_circuit::demos::parts() {
            Ok(p) => p,
            Err(e) => {
                return Self {
                    kind,
                    doc_revision: Some(revision),
                    rows: Vec::new(),
                    ticked: Vec::new(),
                    notes: vec![format!("Part library: {e}")],
                    total: String::new(),
                    csv: String::new(),
                };
            }
        };
        let (bom, errors) = slabvolt_circuit::bom::bom_lenient(file, &lib);
        let notes = errors.iter().map(ToString::to_string).collect();
        let csv = bom.to_csv();
        let priced = bom.lines.iter().filter(|l| l.unit_price_zar_cents.is_some()).count();
        let total = format!(
            "{} ({priced} of {} lines priced)",
            slabvolt_bom::Bom::format_zar(bom.total_zar_cents()),
            bom.lines.len()
        );
        let rows: Vec<BomRow> = bom
            .lines
            .into_iter()
            .map(|l| BomRow {
                references: l.references.join(", "),
                price: l
                    .unit_price_zar_cents
                    .map(|p| slabvolt_bom::Bom::format_zar(p * u64::from(l.quantity)))
                    .unwrap_or_else(|| "\u{2014}".to_owned()),
                mpn: l.mpn,
                quantity: l.quantity,
            })
            .collect();
        let ticked = vec![false; rows.len()];
        Self {
            kind,
            doc_revision: Some(revision),
            rows,
            ticked,
            notes,
            total,
            csv,
        }
    }

    /// Build from the demo's circuit file and the bundled part library.
    /// Bench instruments (the PSU) are not bought for the board.
    fn build(kind: DemoKind) -> Self {
        let mut view = Self {
            kind,
            doc_revision: None,
            rows: Vec::new(),
            ticked: Vec::new(),
            notes: Vec::new(),
            total: String::new(),
            csv: String::new(),
        };
        let file = match crate::session_sim::parsed(kind) {
            Ok(f) => f,
            Err(e) => {
                view.notes.push(format!("{}: {e}", kind.label()));
                return view;
            }
        };
        let lib = match slabvolt_circuit::demos::parts() {
            Ok(p) => p,
            Err(e) => {
                view.notes.push(format!("Part library: {e}"));
                return view;
            }
        };
        // The shared circuit adaptor (also `slabvolt bom`): bench gear such
        // as the PSU says `bom = false`; each component buys the variant
        // of its value, or is noted by reference when there is none.
        let (bom, errors) = slabvolt_circuit::bom::bom_lenient(file, &lib);
        view.notes.extend(errors.iter().map(ToString::to_string));
        view.csv = bom.to_csv();
        let priced = bom.lines.iter().filter(|l| l.unit_price_zar_cents.is_some()).count();
        view.total = format!(
            "{} ({priced} of {} lines priced)",
            slabvolt_bom::Bom::format_zar(bom.total_zar_cents()),
            bom.lines.len()
        );
        view.rows = bom
            .lines
            .into_iter()
            .map(|l| BomRow {
                references: l.references.join(", "),
                price: l
                    .unit_price_zar_cents
                    .map(|p| slabvolt_bom::Bom::format_zar(p * u64::from(l.quantity)))
                    .unwrap_or_else(|| "\u{2014}".to_owned()),
                mpn: l.mpn,
                quantity: l.quantity,
            })
            .collect();
        view.ticked = vec![false; view.rows.len()];
        view
    }

    fn show(&mut self, ui: &mut Ui) {
        let pal = crate::theme::current(ui.ctx());
        let headers = ["", "Qty", "Ref / MPN", "Price"];
        crate::kit::mono_table(ui, ("dash-bom", self.kind.label()), &headers, |ui| {
            for (row, ticked) in self.rows.iter().zip(self.ticked.iter_mut()) {
                let mark = if *ticked { "[X]" } else { "[ ]" };
                let mark = RichText::new(mark).monospace();
                // Ticked is status (ok), not decoration.
                let mark = if *ticked { mark.color(pal.ok) } else { mark };
                if ui
                    .add(egui::Label::new(mark).sense(Sense::click()))
                    .on_hover_text("Tick when you have this part")
                    .clicked()
                {
                    *ticked = !*ticked;
                }
                ui.monospace(format!("{}\u{d7}", row.quantity));
                ui.vertical(|ui| {
                    ui.monospace(&row.references);
                    ui.label(RichText::new(&row.mpn).monospace().small().weak());
                });
                ui.label(RichText::new(&row.price).monospace().color(pal.data));
                ui.end_row();
            }
        });
        if !self.total.is_empty() {
            ui.add_space(4.0);
            ui.monospace(format!("Total {}", self.total));
            ui.weak("Prices are a dated ZAR snapshot, not live.");
        }
        for note in &self.notes {
            ui.colored_label(pal.fail, note);
        }
    }
}

/// One part in the library list.
struct LibraryPart {
    id: String,
    name: String,
    category: String,
    verification: String,
}

/// The bundled parts, grouped by the first segment of their category.
struct PartsLibrary {
    groups: Vec<(String, Vec<LibraryPart>)>,
    open: std::collections::BTreeSet<String>,
    error: Option<String>,
}

impl PartsLibrary {
    /// Group the bundled parts; groups the current demo uses start open.
    fn build(used: &std::collections::BTreeSet<String>) -> Self {
        let mut groups: std::collections::BTreeMap<String, Vec<LibraryPart>> = std::collections::BTreeMap::new();
        let mut error = None;
        match slabvolt_circuit::demos::part_files() {
            Ok(parts) => {
                for p in parts {
                    let group = p.part.category.split('/').next().unwrap_or("other").to_owned();
                    groups.entry(group).or_default().push(LibraryPart {
                        id: p.part.id,
                        name: p.part.name,
                        category: p.part.category,
                        verification: p.part.verification,
                    });
                }
            }
            Err(e) => error = Some(format!("Part library: {e}")),
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        for (_, parts) in &mut groups {
            parts.sort_by(|a, b| a.name.cmp(&b.name));
        }
        let open = groups
            .iter()
            .filter(|(_, parts)| parts.iter().any(|p| used.contains(&p.id)))
            .map(|(g, _)| g.clone())
            .collect();
        Self { groups, open, error }
    }

    fn show(&mut self, ui: &mut Ui, used: &std::collections::BTreeSet<String>) {
        let pal = crate::theme::current(ui.ctx());
        if let Some(e) = &self.error {
            ui.colored_label(LED_RED, e);
        }
        for (group, parts) in &self.groups {
            let open = self.open.contains(group);
            let name = if pal.caps_titles {
                group.to_uppercase()
            } else {
                group.clone()
            };
            let text = format!("{} {name} ({})", crate::kit::fold_marker(open), parts.len());
            if crate::kit::accordion_row(ui, &text, true).clicked() {
                if open {
                    self.open.remove(group);
                } else {
                    self.open.insert(group.clone());
                }
            }
            if open {
                for p in parts {
                    let mark = if used.contains(&p.id) { "\u{25cf}" } else { " " };
                    crate::kit::accordion_row(ui, &format!("  {mark} {}", p.name), false).on_hover_text(format!(
                        "{}\n{}\nverification: {}{}",
                        p.id,
                        p.category,
                        p.verification,
                        if used.contains(&p.id) {
                            "\nused in this circuit"
                        } else {
                            ""
                        }
                    ));
                }
            }
        }
    }
}

/// The header's load current: what the load draws now (the ammeter's
/// number), named for the probed part. The PWM demos' only current is the
/// period average, and says so. Before, every demo printed the display
/// average, which on the blink is a 2 ms window: just after the LED came
/// on it read 0.35 mA while the LED drew 3.96 mA.
pub(crate) fn led_readout(snap: &Snapshot) -> String {
    let load = crate::session_sim::parsed(snap.kind).map_or("LED", crate::ne555::load_noun);
    if matches!(snap.kind, DemoKind::Dimmer | DemoKind::Fade) {
        format!("{load} {:.2} mA avg", snap.led_ma)
    } else {
        format!("{load} {:.2} mA", snap.led_instant)
    }
}

fn readouts(ui: &mut Ui, snap: &Snapshot) {
    ui.horizontal_wrapped(|ui| {
        ui.monospace(led_readout(snap));
        if let Some(v) = snap.wiper_v {
            ui.separator();
            ui.monospace(format!("wiper {v:.2} V"));
        }
        if let Some((mv, duty)) = snap.adc {
            ui.separator();
            ui.monospace(format!("ADC {mv} mV  duty {duty}"));
        }
        if let (Some(d), Some(f)) = (snap.pwm_duty, snap.pwm_freq) {
            ui.separator();
            ui.monospace(format!("PWM {d:.1}%  {f:.0} Hz"));
        }
        if let Some(v) = snap.button_v {
            ui.separator();
            ui.monospace(format!("GPIO9 {v:.2} V"));
        }
    });
}

pub(crate) fn schematic(
    ui: &mut Ui,
    kind: DemoKind,
    current: f64,
    glow: f32,
    pos: Option<f64>,
    snap: &Snapshot,
    meters: &MeterView<'_>,
) -> SchematicHit {
    let board = boards::board(kind, pos);
    match kind {
        DemoKind::Blink => blink::show_schematic(ui, &board, current, glow, snap.supply_status, meters),
        DemoKind::Dimmer | DemoKind::Fade => {
            adc_pwm::show_schematic(ui, &board, current, glow, pos, snap.supply_status, meters)
        }
        DemoKind::ButtonPoll | DemoKind::ButtonIrq => {
            button::show_schematic(ui, &board, current, glow, snap.button, snap.supply_status, meters)
        }
        // The 555 painter draws whatever the file lays out (no fixed ids).
        DemoKind::Ne555Astable
        | DemoKind::Ne555Monostable
        | DemoKind::Ne555Pwm
        | DemoKind::Clock555
        | DemoKind::Open => match crate::session_sim::parsed(kind) {
            Ok(file) => {
                let led = crate::ne555::LedState {
                    duty: snap.pwm_duty,
                    instant_ma: snap.led_instant,
                };
                crate::ne555::show(
                    ui,
                    file,
                    &board,
                    current,
                    glow,
                    led,
                    &snap.led_glow,
                    snap.button,
                    snap.supply_status,
                    meters,
                )
            }
            Err(e) => {
                ui.label(format!("{}: {e}", kind.label()));
                SchematicHit::default()
            }
        },
    }
}

/// Widget rectangles from [`scope_header`], used to test that labels do not overlap.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
struct ScopeHeaderRects {
    title: Rect,
    wiper: Option<Rect>,
    time_div: Rect,
    hold: Rect,
}

/// Scope caption, optional secondary readout, and time/div controls.
///
/// Controls are allocated from the right first so the title can only use the
/// leftover width (truncated if needed). Extra readouts such as the pot wiper
/// sit on a second row so they cannot collide with `time/div` when the panel
/// is one column of a 980x720 window.
fn scope_header(
    ui: &mut Ui,
    title: &str,
    wiper_v: Option<f64>,
    time_div: &mut f64,
    hold: &mut bool,
) -> ScopeHeaderRects {
    let mut title_rect = Rect::NOTHING;
    let mut time_div_rect = Rect::NOTHING;
    let mut hold_rect = Rect::NOTHING;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let hold_resp = ui
                .selectable_label(*hold, "Hold")
                .on_hover_text("Freeze the scope view for inspection");
            if hold_resp.clicked() {
                *hold = !*hold;
            }
            hold_rect = hold_resp.rect;
            let mut div = *time_div;
            ComboBox::from_id_salt("scope_time_div")
                .selected_text(trace::format_time_div(div))
                .show_ui(ui, |ui| {
                    for &d in TIME_DIVS {
                        ui.selectable_value(&mut div, d, trace::format_time_div(d));
                    }
                });
            *time_div = div;
            time_div_rect = ui.weak("time/div").rect;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_clip_rect(ui.max_rect());
                title_rect = ui.add(egui::Label::new(RichText::new(title).strong()).truncate()).rect;
            });
        });
    });
    let wiper = wiper_v.map(|v| {
        let mut rect = Rect::NOTHING;
        ui.horizontal(|ui| {
            rect = ui.monospace(format!("wiper {v:.2} V")).rect;
        });
        rect
    });
    ScopeHeaderRects {
        title: title_rect,
        wiper,
        time_div: time_div_rect,
        hold: hold_rect,
    }
}

/// The LED scope's vertical span and mA per division.
fn scope_scale(kind: DemoKind) -> (f64, f64, f64) {
    if matches!(kind, DemoKind::Blink) {
        (-4.0, 8.0, 2.0)
    } else {
        (0.0, 6.0, 1.0)
    }
}

/// A profile chooser: "Ideal" or one of `options`.
fn profile_combo<T: PartialEq + 'static>(
    ui: &mut Ui,
    salt: &str,
    label: &str,
    value: &mut Option<&'static T>,
    options: impl Iterator<Item = &'static T>,
    name: impl Fn(&'static T) -> &'static str,
) {
    ui.weak(label);
    let current = value.map_or("Ideal", &name);
    ComboBox::from_id_salt(salt).selected_text(current).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "Ideal");
        for p in options {
            ui.selectable_value(value, Some(p), name(p));
        }
    });
}

fn apply_time_div(session: &LiveSession, time_div: &mut f64, new: f64) {
    let new = trace::snap_time_div(new);
    if (new - *time_div).abs() < 1e-15 {
        return;
    }
    *time_div = new;
    session.send(Command::SetScopeWindow(trace::visible_window(new)));
}

/// Visible plot range ending at `time` (or starting at 0 if the span would go negative).
fn scope_window(time: f64, time_div: f64) -> (f64, f64) {
    let window = trace::visible_window(time_div);
    let start = (time - window).max(0.0);
    (start, start + window)
}

/// X-axis tick labels the scope paints for that window (5 divisions).
#[cfg(test)]
fn scope_axis_labels(time: f64, time_div: f64) -> Vec<String> {
    let (start, end) = scope_window(time, time_div);
    let span = (end - start).max(1e-12);
    (0..=5)
        .map(|i| {
            let t = start + span * f64::from(i) / 5.0;
            trace::format_axis_time(t, span).0
        })
        .collect()
}

fn instruments(
    ui: &mut Ui,
    snap: &Snapshot,
    kind: DemoKind,
    meters: &MeterView<'_>,
    time_div: &mut f64,
    scope_hold: &mut bool,
    held_scope: &mut Option<HeldScope>,
    session: &LiveSession,
) -> SchematicHit {
    let current = shown_ma(snap);
    let glow = brightness(current);
    let pos = kind.has_pot().then_some(snap.pot);
    let mut hit = SchematicHit {
        button: snap.button,
        probe: None,
        focused_pin: None,
    };
    if ui.available_width() >= 820.0 {
        ui.columns(2, |columns| {
            hit = schematic(&mut columns[0], kind, current, glow, pos, snap, meters);
            scope_panel(&mut columns[1], snap, kind, time_div, scope_hold, held_scope, session);
        });
    } else {
        hit = schematic(ui, kind, current, glow, pos, snap, meters);
        ui.add_space(12.0);
        scope_panel(ui, snap, kind, time_div, scope_hold, held_scope, session);
    }
    hit
}

fn scope_panel(
    ui: &mut Ui,
    snap: &Snapshot,
    kind: DemoKind,
    time_div: &mut f64,
    scope_hold: &mut bool,
    held_scope: &mut Option<HeldScope>,
    session: &LiveSession,
) {
    crate::kit::framed(ui, |ui| {
        scope_contents(ui, snap, kind, time_div, scope_hold, held_scope, session, SCOPE_H);
    });
}

/// The scope (or the circuit file's own instruments), without the panel;
/// each plot is `plot_h` points tall.
#[allow(clippy::too_many_arguments)]
fn scope_contents(
    ui: &mut Ui,
    snap: &Snapshot,
    kind: DemoKind,
    time_div: &mut f64,
    scope_hold: &mut bool,
    held_scope: &mut Option<HeldScope>,
    session: &LiveSession,
    plot_h: f32,
) {
    if kind.file_bench() {
        file_instruments(ui, snap, time_div, session, plot_h);
        return;
    }
    if kind.file_bench() {
        file_instruments(ui, snap, time_div, session, plot_h);
        return;
    }
    {
        let title = if matches!(kind, DemoKind::Dimmer | DemoKind::Fade) {
            "LED current (averaged)"
        } else {
            "LED current"
        };
        let mut hold = *scope_hold;
        let mut div = *time_div;
        scope_header(ui, title, snap.wiper_v, &mut div, &mut hold);
        if hold != *scope_hold {
            *scope_hold = hold;
            if hold {
                *held_scope = Some(HeldScope {
                    time: snap.time,
                    trace: snap.led_trace.clone(),
                });
            } else {
                *held_scope = None;
            }
        }
        if (div - *time_div).abs() > 1e-15 {
            apply_time_div(session, time_div, div);
        }

        let held = held_scope.as_ref();
        let time = held.map(|h| h.time).unwrap_or(snap.time);
        let trace_src: &[(f64, f64)] = held.map(|h| h.trace.as_slice()).unwrap_or(snap.led_trace.as_slice());
        let (start, end) = scope_window(time, *time_div);
        let (min_y, max_y, y_step) = scope_scale(kind);
        let zoom = scope(
            ui,
            ScopePlot {
                time,
                start,
                end,
                min_y,
                max_y,
                y_step,
                y_unit: "mA",
                x_caption: "Simulation time",
                height: plot_h,
            },
            trace_src.iter().copied(),
            0,
        );
        if zoom != 0 {
            apply_time_div(session, time_div, trace::step_time_div(*time_div, zoom));
        }
        let channels = [crate::scope_export::ScopeChannel {
            name: "LED current".to_owned(),
            unit: "current",
            scale: 1e-3,
            points: trace_src.to_vec(),
        }];
        crate::scope_export::export_row(ui, "scope", &channels, Some((start, end)));
    }
}

/// The circuit file's own scopes and multimeters (`[[instrument]]`), for
/// the demos without an ESP32-C3: one plot per scope probe, scaled to its
/// samples, and each meter's reading.
fn file_instruments(ui: &mut Ui, snap: &Snapshot, time_div: &mut f64, session: &LiveSession, plot_h: f32) {
    {
        let (start, end) = scope_window(snap.time, *time_div);
        let mut channel = 0;
        for (reference, chans) in &snap.file_scopes {
            for (name, pts) in chans {
                let channel_colour =
                    crate::canvas_theme::channel_override(ui.ctx(), channel, crate::theme::current(ui.ctx()).data);
                channel += 1;
                ui.label(
                    RichText::new(format!("{reference} \u{00b7} {name}"))
                        .strong()
                        .color(channel_colour.unwrap_or(ui.visuals().text_color())),
                );
                let (lo, hi) = pts
                    .iter()
                    .filter(|(t, _)| *t >= start)
                    .fold((0.0f64, 1.0f64), |(a, b), &(_, v)| (a.min(v), b.max(v)));
                let max_y = hi.ceil().max(1.0);
                let zoom = scope(
                    ui,
                    ScopePlot {
                        time: snap.time,
                        start,
                        end,
                        min_y: lo.floor().min(0.0),
                        max_y,
                        y_step: if max_y > 4.0 { 1.0 } else { 0.5 },
                        y_unit: "V",
                        x_caption: "Simulation time",
                        height: plot_h,
                    },
                    pts.iter().copied(),
                    channel - 1,
                );
                if zoom != 0 {
                    apply_time_div(session, time_div, trace::step_time_div(*time_div, zoom));
                }
            }
        }
        for (reference, probe, text) in &snap.file_meters {
            ui.monospace(format!("{reference} \u{00b7} {probe}: {text}"));
        }
        let mut channels = Vec::new();
        for (reference, chans) in &snap.file_scopes {
            for (name, pts) in chans {
                let unit = snap
                    .file_scope_units
                    .iter()
                    .find(|(r, _)| r == reference)
                    .and_then(|(_, us)| us.iter().find(|(n, _)| n == name))
                    .map_or("", |(_, u)| *u);
                channels.push(crate::scope_export::ScopeChannel {
                    name: format!("{reference} {name}"),
                    unit,
                    scale: 1.0,
                    points: pts.clone(),
                });
            }
        }
        if !channels.is_empty() {
            crate::scope_export::export_row(ui, "scope", &channels, Some((start, end)));
        }
    }
}

struct ScopePlot {
    time: f64,
    start: f64,
    end: f64,
    min_y: f64,
    max_y: f64,
    y_step: f64,
    y_unit: &'static str,
    x_caption: &'static str,
    /// Plot height (points).
    height: f32,
}

fn scope(ui: &mut Ui, cfg: ScopePlot, trace: impl Iterator<Item = (f64, f64)>, channel: usize) -> i32 {
    let ScopePlot {
        time,
        start,
        end,
        min_y,
        max_y,
        y_step,
        y_unit,
        x_caption,
        height,
    } = cfg;
    let (response, painter) = ui.allocate_painter(vec2(ui.available_width(), height), Sense::hover());
    let plot = Rect::from_min_max(
        response.rect.min + vec2(45.0, 12.0),
        response.rect.max - vec2(12.0, 42.0),
    );
    let span = (end - start).max(1e-12);
    let x = |seconds: f64| plot.left() + plot.width() * ((seconds - start) / span) as f32;
    let y = |val: f64| plot.bottom() - plot.height() * ((val - min_y) / (max_y - min_y)) as f32;
    let pal = crate::theme::current(ui.ctx());
    let grid = Stroke::new(
        1.0,
        crate::canvas_theme::grid(
            ui.ctx(),
            pal.grid.unwrap_or(ui.visuals().widgets.noninteractive.bg_stroke.color),
        ),
    );
    let muted = crate::canvas_theme::muted(ui.ctx(), ui.visuals().weak_text_color());
    crate::canvas_theme::paint_background(&painter, response.rect);
    let trace_colour = crate::canvas_theme::channel(ui.ctx(), channel, pal.data);
    let font = FontId::monospace(12.0);

    let mut tick = min_y;
    while tick <= max_y + 1e-9 {
        let y = y(tick);
        painter.hline(plot.x_range(), y, grid);
        painter.text(
            pos2(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            format!("{tick:.0} {y_unit}"),
            font.clone(),
            muted,
        );
        tick += y_step;
    }
    let x_ticks = 5;
    let mut axis_unit = "ms";
    for i in 0..=x_ticks {
        let t = start + span * f64::from(i) / f64::from(x_ticks);
        let x = x(t);
        let (label, unit) = trace::format_axis_time(t, span);
        axis_unit = unit;
        painter.vline(x, plot.y_range(), grid);
        painter.text(
            pos2(x, plot.bottom() + 10.0),
            Align2::CENTER_TOP,
            label,
            font.clone(),
            muted,
        );
    }
    painter.text(
        pos2(plot.center().x, response.rect.bottom()),
        Align2::CENTER_BOTTOM,
        format!("{x_caption} ({axis_unit})"),
        font,
        muted,
    );

    let points: Vec<Pos2> = trace
        .filter(|(t, _)| *t >= start - 1e-12 && *t <= end + 1e-12)
        .map(|(t, val)| pos2(x(t), y(val)))
        .collect();
    if let Some(&last) = points.last() {
        let scope = painter.with_clip_rect(plot.expand(2.0));
        if time >= start && time <= end {
            // The sweep line at "now" (data-coloured in the Cyber-brutalist theme).
            let sweep = if pal.scanlines {
                pal.data.gamma_multiply(0.6)
            } else {
                muted
            };
            scope.vline(x(time), plot.y_range(), Stroke::new(1.0, sweep));
        }
        if points.len() > 1 {
            scope.add(Shape::line(points, Stroke::new(2.0, trace_colour)));
        }
        scope.circle_filled(last, 3.0, trace_colour);
    }
    // Static CRT hint (Cyber-brutalist only; never animated).
    crate::kit::scanlines(&painter, plot, &pal);

    let mut zoom = 0;
    if response.hovered() {
        ui.input(|i| {
            for ev in &i.events {
                if let Event::MouseWheel { delta, .. } = ev {
                    if delta.y > 0.0 {
                        zoom = -1;
                    } else if delta.y < 0.0 {
                        zoom = 1;
                    }
                }
            }
        });
        // Stop the page ScrollArea from moving while zooming the plot.
        ui.input_mut(|i| {
            i.smooth_scroll_delta.y = 0.0;
        });
    }
    zoom
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use egui::Context;

    /// The console's Pause sim and the main Play/Pause share one path: it
    /// flips the worker's play state (seen in the next snapshots, which both
    /// buttons read) and logs Paused / Playing.
    #[test]
    fn toggling_play_pauses_and_resumes_the_simulation_and_logs_it() {
        let mut app = SlabvoltDemo::new();
        let wait = |app: &SlabvoltDemo, want: &dyn Fn(&Snapshot) -> bool| {
            let t0 = std::time::Instant::now();
            loop {
                let s = app.session.snapshot();
                if want(&s) {
                    return s;
                }
                assert!(
                    t0.elapsed().as_secs() < 20,
                    "timed out: kind {:?} booting {} playing {} error {:?}",
                    s.kind,
                    s.booting,
                    s.playing,
                    s.error
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let s = wait(&app, &|s| s.kind == DemoKind::Blink && !s.booting && s.playing);
        app.toggle_play(&s);
        let s = wait(&app, &|s| !s.playing);
        assert_eq!(
            app.console.log.entries().last().map(|e| e.text.as_str()),
            Some("Paused")
        );
        app.toggle_play(&s);
        wait(&app, &|s| s.playing);
        assert_eq!(
            app.console.log.entries().last().map(|e| e.text.as_str()),
            Some("Playing")
        );
    }
    /// Every piece of text painted in a frame.
    fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// One frame at `size`, returning the painted text.
    fn dash_frame(ctx: &Context, app: &mut SlabvoltDemo, t: &mut f64, size: egui::Vec2) -> Vec<String> {
        *t += 0.05;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(*t),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();
        painted_text(&out.shapes)
    }

    /// Classic is the default look, and the Classic layout draws the
    /// Classic page (the PSU line, no dashboard panels).
    #[test]
    fn a_new_demo_is_classic_and_draws_the_classic_page() {
        let mut app = SlabvoltDemo::new();
        assert_eq!((app.theme, app.layout), (ThemeKind::Classic, Layout::Classic));
        let ctx = Context::default();
        let mut t = 0.0;
        let mut text = Vec::new();
        for _ in 0..3 {
            text = dash_frame(&ctx, &mut app, &mut t, vec2(1600.0, 900.0));
        }
        assert_eq!(crate::theme::current(&ctx), crate::theme::Theme::classic());
        assert!(app.dash_rects.is_none());
        assert!(text.iter().any(|s| s.starts_with("PSU  ")), "no Classic PSU line");
        assert!(text.iter().any(|s| s == "Theme: Classic"), "no theme picker");
        assert!(!text.iter().any(|s| s == "PARTS LIBRARY" || s == "Parts library"));
    }

    /// The header lockup is the Cyber-brutalist theme's alone: its header has
    /// the art (no text label), Classic's dashboard header keeps the text.
    #[test]
    fn the_header_lockup_is_cyber_only() {
        let size = vec2(1600.0, 900.0);
        for (theme, lockup) in [(ThemeKind::CyberBrutalist, true), (ThemeKind::Classic, false)] {
            let mut app = SlabvoltDemo::new();
            app.theme = theme;
            app.layout = Layout::Dashboard;
            let ctx = Context::default();
            let mut t = 0.0;
            let mut text = Vec::new();
            for _ in 0..3 {
                text = dash_frame(&ctx, &mut app, &mut t, size);
            }
            assert_eq!(crate::brand::header_loaded(&ctx), lockup, "{theme:?}");
            assert_eq!(text.iter().any(|s| s == "SLABVOLT"), !lockup, "{theme:?} text label");
        }
        // The Classic page (no dashboard header) never loads it either.
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut t = 0.0;
        for _ in 0..3 {
            dash_frame(&ctx, &mut app, &mut t, size);
        }
        assert!(!crate::brand::header_loaded(&ctx));
    }

    /// Labels and the rectangle each one was painted at, for hitting a field.
    fn painted_labels(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), Rect::from_min_size(t.pos, t.galley.size())));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn primary_click(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Typing a new Vset and pressing Enter applies it (no click-away) and
    /// logs the commit once.
    #[test]
    fn typing_vset_and_pressing_enter_applies_the_value() {
        let mut app = SlabvoltDemo::new();
        assert_eq!((app.theme, app.layout), (ThemeKind::Classic, Layout::Classic));
        let ctx = Context::default();
        let size = vec2(1600.0, 900.0);
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| -> Vec<(String, Rect)> {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted_labels(&out.shapes)
        };

        let mut labels = Vec::new();
        for _ in 0..3 {
            labels = frame(&mut app, Vec::new());
        }
        let vset = labels
            .iter()
            .find(|(s, _)| s == "Vset")
            .unwrap_or_else(|| panic!("no Vset label in {labels:?}"))
            .1;
        let want = format!("{:.2}", app.supply.volts);
        let value_rect = labels
            .iter()
            .filter(|(s, _)| *s == want)
            .map(|(_, r)| *r)
            .min_by(|a, b| {
                a.center()
                    .distance(vset.center())
                    .partial_cmp(&b.center().distance(vset.center()))
                    .unwrap()
            })
            .unwrap_or_else(|| panic!("no {want:?} field near Vset in {labels:?}"));
        let pos = value_rect.center();

        frame(&mut app, vec![egui::Event::PointerMoved(pos), primary_click(pos, true)]);
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(pos), primary_click(pos, false)],
        );

        for ch in ['2', '.', '9', '0'] {
            frame(&mut app, vec![egui::Event::Text(ch.to_string())]);
        }
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![enter]);
        frame(&mut app, Vec::new());

        assert!(
            (app.supply.volts - 2.90).abs() < 5e-3,
            "Vset should apply on Enter, got {:.3} V",
            app.supply.volts
        );
        let logged: Vec<_> = app
            .console
            .log
            .entries()
            .filter(|e| e.level == Level::Info && e.text.contains("PSU set to"))
            .collect();
        assert_eq!(logged.len(), 1, "expected one Vset commit, got {logged:?}");
        assert_eq!(logged[0].level, Level::Info);
        assert_eq!(logged[0].source, Source::Psu);
        assert_eq!(logged[0].text, "PSU set to 2.90 V");
    }

    /// The dashboard's panels tile the window without overlapping, the
    /// schematic gets the most room, and nothing moves when a warning
    /// appears in the status strip or the log console opens over the page.
    #[test]
    fn the_dashboard_panels_tile_the_window_and_hold_still_when_a_warning_appears() {
        let mut app = SlabvoltDemo::new();
        app.theme = ThemeKind::CyberBrutalist;
        app.layout = Layout::Dashboard;
        let ctx = Context::default();
        let size = vec2(1920.0, 1080.0);
        let mut t = 0.0;
        let started = std::time::Instant::now();
        app.select(DemoKind::Ne555Astable);
        loop {
            dash_frame(&ctx, &mut app, &mut t, size);
            let s = app.session.snapshot();
            if s.kind == DemoKind::Ne555Astable && !s.booting && s.supply_status.volts > 4.5 {
                break;
            }
            assert!(started.elapsed().as_secs() < 30, "555 astable did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut text = Vec::new();
        for _ in 0..3 {
            text = dash_frame(&ctx, &mut app, &mut t, size);
        }
        assert_eq!(crate::theme::current(&ctx).kind, ThemeKind::CyberBrutalist);
        let before = app.dash_rects.expect("the dashboard was drawn");
        let all = [
            ("top", before.top),
            ("bottom", before.bottom),
            ("left", before.left),
            ("right", before.right),
            ("centre", before.centre),
        ];
        for (i, (na, a)) in all.iter().enumerate() {
            assert!(a.width() > 10.0 && a.height() > 10.0, "{na} is empty: {a:?}");
            assert!(
                a.max.x <= size.x + 0.5 && a.max.y <= size.y + 0.5,
                "{na} leaves the window: {a:?}"
            );
            for (nb, b) in &all[i + 1..] {
                let o = a.intersect(*b);
                assert!(o.width() <= 0.5 || o.height() <= 0.5, "{na} {a:?} overlaps {nb} {b:?}");
            }
        }
        assert!(before.centre.width() > before.right.width() && before.centre.width() > before.left.width());
        for title in [
            "PARTS LIBRARY",
            "SCHEMATIC",
            "WAVEFORM VIEWER",
            "BENCH PSU CONTROL",
            "BOM / CHECKLIST",
            "OUTPUT",
            "ON",
            "COPY CSV",
            "Theme: Cyber-brutalist",
            "Layout: Dashboard",
        ] {
            assert!(text.iter().any(|s| s == title), "no {title:?} in the dashboard");
        }
        assert!(!text.iter().any(|s| s.contains("Stefan")), "no user name");

        let mut set = app.session.snapshot().supply;
        set.volts = 2.90;
        app.test_supply = Some(set);
        while app.status.counts() == (0, 0) {
            dash_frame(&ctx, &mut app, &mut t, size);
            assert!(started.elapsed().as_secs() < 60, "no supply warning");
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = dash_frame(&ctx, &mut app, &mut t, size);
        assert!(
            text.iter().any(|s| s.contains("2.90")),
            "the warning shows in the strip"
        );
        assert_eq!(app.dash_rects, Some(before), "a warning moved a panel");
        app.console.open();
        dash_frame(&ctx, &mut app, &mut t, size);
        dash_frame(&ctx, &mut app, &mut t, size);
        assert_eq!(app.dash_rects, Some(before), "the console moved a panel");
    }

    /// The dashboard BOM has every board part once, from the circuit file,
    /// and leaves off the bench supply (an instrument, not a board part).
    #[test]
    fn the_dashboard_bom_lists_the_board_parts_but_not_the_bench_supply() {
        let parts = slabvolt_circuit::demos::part_files().unwrap();
        let instrument = |id: &str| {
            parts
                .iter()
                .find(|p| p.part.id == id)
                .is_some_and(|p| !p.in_bom() && p.part.category.starts_with("instrument/"))
        };
        for kind in crate::kind::PICKER {
            let bom = BomView::build(kind);
            let file = crate::session_sim::parsed(kind).unwrap();
            let refs: Vec<&str> = bom.rows.iter().flat_map(|r| r.references.split(", ")).collect();
            assert_eq!(
                bom.rows.iter().map(|r| r.quantity as usize).sum::<usize>(),
                refs.len(),
                "{kind:?}"
            );
            for c in &file.components {
                let r = c.reference();
                let listed = refs.iter().filter(|x| **x == r).count();
                let noted = bom.notes.iter().any(|n| n.starts_with(&format!("{r}:")));
                if instrument(c.part_id()) {
                    assert_eq!((listed, noted), (0, false), "{kind:?}: {r} is bench gear");
                } else {
                    assert!(
                        listed + usize::from(noted) == 1,
                        "{kind:?}: {r} listed {listed}, noted {noted}"
                    );
                }
            }
            assert!(!bom.rows.is_empty(), "{kind:?} has an empty BOM: {:?}", bom.notes);
        }
    }

    /// The parts library lists every bundled part once, grouped by
    /// category; the groups the demo uses start open.
    #[test]
    fn the_parts_library_lists_every_bundled_part_by_category() {
        let all = slabvolt_circuit::demos::part_files().unwrap();
        let used = used_parts(DemoKind::Blink);
        let lib = PartsLibrary::build(&used);
        assert!(lib.error.is_none());
        let listed: usize = lib.groups.iter().map(|(_, p)| p.len()).sum();
        assert_eq!(listed, all.len());
        let names: Vec<&str> = lib.groups.iter().map(|(g, _)| g.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
        for (g, parts) in &lib.groups {
            for p in parts {
                assert!(p.category.starts_with(g.as_str()), "{} in {g}", p.id);
            }
            assert_eq!(lib.open.contains(g), parts.iter().any(|p| used.contains(&p.id)), "{g}");
        }
        assert!(!lib.open.is_empty());
    }

    /// The current-limit dial uses the Ilim slider's range on the same
    /// logarithmic scale, so both show one setting.
    #[test]
    fn the_limit_dial_maps_the_slider_range_logarithmically() {
        assert_eq!(dial_fraction(ILIM_MIN_A), 0.0);
        assert_eq!(dial_fraction(ILIM_MAX_A), 1.0);
        assert!((dial_fraction(0.01) - 0.5).abs() < 1e-12, "10 mA is mid-scale");
        for a in [2e-4, 1.5e-3, 0.06, 0.5] {
            assert!((dial_amps(dial_fraction(a)) - a).abs() < a * 1e-12, "{a}");
        }
        assert_eq!(dial_lit(ILIM_MIN_A), 0);
        assert_eq!(dial_lit(ILIM_MAX_A), DIAL_SEGMENTS);
        assert_eq!(dial_lit(1.5), DIAL_SEGMENTS, "above the range is full scale");
        assert_eq!(dial_lit(1.1e-4), 1, "just above the minimum lights one");
        assert_eq!(format_limit(1.0), "1.00 A");
        assert_eq!(format_limit(0.06), "60 mA");
        assert_eq!(format_limit(0.0015), "1.5 mA");
        assert_eq!(format_limit(0.0002), "0.20 mA");
    }

    /// Time travel: frames take snapshots every interval and on warnings;
    /// selecting an entry pins the readouts to the snapshot linked to it
    /// while the simulation runs on underneath, and Esc goes back to live.
    #[test]
    fn selecting_an_entry_pins_the_view_to_its_snapshot_and_esc_returns_to_live() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted_text(&out.shapes)
        };
        let started = std::time::Instant::now();
        while app.snapshots.len() < 3 {
            frame(&mut app, Vec::new());
            assert!(started.elapsed().as_secs() < 30, "no snapshots taken");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.snapshots.used() > 0);

        // A warning is snapshotted (and linked) in the frame it is logged.
        let before = app.snapshots.latest().map(|s| s.id);
        app.log(Level::Warn, Source::Ui, "Marker for U1", None);
        let id = app.console.log.entries().last().map(|e| e.id).unwrap();
        frame(&mut app, Vec::new());
        let snap_id = app.console.log.get(id).and_then(|e| e.snapshot).expect("linked");
        assert!(Some(snap_id) > before, "the warning took a fresh snapshot");
        let stored = Arc::clone(&app.snapshots.get(snap_id).expect("kept").value);
        let at = app.snapshots.get(snap_id).unwrap().sim;
        assert!(!stored.snap.circuit.nodes.is_empty(), "node voltages kept for COD-13");
        let shown = stored.display_snap();
        assert!(
            !shown.led_trace.is_empty() || !shown.file_scopes.is_empty(),
            "scope traces are kept and can be materialised"
        );

        app.console.select(id);
        frame(&mut app, Vec::new());
        let (pin, _, frame_pinned) = app.pin.as_ref().expect("pinned");
        assert_eq!((pin.entry, pin.snap), (id, snap_id));
        assert!(Arc::ptr_eq(frame_pinned, &stored));

        // The simulation runs on; the view stays on the snapshot.
        while app.session.snapshot().time <= at + 0.01 {
            frame(&mut app, Vec::new());
            assert!(started.elapsed().as_secs() < 60, "simulation did not run on");
            std::thread::sleep(Duration::from_millis(5));
        }
        let banner = format!("Viewing t = {at:.6} s (entry #{})", id.0);
        // Pump frames until the overlay tessellates: at 1x the sim runs ahead
        // in one slice, so the old wait loop no longer supplies extra frames.
        let mut text = Vec::new();
        let mut seen = false;
        for _ in 0..20 {
            text = frame(&mut app, Vec::new());
            if text.iter().any(|s| s == &banner || s.contains(&banner)) {
                seen = true;
                break;
            }
        }
        assert!(seen, "no banner {banner:?} in {text:?}");
        let led = crate::demo::led_readout(&stored.snap);
        assert!(text.iter().any(|s| s == &led), "readout is not the snapshot's {led:?}");
        let psu = format!(
            "PSU  {:.2} V  {:.2} mA",
            stored.snap.supply_status.volts,
            stored.snap.supply_status.display_amps() * 1e3
        );
        assert!(
            text.iter().any(|s| s.starts_with(&psu)),
            "PSU is not the snapshot's {psu:?}"
        );

        // Dropping the snapshot from the ring must not yank a view the user
        // is already looking at (the pin holds its own copy).
        if app.snapshots.latest().map(|s| s.id) == Some(snap_id) {
            app.snapshots.push(app.now + 1.0, at + 1.0, Arc::clone(&stored));
        }
        app.snapshots.set_budget(1);
        assert!(
            app.snapshots.get(snap_id).is_none(),
            "the ring should have evicted the pinned snapshot"
        );
        let mut text = Vec::new();
        let mut seen = false;
        for _ in 0..20 {
            text = frame(&mut app, Vec::new());
            if text.iter().any(|s| s == &banner || s.contains(&banner)) {
                seen = true;
                break;
            }
        }
        assert!(app.pin.is_some(), "eviction must not clear a held pin");
        assert!(seen, "banner vanished after eviction; text={text:?}");
        assert!(text.iter().any(|s| s == &led), "readings changed after eviction");

        // Esc goes back to live.
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![esc]);
        let text = frame(&mut app, Vec::new());
        assert!(app.pin.is_none() && app.console.selected().is_none());
        assert!(!text.iter().any(|s| s.starts_with("Viewing t =")));
    }
    // A warning logged in the same frame as a setting change is linked
    // to the first snapshot taken after the sim applies that change, not
    // the still-old readings from the start of the frame.
    #[test]
    fn a_supply_warning_is_linked_to_the_snapshot_after_the_change_applies() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
        };
        let started = std::time::Instant::now();
        app.select(DemoKind::Ne555Astable);
        loop {
            frame(&mut app, Vec::new());
            let s = app.session.snapshot();
            if s.kind == DemoKind::Ne555Astable && !s.booting && s.supply_status.volts > 4.5 {
                break;
            }
            assert!(started.elapsed().as_secs() < 30, "555 astable did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = app.session.snapshot();
        assert!(
            (before.supply.volts - 5.0).abs() < 0.15,
            "expected a 5 V start, got {:.3} V",
            before.supply.volts
        );

        let mut set = before.supply;
        set.volts = 2.90;
        app.test_supply = Some(set);
        frame(&mut app, Vec::new());

        let warn = app
            .console
            .log
            .entries()
            .rev()
            .find(|e| e.level >= Level::Warn && e.text.contains("2.90"))
            .expect("the 2.90 V warning should have been logged");
        let id = warn.id;
        // The first frame still has the old worker snapshot; do not pin to 5 V.
        if let Some(snap_id) = app.console.log.get(id).and_then(|e| e.snapshot) {
            let stored = &app.snapshots.get(snap_id).expect("kept").value.snap;
            assert!(
                (stored.supply_status.volts - 5.0).abs() > 0.5,
                "warning was linked to the pre-change {:.3} V snapshot",
                stored.supply_status.volts
            );
        }

        while app.console.log.get(id).and_then(|e| e.snapshot).is_none() {
            frame(&mut app, Vec::new());
            assert!(
                started.elapsed().as_secs() < 40,
                "warning was never linked to a snapshot"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let snap_id = app.console.log.get(id).and_then(|e| e.snapshot).unwrap();
        let stored = &app.snapshots.get(snap_id).expect("kept").value.snap;
        assert!(
            (stored.supply_status.volts - 2.90).abs() < 0.25,
            "pinned PSU should be the applied 2.90 V, got {:.3} V (set {:.3} V)",
            stored.supply_status.volts,
            stored.supply.volts
        );
        assert!(
            (stored.supply.volts - 2.90).abs() < 0.05,
            "snapshot settings should be the applied set point, got {:.3} V",
            stored.supply.volts
        );
    }

    /// Record 40 snapshots through the demo's normal time-travel path,
    /// advancing a synchronous 555 simulation by a fixed amount each time.
    /// Returns the memory used with sharing and the memory full copies need.
    fn record_555_snapshot_history(speed: f64) -> (SlabvoltDemo, usize, usize, f64) {
        use crate::session_sim::{SessionSim, StartOptions};

        let mut app = SlabvoltDemo::new();
        app.session.send(Command::SetPlaying(false));
        app.kind = DemoKind::Ne555Astable;
        app.snapshots.clear();
        app.traces.clear();
        // 8 MB is the smallest setting; scale the measured span to 64 MB.
        let mut settings = app.console.log.settings();
        settings.snapshot_budget_mb = 8;
        app.console.log.set_settings(settings);
        let interval = f64::from(app.console.log.settings().snapshot_interval_ms) / 1e3;

        let mut sim = SessionSim::start(DemoKind::Ne555Astable, StartOptions::default()).expect("555 astable starts");
        // Fill the scope window before taking the first snapshot.
        const START: f64 = 0.15;
        sim.advance(START).expect("555 astable advances");
        let layout = sim.layout();
        const TARGET: usize = 40;
        let mut expected = Vec::with_capacity(TARGET);
        for i in 0..TARGET {
            if i > 0 {
                sim.advance(START + i as f64 * interval * speed)
                    .expect("555 astable advances");
            }
            let mut snap = Snapshot::empty(DemoKind::Ne555Astable, app.supply);
            snap.booting = false;
            snap.time = sim.time();
            snap.speed = speed;
            snap.led_trace = sim.trace();
            snap.file_scopes = sim.file_scope_traces();
            snap.layout = layout.clone();
            snap.circuit = sim.circuit_state(&layout);
            assert!(
                !snap.led_trace.is_empty() && !snap.file_scopes.is_empty(),
                "555 astable snapshot {i} has no scope traces"
            );
            expected.push((snap.led_trace.clone(), snap.file_scopes.clone()));
            app.now = i as f64 * interval;
            app.time_travel(&snap, None);
            assert_eq!(
                app.snapshots.len(),
                i + 1,
                "expected one snapshot at app time {}",
                app.now
            );
        }
        for (s, (led, scopes)) in app.snapshots.iter().zip(&expected) {
            let d = s.value.display_snap();
            assert_eq!(&d.led_trace, led, "LED trace changed at sim time {}", s.sim);
            assert_eq!(&d.file_scopes, scopes, "scope traces changed at sim time {}", s.sim);
        }

        let first = app.snapshots.iter().next().expect("some");
        let last = app.snapshots.latest().expect("some");
        let span = last.at - first.at;
        let compact = app.snapshots.used().max(1);
        let naive = app
            .snapshots
            .iter()
            .map(|s| {
                let d = s.value.display_snap();
                let pts = |n: usize| n * size_of::<(f64, f64)>();
                snapshots::Footprint::footprint(&s.value)
                    + pts(d.led_trace.len())
                    + d.file_scopes
                        .iter()
                        .map(|(_, ch)| ch.iter().map(|(_, t)| pts(t.len())).sum::<usize>())
                        .sum::<usize>()
            })
            .sum::<usize>()
            .max(1);
        (app, compact, naive, span)
    }

    /// Shared trace storage should stretch the 64 MB budget from about
    /// a minute (full copies) to several minutes on the 555 astable.
    #[test]
    fn snapshot_budget_holds_several_minutes_on_the_555_astable() {
        // Each scope keeps 120 ms. At 0.2x, the default 100 ms snapshot
        // interval advances 20 ms, so consecutive windows overlap by 100 ms.
        let (app, compact, naive, span) = record_555_snapshot_history(0.2);
        let minutes_at = |bytes: usize| (64.0 * 1024.0 * 1024.0 / bytes as f64) * span / 60.0;
        let before = minutes_at(naive);
        let after = minutes_at(compact);
        eprintln!(
            "555 astable snapshot history: {span:.2} s in {} snaps, compact {} KB vs naive {} KB; 64 MB holds ~{before:.2} min (full copies) vs ~{after:.2} min (shared traces)",
            app.snapshots.len(),
            compact / 1024,
            naive / 1024
        );
        assert!(
            after >= 3.0,
            "expected several minutes at 64 MB after sharing, got {after:.2} (was {before:.2})"
        );
        assert!(
            compact < naive,
            "compact {compact} should be less than naive full copies {naive}"
        );
    }

    /// At 1x, snapshots 100 ms apart keep only 20 ms of common scope data.
    /// Sharing must still store no more than one copy of the new samples
    /// plus the partial chunks, and every snapshot must round-trip.
    #[test]
    fn snapshot_traces_stay_shared_on_the_555_astable_at_realtime_speed() {
        let (_, compact, naive, _) = record_555_snapshot_history(1.0);
        assert!(
            compact < naive,
            "compact {compact} should be less than naive full copies {naive} at 1x"
        );
    }

    /// The drawing's whole painted extent, top-left corner included, lies
    /// inside its frame and inside the clip its shapes carry, and that clip
    /// starts no lower and no further right than the frame.
    fn assert_fits(what: &str, fit: &crate::schematic::FitRecord) {
        assert!(
            fit.drawn.min.x >= fit.frame.min.x - 0.5 && fit.drawn.min.y >= fit.frame.min.y - 0.5,
            "{what}: drawn {:?} starts outside its frame {:?}",
            fit.drawn,
            fit.frame
        );
        assert!(
            fit.clip.expand(0.5).contains_rect(fit.drawn),
            "{what}: drawn {:?} outside its clip {:?}",
            fit.drawn,
            fit.clip
        );
        assert!(
            fit.clip.min.y <= fit.frame.min.y + 0.5 && fit.clip.min.x <= fit.frame.min.x + 0.5,
            "{what}: clip {:?} cuts into frame {:?}",
            fit.clip,
            fit.frame
        );
    }

    /// Opening a demo after another (the app starts on blink; the clock's
    /// drawing is the widest and the PWM dimmer's reaches above its own
    /// origin) never reuses the previous drawing's fit: every demo's painted
    /// extent lies inside its frame, top included, on the full app page at a
    /// maximised window size.
    #[test]
    fn every_demo_fits_after_switching_from_another() {
        let (w, h) = (2184.0f32, 1261.0f32);
        for first in [DemoKind::Blink, DemoKind::Clock555] {
            let mut app = SlabvoltDemo::new();
            let ctx = Context::default();
            let run = |app: &mut SlabvoltDemo, n: usize| {
                let mut shapes = Vec::new();
                for _ in 0..n {
                    let raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(raw, |ui| {
                        egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
                    });
                    out.textures_delta.clear();
                    shapes = out.shapes;
                }
                shapes
            };
            app.select(first);
            run(&mut app, 4);
            for &kind in crate::kind::PICKER.iter().filter(|k| **k != first) {
                app.select(kind);
                let shapes = run(&mut app, 4);
                let what = format!("{first:?} then {kind:?}");
                let fit = crate::schematic::last_fit(&ctx).expect("a fitted schematic");
                assert_fits(&what, &fit);
                assert!(
                    shapes.iter().any(|c| c.clip_rect == fit.clip),
                    "{what}: no shape carries the schematic's clip"
                );
                assert!(
                    fit.content.is_positive() && fit.drawn.width() > 100.0,
                    "{what}: {fit:?}"
                );
            }
        }
    }

    /// The schematic draws from any snapshot, a failed run's included (the
    /// panels never depend on the simulation succeeding), and on every demo
    /// its whole painted extent fits inside its frame, at a typical panel
    /// width, a two-column one and a small one.
    #[test]
    fn schematics_draw_unclipped_when_the_simulation_failed() {
        for &kind in crate::kind::PICKER.iter() {
            let mut snap = Snapshot::empty(kind, crate::session_sim::file_supply(kind));
            snap.error = Some("invariant: kernel: analog: time step too small (Newton did not converge)".into());
            let view = MeterView {
                arm: None,
                pending_a: None,
                meters: &[],
                readings: &[],
                bench: BenchProfiles::default(),
                wires: None,
                dc: None,
                signal_flow: None,
            };
            for width in [980.0, 470.0, 320.0] {
                let ctx = Context::default();
                let mut height = 0.0;
                // The first frame measures the drawing; the next ones fit it.
                for _ in 0..3 {
                    let raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1200.0))),
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(raw, |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let top = ui.cursor().top();
                            let _ = schematic(ui, kind, 0.0, 1.0, kind.has_pot().then_some(0.5), &snap, &view);
                            height = ui.cursor().top() - top;
                        });
                    });
                    output.textures_delta.clear();
                    assert!(!output.shapes.is_empty(), "{kind:?}: nothing painted");
                }
                assert!(
                    height > 100.0,
                    "{kind:?} at {width}: the schematic took {height} points"
                );
                let fit = crate::schematic::last_fit(&ctx).expect("a fitted schematic");
                assert_fits(&format!("{kind:?} at {width}"), &fit);
                assert!(
                    fit.frame.expand(0.5).contains_rect(fit.drawn),
                    "{kind:?} at {width}: drawn {:?} outside its frame {:?}",
                    fit.drawn,
                    fit.frame
                );
                assert!(fit.drawn.right() <= width + 0.5, "{kind:?} at {width}: {:?}", fit.drawn);
            }
        }
    }
    /// While a log entry is selected, every sim-derived readout on the page
    /// stays on that snapshot: the clock, PSU set point, status strip and
    /// LED figures. Later live changes must not appear in the view.
    #[test]
    fn pinned_view_freezes_the_whole_circuit_display() {
        pinned_view_freezes_in(Layout::Classic);
    }

    /// The same freeze in the Dashboard layout (PSU panel, scope panel,
    /// transport and status strip all follow the pinned snapshot).
    #[test]
    fn dashboard_pinned_view_freezes_the_whole_circuit_display() {
        pinned_view_freezes_in(Layout::Dashboard);
    }

    fn pinned_view_freezes_in(layout: Layout) {
        let mut app = SlabvoltDemo::new();
        app.layout = layout;
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted_text(&out.shapes)
        };
        let started = std::time::Instant::now();
        app.select(DemoKind::Ne555Astable);
        loop {
            frame(&mut app, Vec::new());
            let s = app.session.snapshot();
            if s.kind == DemoKind::Ne555Astable && !s.booting && s.supply_status.volts > 4.5 {
                break;
            }
            assert!(started.elapsed().as_secs() < 30, "555 astable did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        while app.snapshots.len() < 2 {
            frame(&mut app, Vec::new());
            assert!(started.elapsed().as_secs() < 40, "no snapshots taken");
            std::thread::sleep(Duration::from_millis(5));
        }

        app.log(Level::Info, Source::Ui, "Pin marker", None);
        let id = app.console.log.entries().last().map(|e| e.id).unwrap();
        frame(&mut app, Vec::new());
        let snap_id = app.console.log.get(id).and_then(|e| e.snapshot).expect("linked");
        let stored = Arc::clone(&app.snapshots.get(snap_id).expect("kept").value);
        let pinned_t = stored.snap.time;
        let pinned_ms = format!("{:.3} ms", pinned_t * 1e3);
        let pinned_vset = format!("{:.2}", stored.snap.supply.volts);

        app.console.select(id);
        frame(&mut app, Vec::new());
        assert!(app.pin.is_some());

        let mut set = app.session.snapshot().supply;
        set.volts = 2.90;
        app.test_supply = Some(set);
        loop {
            frame(&mut app, Vec::new());
            let live = app.session.snapshot();
            if live.time > pinned_t + 0.05 && (live.supply.volts - 2.90).abs() < 0.05 {
                break;
            }
            assert!(started.elapsed().as_secs() < 50, "live supply did not reach 2.90 V");
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = frame(&mut app, Vec::new());
        let live = app.session.snapshot();
        let live_ms = format!("{:.3} ms", live.time * 1e3);
        assert_ne!(pinned_ms, live_ms, "need the live clock to have moved");
        assert!(
            text.iter().any(|s| s == &pinned_ms),
            "clock is not the snapshot's {pinned_ms:?} in {text:?}"
        );
        assert!(
            !text.iter().any(|s| s == &live_ms),
            "live clock {live_ms} leaked into the pinned view"
        );
        assert!(
            text.iter().any(|s| s.contains(&pinned_vset) && !s.contains("2.90")),
            "Vset should still show the pinned {pinned_vset} V"
        );
        assert!(
            !text
                .iter()
                .any(|s| s.contains("2.90 V") && s.contains("outside the rated")),
            "live PSU warning leaked into the status strip: {text:?}"
        );
        let led = crate::demo::led_readout(&stored.snap);
        assert!(
            text.iter().any(|s| s == &led),
            "LED readout is not the snapshot's {led:?}"
        );
    }

    /// The scope axis, now-cursor and trace window stay on the snapshot
    /// while pinned, even if Hold is latched with a later live buffer.
    #[test]
    fn pinned_view_freezes_scope_axis_to_the_snapshot() {
        pinned_scope_axis_freezes_in(Layout::Classic);
    }

    /// The same in the Dashboard layout's waveform viewer.
    #[test]
    fn dashboard_pinned_view_freezes_scope_axis_to_the_snapshot() {
        pinned_scope_axis_freezes_in(Layout::Dashboard);
    }

    fn pinned_scope_axis_freezes_in(layout: Layout) {
        let mut app = SlabvoltDemo::new();
        app.layout = layout;
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted_text(&out.shapes)
        };
        let started = std::time::Instant::now();
        while app.snapshots.len() < 2 {
            frame(&mut app, Vec::new());
            assert!(started.elapsed().as_secs() < 30, "no snapshots taken");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The finest time/div keeps the window to 50 µs, so live time clears
        // it after a sliver of sim time, however slowly the runner simulates.
        apply_time_div(&app.session, &mut app.time_div, TIME_DIVS[0]);
        app.log(Level::Info, Source::Ui, "Scope pin", None);
        let id = app.console.log.entries().last().map(|e| e.id).unwrap();
        frame(&mut app, Vec::new());
        let snap_id = app.console.log.get(id).and_then(|e| e.snapshot).expect("linked");
        let stored = Arc::clone(&app.snapshots.get(snap_id).expect("kept").value);
        let pinned_t = stored.display_snap().time;
        let time_div = app.time_div;
        let window = trace::visible_window(time_div);

        app.console.select(id);
        frame(&mut app, Vec::new());
        assert!(app.pin.is_some());

        // Each wait has its own budget, so a slow earlier phase on a busy CI
        // runner cannot starve this one.
        let waited = std::time::Instant::now();
        loop {
            frame(&mut app, Vec::new());
            if app.session.snapshot().time > pinned_t + 2.0 * window {
                break;
            }
            assert!(
                waited.elapsed().as_secs() < 60,
                "live time did not move past the snapshot window"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let live = app.session.snapshot();
        // A live Hold buffer must not win over the pinned snapshot.
        app.scope_hold = true;
        app.held_scope = Some(HeldScope {
            time: live.time,
            trace: live.led_trace.clone(),
        });
        let text = frame(&mut app, Vec::new());
        let pinned_labels = scope_axis_labels(pinned_t, time_div);
        let live_labels = scope_axis_labels(live.time, time_div);
        for label in &pinned_labels {
            assert!(
                text.iter().any(|s| s == label),
                "scope axis missing snapshot tick {label:?} (pinned t={pinned_t}); got {text:?}"
            );
        }
        let leaked: Vec<_> = live_labels
            .iter()
            .filter(|l| !pinned_labels.contains(l))
            .filter(|l| text.iter().any(|s| s == *l))
            .cloned()
            .collect();
        assert!(
            leaked.is_empty(),
            "live scope axis leaked into the pinned view: {leaked:?} (live t={}, labels {live_labels:?}) in {text:?}",
            live.time
        );
        let pinned_ms = format!("{:.3} ms", pinned_t * 1e3);
        let live_ms = format!("{:.3} ms", live.time * 1e3);
        assert_ne!(pinned_ms, live_ms, "need the live clock to have moved");
        assert!(
            text.iter().any(|s| s == &pinned_ms),
            "clock is not the snapshot's {pinned_ms:?}"
        );
        assert!(
            !text.iter().any(|s| s == &live_ms),
            "live clock {live_ms} leaked into the pinned view"
        );
    }

    /// Fail only when simulated time has stopped moving, not when a slow
    /// runner takes a long wall time to advance a little sim time.
    fn assert_sim_advancing(last_time: &mut f64, last_progress: &mut std::time::Instant, now: f64) {
        if now > *last_time {
            *last_time = now;
            *last_progress = std::time::Instant::now();
        }
        assert!(
            last_progress.elapsed().as_secs() < 60,
            "simulation stalled: live time has not advanced for 60 s (last t={last_time})"
        );
    }

    /// UART and logic panels are part of the circuit view: they must show
    /// the pinned moment, not keep scrolling with the live simulation.
    #[test]
    fn pinned_view_freezes_serial_output() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
            painted_text(&out.shapes)
        };
        app.select(DemoKind::Clock555);
        let mut last_time = app.session.snapshot().time;
        let mut last_progress = std::time::Instant::now();
        loop {
            frame(&mut app, Vec::new());
            let live = app.session.snapshot();
            if live.uart.len() >= 8 && app.snapshots.len() >= 2 {
                break;
            }
            // The greeting is printed after a 2 ms rail wait; two snapshots
            // are taken on egui time once the worker has finished booting.
            // Cap sim time so a running demo that never prints still fails.
            assert!(
                live.time < 2.0,
                "clock demo produced no UART within 2 s of sim time (uart {}, snapshots {})",
                live.uart.len(),
                app.snapshots.len()
            );
            assert_sim_advancing(&mut last_time, &mut last_progress, live.time);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.log(Level::Info, Source::Ui, "Serial pin", None);
        let id = app.console.log.entries().last().map(|e| e.id).unwrap();
        frame(&mut app, Vec::new());
        let snap_id = app.console.log.get(id).and_then(|e| e.snapshot).expect("linked");
        let stored = Arc::clone(&app.snapshots.get(snap_id).expect("kept").value);
        let pinned_uart: String = stored.snap.uart.iter().map(|b| b.byte as char).collect();
        let before = stored.snap.uart.len();
        // The firmware prints once per 100 ms gate of sim time, so judge the
        // wait in sim time: a loaded runner can simulate at 0.002x real time.
        // Fail only if simulated time itself stops advancing.
        let mut last_time = app.session.snapshot().time;
        let mut last_progress = std::time::Instant::now();
        loop {
            frame(&mut app, Vec::new());
            let live = app.session.snapshot();
            if live.uart.len() > before {
                break;
            }
            assert!(
                live.time - stored.snap.time < 0.5,
                "UART did not grow within 0.5 s of sim time past the snapshot"
            );
            assert_sim_advancing(&mut last_time, &mut last_progress, live.time);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.console.select(id);
        frame(&mut app, Vec::new());
        let live_uart: String = app.session.snapshot().uart.iter().map(|b| b.byte as char).collect();
        let new_suffix = live_uart
            .strip_prefix(&pinned_uart)
            .unwrap_or(&live_uart)
            .trim()
            .to_owned();
        assert!(
            !new_suffix.is_empty(),
            "need later UART text to look for, live={live_uart:?}"
        );
        let text = frame(&mut app, Vec::new());
        let joined = text.join("\n");
        assert!(
            !joined.contains(&new_suffix),
            "later UART leaked into the pinned serial view: {new_suffix:?} in {joined:?}"
        );
    }

    /// Switching demo drops the previous circuit's log (entries, selection,
    /// leftover footer, and entry-id counter) and starts with a Loaded line
    /// for the new demo.
    #[test]
    fn switching_demo_clears_the_console_for_the_new_circuit() {
        let mut app = SlabvoltDemo::new();
        app.log(Level::Info, Source::Ui, "old-demo-marker", None);
        let old_id = app.console.log.entries().last().map(|e| e.id).unwrap();
        assert!(old_id.0 >= 1, "the blink load line plus this marker");
        app.console.select(old_id);
        app.console.notice("stale footer from the previous demo");
        app.select(DemoKind::Ne555Astable);
        let entries: Vec<&str> = app.console.log.entries().map(|e| e.text.as_str()).collect();
        assert!(
            !entries.iter().any(|t| t.contains("old-demo-marker")),
            "previous demo entries remained: {entries:?}"
        );
        assert!(
            !entries.iter().any(|t| t.contains("ESP32-C3 LED blink")),
            "previous Loaded line remained: {entries:?}"
        );
        assert!(
            entries.iter().any(|t| t.contains("NE555 astable LED flasher")),
            "missing Loaded line for the new demo: {entries:?}"
        );
        assert!(app.console.selected().is_none(), "selection survived the switch");
        let first = app.console.log.entries().next().expect("new log");
        assert_eq!(
            first.id,
            crate::console::log::EntryId(0),
            "entry ids should start again"
        );
    }

    /// A pot drag (or typed values mid-edit) is sent to the sim as it
    /// changes, but the log records one Info line for the final value,
    /// naming the schematic part.
    #[test]
    fn committing_a_pot_drag_logs_one_info_entry_naming_the_part() {
        let mut app = SlabvoltDemo::new();
        app.select(DemoKind::Dimmer);
        app.apply_pot(0.21, false, Some(0.0));
        app.apply_pot(0.40, false, Some(0.0));
        assert!(
            app.console.log.entries().all(|e| !e.text.contains("pot set")),
            "mid-drag pot values were logged"
        );
        app.apply_pot(0.47, true, Some(0.1));
        let logged: Vec<_> = app
            .console
            .log
            .entries()
            .filter(|e| e.text.contains("pot set"))
            .collect();
        assert_eq!(logged.len(), 1, "expected one commit, got {logged:?}");
        assert_eq!(logged[0].level, Level::Info);
        assert_eq!(logged[0].source, Source::Ui);
        assert_eq!(logged[0].text, "RV1 pot set to 47 %");
    }

    /// Typed or dragged PSU set-point changes log once, at Info, when the
    /// gesture finishes — not once per intermediate value.
    #[test]
    fn committing_vset_logs_the_final_value_once() {
        let mut app = SlabvoltDemo::new();
        app.apply_supply_volts(2.0, false, Some(0.0));
        app.apply_supply_volts(2.9, false, Some(0.0));
        assert!(
            app.console.log.entries().all(|e| !e.text.contains("PSU set to")),
            "intermediate Vset values were logged"
        );
        app.apply_supply_volts(2.90, true, Some(0.1));
        let logged: Vec<_> = app
            .console
            .log
            .entries()
            .filter(|e| e.text.contains("PSU set to"))
            .collect();
        assert_eq!(logged.len(), 1, "expected one commit, got {logged:?}");
        assert_eq!(logged[0].level, Level::Info);
        assert_eq!(logged[0].source, Source::Psu);
        assert_eq!(logged[0].text, "PSU set to 2.90 V");
    }

    /// Speed, Rs, current limit, the supply switch, bounce and the
    /// schematic button each produce an Info log naming what changed.
    #[test]
    fn other_controls_log_an_info_entry_on_commit() {
        let mut app = SlabvoltDemo::new();
        app.select(DemoKind::Ne555Monostable);
        app.apply_speed(2.0, true, Some(0.0));
        app.apply_supply_rs(1.0, true, Some(0.0));
        app.apply_supply_ilimit(0.05, true, Some(0.0));
        app.apply_supply_on(false, Some(0.0));
        app.apply_button(true, Some(0.0));
        app.apply_button(false, Some(0.1));
        let texts: Vec<String> = app.console.log.entries().map(|e| e.text.clone()).collect();
        let info = |needle: &str| {
            let e = app
                .console
                .log
                .entries()
                .find(|e| e.text.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle:?} in {texts:?}"));
            assert_eq!(e.level, Level::Info, "{needle}");
            e.text.as_str()
        };
        assert_eq!(info("Speed set to"), "Speed set to 2.00×");
        assert_eq!(info("PSU Rs set to"), "PSU Rs set to 1.00 Ω");
        assert_eq!(info("PSU Ilim set to"), "PSU Ilim set to 50.0 mA");
        assert_eq!(info("Supply off"), "Supply off");
        assert_eq!(info("SW1 pressed"), "SW1 pressed");
        assert_eq!(info("SW1 released"), "SW1 released");
    }

    /// The Profiles row (meters, scope, PSU) and the other still-silent
    /// selectors each write one Info line naming the control and the
    /// previous and new values.
    #[test]
    fn profile_and_selector_changes_log_info_entries() {
        let mut app = SlabvoltDemo::new();
        let fluke = slabvolt_instruments::profile::multimeters()
            .find(|p| p.id == "fluke.87v")
            .expect("Fluke 87V");
        let scope = slabvolt_instruments::profile::scopes()
            .find(|p| p.id == "rigol.ds1054z")
            .expect("Rigol DS1054Z");
        let psu = slabvolt_instruments::profile::supplies()
            .find(|p| p.id == "rigol.dp832")
            .expect("Rigol DP832");

        app.apply_meter_profile(Some(fluke), Some(0.0));
        app.apply_meter_profile(Some(fluke), Some(0.0));
        app.apply_scope_profile(Some(scope), Some(0.0));
        app.apply_psu_profile(Some(psu), Some(0.0));
        app.apply_meter_profile(None, Some(0.1));
        app.apply_show_startup(false, Some(0.1));
        app.apply_show_startup(false, Some(0.1));
        app.apply_show_startup(true, Some(0.1));
        app.apply_scope_time_div(50e-3, Some(0.1));
        app.apply_scope_time_div(50e-3, Some(0.1));
        app.apply_scope_hold(true, Some(0.1));
        app.apply_scope_hold(true, Some(0.1));
        app.apply_scope_hold(false, Some(0.1));
        app.apply_meter_arm(Some(MeterKind::Volt), Some(0.1));
        app.apply_meter_arm(Some(MeterKind::Volt), Some(0.1));
        app.apply_meter_arm(None, Some(0.1));
        app.apply_meter_arm(Some(MeterKind::Amp), Some(0.1));

        let texts: Vec<String> = app.console.log.entries().map(|e| e.text.clone()).collect();
        let info = |needle: &str| {
            let matches: Vec<_> = app.console.log.entries().filter(|e| e.text.contains(needle)).collect();
            assert_eq!(
                matches.len(),
                1,
                "expected one Info line containing {needle:?}, got {matches:?} in {texts:?}"
            );
            assert_eq!(matches[0].level, Level::Info, "{needle}");
            matches[0]
        };
        let meter_lines: Vec<_> = app
            .console
            .log
            .entries()
            .filter(|e| e.text.contains("Meters profile"))
            .collect();
        assert_eq!(
            meter_lines.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            [
                "Meters profile set from Ideal to Fluke 87V",
                "Meters profile set from Fluke 87V to Ideal"
            ]
        );
        assert!(
            meter_lines
                .iter()
                .all(|e| e.level == Level::Info && e.source == Source::Meters)
        );
        let sc = info("Scope profile set from");
        assert_eq!(sc.source, Source::Meters);
        assert_eq!(sc.text, "Scope profile set from Ideal to Rigol DS1054Z");
        let psu_e = info("PSU profile set from");
        assert_eq!(psu_e.source, Source::Psu);
        assert_eq!(psu_e.text, "PSU profile set from Ideal to Rigol DP832");
        assert_eq!(info("Startup animation off").text, "Startup animation off");
        assert_eq!(info("Startup animation on").text, "Startup animation on");
        let td = info("Scope time/div set from");
        assert_eq!(td.source, Source::Meters);
        assert_eq!(
            td.text,
            format!(
                "Scope time/div set from {} to {}",
                trace::format_time_div(DEFAULT_TIME_DIV),
                trace::format_time_div(50e-3)
            )
        );
        assert_eq!(info("Scope hold on").text, "Scope hold on");
        assert_eq!(info("Scope hold off").text, "Scope hold off");
        assert_eq!(info("Voltmeter armed").text, "Voltmeter armed");
        assert_eq!(info("Voltmeter disarmed").text, "Voltmeter disarmed");
        let amp = info("Ammeter armed");
        assert_eq!(amp.source, Source::Meters);
        assert_eq!(amp.text, "Ammeter armed");
    }

    /// Open circuit through the app: a file that cannot be read is reported
    /// in the status strip and the running circuit carries on; a good file
    /// replaces it on the Classic look, with the file's name on the page.
    #[test]
    fn opening_a_file_replaces_the_circuit_and_a_bad_file_does_not() {
        use crate::open::tests::{Scratch, flasher, open_lock};
        let _g = open_lock();
        let dir = Scratch::new("app", true);
        let mut app = SlabvoltDemo::new();
        let (ctx, size, mut t) = (Context::default(), vec2(1600.0, 900.0), 0.0);
        let started = std::time::Instant::now();
        while {
            dash_frame(&ctx, &mut app, &mut t, size);
            let s = app.session.snapshot();
            !(s.kind == DemoKind::Blink && !s.booting && s.time > 0.0)
        } {
            assert!(started.elapsed().as_secs() < 30, "blink did not start");
            std::thread::sleep(Duration::from_millis(5));
        }

        app.open_file(&dir.write("bad.circuit.toml", "format = 1\n[[component\n"));
        for _ in 0..3 {
            dash_frame(&ctx, &mut app, &mut t, size);
        }
        assert_eq!(app.kind, DemoKind::Blink, "the running circuit carries on");
        assert!(app.open_error.as_ref().is_some_and(|e| e.contains("bad.circuit.toml")));
        assert_eq!(app.status.counts().1, 1, "the strip shows the error");

        app.open_file(&dir.write("my-flasher.circuit.toml", &flasher()));
        assert_eq!(app.kind, DemoKind::Open);
        assert!(app.open_error.is_none());
        loop {
            dash_frame(&ctx, &mut app, &mut t, size);
            let s = app.session.snapshot();
            if s.kind == DemoKind::Open && !s.booting && s.time > 0.05 {
                assert!(s.error.is_none(), "{:?}", s.error);
                break;
            }
            assert!(started.elapsed().as_secs() < 60, "the opened file did not run");
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = dash_frame(&ctx, &mut app, &mut t, size);
        assert!(
            text.iter().any(|s| s == "my-flasher.circuit.toml"),
            "the file's name heads the page"
        );
        assert_eq!((app.theme, app.layout), (ThemeKind::Classic, Layout::Classic));

        // Another file over the open one rebuilds on its own supply.
        let before = app.session.snapshot().generation;
        app.open_file(&dir.write("second.circuit.toml", &flasher()));
        loop {
            dash_frame(&ctx, &mut app, &mut t, size);
            let s = app.session.snapshot();
            if s.kind == DemoKind::Open && !s.booting && s.generation > before && s.time > 0.01 {
                break;
            }
            assert!(started.elapsed().as_secs() < 90, "the second file did not run");
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = dash_frame(&ctx, &mut app, &mut t, size);
        assert!(text.iter().any(|s| s == "second.circuit.toml"));
    }

    fn key_release(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// #197: Space toggles Play/Pause and the period key steps a paused
    /// simulation by one 50 µs sample-grid step; neither fires while a text
    /// field has focus.
    #[test]
    fn transport_shortcuts_toggle_play_and_step_unless_a_text_field_has_focus() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut t = 0.0;
        let mut frame = |app: &mut SlabvoltDemo, events: Vec<egui::Event>, text_field: bool| {
            t += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2184.0, 1261.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                if text_field {
                    let mut buf = String::new();
                    let r = ui.add(egui::TextEdit::singleline(&mut buf));
                    r.request_focus();
                }
                egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
            });
            out.textures_delta.clear();
        };
        let wait = |app: &mut SlabvoltDemo,
                    frame: &mut dyn FnMut(&mut SlabvoltDemo, Vec<egui::Event>, bool),
                    want: &dyn Fn(&Snapshot) -> bool| {
            let t0 = std::time::Instant::now();
            loop {
                frame(app, Vec::new(), false);
                let s = app.session.snapshot();
                if want(&s) {
                    return s;
                }
                assert!(
                    t0.elapsed().as_secs() < 30,
                    "timed out: playing {} time {}",
                    s.playing,
                    s.time
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut app, &mut frame, &|s| !s.booting);
        // Start from playing, then Space pauses, resumes, then pauses again.
        let s = app.session.snapshot();
        if !s.playing {
            app.toggle_play(&s);
        }
        wait(&mut app, &mut frame, &|s| s.playing);
        for want_playing in [false, true, false] {
            frame(&mut app, vec![key_event(egui::Key::Space)], false);
            frame(&mut app, vec![key_release(egui::Key::Space)], false);
            wait(&mut app, &mut frame, &|s| s.playing == want_playing);
        }

        // Period steps to the next 50 µs grid instant.
        let before = app.session.snapshot().time;
        frame(&mut app, vec![key_event(egui::Key::Period)], false);
        let stepped = wait(&mut app, &mut frame, &|s| s.time > before);
        assert!(!stepped.playing);
        assert!(
            stepped.time - before <= 50e-6 + 1e-9,
            "step advanced {} s",
            stepped.time - before
        );

        // Typing in a text field: Space and period do nothing.
        frame(&mut app, Vec::new(), true);
        frame(&mut app, vec![key_event(egui::Key::Space)], true);
        frame(&mut app, vec![key_event(egui::Key::Period)], true);
        std::thread::sleep(Duration::from_millis(100));
        frame(&mut app, Vec::new(), true);
        let after = app.session.snapshot();
        assert!(!after.playing, "Space toggled play while typing");
        assert!((after.time - stepped.time).abs() < 1e-12, "Step ran while typing");
    }
}

#[cfg(test)]
mod header_layout_tests {
    use super::*;
    use egui::Context;

    fn layout(width: f32, title: &str, wiper: Option<f64>) -> ScopeHeaderRects {
        let ctx = Context::default();
        let mut rects = ScopeHeaderRects {
            title: Rect::NOTHING,
            wiper: None,
            time_div: Rect::NOTHING,
            hold: Rect::NOTHING,
        };
        let mut time_div = DEFAULT_TIME_DIV;
        let mut hold = false;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 280.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                crate::kit::framed(ui, |ui| {
                    rects = scope_header(ui, title, wiper, &mut time_div, &mut hold);
                });
            });
        });
        output.textures_delta.clear();
        rects
    }

    fn assert_no_overlap(a: Rect, b: Rect, label: &str) {
        let hit = a.intersect(b);
        assert!(
            hit.width() <= 0.5 || hit.height() <= 0.5,
            "{label}: {a:?} overlaps {b:?} (intersection {hit:?})"
        );
    }

    #[test]
    fn dimmer_header_does_not_overlap_at_two_column_980() {
        // 980-wide window, 20 px margins, two instrument columns, plus panel padding.
        for width in [470.0, 420.0, 360.0, 300.0] {
            let r = layout(width, "LED current (averaged)", Some(1.65));
            assert!(r.time_div.is_positive(), "time/div missing at width {width}");
            let wiper = r.wiper.expect("wiper missing at width {width}");
            assert!(wiper.is_positive(), "wiper empty at width {width}");
            assert_no_overlap(wiper, r.time_div, &format!("wiper vs time/div at {width}"));
            assert_no_overlap(r.title, r.time_div, &format!("title vs time/div at {width}"));
            assert_no_overlap(r.title, r.hold, &format!("title vs Hold at {width}"));
            assert_no_overlap(wiper, r.hold, &format!("wiper vs Hold at {width}"));
        }
    }

    #[test]
    fn blink_and_button_headers_do_not_overlap() {
        for title in ["LED current", "LED current (averaged)"] {
            let r = layout(470.0, title, None);
            assert!(r.time_div.is_positive(), "{title}: time/div missing");
            assert!(r.wiper.is_none());
            assert_no_overlap(r.title, r.time_div, title);
            assert_no_overlap(r.title, r.hold, title);
        }
    }
}

#[cfg(test)]
mod readout_tests {
    use super::{DemoKind, led_readout, shown_ma};
    use crate::live::Snapshot;

    /// Just after the blink's LED comes on, the header and the footer show
    /// what it draws now, not the 2 ms display average (which read
    /// 0.35 mA against 3.96 mA); the PWM dimmers' average says so.
    #[test]
    fn the_header_shows_the_current_now_and_labels_an_average() {
        let mut s = Snapshot::empty(DemoKind::Blink, crate::session_sim::file_supply(DemoKind::Blink));
        s.led_instant = 3.96;
        s.led_ma = 0.35;
        assert_eq!(led_readout(&s), "LED 3.96 mA");
        assert_eq!(shown_ma(&s), 3.96);
        let mut d = Snapshot::empty(DemoKind::Dimmer, crate::session_sim::file_supply(DemoKind::Dimmer));
        d.led_ma = 2.5;
        d.led_instant = 2.5;
        assert_eq!(led_readout(&d), "LED 2.50 mA avg");
        let mut a = Snapshot::empty(
            DemoKind::Ne555Astable,
            crate::session_sim::file_supply(DemoKind::Ne555Astable),
        );
        a.led_instant = 9.4;
        a.led_ma = 4.1;
        assert_eq!(led_readout(&a), "LED 9.40 mA");
        assert_eq!(shown_ma(&a), 4.1, "the 555 footer is the period average");
    }

    #[test]
    fn opening_an_editor_example_loads_as_demo_and_forks_on_first_edit() {
        let mut app = super::SlabvoltDemo::new();
        let ex = crate::editor::example("zener-regulator").expect("zener-regulator example");
        app.request_open_example(ex);
        assert_eq!(app.kind, DemoKind::Open);
        assert!(app.doc.is_demo(), "example opens read-only until first edit");
        assert!(app.doc.path.is_none());
        assert!(!app.doc.is_dirty());
        assert!(app.editor.palette_open);

        let comp_ref = app.doc.file.components[0].reference.as_ref().to_owned();
        let orig = app.doc.file.components[0].at.unwrap_or([0.0, 0.0]);
        app.doc
            .apply(crate::editor::EditCommand::MoveItems {
                moves: vec![(comp_ref, [orig[0] + 4.0, orig[1]])],
                label_moves: Vec::new(),
                affected_waypoints: Vec::new(),
            })
            .expect("first edit forks example");
        assert!(!app.doc.is_demo());
        assert!(app.doc.path.is_none());
        assert!(app.doc.is_dirty());
    }

    #[test]
    fn onboarding_reopen_and_dismiss_render_cleanly() {
        let mut app = super::SlabvoltDemo::new();
        assert!(!app.onboarding.open, "tests start with onboarding closed");
        app.onboarding.reopen();
        assert!(app.onboarding.open);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let ctx = ui.ctx();
            let action = crate::editor::ui::show_onboarding(ctx, &mut app.onboarding);
            assert_eq!(action, crate::editor::OnboardingAction::None);
        });
        out.textures_delta.clear();
        app.onboarding.dismiss(true);
        assert!(!app.onboarding.open);
        assert!(app.onboarding.dismissed);
    }

    use super::*;
    use egui::Context;

    /// Every piece of text painted in a frame.
    fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }
    fn palette_frame(ctx: &Context, app: &mut SlabvoltDemo, events: Vec<egui::Event>) -> Vec<String> {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();
        painted_text(&out.shapes)
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn open_palette(ctx: &Context, app: &mut SlabvoltDemo) -> Vec<String> {
        palette_frame(ctx, app, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        palette_frame(ctx, app, Vec::new())
    }

    fn type_text(ctx: &Context, app: &mut SlabvoltDemo, text: &str) -> Vec<String> {
        palette_frame(ctx, app, vec![egui::Event::Text(text.to_owned())]);
        palette_frame(ctx, app, Vec::new())
    }

    #[test]
    fn ctrl_k_opens_the_palette_in_the_demo_view_and_escape_closes_it() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let text = palette_frame(&ctx, &mut app, Vec::new());
        assert!(!text.iter().any(|s| s.contains("UP/DOWN MOVE")));
        let text = open_palette(&ctx, &mut app);
        assert!(app.command_palette.open, "Ctrl+K opens the palette");
        assert!(text.iter().any(|s| s.contains("UP/DOWN MOVE")), "{text:?}");
        for header in ["COMPONENTS", "NETS", "INSTRUMENTS"] {
            assert!(text.iter().any(|s| s == header), "missing group {header}: {text:?}");
        }
        let groups = crate::command_palette::search(&app.command_palette_entries(), "");
        let kinds: Vec<_> = groups.iter().map(|g| g.kind).collect();
        assert_eq!(
            kinds,
            vec![
                crate::command_palette::PaletteKind::Component,
                crate::command_palette::PaletteKind::Net,
                crate::command_palette::PaletteKind::Instrument,
                crate::command_palette::PaletteKind::Circuit,
                crate::command_palette::PaletteKind::Command,
            ]
        );
        palette_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(!app.command_palette.open, "Esc closes the palette");
    }

    #[test]
    fn ctrl_k_opens_the_palette_in_the_editor_and_escape_keeps_the_selection() {
        let mut app = SlabvoltDemo::new();
        app.editor.palette_open = true;
        app.doc.selection.refs.push("R1".to_owned());
        let ctx = Context::default();
        open_palette(&ctx, &mut app);
        assert!(app.command_palette.open);
        palette_frame(&ctx, &mut app, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(!app.command_palette.open);
        assert_eq!(
            app.doc.selection.refs,
            vec!["R1".to_owned()],
            "Esc only closes the palette"
        );
    }

    #[test]
    fn ctrl_k_does_nothing_while_typing_in_a_text_field() {
        let mut app = SlabvoltDemo::new();
        app.editor.palette_open = true;
        let ctx = Context::default();
        palette_frame(&ctx, &mut app, Vec::new());
        palette_frame(&ctx, &mut app, Vec::new());
        // Click into the parts palette search field.
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();
        fn find(shape: &egui::Shape, hit: &mut Option<Pos2>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == "Search analog & logic..." => {
                    *hit = Some(t.pos + vec2(10.0, 6.0));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| find(s, hit)),
                _ => {}
            }
        }
        let mut hit = None;
        out.shapes.iter().for_each(|c| find(&c.shape, &mut hit));
        let pos = hit.expect("parts palette search field");
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        palette_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos), click(true)]);
        palette_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos), click(false)]);
        palette_frame(&ctx, &mut app, Vec::new());
        assert!(ctx.text_edit_focused(), "the search field has focus");
        palette_frame(&ctx, &mut app, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        assert!(!app.command_palette.open, "Ctrl+K must not open while typing");
        // Plain W typed into the field does not arm the wire tool.
        palette_frame(&ctx, &mut app, vec![egui::Event::Text("k".to_owned())]);
        assert!(!app.command_palette.open);
    }

    #[test]
    fn typing_a_reference_lists_it_first_and_enter_selects_and_reveals_it() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        open_palette(&ctx, &mut app);
        let text = type_text(&ctx, &mut app, "R1");
        assert!(text.iter().any(|s| s == "R1"), "{text:?}");
        let groups = crate::command_palette::search(&app.command_palette_entries(), "R1");
        let first = &groups[0].items[0].entry;
        assert_eq!(first.title, "R1");
        palette_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(!app.command_palette.open, "Enter closes the palette");
        assert_eq!(app.doc.selection.refs, vec!["R1".to_owned()]);
        assert!(app.is_editor_active(), "the editable canvas shows the selection");
        palette_frame(&ctx, &mut app, Vec::new());
        assert!(app.editor.reveal.is_none(), "the canvas consumed the reveal");
    }

    #[test]
    fn choosing_a_net_selects_it() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        open_palette(&ctx, &mut app);
        type_text(&ctx, &mut app, "led_a");
        palette_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(app.doc.selection.nets, vec!["led_a".to_owned()]);
    }

    #[test]
    fn arrows_move_through_results_and_commands_show_their_shortcuts() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let text = open_palette(&ctx, &mut app);
        for shortcut in ["Ctrl+Z", "Ctrl+S", "Shift+R"] {
            assert!(text.iter().any(|s| s == shortcut), "missing shortcut {shortcut}");
        }
        assert_eq!(app.command_palette.selected, 0);
        palette_frame(&ctx, &mut app, vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)]);
        assert_eq!(app.command_palette.selected, 1);
        palette_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
        palette_frame(&ctx, &mut app, vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
        assert_eq!(app.command_palette.selected, 0);
    }

    #[test]
    fn choosing_a_command_runs_it() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        open_palette(&ctx, &mut app);
        type_text(&ctx, &mut app, "about slabvolt");
        palette_frame(&ctx, &mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert!(app.about_open, "the About command opens the About dialog");
    }

    #[test]
    fn the_palette_is_announced_to_screen_readers() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        ctx.enable_accesskit();
        open_palette(&ctx, &mut app);
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();
        let update = out.platform_output.accesskit_update.expect("accesskit update");
        let labels: Vec<String> = update
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().map(str::to_owned).or_else(|| n.value().map(str::to_owned)))
            .collect();
        assert!(
            labels.iter().any(|l| l.starts_with("Command and part search")),
            "search field label missing: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.starts_with("COMMANDS ")),
            "rows missing: {labels:?}"
        );
    }
    #[test]
    fn operating_envelope_opens_via_palette_renders_and_jumps_settings() {
        let mut app = SlabvoltDemo::new();
        assert!(!app.envelope.open);

        let ctx = egui::Context::default();
        app.run_palette_action(
            crate::command_palette::PaletteAction::Command(crate::command_palette::AppCommand::OperatingEnvelope),
            &ctx,
        );
        assert!(app.envelope.open);

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();

        app.apply_envelope_jump(
            crate::envelope::JumpTarget {
                x_knob: crate::envelope::Knob::SupplyVolts,
                x_value: 3.45,
                y_knob: crate::envelope::Knob::SupplyCurrentLimit,
                y_value: 0.125,
            },
            Some(0.0),
        );
        assert!((app.supply.volts - 3.45).abs() < 1e-9);
        assert!((app.supply.current_limit - 0.125).abs() < 1e-9);
    }
}
