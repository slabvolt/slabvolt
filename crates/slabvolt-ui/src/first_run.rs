//! Skippable first-run onboarding for the desktop app (#226).
//!
//! Pure Rust (compiles without the gui feature): a three-step flow, Welcome,
//! Pick or open a starter circuit, Start running. Every step can be skipped,
//! and the welcome step can start the default starter circuit in one click.

/// The three steps, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// What Slabvolt is, with the one-click start and Skip.
    Welcome,
    /// Choose a bundled starter circuit or a circuit file from disk.
    PickStarter,
    /// Confirm the choice and start it running.
    StartRunning,
}

impl Step {
    /// 1-based position, for the "Step n of 3" label.
    pub fn number(self) -> u8 {
        match self {
            Self::Welcome => 1,
            Self::PickStarter => 2,
            Self::StartRunning => 3,
        }
    }

    /// Short step title (sentence case).
    pub fn title(self) -> &'static str {
        match self {
            Self::Welcome => "Welcome",
            Self::PickStarter => "Pick or open a starter circuit",
            Self::StartRunning => "Start running",
        }
    }
}

/// A bundled starter circuit offered on the first run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Starter {
    /// ESP32-C3 LED blink with bundled bare-metal firmware; needs no fetched ROM.
    #[default]
    Blink,
    /// NE555 astable LED flasher, analog only.
    Ne555Astable,
    /// NE555 monostable one-shot on a push button, analog only.
    Ne555Monostable,
}

impl Starter {
    /// The picker label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Blink => "ESP32-C3 LED blink",
            Self::Ne555Astable => "NE555 astable LED flasher",
            Self::Ne555Monostable => "NE555 monostable one-shot",
        }
    }

    /// One line on what the circuit does.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Blink => "Bundled firmware blinks the LED on GPIO8 at 1 Hz. No ROM download needed.",
            Self::Ne555Astable => "An analog NE555 timer flashes an LED. Watch the output on the scope.",
            Self::Ne555Monostable => "Press the button and the NE555 lights the LED for one timed pulse.",
        }
    }
}

/// Starter circuits in list order; the first is the default.
pub const STARTERS: [Starter; 3] = [Starter::Blink, Starter::Ne555Astable, Starter::Ne555Monostable];

/// What the first-run prompt asks the app to do when it closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRunOutcome {
    /// Nothing to do this frame.
    None,
    /// The user skipped; leave the circuit that is already open.
    Skipped,
    /// Start this starter circuit running.
    Start(Starter),
    /// Open the Open circuit... dialog.
    OpenFile,
}

/// What the user picked on step 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Starter(Starter),
    File,
}

/// Visibility, step and choice of the first-run prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstRun {
    /// Whether the prompt is showing.
    pub open: bool,
    /// Whether the first run has been finished or skipped (stored in prefs).
    pub completed: bool,
    /// The step on screen.
    pub step: Step,
    /// The starter picked on step 2.
    pub starter: Starter,
    choice: Choice,
}

impl FirstRun {
    /// State from the persisted first-run preference: open unless completed.
    pub fn from_pref(completed: bool) -> Self {
        Self {
            open: !completed,
            completed,
            step: Step::Welcome,
            starter: Starter::default(),
            choice: Choice::Starter(Starter::default()),
        }
    }

    /// Go to the next step, stopping on the last one.
    pub fn next(&mut self) {
        self.step = match self.step {
            Step::Welcome => Step::PickStarter,
            Step::PickStarter | Step::StartRunning => Step::StartRunning,
        };
    }

    /// Go to the previous step, stopping on the first one.
    pub fn back(&mut self) {
        self.step = match self.step {
            Step::Welcome | Step::PickStarter => Step::Welcome,
            Step::StartRunning => Step::PickStarter,
        };
    }

    /// Choose a bundled starter circuit.
    pub fn pick(&mut self, starter: Starter) {
        self.starter = starter;
        self.choice = Choice::Starter(starter);
    }

    /// Choose to open a circuit file from disk instead.
    pub fn pick_file(&mut self) {
        self.choice = Choice::File;
    }

    /// Whether step 2 chose a circuit file from disk.
    pub fn file_picked(&self) -> bool {
        self.choice == Choice::File
    }

    fn finish(&mut self, outcome: FirstRunOutcome) -> FirstRunOutcome {
        self.open = false;
        self.completed = true;
        outcome
    }

    /// Close the prompt without changing the open circuit.
    pub fn skip(&mut self) -> FirstRunOutcome {
        self.finish(FirstRunOutcome::Skipped)
    }

