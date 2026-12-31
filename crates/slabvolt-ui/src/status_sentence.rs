//! Plain-language live status sentence (#198): one sentence that says what
//! the circuit is doing right now, built only from the snapshot the UI
//! draws (LED current, pin and net voltages, button state, measured PWM
//! duty and frequency), shown as a real label so screen readers get it.

use egui::Ui;

use crate::kind::DemoKind;
use crate::live::Snapshot;

/// LED current (mA) above which an LED counts as lit. Well below the
/// dimmest lit LED of the demos (a few tenths of a mA) and above solver
/// noise and leakage.
const LED_ON_MA: f64 = 0.05;

/// A logic input above this fraction of its supply counts as high, below
/// it as low (the ESP32-C3 VIH is 0.75 VDD, VIL 0.25 VDD).
const HIGH_FRACTION: f64 = 0.5;

/// Height (pt) the Dashboard reserves for the sentence row.
pub(crate) const ROW_HEIGHT: f32 = 20.0;

/// Neutral sentence when the state cannot be read from the snapshot.
pub(crate) const UNKNOWN: &str = "The circuit's state is not known yet.";

/// The run state the sentence reports before the circuit state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    Booting,
    Running,
    Paused,
}

impl Run {
    /// The live run state: booting wins, then paused.
    pub(crate) fn of(live: &Snapshot) -> Self {
        if live.booting {
            Self::Booting
        } else if live.playing {
            Self::Running
        } else {
            Self::Paused
        }
    }
}

fn node(snap: &Snapshot, net: &str) -> Option<f64> {
    snap.circuit.nodes.iter().find(|(n, _)| n == net).map(|(_, v)| *v)
}

/// `Some(true)` when `net` is high against the supply net `supply`,
/// `Some(false)` when low, `None` when either voltage is missing.
fn level(snap: &Snapshot, net: &str, supply: &str) -> Option<bool> {
    let v = node(snap, net)?;
    let rail = node(snap, supply).filter(|r| *r > 0.5)?;
    Some(v > rail * HIGH_FRACTION)
}

fn level_word(high: bool) -> &'static str {
    if high { "high" } else { "low" }
}

/// The LED's current now (mA): the instant value, except on the PWM
/// dimmers, whose instant value is the period average.
fn led_ma(snap: &Snapshot) -> f64 {
    if matches!(snap.kind, DemoKind::Dimmer | DemoKind::Fade) {
        snap.led_ma
    } else {
        snap.led_instant
    }
}

fn led_on(snap: &Snapshot) -> bool {
    led_ma(snap) > LED_ON_MA
}

/// "6.7 Hz", "99 Hz" or "1.0 kHz".
fn hz(f: f64) -> String {
    if f >= 1000.0 {
        format!("{:.1} kHz", f / 1000.0)
    } else if f < 10.0 {
        format!("{f:.1} Hz")
    } else {
        format!("{f:.0} Hz")
    }
}

/// Frequency (Hz) of a scope channel from its rising edges through
/// `threshold`, or `None` with fewer than two edges.
fn scope_frequency(snap: &Snapshot, channel: &str, threshold: f64) -> Option<f64> {
    let pts = snap
        .file_scopes
        .iter()
        .flat_map(|(_, channels)| channels.iter())
        .find(|(name, _)| name == channel)
        .map(|(_, pts)| pts)?;
    let mut edges = Vec::new();
    for w in pts.windows(2) {
        let ((t0, v0), (t1, v1)) = (w[0], w[1]);
        if v0 < threshold && v1 >= threshold {
            edges.push(t0 + (threshold - v0) / (v1 - v0) * (t1 - t0));
        }
    }
    let (first, last) = (edges.first()?, edges.last()?);
    (edges.len() >= 2 && last > first).then(|| (edges.len() - 1) as f64 / (last - first))
}

/// The GPIO8 LED demos: on, driven high-side through `series`.
fn gpio_led(snap: &Snapshot, series: &str, pwm: bool) -> String {
    if pwm {
        if let Some(duty) = snap.pwm_duty {
            if duty < 1.0 {
                return "The LED is off.".to_owned();
            }
            if duty > 99.0 {
                return format!("The LED is on; GPIO8 is driving it high-side through {series}.");
            }
            let freq = snap
                .pwm_freq
                .map(|f| format!(" at about {}", hz(f)))
                .unwrap_or_default();
            return format!(
                "The LED is dimmed to about {duty:.0}% duty; GPIO8 is driving it with PWM{freq} through {series}."
            );
        }
        if !led_on(snap) {
            return "The LED is off.".to_owned();
        }
        return format!("The LED is dimmed; GPIO8 is driving it with PWM through {series}.");
    }
    if !led_on(snap) {
        return "The LED is off.".to_owned();
    }
    if level(snap, "gpio8", "vdd") == Some(true) {
        format!("The LED is on; GPIO8 is driving it high-side through {series}.")
    } else {
        "The LED is on.".to_owned()
    }
}

