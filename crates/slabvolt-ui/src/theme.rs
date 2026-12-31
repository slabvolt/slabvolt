//! Theme tokens for the desktop app: one [`Theme`] struct, Classic by
//! default, with the optional Cyber-brutalist look as the other preset.
//!
//! The look is presentation only: no theme changes a reading, a unit or the
//! simulation. Painters ask [`current`] for the active tokens, which [`apply`]
//! stores in the egui context. The Classic values are the constants the app
//! always used, so Classic draws exactly as before. The widget kit that uses
//! these tokens is [`crate::kit`]; the style rules are in
//! `docs/ui/cyber-brutal-style.md`.

use egui::epaint::Shadow;
use egui::style::{HandleShape, Selection, WidgetVisuals};
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Id, Margin, RichText, Stroke, Ui,
    Visuals,
};

pub use crate::prefs::ThemeKind;

pub(crate) const TEAL: Color32 = Color32::from_rgb(99, 222, 199);
pub(crate) const LED_RED: Color32 = Color32::from_rgb(255, 93, 97);
/// The colour an LED of peak `wavelength` (m) is drawn and glows in: the
/// theme's LED red at 610 nm and up (every red LED, so their drawing is the
/// one it always was), else the spectral colour of the wavelength (Bruton's
/// approximation) lifted to the same pastel as that red, so a green 568 nm
/// LED draws yellow-green and a blue 465 nm one blue. The user's rule: an
/// LED shows its real colour, never a stock red.
pub(crate) fn led_colour(wavelength: f64) -> Color32 {
    let nm = wavelength * 1e9;
    if !nm.is_finite() || nm >= 610.0 {
        return LED_RED;
    }
    let (r, g, b) = match nm {
        n if n < 440.0 => (((440.0 - n) / 60.0).clamp(0.0, 1.0), 0.0, 1.0),
        n if n < 490.0 => (0.0, (n - 440.0) / 50.0, 1.0),
        n if n < 510.0 => (0.0, 1.0, (510.0 - n) / 20.0),
        n if n < 580.0 => ((n - 510.0) / 70.0, 1.0, 0.0),
        n => (1.0, (645.0 - n) / 65.0, 0.0),
    };
    // LED_RED is pure red with 36.5 % white mixed in (93/255).
    let lift = |c: f64| (255.0 * (0.365 + 0.635 * c)).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(lift(r), lift(g), lift(b))
}

pub(crate) const PANEL: Color32 = Color32::from_rgb(22, 26, 32);
/// Classic warning amber (the status strip and console use it).
pub(crate) const AMBER: Color32 = Color32::from_rgb(232, 168, 56);
/// Text and glyphs drawn on a filled teal (or other bright data) button.
pub(crate) const ON_ACCENT_INK: Color32 = Color32::from_rgb(12, 35, 31);
/// Text on a solid status pill or on/off pill.
pub(crate) const ON_PILL_INK: Color32 = Color32::BLACK;
/// Fill of the console settings panel (Classic).
pub(crate) const CONSOLE_SETTINGS_FILL: Color32 = Color32::from_rgb(30, 35, 43);
/// Brand orange of the editor onboarding primary action.
pub(crate) const BRAND_ORANGE: Color32 = Color32::from_rgb(0xff, 0x5a, 0x14);
/// Text on the brand-orange primary action.
pub(crate) const ON_BRAND_INK: Color32 = Color32::WHITE;
/// Editor status line: an error.
pub(crate) const EDITOR_ERROR: Color32 = Color32::from_rgb(220, 80, 60);
/// Editor status line: a routing-check warning.
pub(crate) const EDITOR_WARNING: Color32 = Color32::from_rgb(220, 150, 50);
/// Serial monitor search hits.
pub(crate) const SEARCH_HIT: Color32 = Color32::from_rgb(24, 160, 150);
/// Schematic diff overlay colours (added, removed, modified, moved, focus).
pub(crate) const DIFF_ADDED: Color32 = Color32::from_rgb(46, 204, 113);
pub(crate) const DIFF_REMOVED: Color32 = Color32::from_rgb(235, 87, 87);
pub(crate) const DIFF_MODIFIED: Color32 = Color32::from_rgb(242, 180, 56);
pub(crate) const DIFF_MOVED: Color32 = Color32::from_rgb(86, 180, 233);
pub(crate) const DIFF_FOCUS: Color32 = Color32::from_rgb(255, 255, 255);
/// Backdrop behind a schematic diff label.
pub(crate) fn diff_label_bg() -> Color32 {
    Color32::from_rgba_unmultiplied(18, 20, 24, 220)
}
/// Neutral symbol preview strokes and text (part creator preview).
#[cfg(test)]
pub(crate) const SYMBOL_PREVIEW_MUTED: Color32 = Color32::from_gray(140);
#[cfg(test)]
pub(crate) const SYMBOL_PREVIEW_TEXT: Color32 = Color32::from_gray(220);

