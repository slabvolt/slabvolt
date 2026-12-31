//! Component stress on the schematic and in the log console (#143, V1).
//!
//! The normal state draws nothing, so the schematic looks exactly as before.
//! Warning, over-limit and damaged parts get a thin outline around their
//! body and a small badge whose shape differs per state (triangle "!",
//! octagon "x", square), in the brand palette only: #060608, #4e4e54 and
//! #ff5a14, square corners of at most 2 px, no gradients, glow or shadows.
//! Hovering a badge shows the readings behind the state.

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Shape, Stroke, Ui, pos2, vec2};
use slabvolt_circuit::stress::{ComponentStress, StressEvent, StressState, fmt_si};

use crate::console::log::{Level, Source};

/// Brand ink.
pub(crate) const INK: Color32 = Color32::from_rgb(0x06, 0x06, 0x08);
/// Brand grey.
pub(crate) const GREY: Color32 = Color32::from_rgb(0x4e, 0x4e, 0x54);
/// Brand orange.
pub(crate) const ORANGE: Color32 = Color32::from_rgb(0xff, 0x5a, 0x14);

/// Badge side (screen px).
const BADGE: f32 = 12.0;

/// The badge shape of a state; nothing for Normal, which draws nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BadgeShape {
    Triangle,
    Octagon,
    Square,
}

/// Badge shape for state.
#[must_use]
pub(crate) fn badge_shape(state: StressState) -> Option<BadgeShape> {
    match state {
        StressState::Normal => Option::None,
        StressState::Warning => Some(BadgeShape::Triangle),
        StressState::OverLimit => Some(BadgeShape::Octagon),
        StressState::Damaged => Some(BadgeShape::Square),
    }
}

/// Outline and badge colours (stroke, fill, glyph) for a state.
#[must_use]
pub(crate) fn colours(state: StressState) -> (Color32, Color32, Color32) {
    match state {
        StressState::Normal => (GREY, INK, GREY),
        StressState::Warning => (ORANGE, INK, ORANGE),
        StressState::OverLimit => (ORANGE, ORANGE, INK),
        StressState::Damaged => (INK, INK, ORANGE),
    }
}

/// Tooltip text: state, then each check's value, limit, percentage and source.
#[must_use]
pub(crate) fn tooltip(c: &ComponentStress) -> String {
    let mut s = format!("{}: {}", c.refdes, c.state.name());
    let mut checks: Vec<_> = c.checks.iter().collect();
    checks.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));
    for k in checks {
        let pin = k.pin.as_deref().map(|p| format!(" {p}")).unwrap_or_default();
        s.push_str(&format!(
            "\n{}{pin}: {} of {} ({:.0} %, {})",
            k.quantity,
            fmt_si(k.value, &k.unit),
            fmt_si(k.limit, &k.unit),
            k.ratio * 100.0,
            k.source
        ));
    }
    if c.over_limit_s > 0.0 {
        s.push_str(&format!("\nover limit for {:.2} ms", c.over_limit_s * 1e3));
    }
    if let Some(h) = &c.health {
        s.push_str(&format!("\n{h}"));
    }
    s
}

/// Log level and text for a stress transition.
#[must_use]
pub(crate) fn log_entry(e: &StressEvent) -> (Level, Source, String) {
    let level = match e.to {
        StressState::Damaged => Level::Error,
        StressState::OverLimit | StressState::Warning => Level::Warn,
        StressState::Normal => Level::Info,
    };
    (level, Source::Parts, e.message.clone())
}

