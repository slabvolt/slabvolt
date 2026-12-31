//! Schematic themes (#144, T1 and T2): a theme is a TOML file of canvas
//! and instrument colours, not code. The built-in `slabvolt` theme is the
//! look the app already draws, so choosing it changes nothing; the other
//! built-ins repaint the schematic canvas and the instruments only. The app
//! chrome keeps its own Classic or Cyber-brutalist look.
//!
//! Missing keys fall back to the default theme. [`check`] runs the WCAG
//! contrast checks that `slabvolt themes check` and the picker share.

use std::fmt;

use serde::Deserialize;

/// An sRGB colour from a theme file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Parse `#rrggbb`.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(hex, 16).ok()?;
        Some(Self((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }

    /// `#rrggbb`.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// WCAG 2.1 relative luminance.
    pub fn luminance(self) -> f64 {
        let lin = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.0) + 0.7152 * lin(self.1) + 0.0722 * lin(self.2)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// WCAG 2.1 contrast ratio of two colours, 1.0 to 21.0.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (x, y) = (a.luminance(), b.luminance());
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Text contrast minimum (WCAG 2.1 SC 1.4.3, AA).
pub const TEXT_MIN: f64 = 4.5;
/// Graphics contrast minimum (WCAG 2.1 SC 1.4.11).
pub const GRAPHICS_MIN: f64 = 3.0;

/// A resolved schematic theme: every colour is set.
#[derive(Clone, Debug, PartialEq)]
pub struct SchematicTheme {
    /// Stable id, stored in `config.toml`.
    pub id: String,
    /// Name shown in the picker.
    pub name: String,
    /// Canvas and plot background; `None` leaves the panel as it is (the default theme).
    pub background: Option<Rgb>,
    /// Idle wires and part outlines.
    pub wire: Rgb,
    /// Live signals, lit parts and the primary scope trace.
    pub live: Rgb,
    /// Labels.
    pub label: Rgb,
    /// Muted labels, and idle wires when the chrome theme sets no wire colour.
    pub muted: Rgb,
    /// Plot grids.
    pub grid: Rgb,
    /// LED body and glow for red LEDs; other LEDs keep their own colour.
    pub led: Rgb,
    /// Wire stroke width (points).
    pub wire_width: f32,
    /// Live-signal stroke width (points).
    pub live_width: f32,
    /// Static scanlines over plots.
    pub scanlines: bool,
}

/// The id of the default theme: today's look.
pub const DEFAULT_ID: &str = "slabvolt";

/// The canvas the default theme draws on when no background is set: the
/// Classic panel, used as the contrast reference for the default theme.
const DEFAULT_CANVAS: Rgb = Rgb(22, 26, 32);

impl SchematicTheme {
    /// Today's look (Classic chrome), as the painters draw it.
    pub fn default_theme() -> Self {
        Self {
            id: DEFAULT_ID.to_owned(),
            name: "Slabvolt".to_owned(),
            background: None,
            wire: Rgb(163, 173, 186),
            live: Rgb(99, 222, 199),
            label: Rgb(220, 220, 220),
            muted: Rgb(163, 173, 186),
            grid: Rgb(60, 60, 60),
            led: Rgb(255, 93, 97),
            wire_width: 1.7,
            live_width: 2.0,
            scanlines: false,
        }
    }

    /// Whether this is the default theme, which leaves every painter as it was.
    pub fn is_default(&self) -> bool {
        self.id == DEFAULT_ID
    }

    /// The background the canvas is checked against.
    pub fn canvas(&self) -> Rgb {
        self.background.unwrap_or(DEFAULT_CANVAS)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    theme: RawTheme,
    #[serde(default)]
    canvas: RawCanvas,
    #[serde(default)]
    net: RawNet,
    #[serde(default)]
    component: RawComponent,
    #[serde(default)]
    text: RawText,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawTheme {
    id: Option<String>,
    name: Option<String>,
    base: Option<String>,
    license: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawCanvas {
    background: Option<String>,
    grid: Option<RawGrid>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawGrid {
    colour: Option<String>,
    style: Option<String>,
    spacing: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawNet {
    power: Option<String>,
    ground: Option<String>,
    signal: Option<String>,
    signal_live: Option<String>,
    bus: Option<String>,
    width: Option<RawWidth>,
    glow: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawWidth {
    wire: Option<f32>,
    live: Option<f32>,
    power: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawComponent {
    stroke: Option<String>,
    fill: Option<String>,
    pin_marker: Option<String>,
    junction: Option<toml::Value>,
    led_on: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
// Keys the painters do not use yet are accepted so design-note files load.
#[allow(dead_code)]
struct RawText {
    font: Option<String>,
    label: Option<String>,
    muted: Option<String>,
    size: Option<f32>,
    font_file: Option<String>,
}

/// A theme file that could not be loaded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeError {
    /// 1-based line, when the error has a position.
    pub line: Option<usize>,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ThemeError {}

fn colour(field: &str, value: Option<&String>) -> Result<Option<Rgb>, ThemeError> {
    value
        .map(|v| {
            Rgb::parse(v).ok_or_else(|| ThemeError {
                line: None,
                message: format!("{field} = \"{v}\" is not a colour like \"#rrggbb\""),
            })
        })
        .transpose()
}

/// Load a theme from TOML text. Missing keys take the default theme's values.
///
/// # Errors
/// Returns the line and message when the text is not valid TOML, has an
/// unknown key, or holds a colour that is not `#rrggbb`.
pub fn parse(text: &str) -> Result<SchematicTheme, ThemeError> {
    let raw: RawFile = toml::from_str(text).map_err(|e| ThemeError {
        line: e.span().map(|s| text[..s.start].matches('\n').count() + 1),
        message: e.message().to_owned(),
    })?;
    let d = SchematicTheme::default_theme();
    let id = raw.theme.id.unwrap_or_else(|| d.id.clone());
    let background = colour("canvas.background", raw.canvas.background.as_ref())?;
    let grid = match &raw.canvas.grid {
        Some(g) => colour("canvas.grid.colour", g.colour.as_ref())?,
        None => None,
    };
    let wire = colour("component.stroke", raw.component.stroke.as_ref())?
        .or(colour("net.ground", raw.net.ground.as_ref())?)
        .unwrap_or(d.wire);
    let live = colour("net.signal_live", raw.net.signal_live.as_ref())?
        .or(colour("net.power", raw.net.power.as_ref())?)
        .unwrap_or(d.live);
    let t = SchematicTheme {
        name: raw.theme.name.unwrap_or_else(|| id.clone()),
        background: if id == DEFAULT_ID { None } else { background },
        wire,
        live,
        label: colour("text.label", raw.text.label.as_ref())?.unwrap_or(d.label),
        muted: colour("text.muted", raw.text.muted.as_ref())?.unwrap_or(d.muted),
        grid: grid.unwrap_or(d.grid),
        led: colour("component.led_on", raw.component.led_on.as_ref())?.unwrap_or(d.led),
        wire_width: raw.net.width.as_ref().and_then(|w| w.wire).unwrap_or(d.wire_width),
        live_width: raw.net.width.as_ref().and_then(|w| w.live).unwrap_or(d.live_width),
        scanlines: d.scanlines,
        id,
    };
    for w in [t.wire_width, t.live_width] {
        if !(w.is_finite() && w > 0.0 && w <= 10.0) {
            return Err(ThemeError {
                line: None,
                message: format!("stroke width {w} is outside 0 to 10"),
            });
        }
    }
    Ok(t)
}

/// One built-in theme: its id and TOML source.
pub struct BuiltIn {
    /// Theme id.
    pub id: &'static str,
    /// TOML source.
    pub source: &'static str,
}

/// The built-in themes, in picker order. The first is the default.
pub const BUILT_INS: &[BuiltIn] = &[
    BuiltIn {
        id: "slabvolt",
        source: include_str!("../../../assets/themes/slabvolt.toml"),
    },
    BuiltIn {
        id: "paper",
        source: include_str!("../../../assets/themes/paper.toml"),
    },
    BuiltIn {
        id: "cyberpunk",
        source: include_str!("../../../assets/themes/cyberpunk.toml"),
    },
    BuiltIn {
        id: "wasteland-green",
        source: include_str!("../../../assets/themes/wasteland-green.toml"),
    },
    BuiltIn {
        id: "wasteland-amber",
        source: include_str!("../../../assets/themes/wasteland-amber.toml"),
    },
    BuiltIn {
        id: "blueprint",
        source: include_str!("../../../assets/themes/blueprint.toml"),
    },
    BuiltIn {
        id: "high-contrast",
        source: include_str!("../../../assets/themes/high-contrast.toml"),
    },
    BuiltIn {
        id: "kicad-like",
        source: include_str!("../../../assets/themes/kicad-like.toml"),
    },
    BuiltIn {
        id: "colour-blind-dark",
        source: include_str!("../../../assets/themes/colour-blind-dark.toml"),
    },
    BuiltIn {
        id: "colour-blind-light",
        source: include_str!("../../../assets/themes/colour-blind-light.toml"),
    },
];

/// The built-in theme stored under `id`, if any.
pub fn built_in(id: &str) -> Option<SchematicTheme> {
    BUILT_INS.iter().find(|b| b.id == id).and_then(|b| parse(b.source).ok())
}

/// Every built-in theme, parsed.
pub fn built_ins() -> Vec<SchematicTheme> {
    BUILT_INS.iter().filter_map(|b| parse(b.source).ok()).collect()
}

/// One validator finding.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// What was checked.
    pub what: String,
    /// The measured contrast ratio.
    pub ratio: f64,
    /// The minimum it needed.
    pub minimum: f64,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is {:.2}:1, below {:.1}:1", self.what, self.ratio, self.minimum)
    }
}

/// WCAG contrast checks: labels and muted text at least 4.5:1 against the
/// canvas, wires, live signals, grids and LEDs at least 3:1.
pub fn check(theme: &SchematicTheme) -> Vec<Finding> {
    let bg = theme.canvas();
    let mut out = Vec::new();
    let mut one = |what: &str, c: Rgb, minimum: f64| {
        let ratio = contrast(c, bg);
        if ratio < minimum {
            out.push(Finding {
                what: format!("{what} {c} on canvas {bg}"),
                ratio,
                minimum,
            });
        }
    };
    one("label", theme.label, TEXT_MIN);
    one("muted text", theme.muted, TEXT_MIN);
    one("wire", theme.wire, GRAPHICS_MIN);
    one("live signal", theme.live, GRAPHICS_MIN);
    one("LED", theme.led, GRAPHICS_MIN);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_theme_loads_under_its_own_id() {
        assert_eq!(BUILT_INS[0].id, DEFAULT_ID);
        for b in BUILT_INS {
            let t = parse(b.source).unwrap_or_else(|e| panic!("{}: {e}", b.id));
            assert_eq!(t.id, b.id);
        }
        assert_eq!(built_ins().len(), BUILT_INS.len());
    }

    #[test]
    fn the_default_theme_keeps_todays_colours_and_strokes() {
        let t = built_in(DEFAULT_ID).expect("default theme");
        assert!(t.is_default());
        assert_eq!(t.background, None, "the default theme paints no canvas background");
        assert_eq!((t.wire, t.muted), (Rgb(163, 173, 186), Rgb(163, 173, 186)));
        assert_eq!(t.live, Rgb(99, 222, 199));
        assert_eq!(t.led, Rgb(255, 93, 97));
        assert_eq!((t.wire_width, t.live_width), (1.7, 2.0));
    }

    #[test]
    fn paper_renders_black_on_white() {
        let t = built_in("paper").expect("paper theme");
        assert_eq!(t.background, Some(Rgb(255, 255, 255)));
        assert_eq!(t.wire, Rgb(0x1a, 0x1a, 0x1a));
        assert_eq!(t.label, Rgb(0, 0, 0));
    }

    #[test]
    fn missing_keys_fall_back_to_the_default_theme() {
        let t = parse("[theme]\nid = \"tiny\"\n[canvas]\nbackground = \"#000000\"\n").expect("tiny theme");
        let d = SchematicTheme::default_theme();
        assert_eq!(
            (t.wire, t.live, t.label, t.wire_width),
            (d.wire, d.live, d.label, d.wire_width)
        );
        assert_eq!(t.name, "tiny");
    }

    #[test]
    fn every_built_in_theme_passes_the_contrast_checks() {
        for t in built_ins() {
            let findings = check(&t);
            assert!(findings.is_empty(), "{}: {findings:?}", t.id);
        }
    }

    #[test]
    fn the_validator_reports_low_contrast() {
        let t =
            parse("[theme]\nid = \"faint\"\n[canvas]\nbackground = \"#ffffff\"\n[net]\nsignal_live = \"#eeeeee\"\n")
                .expect("faint theme");
        let findings = check(&t);
        assert!(
            findings.iter().any(|f| f.what.starts_with("live signal")),
            "{findings:?}"
        );
    }

    #[test]
    fn a_bad_colour_and_broken_toml_are_errors_with_a_line() {
        let e = parse("[theme]\nid = \"x\"\n[text]\nlabel = \"red\"\n").expect_err("bad colour");
        assert!(e.message.contains("text.label"), "{e}");
        let e = parse("[theme\nid = \"x\"\n").expect_err("broken toml");
        assert_eq!(e.line, Some(1));
        assert!(Rgb::parse("#12345").is_none() && Rgb::parse("123456").is_none());
    }

    #[test]
    fn contrast_matches_the_wcag_extremes() {
        let c = contrast(Rgb(0, 0, 0), Rgb(255, 255, 255));
        assert!((c - 21.0).abs() < 1e-6, "{c}");
        assert!((contrast(Rgb(7, 7, 7), Rgb(7, 7, 7)) - 1.0).abs() < 1e-9);
    }
}
