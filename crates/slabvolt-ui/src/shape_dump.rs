//! Shape-dump regression harness (tests only): paints every demo schematic,
//! in every theme and a grid of live states, and writes what the painter
//! received as stable text. Each case's dump is reduced to a digest kept in
//! `shape_dump/baseline.txt`, so a symbol moved into pack data must paint
//! exactly what the hand-written painter did.
//!
//! - `SLABVOLT_SHAPE_DUMP=<dir>` (or the old `OHMFORGE_SHAPE_DUMP`) also writes each case's full dump there
//!   (one file per case), for a `diff -r` against another tree.
//! - `SLABVOLT_SHAPE_DUMP_RECORD=1` (or `OHMFORGE_SHAPE_DUMP_RECORD`) rewrites the baseline instead of
//!   checking it. Record only when a drawing change is intended, and say so
//!   in the commit.

use std::fmt::Write as _;

use egui::epaint::{ClippedShape, Shape};
use egui::{CentralPanel, Context, Pos2, RawInput, Rect, vec2};

use crate::kind::{DemoKind, PICKER};
use crate::meters_ui::MeterView;
use crate::prefs::ThemeKind;
use crate::supply::{SupplyMode, SupplyStatus};

/// `SLABVOLT_<name>`, falling back to the pre-rename `OHMFORGE_<name>`.
fn env_var(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(format!("SLABVOLT_{name}")).or_else(|| std::env::var_os(format!("OHMFORGE_{name}")))
}
/// One painted case: which demo, theme and live state.
#[derive(Clone, Debug)]
struct Case {
    kind: DemoKind,
    theme: ThemeKind,
    brightness: f32,
    current_ma: f64,
    supply: SupplyStatus,
    closed: bool,
    position: Option<f64>,
    duty: Option<f64>,
}

impl Case {
    fn name(&self) -> String {
        let supply = match self.supply.mode {
            SupplyMode::Off => "off".to_owned(),
            SupplyMode::Cv => format!("cv{:.2}", self.supply.volts),
            SupplyMode::Cc => format!("cc{:.2}", self.supply.volts),
        };
        let mut s = format!(
            "{:?}.{:?}.b{}.{}.{}",
            self.kind,
            self.theme,
            self.brightness,
            supply,
            if self.closed { "closed" } else { "open" }
        );
        if let Some(p) = self.position {
            let _ = write!(s, ".pos{p}");
        }
        if let Some(d) = self.duty {
            let _ = write!(s, ".duty{d}");
        }
        s
    }
}

fn supplies() -> [SupplyStatus; 3] {
    let on = |volts, amps, mode| SupplyStatus {
        volts,
        amps,
        amps_avg: None,
        mode,
        outside_rated: false,
    };
    [
        on(0.0, 0.0, SupplyMode::Off),
        on(3.3, 4.123e-3, SupplyMode::Cv),
        on(2.71, 0.1234, SupplyMode::Cc),
    ]
}