/// The platform's command modifier as shortcut labels show it: Cmd on
/// macOS, Ctrl elsewhere (egui maps modifiers.command the same way).
pub(crate) const COMMAND_KEY: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };

/// A shortcut label such as Ctrl+Shift+S (Cmd+Shift+S on macOS).
pub(crate) fn shortcut_label(keys: &str) -> String {
    format!("{COMMAND_KEY}+{keys}")
}
/// The weak text colour the Classic theme sets (the app always used it).
const CLASSIC_WEAK: Color32 = Color32::from_rgb(163, 173, 186);

/// How the moving-current wires draw (COD-13): the wire tint from 0 V
/// (`cold`) to the highest net voltage (`hot`), its width, and the current
/// dots, in schematic units (they scale with the drawing).
pub(crate) struct WireFlowStyle {
    pub cold: Color32,
    pub hot: Color32,
    pub width: f32,
    pub dot: Color32,
    pub dot_radius: f32,
    pub dot_spacing: f32,
}

pub(crate) const WIRE_FLOW: WireFlowStyle = WireFlowStyle {
    cold: Color32::from_rgb(58, 66, 78),
    hot: TEAL,
    width: 2.0,
    dot: Color32::from_rgb(255, 204, 92),
    dot_radius: 2.2,
    dot_spacing: 16.0,
};

/// Cyber-brutalist data colours: colour means data, never decoration.
pub(crate) const CYAN: Color32 = Color32::from_rgb(0x19, 0xf0, 0xff);
pub(crate) const MAGENTA: Color32 = Color32::from_rgb(0xff, 0x2b, 0xd6);
pub(crate) const ACID: Color32 = Color32::from_rgb(0xb4, 0xff, 0x1e);
pub(crate) const ACID_YELLOW: Color32 = Color32::from_rgb(0xff, 0xe6, 0x1e);
pub(crate) const SIGNAL_RED: Color32 = Color32::from_rgb(0xff, 0x3b, 0x3b);
/// Cyber-brutalist chrome: neutral greys and white on near-black.
pub(crate) const INK: Color32 = Color32::from_rgb(4, 4, 6);
pub(crate) const INK_PANEL: Color32 = Color32::from_rgb(10, 10, 12);
pub(crate) const RULE: Color32 = Color32::from_rgb(78, 78, 84);
pub(crate) const RULE_DIM: Color32 = Color32::from_rgb(38, 38, 42);
pub(crate) const CHALK: Color32 = Color32::from_rgb(236, 236, 240);
pub(crate) const CHALK_DIM: Color32 = Color32::from_rgb(150, 150, 158);

/// JetBrains Mono NL (no ligatures), SIL Open Font License 1.1; see
/// `assets/fonts/JetBrainsMono-OFL.txt`.
const JETBRAINS_MONO: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMonoNL-Regular.ttf");
const JETBRAINS_MONO_NAME: &str = "JetBrainsMonoNL-Regular";

