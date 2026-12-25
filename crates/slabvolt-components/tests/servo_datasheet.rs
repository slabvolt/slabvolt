//! PWM micro-servo packs (`towerpro.sg90` and `emax.es9051`, model
//! `rust:servo`) on the engine: 50 Hz PWM pulse-to-angle tracking (1.0 ms ->
//! 0°, 1.5 ms -> 90°, 2.0 ms -> 180°), realistic slew-rate dynamics, supply
//! current draw (idle vs moving vs stalled) on VCC/GND, speed-torque load
//! derating, UVLO, signal timeout, and KCL terminal currents.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_components::analog::Env;
use slabvolt_components::{Corner, LibraryComponent, Servo, ServoMode, ServoState};
use slabvolt_core::SimTime;
use slabvolt_engine::{EngineBuilder, Session, SessionConfig};

const SG90: &str = "towerpro.sg90";
const ES9051: &str = "emax.es9051";

struct Bench {
    info: ComponentInfo,
    deck: String,
}

impl Component for Bench {
    fn info(&self) -> &ComponentInfo {
        &self.info
    }
    fn elaborate(&mut self, cx: &mut dyn ElabCtx) -> Result<(), ElabError> {
        let deck =
            slabvolt_netlist::spice::parse_str(&format!("bench\n{}\n.end\n", self.deck)).map_err(ElabError::msg)?;
        let mut w = Vec::new();
        add_deck(cx.circuit_mut(), &deck, &BuildEnv::default(), &mut w).map_err(ElabError::msg)
    }
    fn terminal_currents(&self, _view: &dyn SolutionView, out: &mut [f64]) {
        out.fill(0.0);
    }
    fn reports_terminal_currents(&self) -> bool {
        false
    }
}

fn build_servo(part_id: &str, deck: &str, params: &[(&str, f64)]) -> (Session, Arc<std::sync::Mutex<ServoState>>) {
    let lib = Arc::new(common::library());
    let mut eng = EngineBuilder::new("gnd");
    for n in ["vcc", "sig", "gnd"] {
        eng.net(n);
    }
    let map: BTreeMap<String, f64> = params.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
    let lc = LibraryComponent::new("SRV1", part_id, Arc::clone(&lib), map, Corner::Typical, Env::default()).unwrap();
    let servo = Servo::new(lc);
    let state = servo.state();
    eng.add(
        Box::new(servo),
        &[("VCC", "vcc"), ("GND", "gnd"), ("SIG", "sig")],
        params,
        0,
    )
    .unwrap();
    let bench_nets = ["vcc", "sig", "gnd"];
    let bench_pins: Vec<PinSpec> = bench_nets
        .iter()
        .map(|n| PinSpec {
            name: (*n).to_owned(),
            kind: PinKind::Passive,
        })
        .collect();
    let bench_wiring: Vec<(&str, &str)> = bench_nets.iter().map(|n| (*n, *n)).collect();
    eng.add(
        Box::new(Bench {
            info: ComponentInfo {
                part_id: "test.bench".into(),
                refdes: "B1".into(),
                pins: bench_pins,
            },
            deck: deck.to_owned(),
        }),
        &bench_wiring,
        &[],
        0,
    )
    .unwrap();
    let s = eng
        .elaborate()
        .unwrap()
        .into_session(SessionConfig {
            quantum: SimTime::from_us(200),
            max_step: 50e-6,
            ..SessionConfig::default()
        })
        .unwrap();
    (s, state)
}

#[test]
fn pinout_and_pack_metadata() {
    let lib = common::library();
    for id in [SG90, ES9051] {
        let p = &lib.get(id).unwrap().part;
        let pins: Vec<_> = p
            .pins
            .iter()
            .map(|pin| (pin.number.as_str(), pin.name.as_str()))
            .collect();
        assert_eq!(pins, vec![("1", "VCC"), ("2", "GND"), ("3", "SIG")]);
        assert_eq!(p.part.model, "rust:servo");
        assert_eq!(p.analog.as_ref().unwrap().kind, "servo");
    }
}

#[test]
fn pwm_pulse_width_tracks_target_angle_with_slew_rate_and_supply_current() {
    // 3.3 V MCU PWM at 50 Hz (20 ms period), 2.0 ms pulse -> 180° target.
    // Start at angle = 0° so it must slew 180° at 600 °/s -> takes 300 ms.
    let deck = "Vsup vcc 0 DC 5
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 2m 20m)";
    let (mut s, state) = build_servo(SG90, deck, &[("angle", 0.0)]);

    // At t = 150 ms (after ~147 ms of slewing from first pulse at 3 ms):
    // angle should be ~88° (mid-slew) and mode = Moving, drawing ~120 mA from VCC.
    s.run_until(SimTime::from_ms(150)).unwrap();
    {
        let st = state.lock().unwrap();
        assert!((st.target_deg - 180.0).abs() < 1.0, "target {:?}", st.target_deg);
        assert!(
            st.angle_deg > 70.0 && st.angle_deg < 110.0,
            "mid-slew angle {}",
            st.angle_deg
        );
        assert_eq!(st.mode, ServoMode::Moving);
    }
    let i_moving = -s.value("i(vsup)").unwrap();
    assert!((i_moving - 0.120).abs() < 0.015, "moving supply current {i_moving} A");

    // By t = 400 ms: reached 180° and settled into Idle (~6 mA).
    s.run_until(SimTime::from_ms(400)).unwrap();
    {
        let st = state.lock().unwrap();
        assert!((st.angle_deg - 180.0).abs() < 1.5, "settled angle {}", st.angle_deg);
        assert_eq!(st.mode, ServoMode::Idle);
    }
    let i_idle = -s.value("i(vsup)").unwrap();
    assert!((i_idle - 0.006).abs() < 0.003, "idle supply current {i_idle} A");

    // KCL on terminal currents.
    assert!(s.reports_terminal_currents("SRV1"));
    let tc = s.terminal_currents("SRV1").unwrap();
    assert_eq!(tc.len(), 3);
    assert!((tc[0] + tc[1] + tc[2]).abs() < 1e-6, "KCL violated: {tc:?}");
}

