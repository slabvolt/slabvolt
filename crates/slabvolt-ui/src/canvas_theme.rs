//! The active schematic theme and symbol style (#144), stored in the egui
//! context like the chrome theme tokens.
//!
//! The default schematic theme and the ANSI/IEEE 315 symbol style are what
//! the app always drew, so with both at their defaults every painter takes
//! the same path and paints the same shapes as before.

use egui::{Color32, Context, Id};
use slabvolt_circuit::schematic_theme::{self, Rgb, SchematicTheme};

/// Symbol drawing standard, a setting separate from the colour theme.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SymbolStyle {
    /// ANSI/IEEE 315: the zigzag resistor, as the app always drew it (default).
    #[default]
    Ansi,
    /// IEC 60617: the rectangular resistor.
    Iec,
}

impl SymbolStyle {
    /// Both styles, in menu order.
    pub const ALL: [Self; 2] = [Self::Ansi, Self::Iec];

    /// The name stored in `config.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ansi => "ansi",
            Self::Iec => "iec",
        }
    }

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ansi => "ANSI/IEEE 315",
            Self::Iec => "IEC 60617",
        }
    }

    /// The style stored under `name`, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Active {
    theme: SchematicTheme,
    symbols: SymbolStyle,
}

fn active_id() -> Id {
    Id::unique("slabvolt-schematic-theme")
}

fn colour(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// Make `id` the schematic theme (the default when the id is unknown) and
/// `symbols` the symbol style.
pub fn apply(ctx: &Context, id: &str, symbols: SymbolStyle) {
    let theme = schematic_theme::built_in(id).unwrap_or_else(SchematicTheme::default_theme);
    ctx.data_mut(|d| d.insert_temp(active_id(), Active { theme, symbols }));
}

fn active(ctx: &Context) -> Option<Active> {
    ctx.data(|d| d.get_temp::<Active>(active_id()))
}

/// The active schematic theme when it is not the default, else `None`:
/// painters then keep the colours they always used.
pub fn custom(ctx: &Context) -> Option<SchematicTheme> {
    active(ctx).map(|a| a.theme).filter(|t| !t.is_default())
}

/// The active symbol style.
pub fn symbol_style(ctx: &Context) -> SymbolStyle {
    active(ctx).map_or(SymbolStyle::default(), |a| a.symbols)
}

/// Whether symbols use the IEC 60617 rectangular resistor.
pub fn iec_symbols(ctx: &Context) -> bool {
    symbol_style(ctx) == SymbolStyle::Iec
}

/// Canvas label colour: `fallback` unless a custom schematic theme is active.
pub fn label(ctx: &Context, fallback: Color32) -> Color32 {
    custom(ctx).map_or(fallback, |t| colour(t.label))
}

/// Canvas muted colour: `fallback` unless a custom schematic theme is active.
pub fn muted(ctx: &Context, fallback: Color32) -> Color32 {
    custom(ctx).map_or(fallback, |t| colour(t.muted))
}

/// Idle wire and outline colour: `fallback` unless a custom schematic theme is active.
pub fn wire(ctx: &Context, fallback: Color32) -> Color32 {
    custom(ctx).map_or(fallback, |t| colour(t.wire))
}

/// Live signal colour: `fallback` unless a custom schematic theme is active.
pub fn live(ctx: &Context, fallback: Color32) -> Color32 {
    custom(ctx).map_or(fallback, |t| colour(t.live))
}

/// Plot grid colour: `fallback` unless a custom schematic theme is active.
pub fn grid(ctx: &Context, fallback: Color32) -> Color32 {
    custom(ctx).map_or(fallback, |t| colour(t.grid))
}

/// Idle wire stroke width: `fallback` unless a custom schematic theme is active.
pub fn wire_width(ctx: &Context, fallback: f32) -> f32 {
    custom(ctx).map_or(fallback, |t| t.wire_width)
}

/// Live signal stroke width: `fallback` unless a custom schematic theme is active.
pub fn live_width(ctx: &Context, fallback: f32) -> f32 {
    custom(ctx).map_or(fallback, |t| t.live_width)
}

/// The canvas background a custom schematic theme paints, if any.
pub fn background(ctx: &Context) -> Option<Color32> {
    custom(ctx).and_then(|t| t.background).map(colour)
}

/// Fill `rect` with the custom theme's canvas background (nothing for the default theme).
pub fn paint_background(painter: &egui::Painter, rect: egui::Rect) {
    if let Some(bg) = background(painter.ctx()) {
        painter.rect_filled(rect, 0.0, bg);
    }
}

/// Recolour an LED colour for a custom theme: red LEDs (the stock LED red)
/// take the theme's LED colour; other LEDs keep their wavelength colour.
pub fn led(ctx: &Context, fallback: Color32) -> Color32 {
    match custom(ctx) {
        Some(t) if fallback == crate::theme::LED_RED => colour(t.led),
        _ => fallback,
    }
}

/// Channel colours for one instrument. In the Cyber-brutalist chrome theme
/// each channel keeps its own data colour (cyan, magenta, acid green, acid
/// yellow); otherwise every channel uses `fallback`, as before. A custom
/// schematic theme colours every channel with its live colour.
pub fn channel(ctx: &Context, index: usize, fallback: Color32) -> Color32 {
    if let Some(t) = custom(ctx) {
        return colour(t.live);
    }
    let chrome = crate::theme::current(ctx);
    if chrome.kind != crate::prefs::ThemeKind::CyberBrutalist {
        return fallback;
    }
    const SET: [Color32; 4] = [
        crate::theme::CYAN,
        crate::theme::MAGENTA,
        crate::theme::ACID,
        crate::theme::ACID_YELLOW,
    ];
    SET[index % SET.len()]
}

/// The channel colour when it differs from the look before #144: `Some`
/// for a custom schematic theme or the Cyber-brutalist chrome theme, `None`
/// when the channel keeps its previous colour.
pub fn channel_override(ctx: &Context, index: usize, fallback: Color32) -> Option<Color32> {
    let changed = custom(ctx).is_some() || crate::theme::current(ctx).kind == crate::prefs::ThemeKind::CyberBrutalist;
    changed.then(|| channel(ctx, index, fallback))
}