fn button(snap: &Snapshot) -> String {
    let gpio9 = snap
        .button_v
        .zip(node(snap, "vdd").filter(|r| *r > 0.5))
        .map(|(v, rail)| level_word(v > rail * HIGH_FRACTION));
    let mut s = if snap.button {
        "The button is pressed".to_owned()
    } else {
        "The button is released".to_owned()
    };
    if let Some(word) = gpio9 {
        s.push_str(&format!("; GPIO9 is {word}"));
    }
    s.push_str(if led_on(snap) {
        ". The LED is on."
    } else {
        ". The LED is off."
    });
    s
}

fn steady_555(snap: &Snapshot) -> String {
    match (led_on(snap), level(snap, "out", "vcc")) {
        (true, _) => "The 555 output is high; the LED is on.".to_owned(),
        (false, Some(false)) => "The 555 output is low; the LED is off.".to_owned(),
        (false, _) => "The LED is off.".to_owned(),
    }
}

fn astable(snap: &Snapshot) -> String {
    // The LED-current PWM reading needs whole periods inside a 20 ms
    // window, shorter than the flasher's ~149 ms period, so the frequency
    // comes from the Output scope trace instead. The bipolar output swings
    // to about 4 V on 5 V; 2 V is mid-swing.
    let freq = snap
        .pwm_freq
        .filter(|f| *f > 0.0)
        .or_else(|| scope_frequency(snap, "Output", 2.0));
    match freq {
        Some(f) => format!("The 555 output is switching at about {}.", hz(f)),
        None => steady_555(snap),
    }
}

fn monostable(snap: &Snapshot) -> String {
    match (snap.button, led_on(snap)) {
        (true, true) => "The button is pressed; the 555 output is on and the LED is lit.".to_owned(),
        (true, false) => "The button is pressed; the 555 output is off.".to_owned(),
        (false, true) => "The 555 output is on; the LED is lit.".to_owned(),
        (false, false) => "The 555 output is off; the LED is off.".to_owned(),
    }
}

fn pwm_555(snap: &Snapshot) -> String {
    match (snap.pwm_duty, snap.pwm_freq) {
        (Some(d), Some(f)) if f > 0.0 => {
            format!("The 555 output is switching at about {} at {d:.0}% duty.", hz(f))
        }
        _ => steady_555(snap),
    }
}

fn clock(snap: &Snapshot) -> String {
    // The divided clock at GPIO4 swings to about 3.1 V; 1.6 V is mid-swing.
    let led = if led_on(snap) {
        "the LED is on"
    } else {
        "the LED is off"
    };
    match scope_frequency(snap, "Clock at GPIO4", 1.6) {
        Some(f) => format!("The 555 clock is switching at about {}; {led}.", hz(f)),
        None => format!("The 555 clock is not switching; {led}."),
    }
}

fn opened(snap: &Snapshot) -> String {
    let lit: Vec<&str> = snap
        .led_glow
        .iter()
        .filter(|(_, ma)| *ma > LED_ON_MA)
        .map(|(r, _)| r.as_str())
        .collect();
    match (snap.led_glow.len(), lit.len()) {
        (0, _) if led_on(snap) => "The LED is on.".to_owned(),
        (0, _) if !snap.circuit.nodes.is_empty() => "The LED is off.".to_owned(),
        (0, _) => UNKNOWN.to_owned(),
        (_, 0) => "Every LED is off.".to_owned(),
        (n, k) if k == n && n == 1 => "The LED is on.".to_owned(),
        (n, k) if k == n => "Every LED is on.".to_owned(),
        (n, 1) => format!("1 of the {n} LEDs is on: {}.", lit.join(", ")),
        (n, k) => format!("{k} of the {n} LEDs are on: {}.", lit.join(", ")),
    }
}

