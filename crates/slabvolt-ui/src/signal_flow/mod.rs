//! Signal flow visualisation (G1–G3, issue #74):
//!
//! - **G1** ([`schematic_overlay`]): toggleable schematic logic-level colouring,
//!   slow-mode pulse-and-fade on changed nets, and automatic summarised mode
//!   above the on-screen frequency threshold (default 30 Hz).
//! - **G2** ([`chip_view`], [`diagram`]): generic ESP32-C3 block-diagram panel
//!   from CC-BY-SA-4.0 TOML data with live register-derived routes, interrupt
//!   flashes, and read-only register field decode.
//! - **G3** ([`memory_view`]): ESP32-C3 memory map, MMU translation, SpiFlash
//!   jump, Follow PC/SP, ELF symbol lookup, sampled write heat, and honest
//!   handling of unfetched mask ROM.

pub(crate) mod chip_view;
pub(crate) mod diagram;
pub(crate) mod memory_view;
pub(crate) mod schematic_overlay;

use egui::{RichText, Ui};

use crate::live::Snapshot;

pub(crate) use chip_view::ChipViewState;
pub(crate) use memory_view::{MemoryViewAction, MemoryViewRequest, MemoryViewState};
pub(crate) use schematic_overlay::{SignalFlowMode, SignalFlowOverlay};

/// Active tab in the dockable Chip & Memory panel.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SignalFlowTab {
    #[default]
    ChipView,
    Memory,
}

/// Combined state for the dockable G2/G3 panel.
#[derive(Clone, Debug, Default)]
pub(crate) struct SignalFlowPanelState {
    pub open: bool,
    pub tab: SignalFlowTab,
    pub chip: ChipViewState,
    pub memory: MemoryViewState,
}

impl SignalFlowPanelState {
    /// Open the panel on Chip View and focus `pin`.
    pub(crate) fn focus_pin(&mut self, pin: u8) {
        self.open = true;
        self.tab = SignalFlowTab::ChipView;
        self.chip.focus_pin(pin);
    }

