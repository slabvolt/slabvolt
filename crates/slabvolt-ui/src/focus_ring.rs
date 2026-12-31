//! Keyboard focus ring.
//!
//! egui paints a focused widget in its *active* (pressed) style, so a Tab
//! stop looks the same as a click and keyboard users cannot see where they
//! are. [`paint`] draws a crisp ring just outside the focused widget, only
//! when focus arrived from the keyboard (Tab, Shift+Tab or an arrow key),
//! the way `:focus-visible` works on the web. The ring is chrome, so it uses
//! the theme's neutral strong text colour, never a data colour, and it is
//! painted once at the end of the frame with no animation.

use egui::{Context, FocusDirection, Stroke, StrokeKind};

use crate::theme::{self, ThemeKind};

/// Gap between the widget edge and the ring (points).
const GAP: f32 = 2.0;
/// Ring thickness (points).
const WIDTH: f32 = 2.0;

/// Paint the focus ring for the keyboard-focused widget, if there is one.
/// Call once at the end of the frame.
pub(crate) fn paint(ctx: &Context) {
    let (id, via) = ctx.memory(|m| (m.focused(), m.focused_via()));
    let Some(id) = id else { return };
    if !matches!(via, Some(v) if v != FocusDirection::None) {
        return;
    }
    let Some(resp) = ctx.read_response(id) else { return };
    let rect = resp.interact_rect;
    if !resp.enabled() || !rect.is_positive() || !rect.is_finite() {
        return;
    }
    let t = theme::current(ctx);
    let colour = match t.kind {
        ThemeKind::CyberBrutalist => theme::CHALK,
        ThemeKind::Classic => ctx.global_style().visuals.strong_text_color(),
    };
    let radius = f32::from(t.radius.min(4)) + GAP;
    ctx.layer_painter(resp.layer_id).rect_stroke(
        rect.expand(GAP),
        radius,
        Stroke::new(WIDTH, colour),
        StrokeKind::Outside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, RawInput, Rect, Shape, pos2, vec2};

    /// Run frames with two buttons; `keys` are pressed on the last frame.
    /// Returns the stroke colours of rings the size of a focus ring.
    fn rings(kind: ThemeKind, keys: &[Key], click: bool) -> Vec<egui::Color32> {
        let ctx = Context::default();
        theme::apply(&ctx, kind);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        let rects = std::cell::RefCell::new(Vec::<Rect>::new());
        let run = |events: Vec<egui::Event>| {
            let raw = RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut rects_now = Vec::new();
            let out = ctx.run_ui(raw, |ui| {
                rects_now.push(ui.button("Run").rect);
                rects_now.push(ui.button("Pause").rect);
                paint(ui.ctx());
            });
            *rects.borrow_mut() = rects_now;
            let mut found = Vec::new();
            for cs in &out.shapes {
                if let Shape::Rect(r) = &cs.shape
                    && r.stroke.width == WIDTH
                    && rects
                        .borrow()
                        .iter()
                        .any(|b| (r.rect.width() - b.width() - 2.0 * GAP).abs() < 1.5)
                {
                    found.push(r.stroke.color);
                }
            }
            let mut out = out;
            out.textures_delta.clear();
            found
        };
        run(Vec::new());
        run(Vec::new());
        if click {
            let p = rects.borrow().first().expect("buttons painted").center();
            let press = |pressed| egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            run(vec![egui::Event::PointerMoved(p), press(true)]);
            return run(vec![press(false)]);
        }
        let events = keys
            .iter()
            .map(|&key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            })
            .collect();
        run(events)
    }

    #[test]
    fn tab_focus_draws_a_ring_in_both_themes() {
        assert_eq!(rings(ThemeKind::Classic, &[Key::Tab], false).len(), 1);
        let cyber = rings(ThemeKind::CyberBrutalist, &[Key::Tab], false);
        assert_eq!(cyber, vec![theme::CHALK]);
    }

    #[test]
    fn no_ring_without_keyboard_focus_or_after_a_click() {
        assert!(rings(ThemeKind::Classic, &[], false).is_empty());
        assert!(rings(ThemeKind::CyberBrutalist, &[], true).is_empty());
    }
}