/// Every design token the painters and the widget kit read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// Which preset this is.
    pub kind: ThemeKind,
    // ---- Chrome (neutral in the Cyber-brutalist theme) ----
    /// Panel fill.
    pub panel_fill: Color32,
    /// Panel rule (border); `Stroke::NONE` for none.
    pub rule: Stroke,
    /// Corner radius of panels and pills.
    pub radius: u8,
    /// Corner brackets on panels (`Stroke::NONE` for none).
    pub bracket: Stroke,
    /// Length of each bracket arm (points).
    pub bracket_len: f32,
    /// Panel titles: an inverted tab (fill, text), or `None` for plain
    /// strong text (both presets; the mockups use plain capitals).
    pub title_tab: Option<(Color32, Color32)>,
    /// Titles and static labels in capitals. Readings and units never are.
    pub caps_titles: bool,
    /// Idle wires and part outlines; `None` uses the weak text colour.
    pub wire: Option<Color32>,
    /// Plot grids; `None` uses the visuals' non-interactive stroke.
    pub grid: Option<Color32>,
    /// Faint static scanlines over plots (never animated).
    pub scanlines: bool,
    // ---- Data colours ----
    /// Primary data: live traces, lit wires, readouts, gauge fills.
    pub data: Color32,
    /// Secondary data series: meters, a second channel, markers.
    pub data_alt: Color32,
    /// Moving current along wires (COD-13). The Classic overlay uses
    /// [`WIRE_FLOW`]; this token is the theme's current-flow colour.
    pub current: Color32,
    /// Status as data: ok.
    pub ok: Color32,
    /// Status as data: warning.
    pub warn: Color32,
    /// Status as data: failure.
    pub fail: Color32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::classic()
    }
}

impl Theme {
    /// The original look (default).
    pub const fn classic() -> Self {
        Self {
            kind: ThemeKind::Classic,
            panel_fill: PANEL,
            rule: Stroke::NONE,
            radius: 8,
            bracket: Stroke::NONE,
            bracket_len: 0.0,
            title_tab: None,
            caps_titles: false,
            wire: None,
            grid: None,
            scanlines: false,
            data: TEAL,
            data_alt: TEAL,
            current: TEAL,
            ok: TEAL,
            warn: AMBER,
            fail: LED_RED,
        }
    }

    /// Near-black, hard neutral rules, corner brackets, colour only for data.
    pub const fn cyber_brutalist() -> Self {
        Self {
            kind: ThemeKind::CyberBrutalist,
            panel_fill: INK_PANEL,
            rule: Stroke {
                width: 1.0,
                color: RULE,
            },
            radius: 2,
            bracket: Stroke {
                width: 2.0,
                color: CHALK,
            },
            bracket_len: 10.0,
            title_tab: None,
            caps_titles: true,
            wire: Some(CHALK_DIM),
            grid: Some(RULE_DIM),
            scanlines: true,
            data: CYAN,
            data_alt: MAGENTA,
            current: CYAN,
            ok: ACID,
            warn: ACID_YELLOW,
            fail: SIGNAL_RED,
        }
    }

    /// The preset for `kind`.
    pub const fn of(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Classic => Self::classic(),
            ThemeKind::CyberBrutalist => Self::cyber_brutalist(),
        }
    }

    /// A panel frame in this theme (brackets are painted by
    /// [`crate::kit::framed`]).
    pub fn frame(&self) -> Frame {
        Frame::new()
            .fill(self.panel_fill)
            .stroke(self.rule)
            .corner_radius(self.radius)
            .inner_margin(Margin::same(14))
    }

    /// `text` as a title or static label (capitals when the theme says so).
    pub fn caps(&self, text: &str) -> String {
        if self.caps_titles {
            text.to_uppercase()
        } else {
            text.to_owned()
        }
    }

    /// A panel title: the inverted tab, or plain strong text.
    pub fn title(&self, text: &str) -> RichText {
        let t = RichText::new(self.caps(text)).strong();
        match self.title_tab {
            Some((fill, ink)) => t.background_color(fill).color(ink),
            None => t,
        }
    }

    /// The egui visuals for this theme.
    pub fn visuals(&self) -> Visuals {
        match self.kind {
            ThemeKind::Classic => classic_visuals(),
            ThemeKind::CyberBrutalist => cyber_visuals(),
        }
    }

    /// The fonts for this theme.
    pub fn fonts(&self) -> FontDefinitions {
        fonts(self.kind)
    }
}