    /// The one-click path from the welcome step: start the default starter.
    pub fn start_default(&mut self) -> FirstRunOutcome {
        self.pick(Starter::default());
        self.finish(FirstRunOutcome::Start(Starter::default()))
    }

    /// Finish from the last step with the picked circuit.
    pub fn start(&mut self) -> FirstRunOutcome {
        match self.choice {
            Choice::Starter(starter) => self.finish(FirstRunOutcome::Start(starter)),
            Choice::File => self.finish(FirstRunOutcome::OpenFile),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_once_on_a_fresh_install_and_never_after_completion() {
        assert!(FirstRun::from_pref(false).open);
        assert!(!FirstRun::from_pref(true).open);
    }

    #[test]
    fn walks_welcome_pick_start_and_back() {
        let mut fr = FirstRun::from_pref(false);
        assert_eq!(fr.step, Step::Welcome);
        fr.next();
        assert_eq!(fr.step, Step::PickStarter);
        fr.next();
        assert_eq!(fr.step, Step::StartRunning);
        fr.next();
        assert_eq!(fr.step, Step::StartRunning, "the last step stays put");
        fr.back();
        assert_eq!(fr.step, Step::PickStarter);
        fr.back();
        fr.back();
        assert_eq!(fr.step, Step::Welcome, "the first step stays put");
    }

    #[test]
    fn skip_closes_and_marks_completed() {
        let mut fr = FirstRun::from_pref(false);
        assert_eq!(fr.skip(), FirstRunOutcome::Skipped);
        assert!(!fr.open);
        assert!(fr.completed);
    }

    #[test]
    fn one_click_on_welcome_starts_the_default_starter() {
        let mut fr = FirstRun::from_pref(false);
        assert_eq!(fr.start_default(), FirstRunOutcome::Start(Starter::Blink));
        assert!(!fr.open);
        assert!(fr.completed);
    }

    #[test]
    fn start_runs_the_picked_starter_or_opens_a_file() {
        let mut fr = FirstRun::from_pref(false);
        fr.pick(Starter::Ne555Astable);
        assert_eq!(fr.starter, Starter::Ne555Astable);
        assert_eq!(fr.start(), FirstRunOutcome::Start(Starter::Ne555Astable));
        assert!(fr.completed);

        let mut fr = FirstRun::from_pref(false);
        fr.pick_file();
        assert_eq!(fr.start(), FirstRunOutcome::OpenFile);
        assert!(!fr.open);
    }

    #[test]
    fn default_starter_needs_no_fetched_rom() {
        assert_eq!(Starter::default(), Starter::Blink);
        assert_eq!(STARTERS[0], Starter::Blink);
        for s in STARTERS {
            assert!(!s.label().is_empty());
            assert!(!s.hint().is_empty());
        }
    }
}

/// Draw the first-run prompt as a plain window over the app. It is not modal:
/// the circuit underneath keeps running and stays usable, and Skip, Esc and
/// the window close button all close it for good.
#[cfg(feature = "gui")]
pub fn show(ctx: &egui::Context, state: &mut FirstRun) -> FirstRunOutcome {
    use egui::{Button, CornerRadius, RichText};

    if !state.open {
        return FirstRunOutcome::None;
    }
    let pal = crate::theme::current(ctx);
    let accent = crate::theme::BRAND_ORANGE;
    let mut outcome = FirstRunOutcome::None;
    let mut window_open = true;

    let frame = egui::Frame::window(&ctx.global_style())
        .corner_radius(CornerRadius::same(2))
        .shadow(egui::Shadow::NONE)
        .stroke(pal.rule)
        .inner_margin(egui::Margin::same(16));

    let plain = |text: &str| Button::new(RichText::new(text).monospace()).corner_radius(CornerRadius::same(2));
    let primary = |text: &str| {
        Button::new(
            RichText::new(text)
                .monospace()
                .strong()
                .color(crate::theme::ON_BRAND_INK),
        )
        .fill(accent)
        .corner_radius(CornerRadius::same(2))
    };

    egui::Window::new(pal.caps("Welcome to Slabvolt™"))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([520.0, 0.0])
        .frame(frame)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(format!("Step {} of 3: {}", state.step.number(), state.step.title()))
                    .monospace()
                    .size(11.0)
                    .color(accent),
            );
            ui.add_space(8.0);

            match state.step {
                Step::Welcome => {
                    ui.label(
                        RichText::new(
                            "Slabvolt™ runs real ESP32 firmware against a SPICE-grade analog circuit. Start with a running starter circuit, or skip and explore on your own.",
                        )
                        .size(12.5),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary("Start the LED blink demo")).clicked() {
                            outcome = state.start_default();
                        }
                        if ui.add(plain("Next")).clicked() {
                            state.next();
                        }
                    });
                }
                Step::PickStarter => {
                    for starter in STARTERS {
                        let selected = !state.file_picked() && state.starter == starter;
                        if ui.radio(selected, RichText::new(starter.label()).size(12.5)).clicked() {
                            state.pick(starter);
                        }
                        ui.indent(starter.label(), |ui| {
                            ui.label(RichText::new(starter.hint()).size(11.5).weak());
                        });
                        ui.add_space(4.0);
                    }
                    if ui
                        .radio(state.file_picked(), RichText::new("Open a circuit file from disk...").size(12.5))
                        .clicked()
                    {
                        state.pick_file();
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(plain("Back")).clicked() {
                            state.back();
                        }
                        if ui.add(primary("Next")).clicked() {
                            state.next();
                        }
                    });
                }
                Step::StartRunning => {
                    let text = if state.file_picked() {
                        "Start running opens the file dialog. Pick a .circuit.toml file and it starts running.".to_owned()
                    } else {
                        format!("{} starts running as soon as you click Start running.", state.starter.label())
                    };
                    ui.label(RichText::new(text).size(12.5));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(plain("Back")).clicked() {
                            state.back();
                        }
                        let label = if state.file_picked() { "Open circuit..." } else { "Start running" };
                        if ui.add(primary(label)).clicked() {
                            outcome = state.start();
                        }
                    });
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Shown once. Skip closes it for good.").size(11.0).weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(plain("Skip")).clicked() {
                        outcome = state.skip();
                    }
                });
            });
        });

    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    if outcome == FirstRunOutcome::None && (!window_open || escape) {
        outcome = state.skip();
    }
    outcome
}

