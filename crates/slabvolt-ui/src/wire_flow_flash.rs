//! Flash-safety check for the Current flow overlay (tests only).
//!
//! WCAG 2.1 success criterion 2.3.1 (Three Flashes or Below Threshold):
//! nothing may flash more than three times in any one-second period. A flash
//! is a pair of opposing changes in relative luminance of 0.10 or more.
//!
//! The overlay is painted at 60 FPS for a 3-second window (180 frames)
//! through the real [`Overlay`] and [`wire_flow::paint`] path:
//!
//! - synthetic snapshots on the Blink and NE555 astable boards whose nets
//!   switch rail to rail at 10 Hz and 30 Hz, which is where the overlay's
//!   running average has to keep the tint steady;
//! - a short real run of the Blink demo, as a smoke pass on live snapshots.
//!
//! Every painted wire stroke is followed frame by frame, and the test fails
//! when any stroke flashes more than three times in a second.

use std::collections::BTreeMap;

use egui::{Color32, Pos2, Rect, vec2};

use crate::kind::DemoKind;
use crate::live::Snapshot;
use crate::session_sim::{SessionSim, StartOptions};
use crate::wire_flow::{self, Overlay};

const FPS: f64 = 60.0;
/// Frames in the 3-second window.
const FRAMES: usize = 180;
/// Relative-luminance change that counts toward a flash.
const SWING: f32 = 0.10;
/// Flashes allowed in any one-second period.
const MAX_FLASHES_PER_S: usize = 3;

/// A solved snapshot of `kind`, taken shortly after the demo starts.
fn solved(kind: DemoKind) -> Snapshot {
    let mut sim = SessionSim::start(kind, StartOptions::default())
        .unwrap_or_else(|e| panic!("{kind:?} starts without a ROM: {e}"));
    sim.advance(0.05).expect("advance");
    snapshot(&mut sim, kind)
}

fn snapshot(sim: &mut SessionSim, kind: DemoKind) -> Snapshot {
    let mut snap = Snapshot::empty(kind, crate::session_sim::file_supply(kind));
    snap.time = sim.time();
    snap.playing = true;
    snap.layout = sim.layout();
    snap.circuit = sim.circuit_state(&snap.layout);
    snap
}

/// `base` with every net except ground and the supply rails driven to `level` times the highest
/// net voltage, and every pin current scaled the same way: a rail-to-rail
/// switch of the whole board.
fn switched(base: &Snapshot, level: f64) -> Snapshot {
    let mut snap = base.clone();
    let rail = base.circuit.nodes.iter().map(|(_, v)| v.abs()).fold(1.0, f64::max);
    for (net, v) in &mut snap.circuit.nodes {
        let supply = ["vdd", "vcc", "v+", "vbus"].iter().any(|s| net.eq_ignore_ascii_case(s));
        if !supply && !net.eq_ignore_ascii_case("gnd") {
            *v = level * rail;
        }
    }
    for (_, currents) in &mut snap.circuit.pin_currents {
        for i in currents {
            *i *= level;
        }
    }
    snap
}

type Key = Vec<(i32, i32)>;

/// One frame of the overlay on `kind`'s board, as the wire strokes it
/// painted (rounded polyline points to stroke colour).
fn paint_frame(
    ctx: &egui::Context,
    canvas: &str,
    board: &crate::wiring::Schematic,
    kind: DemoKind,
    snap: &Snapshot,
    frame: usize,
) -> BTreeMap<Key, Color32> {
    let overlay = Overlay::new(kind, snap, false).expect("overlay");
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 1200.0))),
        time: Some(frame as f64 / FPS),
        predicted_dt: (1.0 / FPS) as f32,
        ..Default::default()
    };
    let mut out = BTreeMap::new();
    let mut full = ctx.run_ui(raw, |ui| {
        let painter = ui.painter().clone();
        wire_flow::paint(ui, &painter, canvas, board, Some(&overlay), |p| {
            Pos2::new(40.0 + p.x * 4.0, 40.0 + p.y * 4.0)
        });
    });
    full.textures_delta.clear();
    let mut shapes = Vec::new();
    for c in &full.shapes {
        flat(&c.shape, &mut shapes);
    }
    for s in shapes {
        if let egui::Shape::Path(p) = s
            && let egui::epaint::ColorMode::Solid(c) = p.stroke.color
        {
            let key = p
                .points
                .iter()
                .map(|q| ((q.x * 4.0).round() as i32, (q.y * 4.0).round() as i32))
                .collect();
            out.insert(key, c);
        }
    }
    out
}