fn theme_id() -> Id {
    Id::unique("slabvolt-theme-tokens")
}

/// The active theme (Classic until [`apply`] stores another).
pub fn current(ctx: &Context) -> Theme {
    ctx.data(|d| d.get_temp::<Theme>(theme_id())).unwrap_or_default()
}

/// The panel frame of the active theme.
pub(crate) fn panel(ui: &Ui) -> Frame {
    current(ui.ctx()).frame()
}

/// A panel title in the active theme.
pub(crate) fn title(ui: &Ui, text: &str) -> RichText {
    current(ui.ctx()).title(text)
}

/// The visuals the app has always used: egui's dark visuals with a lighter
/// weak text colour.
pub fn classic_visuals() -> Visuals {
    Visuals {
        weak_text_color: Some(CLASSIC_WEAK),
        ..Visuals::dark()
    }
}

/// Flat, square, shadowless, neutral chrome: grey rules, white labels on
/// near-black, hover inverts to a solid white block with black text.
pub fn cyber_visuals() -> Visuals {
    let square = CornerRadius::ZERO;
    let w = |bg: Color32, border: Color32, fg: Color32| WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0, border),
        corner_radius: square,
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    };
    let mut v = Visuals::dark();
    v.weak_text_color = Some(CHALK_DIM);
    v.widgets.noninteractive = w(INK, RULE_DIM, CHALK);
    v.widgets.inactive = w(Color32::from_rgb(18, 18, 21), RULE, CHALK);
    v.widgets.hovered = w(CHALK, CHALK, Color32::BLACK);
    // egui draws strong text (panel titles, accordion headings,
    // `RichText::strong`) in the *active* widget's foreground, so a pressed
    // widget keeps light text: a mid-grey block with chalk text, not the
    // inverted black-on-grey, which left every strong label black on the
    // near-black panels.
    v.widgets.active = w(RULE, CHALK, CHALK);
    v.widgets.open = w(CHALK, CHALK, Color32::BLACK);
    v.selection = Selection {
        bg_fill: CHALK,
        stroke: Stroke::new(1.0, Color32::BLACK),
    };
    v.hyperlink_color = CYAN;
    v.faint_bg_color = Color32::from_rgb(16, 16, 19);
    v.extreme_bg_color = Color32::BLACK;
    // egui 0.38 moved the code background into Visuals::code. Its defaults
    // (corner radius 1, a 2-point left/right margin) would change the look, so
    // keep 0.37's: square corners and the 1-point expansion on every side.
    v.code.bg_color = Color32::BLACK;
    v.code.corner_radius = egui::CornerRadius::ZERO;
    v.code.margin = egui::Margin::same(1);
    v.warn_fg_color = ACID_YELLOW;
    v.error_fg_color = SIGNAL_RED;
    v.window_corner_radius = square;
    v.menu_corner_radius = square;
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.window_fill = INK;
    v.window_stroke = Stroke::new(1.0, RULE);
    v.panel_fill = INK;
    v.slider_trailing_fill = true;
    v.handle_shape = HandleShape::Rect { aspect_ratio: 0.5 };
    // egui 0.38: Visuals::striped is deprecated; stripes are set per grid and table.
    v.grid.striped = false;
    v.table.striped = false;
    v
}

/// egui's fonts for Classic. The Cyber-brutalist theme puts the bundled
/// JetBrains Mono first for all text (the default fonts stay as fallbacks
/// for symbols it lacks).
pub fn fonts(kind: ThemeKind) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    if kind == ThemeKind::CyberBrutalist {
        fonts.font_data.insert(
            JETBRAINS_MONO_NAME.to_owned(),
            std::sync::Arc::new(FontData::from_static(JETBRAINS_MONO)),
        );
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, JETBRAINS_MONO_NAME.to_owned());
        }
    }
    fonts
}