/// Every demo in the picker, both themes, LED off / half / full, the three
/// supply modes, switch open and closed, pot positions and a PWM duty.
fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for theme in ThemeKind::ALL {
        for kind in PICKER {
            let closed: &[bool] = match kind {
                DemoKind::ButtonPoll | DemoKind::ButtonIrq | DemoKind::Ne555Monostable => &[false, true],
                _ => &[false],
            };
            let positions: &[Option<f64>] = match kind {
                DemoKind::Dimmer | DemoKind::Fade | DemoKind::Ne555Pwm => &[None, Some(0.0), Some(0.37), Some(1.0)],
                _ => &[None],
            };
            let duties: &[Option<f64>] = match kind {
                DemoKind::Ne555Astable | DemoKind::Ne555Pwm | DemoKind::Clock555 => &[None, Some(48.5)],
                _ => &[None],
            };
            for brightness in [0.0, 0.5, 1.0] {
                for supply in supplies() {
                    for &closed in closed {
                        for &position in positions {
                            for &duty in duties {
                                out.push(Case {
                                    kind,
                                    theme,
                                    brightness,
                                    current_ma: 4.0 * f64::from(brightness),
                                    supply,
                                    closed,
                                    position,
                                    duty,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// The shapes of the last of a few frames (the first measures the drawing,
/// later ones fit it; the theme's fonts load on the second).
fn paint(case: &Case) -> Vec<ClippedShape> {
    let ctx = Context::default();
    crate::theme::apply(&ctx, case.theme);
    let view = MeterView {
        arm: None,
        pending_a: None,
        meters: &[],
        readings: &[],
        bench: Default::default(),
        wires: None,
        dc: None,
        signal_flow: None,
    };
    let board = crate::boards::board(case.kind, case.position);
    let mut shapes = Vec::new();
    for _ in 0..4 {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 900.0))),
            time: Some(0.0),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            CentralPanel::default().show(ui, |ui| {
                draw(ui, case, &board, &view);
            });
        });
        out.textures_delta.clear();
        shapes = out.shapes;
    }
    shapes
}

fn draw(ui: &mut egui::Ui, case: &Case, board: &crate::wiring::Schematic, view: &MeterView<'_>) {
    let (b, i, s) = (case.brightness, case.current_ma, case.supply);
    match case.kind {
        DemoKind::Blink => {
            crate::blink::show_schematic(ui, board, i, b, s, view);
        }
        DemoKind::Dimmer | DemoKind::Fade => {
            crate::adc_pwm::show_schematic(ui, board, i, b, case.position, s, view);
        }
        DemoKind::ButtonPoll | DemoKind::ButtonIrq => {
            crate::button::show_schematic(ui, board, i, b, case.closed, s, view);
        }
        DemoKind::Ne555Astable
        | DemoKind::Ne555Monostable
        | DemoKind::Ne555Pwm
        | DemoKind::Clock555
        | DemoKind::Open => {
            let file = crate::session_sim::parsed(case.kind).expect("the demo file parses");
            let led = crate::ne555::LedState {
                duty: case.duty,
                instant_ma: i,
            };
            crate::ne555::show(ui, file, board, i, b, led, &[], case.closed, s, view);
        }
    }
}

/// `shapes` as text, one shape per line, nested shapes indented. Floats are
/// printed in Rust's shortest round-trip form, so equal text is equal paint.
fn dump(shapes: &[ClippedShape]) -> String {
    let mut out = String::new();
    for c in shapes {
        let _ = writeln!(out, "clip {:?}", c.clip_rect);
        shape(&c.shape, 1, &mut out);
    }
    out
}

fn shape(s: &Shape, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match s {
        Shape::Vec(v) => {
            let _ = writeln!(out, "{pad}vec {}", v.len());
            for s in v {
                shape(s, depth + 1, out);
            }
        }
        Shape::Text(t) => {
            let g = &t.galley;
            let sections: Vec<String> = g
                .job
                .sections
                .iter()
                .map(|s| format!("{:?} {:?} {:?}", s.byte_range, s.format.font_id, s.format.color))
                .collect();
            let glyphs: Vec<String> = g
                .rows
                .iter()
                .flat_map(|r| r.glyphs.iter().map(move |gl| (r.pos, gl)))
                .map(|(o, gl)| format!("{}@{:?}+{:?}", gl.chr, gl.pos, o))
                .collect();
            let _ = writeln!(
                out,
                "{pad}text {:?} at {:?} rect {:?} fallback {:?} override {:?} opacity {:?} angle {:?} underline {:?} sections {sections:?} glyphs {}",
                g.text(),
                t.pos,
                g.rect,
                t.fallback_color,
                t.override_text_color,
                t.opacity_factor,
                t.angle,
                t.underline,
                glyphs.join(" ")
            );
        }
        Shape::Mesh(m) => {
            let _ = writeln!(out, "{pad}mesh {:?} {:?} {:?}", m.texture_id, m.indices, m.vertices);
        }
        Shape::Callback(_) => {
            let _ = writeln!(out, "{pad}callback");
        }
        other => {
            let _ = writeln!(out, "{pad}{other:?}");
        }
    }
}

/// 64-bit FNV-1a: stable across platforms and runs.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

const BASELINE: &str = "src/shape_dump/baseline.txt";

/// Every demo, theme and state paints what the baseline recorded.
#[test]
fn every_demo_paints_the_baseline_shapes() {
    let dir = env_var("SHAPE_DUMP").map(std::path::PathBuf::from);
    if let Some(d) = &dir {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut table = String::new();
    for case in cases() {
        let text = dump(&paint(&case));
        assert!(text.lines().count() > 10, "{} painted almost nothing", case.name());
        if let Some(d) = &dir {
            std::fs::write(d.join(format!("{}.txt", case.name())), &text).unwrap();
        }
        let _ = writeln!(table, "{} {:016x} {}", case.name(), digest(&text), text.lines().count());
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BASELINE);
    if env_var("SHAPE_DUMP_RECORD").is_some() {
        std::fs::write(&path, &table).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).expect("the baseline is recorded");
    let changed: Vec<&str> = want
        .lines()
        .zip(table.lines())
        .filter(|(a, b)| a != b)
        .map(|(a, _)| a.split(' ').next().unwrap_or(a))
        .collect();
    assert_eq!(
        want.lines().count(),
        table.lines().count(),
        "the case list changed; re-record only with a reason"
    );
    assert!(
        changed.is_empty(),
        "{} case(s) paint differently from the baseline (set SLABVOLT_SHAPE_DUMP=<dir> and diff against a baseline tree): {}",
        changed.len(),
        changed.join(", ")
    );
}

/// The dump sees what changes: a different LED state paints differently.
#[test]
fn the_dump_tells_states_apart() {
    let mut a = cases().into_iter().find(|c| c.kind == DemoKind::Blink).unwrap();
    let off = dump(&paint(&a));
    assert_eq!(off, dump(&paint(&a)), "the dump is stable from run to run");
    a.brightness = 1.0;
    assert_ne!(off, dump(&paint(&a)));
}