/// What the circuit is doing at the instant `view` shows.
fn circuit(view: &Snapshot) -> String {
    if !view.supply.on {
        return "The supply is off.".to_owned();
    }
    match view.kind {
        DemoKind::Blink => gpio_led(view, "R1", false),
        DemoKind::Dimmer | DemoKind::Fade => gpio_led(view, "R2", true),
        DemoKind::ButtonPoll | DemoKind::ButtonIrq => button(view),
        DemoKind::Ne555Astable => astable(view),
        DemoKind::Ne555Monostable => monostable(view),
        DemoKind::Ne555Pwm => pwm_555(view),
        DemoKind::Clock555 => clock(view),
        DemoKind::Open => opened(view),
    }
}

/// The status sentence for the state `view` shows (the pinned instant
/// while time travelling), with the live `run` state.
#[must_use]
pub(crate) fn sentence(view: &Snapshot, run: Run) -> String {
    if run == Run::Booting || view.booting {
        return "The simulation is booting.".to_owned();
    }
    if let Some(error) = view.error.as_deref().filter(|e| *e != "booting") {
        return format!("The simulation has stopped with a fault: {error}.");
    }
    if let crate::editor::live_sim::SimMode::Preview { reason } = &view.sim_mode {
        return format!("Paused. {reason}.");
    }
    let state = circuit(view);
    match run {
        Run::Paused => format!("Paused. {state}"),
        Run::Booting | Run::Running => state,
    }
}