#[cfg(all(test, feature = "gui"))]
mod gui_tests {
    use super::*;

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Pos2)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos)),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn frame(
        ctx: &egui::Context,
        state: &mut FirstRun,
        events: Vec<egui::Event>,
    ) -> (FirstRunOutcome, Vec<(String, egui::Pos2)>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(980.0, 720.0))),
            events,
            ..Default::default()
        };
        let mut outcome = FirstRunOutcome::None;
        let mut out = ctx.run_ui(input, |_| {
            outcome = show(ctx, state);
        });
        let painted = texts(&out.shapes);
        out.textures_delta.clear();
        (outcome, painted)
    }

    fn click_text(ctx: &egui::Context, state: &mut FirstRun, label: &str) -> FirstRunOutcome {
        let (_, painted) = frame(ctx, state, Vec::new());
        let (_, pos) = painted
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label:?} not painted: {painted:?}"))
            .clone();
        let pos = pos + egui::vec2(4.0, 6.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, state, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(ctx, state, vec![egui::Event::PointerMoved(pos), button(false)]).0
    }

    #[test]
    fn one_click_button_starts_the_blink_demo() {
        let ctx = egui::Context::default();
        let mut fr = FirstRun::from_pref(false);
        frame(&ctx, &mut fr, Vec::new());
        let outcome = click_text(&ctx, &mut fr, "Start the LED blink demo");
        assert_eq!(outcome, FirstRunOutcome::Start(Starter::Blink));
        assert!(!fr.open);
    }

    #[test]
    fn skip_button_and_escape_close_the_prompt() {
        let ctx = egui::Context::default();
        let mut fr = FirstRun::from_pref(false);
        frame(&ctx, &mut fr, Vec::new());
        assert_eq!(click_text(&ctx, &mut fr, "Skip"), FirstRunOutcome::Skipped);
        assert!(fr.completed);

        let mut fr = FirstRun::from_pref(false);
        frame(&ctx, &mut fr, Vec::new());
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(frame(&ctx, &mut fr, vec![esc]).0, FirstRunOutcome::Skipped);
        assert!(!fr.open);
    }

    #[test]
    fn three_steps_reach_start_running_for_a_picked_starter() {
        let ctx = egui::Context::default();
        let mut fr = FirstRun::from_pref(false);
        frame(&ctx, &mut fr, Vec::new());
        click_text(&ctx, &mut fr, "Next");
        assert_eq!(fr.step, Step::PickStarter);
        click_text(&ctx, &mut fr, "NE555 astable LED flasher");
        assert_eq!(fr.starter, Starter::Ne555Astable);
        click_text(&ctx, &mut fr, "Next");
        assert_eq!(fr.step, Step::StartRunning);
        assert_eq!(
            click_text(&ctx, &mut fr, "Start running"),
            FirstRunOutcome::Start(Starter::Ne555Astable)
        );
        assert!(fr.completed);
    }
}