fn flat<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
    match s {
        egui::Shape::Vec(v) => v.iter().for_each(|s| flat(s, out)),
        o => out.push(o),
    }
}

/// Relative luminance (WCAG definition) of an opaque colour.
fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// Frames at which the luminance reverses by at least [`SWING`] from the
/// extreme it reached while moving the other way. The first qualifying move
/// only sets the direction.
fn turns(series: &[f32]) -> Vec<usize> {
    let mut dir = 0i8;
    let mut extreme = series.first().copied().unwrap_or(0.0);
    let mut out = Vec::new();
    for (i, &v) in series.iter().enumerate().skip(1) {
        match dir {
            0 => {
                if v - extreme >= SWING {
                    dir = 1;
                    extreme = v;
                } else if extreme - v >= SWING {
                    dir = -1;
                    extreme = v;
                } else if (v - series[0]).abs() > (extreme - series[0]).abs() {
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

/// Most flashes in any one-second window of `series`.
fn max_flashes_per_second(series: &[f32]) -> usize {
    let t = turns(series);
    let window = FPS as usize;
    t.iter()
        .map(|&start| t.iter().filter(|&&f| f >= start && f < start + window).count() / 2)
        .max()
        .unwrap_or(0)
}

/// Paint `FRAMES` frames from `next` and check every wire stroke.
fn check(case: &str, kind: DemoKind, mut next: impl FnMut(usize) -> Snapshot) {
    let ctx = egui::Context::default();
    let board = crate::boards::board(kind, kind.has_pot().then_some(0.5));
    let mut series: BTreeMap<Key, Vec<f32>> = BTreeMap::new();
    for k in 0..FRAMES {
        let snap = next(k);
        for (key, colour) in paint_frame(&ctx, case, &board, kind, &snap, k) {
            series.entry(key).or_default().push(luminance(colour));
        }
    }
    assert!(!series.is_empty(), "{case}: the overlay painted no wire strokes");
    let mut worst = 0;
    let mut span = 0.0f32;
    for (key, s) in &series {
        assert_eq!(s.len(), FRAMES, "{case}: stroke {key:?} missing from some frames");
        let flashes = max_flashes_per_second(s);
        worst = worst.max(flashes);
        let (lo, hi) = s.iter().fold((1.0f32, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        span = span.max(hi - lo);
        assert!(
            flashes <= MAX_FLASHES_PER_S,
            "{case}: a wire stroke flashes {flashes} times a second (limit {MAX_FLASHES_PER_S}); luminance {lo:.3}..{hi:.3}"
        );
    }
    println!(
        "{case}: {} strokes, worst {worst} flashes/s, widest luminance span {span:.3}",
        series.len()
    );
}

/// Square wave at `hz`, high for the first half of each period.
fn square(frame: usize, hz: f64) -> f64 {
    let phase = (frame as f64 / FPS * hz).fract();
    if phase < 0.5 { 1.0 } else { 0.0 }
}

#[test]
fn synthetic_fast_switching_stays_within_the_flash_limit() {
    for kind in [DemoKind::Blink, DemoKind::Ne555Astable] {
        let base = solved(kind);
        for hz in [10.0, 30.0] {
            let case = format!("{kind:?} synthetic {hz} Hz");
            check(&case, kind, |k| switched(&base, square(k, hz)));
        }
    }
}

#[test]
fn live_blink_stays_within_the_flash_limit() {
    let mut sim = SessionSim::start(DemoKind::Blink, StartOptions::default()).expect("blink starts");
    check("Blink live", DemoKind::Blink, |k| {
        sim.advance((k + 1) as f64 / FPS).expect("advance");
        snapshot(&mut sim, DemoKind::Blink)
    });
}

#[test]
fn flash_counter_counts_opposing_pairs() {
    // 30 Hz square wave of luminance: a turn every frame, 30 pairs a second.
    let fast: Vec<f32> = (0..FRAMES).map(|k| if k % 2 == 0 { 0.1 } else { 0.6 }).collect();
    assert!(max_flashes_per_second(&fast) > MAX_FLASHES_PER_S);
    // 1 Hz blink: one pair a second.
    let slow: Vec<f32> = (0..FRAMES).map(|k| if (k / 30) % 2 == 0 { 0.1 } else { 0.6 }).collect();
    assert_eq!(max_flashes_per_second(&slow), 1);
    // Swings under 0.10 never count.
    let small: Vec<f32> = (0..FRAMES).map(|k| if k % 2 == 0 { 0.30 } else { 0.36 }).collect();
    assert_eq!(max_flashes_per_second(&small), 0);
}