/// Draw the sentence as a label widget, which AccessKit exposes to screen
/// readers.
pub(crate) fn show(ui: &mut Ui, view: &Snapshot, run: Run) {
    let text = sentence(view, run);
    ui.add(egui::Label::new(egui::RichText::new(text).size(13.0)).truncate())
        .on_hover_text(sentence(view, run));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(kind: DemoKind) -> Snapshot {
        let mut s = Snapshot::empty(kind, crate::session_sim::file_supply(kind));
        s.playing = true;
        s.time = 0.25;
        s
    }

    fn nodes(s: &mut Snapshot, pairs: &[(&str, f64)]) {
        s.circuit.nodes = pairs.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect();
    }

    fn say(s: &Snapshot) -> String {
        sentence(s, Run::Running)
    }

    #[test]
    fn blink_says_whether_the_led_is_on_and_how_gpio8_drives_it() {
        let mut on = snap(DemoKind::Blink);
        on.led_instant = 3.96;
        nodes(&mut on, &[("gpio8", 3.3), ("vdd", 3.3)]);
        assert_eq!(say(&on), "The LED is on; GPIO8 is driving it high-side through R1.");
        let mut off = snap(DemoKind::Blink);
        off.time = 0.75;
        nodes(&mut off, &[("gpio8", 0.0), ("vdd", 3.3)]);
        assert_eq!(say(&off), "The LED is off.");
    }

    #[test]
    fn dimmer_reports_the_measured_duty_from_the_pot() {
        let mut d = snap(DemoKind::Dimmer);
        d.pwm_duty = Some(52.4);
        d.pwm_freq = Some(1000.0);
        d.led_ma = 2.0;
        assert_eq!(
            say(&d),
            "The LED is dimmed to about 52% duty; GPIO8 is driving it with PWM at about 1.0 kHz through R2."
        );
        d.pwm_duty = Some(18.0);
        assert!(
            say(&d).starts_with("The LED is dimmed to about 18% duty"),
            "{}",
            say(&d)
        );
        d.pwm_duty = Some(0.0);
        assert_eq!(say(&d), "The LED is off.");
    }

    #[test]
    fn fade_reports_the_duty_and_falls_back_before_a_period_is_measured() {
        let mut f = snap(DemoKind::Fade);
        f.pwm_duty = Some(40.0);
        f.pwm_freq = Some(5000.0);
        assert_eq!(
            say(&f),
            "The LED is dimmed to about 40% duty; GPIO8 is driving it with PWM at about 5.0 kHz through R2."
        );
        f.pwm_duty = None;
        f.pwm_freq = None;
        f.led_ma = 0.0;
        assert_eq!(say(&f), "The LED is off.");
        f.led_ma = 1.2;
        assert_eq!(say(&f), "The LED is dimmed; GPIO8 is driving it with PWM through R2.");
    }

    #[test]
    fn button_reports_press_gpio9_level_and_led() {
        let mut b = snap(DemoKind::ButtonPoll);
        nodes(&mut b, &[("vdd", 3.3)]);
        b.button = true;
        b.button_v = Some(0.01);
        b.led_instant = 3.9;
        assert_eq!(say(&b), "The button is pressed; GPIO9 is low. The LED is on.");
        b.button = false;
        b.button_v = Some(3.3);
        b.led_instant = 0.0;
        assert_eq!(say(&b), "The button is released; GPIO9 is high. The LED is off.");

        // Interrupt demo: released after a press that toggled the LED on.
        let mut i = snap(DemoKind::ButtonIrq);
        nodes(&mut i, &[("vdd", 3.3)]);
        i.button_v = Some(3.3);
        i.led_instant = 3.9;
        assert_eq!(say(&i), "The button is released; GPIO9 is high. The LED is on.");
    }

    #[test]
    fn the_555_demos_report_their_measured_switching() {
        let mut a = snap(DemoKind::Ne555Astable);
        a.pwm_freq = Some(6.72);
        a.pwm_duty = Some(55.0);
        assert_eq!(say(&a), "The 555 output is switching at about 6.7 Hz.");
        a.pwm_freq = None;
        a.led_instant = 9.0;
        assert_eq!(say(&a), "The 555 output is high; the LED is on.");

        let mut p = snap(DemoKind::Ne555Pwm);
        p.pwm_freq = Some(1000.0);
        p.pwm_duty = Some(52.99);
        assert_eq!(say(&p), "The 555 output is switching at about 1.0 kHz at 53% duty.");

        let mut m = snap(DemoKind::Ne555Monostable);
        assert_eq!(say(&m), "The 555 output is off; the LED is off.");
        m.button = true;
        m.led_instant = 8.0;
        assert_eq!(
            say(&m),
            "The button is pressed; the 555 output is on and the LED is lit."
        );
        m.button = false;
        assert_eq!(say(&m), "The 555 output is on; the LED is lit.");

        let mut c = snap(DemoKind::Clock555);
        let period = 1.0 / 99.0;
        let pts: Vec<(f64, f64)> = (0..200)
            .map(|k| {
                let t = f64::from(k) * period / 20.0;
                (t, if (t / period).fract() < 0.5 { 3.1 } else { 0.0 })
            })
            .collect();
        c.file_scopes = vec![("XSC1".to_owned(), vec![("Clock at GPIO4".to_owned(), pts)])];
        c.led_instant = 3.0;
        assert_eq!(say(&c), "The 555 clock is switching at about 99 Hz; the LED is on.");
    }

    #[test]
    fn booting_paused_faulted_and_supply_off_say_so() {
        let mut s = snap(DemoKind::Blink);
        s.led_instant = 3.96;
        nodes(&mut s, &[("gpio8", 3.3), ("vdd", 3.3)]);
        assert_eq!(sentence(&s, Run::Booting), "The simulation is booting.");
        s.booting = true;
        assert_eq!(sentence(&s, Run::Running), "The simulation is booting.");
        s.booting = false;
        assert_eq!(
            sentence(&s, Run::Paused),
            "Paused. The LED is on; GPIO8 is driving it high-side through R1."
        );
        s.error = Some("solver diverged".to_owned());
        assert_eq!(
            sentence(&s, Run::Paused),
            "The simulation has stopped with a fault: solver diverged."
        );
        s.error = None;
        s.supply.on = false;
        assert_eq!(say(&s), "The supply is off.");
    }

    #[test]
    fn an_opened_circuit_without_readings_gets_the_neutral_sentence() {
        let o = snap(DemoKind::Open);
        assert_eq!(say(&o), UNKNOWN);
        let mut l = snap(DemoKind::Open);
        l.led_glow = vec![("D1".to_owned(), 2.0), ("D2".to_owned(), 0.0)];
        assert_eq!(say(&l), "1 of the 2 LEDs is on: D1.");
    }

    #[test]
    fn run_state_comes_from_the_live_snapshot() {
        let mut s = snap(DemoKind::Blink);
        assert_eq!(Run::of(&s), Run::Running);
        s.playing = false;
        assert_eq!(Run::of(&s), Run::Paused);
        s.booting = true;
        assert_eq!(Run::of(&s), Run::Booting);
    }

    /// The sentence is a real label widget, so AccessKit carries its text.
    #[test]
    fn the_sentence_reaches_the_accesskit_tree() {
        let mut s = snap(DemoKind::Blink);
        s.led_instant = 3.96;
        nodes(&mut s, &[("gpio8", 3.3), ("vdd", 3.3)]);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| show(ui, &s, Run::Running));
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.expect("accesskit tree");
        let want = "The LED is on; GPIO8 is driving it high-side through R1.";
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.value() == Some(want) || n.label() == Some(want)),
            "sentence not in the accessibility tree"
        );
    }
}
