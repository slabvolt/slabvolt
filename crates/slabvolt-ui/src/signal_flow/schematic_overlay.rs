//! G1: Schematic logic-level colouring, slow-mode pulse-and-fade, and
//! automatic summarised mode above the on-screen frequency threshold (#74).
//!
//! Off by default: when the user has not enabled Signal flow, nothing in
//! this module paints and schematic snapshots match today byte-for-byte.
//! Because wires are ideal nodes, any transition pulse is explicitly
//! labelled as a visual metaphor rather than simulated propagation delay.

use std::collections::HashMap;

use egui::{Color32, CornerRadius, FontId, Id, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2};
use slabvolt_circuit::CircuitFile;
use slabvolt_soc_esp32c3::{VIH_FRACTION, VIL_FRACTION};

use crate::kind::DemoKind;
use crate::live::Snapshot;
use crate::theme::{self, AMBER, BRAND_ORANGE, CHALK, CHALK_DIM, CYAN, DIFF_ADDED, RULE, TEAL};
use crate::wiring::{Point, Schematic};

/// Default on-screen frequency threshold above which nets switch to
/// summarised mode (Hz on screen, after playback speed is applied).
#[cfg(test)]
pub const DEFAULT_THRESHOLD_HZ: f64 = 30.0;
/// Duration (in wall-frame seconds) of the slow-mode pulse-and-fade on a
/// changed net.
const PULSE_FADE_S: f32 = 0.35;
/// Exponential smoothing time constant (seconds) for fast-mode activity
/// brightness, keeping luminance changes well under WCAG 2.1 SC 2.3.1.
const FAST_SMOOTH_S: f32 = 0.25;
/// Minimum wall-clock interval (seconds) between two pulse triggers on the
/// same net so slow-mode pulses can never exceed 3 flashes per second.
const PULSE_COOLDOWN_S: f32 = 0.40;
/// Pointer hover distance for clicking/hovering a wire to focus its pin.
const HIT_PX: f32 = 7.0;

/// Manual or automatic display mode for the G1 schematic overlay.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SignalFlowMode {
    /// Automatically switch to summarised above `threshold_hz` on screen.
    #[default]
    Auto,
    /// Prefer live logic-level colouring (still smoothed if > threshold).
    LiveLevels,
    /// Always show static summarised badges and smoothed brightness.
    Summarised,
}

impl SignalFlowMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::LiveLevels, Self::Summarised];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::LiveLevels => "Live levels",
            Self::Summarised => "Summarised",
        }
    }
}

/// Classified digital logic level of a net.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogicLevel {
    High,
    Low,
    HighZ,
    Unknown,
}

impl LogicLevel {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::High => "HIGH",
            Self::Low => "LOW",
            Self::HighZ => "Hi-Z",
            Self::Unknown => "Unknown",
        }
    }
}

/// Per-net electrical summary used by the G1 overlay.
#[derive(Clone, Debug)]
pub(crate) struct NetFlowInfo {
    pub volts: Option<f64>,
    pub level: LogicLevel,
    /// Associated ESP32-C3 GPIO pin number, if this net connects to one.
    pub gpio_pin: Option<u8>,
    /// Signal frequency in simulation-time Hz, if known (e.g. PWM).
    pub signal_hz: Option<f64>,
    /// Duty cycle in 0..=1, if known (e.g. PWM).
    pub duty: Option<f64>,
}

/// Snapshot-derived data for the G1 schematic signal-flow overlay.
#[derive(Clone, Debug)]
pub(crate) struct SignalFlowOverlay {
    pub speed: f64,
    pub frozen: bool,
    pub reduce_motion: bool,
    pub threshold_hz: f64,
    pub mode: SignalFlowMode,
    pub nets: HashMap<String, NetFlowInfo>,
}

impl SignalFlowOverlay {
    /// Build the overlay for `kind` from `snap`, or `None` if the file did not parse.
    pub(crate) fn new(
        kind: DemoKind,
        snap: &Snapshot,
        pinned: bool,
        threshold_hz: f64,
        reduce_motion: bool,
        mode: SignalFlowMode,
    ) -> Option<Self> {
        let file = crate::session_sim::parsed(kind).ok()?;
        Some(Self::from_file(
            file,
            snap,
            pinned || !snap.playing,
            threshold_hz,
            reduce_motion,
            mode,
        ))
    }