/// Switch the whole app to `kind`: visuals, fonts, animation (the
/// Cyber-brutalist theme snaps open and shut, no easing) and the tokens.
/// Call it once per change, not every frame (fonts rebuild the atlas).
pub fn apply(ctx: &Context, kind: ThemeKind) {
    let theme = Theme::of(kind);
    let reduced = crate::motion::reduced(ctx);
    let animation_time = match kind {
        _ if reduced => 0.0,
        ThemeKind::Classic => egui::Style::default().animation_time,
        ThemeKind::CyberBrutalist => 0.0,
    };
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.visuals = theme.visuals();
        s.animation_time = animation_time;
        // Reduce motion: scrolling a widget into view jumps there.
        s.scroll_animation = if reduced {
            egui::style::ScrollAnimation::none()
        } else {
            egui::style::ScrollAnimation::default()
        };
        // egui 0.38 raised the default vertical item spacing from 3 to 4 points;
        // keep 0.37's so the layout (and the shape-dump baseline) stays the same.
        s.spacing.item_spacing.y = 3.0;
    });
    ctx.set_fonts(theme.fonts());
    ctx.data_mut(|d| d.insert_temp(theme_id(), theme));
}

#[cfg(test)]
mod tests {

    /// Red LEDs keep the theme red exactly; green and blue ones draw in
    /// their own colour.
    #[test]
    fn an_led_draws_in_its_wavelengths_colour() {
        use super::{LED_RED, led_colour};
        assert_eq!(led_colour(625e-9), LED_RED);
        assert_eq!(led_colour(610e-9), LED_RED);
        let g = led_colour(568e-9);
        assert!(g.g() == 255 && g.r() > 180 && g.b() < 120, "green {g:?}");
        let b = led_colour(465e-9);
        assert!(b.b() == 255 && b.r() < 100 && b.g() > b.r(), "blue {b:?}");
    }

    use super::*;

    #[test]
    fn classic_is_the_default_and_keeps_the_original_look() {
        assert_eq!(ThemeKind::default(), ThemeKind::Classic);
        let ctx = Context::default();
        let t = current(&ctx);
        assert_eq!(t, Theme::classic());
        assert_eq!((t.data, t.panel_fill, t.radius), (TEAL, PANEL, 8));
        assert_eq!((t.wire, t.grid, t.title_tab), (None, None, None));
        assert_eq!((t.rule, t.bracket), (Stroke::NONE, Stroke::NONE));
        assert!(!t.caps_titles && !t.scanlines);
        // The Classic panel is the frame the app always drew.
        let old = Frame::new().fill(PANEL).corner_radius(8).inner_margin(Margin::same(14));
        assert_eq!(t.frame(), old);
        assert_eq!(fonts(ThemeKind::Classic), FontDefinitions::default());
        assert_eq!(t.visuals(), classic_visuals());
    }