#[test]
fn es9051_tracks_center_and_zero_and_stalls_under_excess_load() {
    // 1.5 ms pulse -> 90° on ES9051 starting at 0°; slew 667 °/s -> 90° in ~135 ms.
    let deck = "Vsup vcc 0 DC 4.8
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 1.5m 20m)";
    let (mut s, state) = build_servo(ES9051, deck, &[("angle", 0.0)]);

    s.run_until(SimTime::from_ms(200)).unwrap();
    assert!((state.lock().unwrap().angle_deg - 90.0).abs() < 1.0);

    // Apply stall load (>= 0.0785 N·m) and test a stalled servo starting at 0° commanded to 180°.
    let deck_stall = "Vsup vcc 0 DC 4.8
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 2.0m 20m)";
    let (mut s2, st2) = build_servo(ES9051, deck_stall, &[("angle", 0.0), ("load", 0.10)]);
    s2.run_until(SimTime::from_ms(50)).unwrap();
    {
        let st = st2.lock().unwrap();
        assert_eq!(st.mode, ServoMode::Stalled);
        assert!(
            st.angle_deg.abs() < 0.5,
            "stalled shaft must not move: {}",
            st.angle_deg
        );
    }
    let i_stall = -s2.value("i(vsup)").unwrap();
    assert!((i_stall - 0.450).abs() < 0.02, "ES9051 stall current {i_stall} A");
}

#[test]
fn uvlo_and_signal_timeout() {
    // Below v_min (2.0 V < 3.0 V): unpowered, 0 mA draw, does not move.
    let deck_low = "Vsup vcc 0 DC 2.0
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 2.0m 20m)";
    let (mut s, state) = build_servo(SG90, deck_low, &[("angle", 0.0)]);
    s.run_until(SimTime::from_ms(50)).unwrap();
    {
        let st = state.lock().unwrap();
        assert_eq!(st.mode, ServoMode::Unpowered);
        assert!(st.angle_deg.abs() < 0.1);
    }
    let i_uvlo = -s.value("i(vsup)").unwrap();
    assert!(i_uvlo < 1e-4, "unpowered servo should draw ~0 A, got {i_uvlo}");
}

#[test]
fn load_derating_signal_timeout_readings_and_spice_export() {
    // 50% of SG90 stall torque (0.08825 N·m): effective slew rate drops to ~300 °/s,
    // so after 150 ms from 0° toward 180°, angle is ~44° (half the no-load ~88°).
    let deck = "Vsup vcc 0 DC 5
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 2m 20m)";
    let (mut s, state) = build_servo(SG90, deck, &[("angle", 0.0), ("load", 0.08825)]);
    s.run_until(SimTime::from_ms(150)).unwrap();
    let angle_loaded = state.lock().unwrap().angle_deg;
    assert!(
        angle_loaded > 32.0 && angle_loaded < 58.0,
        "50% load should halve slew rate (~44° at 150 ms), got {angle_loaded}°"
    );
    let readings = s.readings("SRV1");
    let get = |k: &str| readings.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
    assert!((get("target").unwrap() - 180.0).abs() < 1.0, "{readings:?}");
    assert!((get("pulse_us").unwrap() - 2000.0).abs() < 20.0, "{readings:?}");
    assert!(
        get("current").unwrap() > 0.30,
        "50% loaded moving current should exceed 300 mA: {readings:?}"
    );

    // Signal timeout: a single 2 ms pulse at t = 1 ms, then silent.
    // After > 100 ms without a pulse, servo relaxes back to Idle.
    let deck_once = "Vsup vcc 0 DC 5
Vpwm sig 0 PULSE(0 3.3 1m 1u 1u 2m 10)";
    let (mut s2, st2) = build_servo(SG90, deck_once, &[("angle", 0.0)]);
    s2.run_until(SimTime::from_ms(30)).unwrap();
    assert_eq!(st2.lock().unwrap().mode, ServoMode::Moving);
    s2.run_until(SimTime::from_ms(150)).unwrap();
    assert_eq!(
        st2.lock().unwrap().mode,
        ServoMode::Idle,
        "should relax to Idle after signal_timeout"
    );

    // SPICE export sanity.
    let lib = common::library();
    let board = slabvolt_components::analog::Board {
        placements: vec![slabvolt_components::analog::Placement::new(
            "SRV1",
            ES9051,
            &[("VCC", "vcc"), ("GND", "0"), ("SIG", "sig")],
        )],
        ..Default::default()
    };
    let spice = slabvolt_components::analog::to_spice(&lib, &board).unwrap();
    assert!(spice.contains("Isrv1_cc") && spice.contains("Rsrv1_in"), "{spice}");
}