    /// Build the overlay from an already-parsed circuit file and snapshot.
    pub(crate) fn from_file(
        file: &CircuitFile,
        snap: &Snapshot,
        frozen: bool,
        threshold_hz: f64,
        reduce_motion: bool,
        mode: SignalFlowMode,
    ) -> Self {
        let mut rail = snap.supply.volts.max(1.0);
        let mut volts_map: HashMap<String, f64> = HashMap::new();
        for (net, v) in &snap.circuit.nodes {
            if v.is_finite() {
                rail = rail.max(*v);
                volts_map.insert(net.to_ascii_lowercase(), *v);
            }
        }

        // Map net names to any connected ESP32-C3 GPIO pin number.
        let mut net_gpio: HashMap<String, u8> = HashMap::new();
        for part in &snap.layout {
            for (pin_name, net) in &part.pins {
                if let Some(pin_num) = parse_gpio_pin(pin_name) {
                    net_gpio.insert(net.to_ascii_lowercase(), pin_num);
                }
            }
        }
        // Also inspect circuit file net endpoints if layout is empty in unit tests.
        let _ = file;

        // Identify LED/PWM driven nets (GPIO8 or nets named led/pwm).
        let mut nets = HashMap::new();
        for (net_lc, &v) in &volts_map {
            let gpio_pin = net_gpio.get(net_lc).copied();
            let is_pwm_net =
                snap.pwm_freq.is_some() && (gpio_pin == Some(8) || net_lc.contains("led") || net_lc.contains("pwm"));
            let level = classify_level(v, rail);
            nets.insert(
                net_lc.clone(),
                NetFlowInfo {
                    volts: Some(v),
                    level,
                    gpio_pin,
                    signal_hz: is_pwm_net.then_some(snap.pwm_freq).flatten(),
                    duty: is_pwm_net.then_some(snap.pwm_duty).flatten(),
                },
            );
        }

        Self {
            speed: snap.speed,
            frozen,
            reduce_motion,
            threshold_hz: threshold_hz.max(1.0),
            mode,
            nets,
        }
    }

    /// Whether a net with `signal_hz` should render in summarised mode on screen.
    #[must_use]
    pub(crate) fn is_summarised(&self, signal_hz: Option<f64>) -> bool {
        if self.reduce_motion || self.mode == SignalFlowMode::Summarised {
            return true;
        }
        if let Some(hz) = signal_hz {
            let screen_hz = hz * self.speed.abs();
            return screen_hz > self.threshold_hz;
        }
        false
    }

    /// Look up net flow info (case-insensitive).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn net(&self, name: &str) -> Option<&NetFlowInfo> {
        self.nets.get(&name.to_ascii_lowercase())
    }
}

/// Classify a node voltage against `rail` using ESP32-C3 VIH/VIL fractions.
#[must_use]
pub(crate) fn classify_level(volts: f64, rail: f64) -> LogicLevel {
    if !volts.is_finite() || !rail.is_finite() || rail <= 0.0 {
        return LogicLevel::Unknown;
    }
    if volts >= rail * VIH_FRACTION {
        LogicLevel::High
    } else if volts <= rail * VIL_FRACTION {
        LogicLevel::Low
    } else {
        LogicLevel::HighZ
    }
}

fn parse_gpio_pin(pin_name: &str) -> Option<u8> {
    let up = pin_name.to_ascii_uppercase();
    let rest = up.strip_prefix("GPIO").or_else(|| up.strip_prefix("IO"))?;
    let n: u8 = rest.parse().ok()?;
    (n < 22).then_some(n)
}

#[derive(Clone, Default)]
struct NetVisualState {
    last_level: Option<LogicLevel>,
    /// Remaining slow-mode pulse intensity (0..=1).
    pulse: f32,
    /// Seconds elapsed since the last pulse trigger (enforces WCAG flash cap).
    since_pulse: f32,
    /// Smoothed activity brightness for fast-toggling nets (0..=1).
    activity: f32,
    /// Observed toggle rate (toggles per wall second, exponentially decayed).
    wall_toggle_rate: f32,
}

#[derive(Clone, Default)]
struct CanvasFlowState {
    last_wall_t: Option<f64>,
    nets: HashMap<String, NetVisualState>,
}