    #[test]
    fn cyber_chrome_is_neutral_and_colour_is_only_data() {
        let t = Theme::cyber_brutalist();
        assert_eq!((t.data, t.data_alt), (CYAN, MAGENTA));
        assert_eq!(CYAN, Color32::from_hex("#19f0ff").unwrap());
        assert_eq!(MAGENTA, Color32::from_hex("#ff2bd6").unwrap());
        let neutral = |c: Color32| c.r() == c.g() && c.g().abs_diff(c.b()) <= 8;
        assert!(neutral(t.rule.color) && neutral(t.bracket.color) && neutral(t.panel_fill));
        assert!(t.wire.is_some_and(neutral) && t.grid.is_some_and(neutral));
        assert!((1.0..=2.0).contains(&t.rule.width) && (1.0..=2.0).contains(&t.bracket.width));
        assert!(t.radius <= 2, "hard edges, at most a hint of rounding");
        let v = cyber_visuals();
        assert_eq!((v.window_shadow, v.popup_shadow), (Shadow::NONE, Shadow::NONE));
        for w in [
            v.widgets.noninteractive,
            v.widgets.inactive,
            v.widgets.hovered,
            v.widgets.active,
            v.widgets.open,
        ] {
            assert_eq!(w.corner_radius, CornerRadius::ZERO);
            assert_eq!(w.expansion, 0.0);
            assert!(neutral(w.bg_fill) && neutral(w.bg_stroke.color), "{w:?}");
        }
        // Hover inverts to a solid block with black text.
        assert_eq!(v.widgets.hovered.fg_stroke.color, Color32::BLACK);
        let f = fonts(ThemeKind::CyberBrutalist);
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            assert_eq!(f.families[&family][0], JETBRAINS_MONO_NAME);
        }
        assert!(f.font_data.contains_key(JETBRAINS_MONO_NAME));
    }

    /// WCAG 2.x relative luminance of an opaque sRGB colour.
    fn luminance(c: Color32) -> f64 {
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    /// WCAG contrast ratio between two opaque colours (1 to 21).
    fn contrast(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn contrast_ratio_matches_the_wcag_reference_points() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 1e-9);
        assert!((contrast(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-9);
        // #767676 on white is the classic 4.54:1 AA reference.
        assert!((contrast(Color32::from_gray(0x76), Color32::WHITE) - 4.54).abs() < 0.01);
    }

    /// Every theme's body, weak and strong text reads at WCAG AA (4.5:1) on
    /// every background it is drawn on, and each widget state's text reads
    /// on its own fill.
    #[test]
    fn every_theme_keeps_text_readable_at_wcag_aa() {
        const AA: f64 = 4.5;
        for kind in ThemeKind::ALL {
            let t = Theme::of(kind);
            let v = t.visuals();
            let texts = [
                ("text", v.text_color()),
                ("weak", v.weak_text_color()),
                ("strong", v.strong_text_color()),
            ];
            let backgrounds = [
                ("theme panel", t.panel_fill),
                ("panel", v.panel_fill),
                ("window", v.window_fill),
                ("extreme", v.extreme_bg_color),
                ("faint", v.faint_bg_color),
                ("noninteractive", v.widgets.noninteractive.bg_fill),
            ];
            for (tn, tc) in texts {
                for (bn, bc) in backgrounds {
                    let r = contrast(tc, bc);
                    assert!(r >= AA, "{kind:?}: {tn} text {tc:?} on {bn} {bc:?} is {r:.2}:1");
                }
            }
            for (wn, w) in [
                ("noninteractive", v.widgets.noninteractive),
                ("inactive", v.widgets.inactive),
                ("hovered", v.widgets.hovered),
                ("active", v.widgets.active),
                ("open", v.widgets.open),
            ] {
                let r = contrast(w.fg_stroke.color, w.bg_fill);
                assert!(r >= AA, "{kind:?}: {wn} widget text on its fill is {r:.2}:1");
            }
        }
    }
    #[test]
    fn titles_are_capitals_only_in_cyber() {
        assert_eq!(Theme::classic().title("Bench PSU").text(), "Bench PSU");
        assert_eq!(Theme::cyber_brutalist().title("Bench PSU").text(), "BENCH PSU");
    }

    #[test]
    fn applying_a_theme_and_back_restores_classic() {
        let ctx = Context::default();
        apply(&ctx, ThemeKind::CyberBrutalist);
        assert_eq!(current(&ctx), Theme::cyber_brutalist());
        assert_eq!(ctx.style_of(egui::Theme::Dark).visuals, cyber_visuals());
        assert_eq!(ctx.style_of(egui::Theme::Dark).animation_time, 0.0);
        apply(&ctx, ThemeKind::Classic);
        assert_eq!(current(&ctx), Theme::classic());
        assert_eq!(ctx.style_of(egui::Theme::Dark).visuals, classic_visuals());
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).animation_time,
            egui::Style::default().animation_time
        );
    }
}