fn badge_points(shape: BadgeShape, c: Pos2) -> Vec<Pos2> {
    let h = BADGE / 2.0;
    match shape {
        BadgeShape::Triangle => vec![pos2(c.x, c.y - h), pos2(c.x + h, c.y + h), pos2(c.x - h, c.y + h)],
        BadgeShape::Square => {
            let q = h - 1.0;
            vec![
                pos2(c.x - q, c.y - q),
                pos2(c.x + q, c.y - q),
                pos2(c.x + q, c.y + q),
                pos2(c.x - q, c.y + q),
            ]
        }
        BadgeShape::Octagon => {
            let k = h * 0.414;
            vec![
                pos2(c.x - k, c.y - h),
                pos2(c.x + k, c.y - h),
                pos2(c.x + h, c.y - k),
                pos2(c.x + h, c.y + k),
                pos2(c.x + k, c.y + h),
                pos2(c.x - k, c.y + h),
                pos2(c.x - h, c.y + k),
                pos2(c.x - h, c.y - k),
            ]
        }
    }
}

/// Draw stress outlines and badges over the schematic drawn last in this
/// frame (its fit recorded by the schematic fit canvas). Returns how many
/// badges were drawn. Does nothing when every part is normal or no
/// schematic fit was recorded.
pub(crate) fn overlay(ui: &Ui, kind: crate::kind::DemoKind, pos: Option<f64>, stress: &[ComponentStress]) -> usize {
    let stressed: Vec<&ComponentStress> = stress.iter().filter(|c| c.state != StressState::Normal).collect();
    if stressed.is_empty() {
        return 0;
    }
    let Some(fit) = crate::schematic::last_fit(ui.ctx()) else {
        return 0;
    };
    let board = crate::boards::board(kind, pos);
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::NULL.with("stress-overlay"),
    ));
    let mut drawn = 0;
    for c in stressed {
        let Some(comp) = board
            .components
            .iter()
            .find(|b| b.reference.eq_ignore_ascii_case(&c.refdes))
        else {
            continue;
        };
        let body = Rect::from_min_max(
            fit.map(comp.body.min.x, comp.body.min.y),
            fit.map(comp.body.max.x, comp.body.max.y),
        )
        .expand(3.0);
        let (stroke, fill, glyph) = colours(c.state);
        painter.rect_stroke(
            body,
            CornerRadius::same(2),
            Stroke::new(if c.state == StressState::Warning { 1.0 } else { 2.0 }, stroke),
            egui::StrokeKind::Outside,
        );
        let Some(shape) = badge_shape(c.state) else {
            continue;
        };
        let centre = pos2(body.right() + BADGE / 2.0, body.top() - BADGE / 2.0);
        painter.add(Shape::convex_polygon(
            badge_points(shape, centre),
            fill,
            Stroke::new(1.0, stroke),
        ));
        let mark = match shape {
            BadgeShape::Triangle => "!",
            BadgeShape::Octagon => "x",
            BadgeShape::Square => "+",
        };
        painter.text(
            centre + vec2(0.0, if shape == BadgeShape::Triangle { 1.5 } else { 0.0 }),
            egui::Align2::CENTER_CENTER,
            mark,
            FontId::monospace(9.0),
            glyph,
        );
        let badge_rect = Rect::from_center_size(centre, vec2(BADGE, BADGE));
        let id = ui.scope_id().with(("stress-badge", &c.refdes));
        ui.interact(badge_rect, id, egui::Sense::hover())
            .on_hover_text(tooltip(c));
        drawn += 1;
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;
    use slabvolt_circuit::stress::StressCheck;

    fn comp(state: StressState) -> ComponentStress {
        ComponentStress {
            refdes: "D1".into(),
            state,
            checks: vec![StressCheck {
                quantity: "forward current".into(),
                pin: None,
                value: 0.035,
                limit: 0.03,
                unit: "A".into(),
                ratio: 0.035 / 0.03,
                source: "Kingbright".into(),
                assumed: false,
            }],
            health: Option::None,
            over_limit_s: 0.0,
        }
    }

    #[test]
    fn every_state_has_its_own_badge_shape_and_normal_draws_nothing() {
        assert_eq!(badge_shape(StressState::Normal), Option::None);
        let shapes = [StressState::Warning, StressState::OverLimit, StressState::Damaged].map(badge_shape);
        assert_eq!(
            shapes,
            [
                Some(BadgeShape::Triangle),
                Some(BadgeShape::Octagon),
                Some(BadgeShape::Square)
            ]
        );
        for s in [StressState::Warning, StressState::OverLimit, StressState::Damaged] {
            let (a, b, c) = colours(s);
            for col in [a, b, c] {
                assert!([INK, GREY, ORANGE].contains(&col), "{s:?} uses {col:?}");
            }
        }
    }

    #[test]
    fn tooltip_names_value_limit_and_source() {
        let t = tooltip(&comp(StressState::OverLimit));
        assert!(t.starts_with("D1: over-limit"), "{t}");
        assert!(t.contains("35.00 mA of 30.00 mA (117 %, Kingbright)"), "{t}");
    }

    #[test]
    fn transitions_log_at_a_level_matching_their_severity() {
        let ev = |to| StressEvent {
            time: 0.0,
            refdes: "D1".into(),
            from: StressState::Normal,
            to,
            message: "D1: stress normal -> x".into(),
        };
        assert_eq!(log_entry(&ev(StressState::Warning)).0, Level::Warn);
        assert_eq!(log_entry(&ev(StressState::Damaged)).0, Level::Error);
        assert_eq!(log_entry(&ev(StressState::Normal)).0, Level::Info);
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use egui::{CentralPanel, Context, RawInput};

    use crate::demo::SlabvoltDemo;
    use crate::kind::DemoKind;

    fn frame(app: &mut SlabvoltDemo, ctx: &Context) -> Vec<egui::epaint::ClippedShape> {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            CentralPanel::default().show(ui, |ui| app.ui(ui));
        });
        out.textures_delta.clear();
        out.shapes
    }

    fn polygons(shapes: &[egui::epaint::ClippedShape]) -> usize {
        fn walk(s: &Shape, n: &mut usize) {
            match s {
                Shape::Path(p) if p.closed && p.fill == ORANGE => *n += 1,
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, n)),
                _ => {}
            }
        }
        let mut n = 0;
        shapes.iter().for_each(|c| walk(&c.shape, &mut n));
        n
    }

    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &Shape, out: &mut Vec<String>) {
            match s {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn stressed(state: StressState) -> ComponentStress {
        ComponentStress {
            refdes: "D1".into(),
            state,
            checks: Vec::new(),
            health: Option::None,
            over_limit_s: 0.0,
        }
    }

    /// The demo boards run normal, so the schematic paints no stress badge;
    /// an over-limit D1 adds its octagon badge, while paused as well.
    #[test]
    fn schematic_shows_stress_badges_only_when_a_part_is_stressed() {
        let mut app = SlabvoltDemo::new();
        let ctx = Context::default();
        let mut shapes = Vec::new();
        for _ in 0..4 {
            shapes = frame(&mut app, &ctx);
        }
        assert_eq!(polygons(&shapes), 0, "normal board draws no badge");
        assert!(crate::schematic::last_fit(&ctx).is_some(), "schematic fitted");

        for state in [StressState::Warning, StressState::OverLimit, StressState::Damaged] {
            let ctx2 = ctx.clone();
            let list = [stressed(state)];
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx2.run_ui(raw, |ui| {
                CentralPanel::default().show(ui, |ui| {
                    crate::demo::schematic(
                        ui,
                        DemoKind::Blink,
                        0.0,
                        0.0,
                        Option::None,
                        &crate::live::Snapshot::empty(DemoKind::Blink, Default::default()),
                        &crate::meters_ui::MeterView {
                            arm: Option::None,
                            pending_a: Option::None,
                            meters: &[],
                            readings: &[],
                            bench: Default::default(),
                            wires: Option::None,
                            dc: Option::None,
                            signal_flow: Option::None,
                        },
                    );
                    assert_eq!(overlay(ui, DemoKind::Blink, Option::None, &list), 1, "{state:?}");
                });
            });
            out.textures_delta.clear();
            let mark = match state {
                StressState::Warning => "!",
                StressState::OverLimit => "x",
                _ => "+",
            };
            assert!(
                texts(&out.shapes).iter().any(|t| t == mark),
                "{state:?} badge mark {mark}"
            );
        }
    }
}