/// Paint the G1 signal-flow overlay onto `board`. Returns the GPIO pin number
/// if the user clicked a GPIO-connected net (so the Chip View can focus it).
pub(crate) fn paint(
    ui: &Ui,
    painter: &Painter,
    canvas: &str,
    board: &Schematic,
    overlay: Option<&SignalFlowOverlay>,
    point: impl Fn(Point) -> Pos2,
) -> Option<u8> {
    let overlay = overlay?;
    let pal = theme::current(ui.ctx());
    let id = Id::NULL.with(("signal_flow_g1", canvas));
    let now_wall = ui.input(|i| i.time);
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let clicked = ui.input(|i| i.pointer.primary_clicked());

    let mut state: CanvasFlowState = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let dt = state
        .last_wall_t
        .map_or(1.0 / 60.0, |prev| (now_wall - prev).clamp(1.0 / 240.0, 0.1)) as f32;
    state.last_wall_t = Some(now_wall);

    let mut clicked_pin: Option<u8> = None;
    let mut any_pulse = false;

    for net in &board.nets {
        let Some(route) = &net.route else {
            continue;
        };
        let net_lc = net.id.to_ascii_lowercase();
        let Some(info) = overlay.nets.get(&net_lc) else {
            continue;
        };
        // Skip pure ground/supply rails for logic-level colouring unless they carry a GPIO.
        let is_supply = matches!(net_lc.as_str(), "gnd" | "vcc" | "vdd" | "3v3" | "5v" | "vbus");
        if is_supply && info.gpio_pin.is_none() {
            continue;
        }

        let st = state.nets.entry(net_lc.clone()).or_default();
        st.since_pulse = (st.since_pulse + dt).min(10.0);
        let decay = (-dt / FAST_SMOOTH_S).exp();
        st.wall_toggle_rate *= decay;

        if !overlay.frozen {
            if let Some(prev) = st.last_level
                && prev != info.level
            {
                st.wall_toggle_rate = (st.wall_toggle_rate + 1.0 / FAST_SMOOTH_S).min(120.0);
                // Slow-mode pulse-and-fade on changed nets (WCAG-capped).
                if !overlay.reduce_motion
                    && !overlay.is_summarised(info.signal_hz)
                    && st.wall_toggle_rate < 4.0
                    && st.since_pulse >= PULSE_COOLDOWN_S
                {
                    st.pulse = 1.0;
                    st.since_pulse = 0.0;
                }
            }
            if st.pulse > 0.0 {
                st.pulse = (st.pulse - dt / PULSE_FADE_S).max(0.0);
                any_pulse = true;
            }
        } else {
            st.pulse = 0.0;
        }
        st.last_level = Some(info.level);

        let fast_observed = st.wall_toggle_rate > 4.0;
        let summarised = overlay.is_summarised(info.signal_hz) || fast_observed;
        let target_activity = if let Some(duty) = info.duty {
            duty.clamp(0.0, 1.0) as f32
        } else {
            match info.level {
                LogicLevel::High => 1.0,
                LogicLevel::Low => 0.15,
                LogicLevel::HighZ => 0.45,
                LogicLevel::Unknown => 0.25,
            }
        };
        if overlay.frozen || overlay.reduce_motion {
            st.activity = target_activity;
        } else {
            let alpha = 1.0 - (-dt / FAST_SMOOTH_S).exp();
            st.activity += (target_activity - st.activity) * alpha;
        }

        // Choose stroke colour (strictly WCAG-safe in fast mode).
        let base_col = level_color(info.level, summarised, st.activity, CHALK_DIM);
        let stroke_col = if !summarised && !overlay.reduce_motion && st.pulse > 0.0 {
            blend_color(base_col, BRAND_ORANGE, st.pulse * 0.55)
        } else {
            base_col
        };
        let width = if !summarised && !overlay.reduce_motion && st.pulse > 0.0 {
            2.4 + st.pulse * 1.4
        } else {
            2.4
        };

        let mut hovered = false;
        let mut label_anchor: Option<Pos2> = None;
        for poly in &route.polylines {
            for seg in poly.windows(2) {
                let a = point(seg[0]);
                let b = point(seg[1]);
                painter.line_segment([a, b], Stroke::new(width, stroke_col));
                if label_anchor.is_none() {
                    label_anchor = Some(pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5));
                }
                if let Some(p) = pointer
                    && dist_to_segment(p, a, b) <= HIT_PX
                {
                    hovered = true;
                }
            }
        }

        if hovered
            && clicked
            && let Some(pin) = info.gpio_pin
        {
            clicked_pin = Some(pin);
        }

        // Summarised PWM badge: duty-cycle fill bar + frequency/duty label.
        if let (Some(anchor), Some(hz)) = (label_anchor, info.signal_hz) {
            let screen_hz = hz * overlay.speed.abs();
            if summarised || info.duty.is_some() {
                let duty_pct = info.duty.map(|d| (d * 100.0).clamp(0.0, 100.0));
                let badge_text = match duty_pct {
                    Some(pct) => format!("{} · {pct:.0}%", format_hz(hz)),
                    None => format_hz(hz),
                };
                let rect = Rect::from_min_size(anchor + vec2(4.0, -18.0), vec2(92.0, 16.0));
                painter.rect_filled(rect, CornerRadius::ZERO, pal.panel_fill);
                if let Some(d) = info.duty {
                    let fill_w = rect.width() * (d.clamp(0.0, 1.0) as f32);
                    let fill_rect = Rect::from_min_size(pos2(rect.min.x, rect.max.y - 3.0), vec2(fill_w, 3.0));
                    painter.rect_filled(fill_rect, CornerRadius::ZERO, BRAND_ORANGE);
                }
                painter.rect_stroke(
                    rect,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, RULE),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    rect.center() - vec2(0.0, 1.0),
                    egui::Align2::CENTER_CENTER,
                    badge_text,
                    FontId::monospace(9.5),
                    CHALK,
                );
            } else if screen_hz <= overlay.threshold_hz {
                // Slow-motion edge metaphor note.
                painter.text(
                    anchor + vec2(4.0, -12.0),
                    egui::Align2::LEFT_CENTER,
                    format!("{} (metaphor)", info.level.label()),
                    FontId::monospace(9.0),
                    CHALK_DIM,
                );
            }
        }

        if hovered {
            let mode_note = if summarised {
                "summarised (fast / reduce-motion)"
            } else {
                "live logic level (ideal net; visual metaphor)"
            };
            let v_str = info.volts.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} V"));
            let pin_str = info
                .gpio_pin
                .map_or_else(String::new, |p| format!(" · GPIO{p} (click for Chip view)"));
            let tip = format!("{} : {} ({v_str}){pin_str}\n{mode_note}", net.id, info.level.label());
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                Id::NULL.with(("signal_flow_tip", canvas, &net.id)),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(egui::RichText::new(tip).monospace().size(11.0));
            });
        }
    }

    ui.data_mut(|d| d.insert_temp(id, state));
    if any_pulse && !overlay.frozen && !overlay.reduce_motion {
        ui.ctx().request_repaint();
    }
    clicked_pin
}