    /// Render the shared tabbed panel (G2 Chip View | G3 Memory Map).
    pub(crate) fn ui(&mut self, ui: &mut Ui, snap: &Snapshot, reduce_motion: bool) -> MemoryViewAction {
        let mut mem_action = MemoryViewAction::default();
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.tab,
                SignalFlowTab::ChipView,
                RichText::new("Chip view").monospace().strong(),
            );
            ui.selectable_value(
                &mut self.tab,
                SignalFlowTab::Memory,
                RichText::new("Memory & hex").monospace().strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Close").clicked() {
                    self.open = false;
                }
            });
        });
        ui.separator();
        match self.tab {
            SignalFlowTab::ChipView => {
                chip_view::ui(ui, snap.chip_flow.as_ref(), &mut self.chip, reduce_motion);
            }
            SignalFlowTab::Memory => {
                mem_action = memory_view::ui(ui, snap.memory.as_ref(), &mut self.memory, snap.playing);
            }
        }
        mem_action
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use egui::{Color32, Pos2, Rect, Shape, pos2, vec2};

    use super::*;
    use crate::kind::DemoKind;
    use crate::live::{CircuitState, Snapshot};
    use crate::supply::SupplySettings;

    const FPS: f64 = 60.0;
    const FRAMES: usize = 180;
    const SWING: f32 = 0.10;

    fn luminance(c: Color32) -> f32 {
        let lin = |u: u8| {
            let s = f32::from(u) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn turns(series: &[f32]) -> Vec<usize> {
        let Some(&first) = series.first() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut dir: i8 = 0;
        let mut extreme = first;
        for (i, &v) in series.iter().enumerate().skip(1) {
            match dir {
                0 => {
                    if v - extreme >= SWING {
                        out.push(i);
                        dir = 1;
                        extreme = v;
                    } else if extreme - v >= SWING {
                        out.push(i);
                        dir = -1;
                        extreme = v;
                    }
                }
                1 => {
                    if v > extreme {
                        extreme = v;
                    } else if extreme - v >= SWING {
                        out.push(i);
                        dir = -1;
                        extreme = v;
                    }
                }
                _ => {
                    if v < extreme {
                        extreme = v;
                    } else if v - extreme >= SWING {
                        out.push(i);
                        dir = 1;
                        extreme = v;
                    }
                }
            }
        }
        out
    }

    fn max_flashes_per_second(series: &[f32]) -> usize {
        let t = turns(series);
        let window = FPS as usize;
        t.iter()
            .map(|&start| t.iter().filter(|&&f| f >= start && f < start + window).count() / 2)
            .max()
            .unwrap_or(0)
    }

    type Key = (i32, i32, i32, i32);

    fn paint_g1_frame(
        ctx: &egui::Context,
        case: &str,
        board: &crate::wiring::Schematic,
        kind: DemoKind,
        snap: &Snapshot,
        frame: usize,
        reduce_motion: bool,
    ) -> Vec<(Key, Color32)> {
        let file = crate::session_sim::parsed(kind).expect("demo file parses");
        let overlay = SignalFlowOverlay::from_file(
            file,
            snap,
            false,
            schematic_overlay::DEFAULT_THRESHOLD_HZ,
            reduce_motion,
            SignalFlowMode::Auto,
        );
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 500.0))),
            time: Some(frame as f64 / FPS),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(760.0, 440.0), egui::Sense::hover());
                let painter = ui.painter_at(r);
                let _ = schematic_overlay::paint(ui, &painter, case, board, Some(&overlay), |p| {
                    pos2(r.min.x + p.x, r.min.y + p.y)
                });
            });
        });
        out.textures_delta.clear();
        let mut lines = Vec::new();
        for cs in out.shapes {
            if let Shape::LineSegment { points, stroke } = cs.shape {
                let k = (
                    (points[0].x * 2.0).round() as i32,
                    (points[0].y * 2.0).round() as i32,
                    (points[1].x * 2.0).round() as i32,
                    (points[1].y * 2.0).round() as i32,
                );
                lines.push((k, stroke.color));
            }
        }
        lines
    }

    #[test]
    fn esp32c3_diagram_toml_parses_with_modelled_and_unmodelled_blocks() {
        let d = diagram::ChipDiagram::esp32c3();
        assert_eq!(d.chip, "esp32-c3");
        assert!(d.blocks.iter().any(|b| b.modelled && b.id == "ledc"));
        assert!(d.blocks.iter().any(|b| b.modelled && b.id == "saradc"));
        assert!(d.blocks.iter().any(|b| !b.modelled && b.id == "dma"));
    }

    #[test]
    fn g1_auto_summary_switches_at_screen_threshold_and_respects_reduce_motion() {
        let file = crate::session_sim::parsed(DemoKind::Dimmer).expect("dimmer parses");
        let mut snap = Snapshot::empty(DemoKind::Dimmer, SupplySettings::default());
        snap.playing = true;
        snap.pwm_freq = Some(1000.0);
        snap.pwm_duty = Some(0.5);
        snap.speed = 1.0;

        // 1 kHz at 1x = 1000 Hz on screen -> summarised.
        let fast = SignalFlowOverlay::from_file(file, &snap, false, 30.0, false, SignalFlowMode::Auto);
        assert!(fast.is_summarised(Some(1000.0)));

        // 1 kHz at 0.01x = 10 Hz on screen -> live slow-mode.
        snap.speed = 0.01;
        let slow = SignalFlowOverlay::from_file(file, &snap, false, 30.0, false, SignalFlowMode::Auto);
        assert!(!slow.is_summarised(Some(1000.0)));

        // Reduce-motion always stays static summarised even at 0.01x.
        let rm = SignalFlowOverlay::from_file(file, &snap, false, 30.0, true, SignalFlowMode::Auto);
        assert!(rm.is_summarised(Some(1000.0)));
    }

    #[test]
    fn g1_wcag_2_1_flash_limit_holds_for_rapid_toggling_and_pwm() {
        let ctx = egui::Context::default();
        let board = crate::boards::board(DemoKind::Blink, None);
        let mut series: BTreeMap<Key, Vec<f32>> = BTreeMap::new();

        // Worst-case 30 Hz alternating High/Low every frame on GPIO8 / LED net.
        for k in 0..FRAMES {
            let mut snap = Snapshot::empty(DemoKind::Blink, SupplySettings::default());
            snap.playing = true;
            snap.time = k as f64 / FPS;
            let high = k % 2 == 0;
            snap.circuit = CircuitState {
                nodes: vec![
                    ("gnd".into(), 0.0),
                    ("vdd".into(), 3.3),
                    ("led_a".into(), if high { 3.3 } else { 0.0 }),
                    ("led_k".into(), if high { 1.8 } else { 0.0 }),
                ],
                pin_currents: Vec::new(),
            };
            for (key, colour) in paint_g1_frame(&ctx, "rapid", &board, DemoKind::Blink, &snap, k, false) {
                series.entry(key).or_default().push(luminance(colour));
            }
        }
        assert!(!series.is_empty(), "G1 overlay should paint at least one wire segment");
        let worst = series.values().map(|s| max_flashes_per_second(s)).max().unwrap_or(0);
        assert!(
            worst <= 3,
            "G1 overlay exceeded WCAG 2.1 SC 2.3.1 limit (3 flashes/s): got {worst}"
        );
    }
    #[test]
    fn g1_blink_gpio8_and_led_net_show_high_and_low_in_step() {
        let file = crate::session_sim::parsed(DemoKind::Blink).expect("blink parses");
        let mut snap = Snapshot::empty(DemoKind::Blink, SupplySettings::default());
        snap.playing = true;
        snap.circuit = CircuitState {
            nodes: vec![
                ("gnd".into(), 0.0),
                ("vdd".into(), 3.3),
                ("gpio8".into(), 3.3),
                ("led_a".into(), 3.3),
            ],
            pin_currents: Vec::new(),
        };
        let hi = SignalFlowOverlay::from_file(file, &snap, false, 30.0, false, SignalFlowMode::Auto);
        assert_eq!(hi.net("gpio8").unwrap().level, schematic_overlay::LogicLevel::High);
        assert_eq!(hi.net("led_a").unwrap().level, schematic_overlay::LogicLevel::High);

        snap.circuit.nodes = vec![
            ("gnd".into(), 0.0),
            ("vdd".into(), 3.3),
            ("gpio8".into(), 0.0),
            ("led_a".into(), 0.0),
        ];
        let lo = SignalFlowOverlay::from_file(file, &snap, false, 30.0, false, SignalFlowMode::Auto);
        assert_eq!(lo.net("gpio8").unwrap().level, schematic_overlay::LogicLevel::Low);
        assert_eq!(lo.net("led_a").unwrap().level, schematic_overlay::LogicLevel::Low);
    }

    #[test]
    fn g2_chip_view_and_g3_memory_view_render_cleanly_in_egui() {
        let mut soc = slabvolt_soc_esp32c3::Esp32c3::new();
        let mut heat = slabvolt_soc_esp32c3::signal_flow::MemoryHeatTracker::new();
        let mut snap = Snapshot::empty(DemoKind::Blink, SupplySettings::default());
        snap.chip_flow = Some(slabvolt_soc_esp32c3::signal_flow::chip_flow_snapshot(&soc));
        snap.memory = Some(slabvolt_soc_esp32c3::signal_flow::memory_snapshot(
            &soc,
            slabvolt_soc_esp32c3::map::IROM_INTERNAL.0,
            64,
            &mut heat,
        ));
        let _ = &mut soc;

        let ctx = egui::Context::default();
        let mut panel = SignalFlowPanelState {
            open: true,
            ..Default::default()
        };
        for tab in [SignalFlowTab::ChipView, SignalFlowTab::Memory] {
            panel.tab = tab;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = panel.ui(ui, &snap, false);
                });
            });
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty(), "panel tab {tab:?} should emit shapes");
        }
    }
}