/// Compact legend strip drawn in the schematic header when Signal flow is on.
pub(crate) fn title_legend(ui: &mut Ui, overlay: Option<&SignalFlowOverlay>) {
    let Some(ov) = overlay else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        swatch(ui, DIFF_ADDED, "HIGH");
        swatch(ui, CYAN, "LOW");
        swatch(ui, AMBER, "Hi-Z");
        swatch(ui, BRAND_ORANGE, "Pulse / PWM");
        let note = if ov.reduce_motion {
            "static summary (reduce-motion)"
        } else {
            "ideal wires · motion is visual metaphor"
        };
        ui.weak(egui::RichText::new(note).monospace().size(10.0));
    });
}

fn swatch(ui: &mut Ui, color: Color32, label: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
    ui.label(egui::RichText::new(label).monospace().size(10.0));
}

fn level_color(level: LogicLevel, summarised: bool, activity: f32, muted: Color32) -> Color32 {
    if summarised {
        // Smoothed activity brightness between dim slate and warm teal/amber.
        let cold = Color32::from_rgb(52, 62, 74);
        let hot = TEAL;
        return blend_color(cold, hot, activity.clamp(0.0, 1.0));
    }
    match level {
        LogicLevel::High => DIFF_ADDED,
        LogicLevel::Low => CYAN,
        LogicLevel::HighZ => AMBER,
        LogicLevel::Unknown => muted,
    }
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8 };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

fn format_hz(hz: f64) -> String {
    if hz >= 1e6 {
        format!("{:.2} MHz", hz / 1e6)
    } else if hz >= 1e3 {
        format!("{:.1} kHz", hz / 1e3)
    } else {
        format!("{hz:.1} Hz")
    }
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= 1e-6 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}
