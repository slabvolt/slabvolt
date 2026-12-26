//! The Omron G5LE-1 5VDC SPDT relay pack (`omron.g5le-1-5vdc`, model
//! `rust:relay`) on the engine: coil R+L time constant, pull-in / drop-out
//! hysteresis, operate and release mechanical delays, SPDT contact switching,
//! inductive flyback kick without vs with a 1N4148 clamp diode, reversed
//! coil polarity, DC energized at t = 0, and KCL terminal currents.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use slabvolt_analog::netlist::{BuildEnv, add_deck};
use slabvolt_component_api::{Component, ComponentInfo, ElabCtx, ElabError, PinKind, PinSpec, SolutionView};
use slabvolt_components::analog::{Env, Library};
use slabvolt_components::{Corner, LibraryComponent, Relay};
use slabvolt_core::SimTime;
use slabvolt_engine::{EngineBuilder, Session, SessionConfig};

const PART: &str = "omron.g5le-1-5vdc";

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

fn lc(lib: &Arc<Library>, refdes: &str, params: &[(&str, f64)]) -> LibraryComponent {
    let map: BTreeMap<String, f64> = params.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
    LibraryComponent::new(refdes, PART, Arc::clone(lib), map, Corner::Typical, Env::default()).unwrap()
}

fn build_spdt(
    deck: &str,
    params: &[(&str, f64)],
    max_step: f64,
) -> (Session, Arc<std::sync::Mutex<slabvolt_components::RelayState>>) {
    let lib = Arc::new(common::library());
    let mut eng = EngineBuilder::new("gnd");
    for n in ["coil_p", "coil_n", "com", "no", "nc", "gnd"] {
        eng.net(n);
    }
    let relay = Relay::new(lc(&lib, "K1", params));
    let state = relay.state();
    eng.add(
        Box::new(relay),
        &[
            ("COIL+", "coil_p"),
            ("COIL-", "coil_n"),
            ("COM", "com"),
            ("NO", "no"),
            ("NC", "nc"),
        ],
        params,
        0,
    )
    .unwrap();
    let bench_nets = ["coil_p", "coil_n", "com", "no", "nc", "gnd"];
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
            quantum: SimTime::from_us(100),
            max_step,
            ..SessionConfig::default()
        })
        .unwrap();
    (s, state)
}

#[test]
fn pinout_and_pack_metadata() {
    let lib = common::library();
    let p = &lib.get(PART).unwrap().part;
    let pins: Vec<_> = p
        .pins
        .iter()
        .map(|pin| (pin.number.as_str(), pin.name.as_str()))
        .collect();
    assert_eq!(
        pins,
        vec![("1", "COIL+"), ("2", "COIL-"), ("3", "COM"), ("4", "NO"), ("5", "NC")]
    );
    assert_eq!(p.part.model, "rust:relay");
    assert_eq!(p.analog.as_ref().unwrap().kind, "relay");
}

#[test]
fn coil_energizes_after_operate_delay_and_switches_spdt_contacts() {
    // 5 V step on coil at t = 1 ms; COM tied to 5 V, NO and NC have 1 kΩ to GND.
    let deck = "Vcoil coil_p 0 PULSE(0 5 1m 1u 1u 50m 100m)
Rtie coil_n 0 1m
Vcom com 0 DC 5
Rno no 0 1k
Rnc nc 0 1k";
    let (mut s, state) = build_spdt(deck, &[], 50e-6);

    // At t = 0.5 ms (coil off): NC closed (~5 V), NO open (~0 V).
    s.run_until(SimTime::from_us(500)).unwrap();
    assert!(
        s.value("v(nc)").unwrap() > 4.99,
        "NC should be closed: {:?}",
        s.value("v(nc)")
    );
    assert!(
        s.value("v(no)").unwrap() < 0.01,
        "NO should be open: {:?}",
        s.value("v(no)")
    );
    assert!(!state.lock().unwrap().contacts_energized);

    // At t = 6 ms: coil current crossed 60 mA around t ~ 3.22 ms (τ = 1.6 ms),
    // so operate delay (7 ms -> switches at ~10.22 ms) has NOT elapsed yet.
    s.run_until(SimTime::from_ms(6)).unwrap();
    assert!(state.lock().unwrap().coil_energized, "coil should be energized by 6 ms");
    assert!(
        !state.lock().unwrap().contacts_energized,
        "operate delay not elapsed at 6 ms"
    );
    assert!(s.value("v(no)").unwrap() < 0.01, "NO still open at 6 ms");

    // At t = 15 ms: operate delay elapsed -> NO closed (~5 V), NC open (~0 V).
    s.run_until(SimTime::from_ms(15)).unwrap();
    assert!(
        state.lock().unwrap().contacts_energized,
        "contacts should be energized by 15 ms"
    );
    assert!(
        s.value("v(no)").unwrap() > 4.99,
        "NO should be closed: {:?}",
        s.value("v(no)")
    );
    assert!(
        s.value("v(nc)").unwrap() < 0.01,
        "NC should be open: {:?}",
        s.value("v(nc)")
    );

    // Steady coil current: 5 V / 62.5 Ω = 80 mA.
    let ic = s.value("i(k1.lc)").unwrap();
    assert!((ic - 0.080).abs() < 0.002, "coil current {ic}");

    // KCL on terminal currents (5 pins).
    assert!(s.reports_terminal_currents("K1"));
    let tc = s.terminal_currents("K1").unwrap();
    assert_eq!(tc.len(), 5);
    let sum: f64 = tc.iter().sum();
    assert!(sum.abs() < 1e-6, "KCL violated: {tc:?} sum={sum}");
    assert!((tc[0] - 0.080).abs() < 0.002, "COIL+ current {tc:?}");
    assert!((tc[2] - 0.005).abs() < 0.0005, "COM current {tc:?}");
    assert!((tc[3] + 0.005).abs() < 0.0005, "NO current {tc:?}");
}

#[test]
fn pull_in_and_drop_out_hysteresis() {
    // Piecewise linear coil drive:
    // 0..10 ms: 3.0 V (48 mA < 60 mA pull-in) -> stays open
    // 10..25 ms: 5.0 V (80 mA > 60 mA pull-in) -> pulls in (~19 ms)
    // 25..40 ms: 2.0 V (32 mA, between 8 mA drop-out and 60 mA pull-in) -> STAYS closed!
    // 40..60 ms: 0.2 V (3.2 mA < 8 mA drop-out) -> releases after 3 ms (~47 ms)
    let deck = "Vcoil coil_p 0 PWL(0 3 10m 3 10.01m 5 25m 5 25.01m 2 40m 2 40.01m 0.2 60m 0.2)
Rtie coil_n 0 1m
Vcom com 0 DC 5
Rno no 0 1k
Rnc nc 0 1k";
    let (mut s, state) = build_spdt(deck, &[], 50e-6);

    s.run_until(SimTime::from_ms(9)).unwrap();
    assert!(
        !state.lock().unwrap().contacts_energized,
        "must not pull in at 3.0 V (48 mA)"
    );
    assert!(s.value("v(no)").unwrap() < 0.01);

    s.run_until(SimTime::from_ms(24)).unwrap();
    assert!(
        state.lock().unwrap().contacts_energized,
        "must pull in at 5.0 V (80 mA)"
    );
    assert!(s.value("v(no)").unwrap() > 4.99);

    s.run_until(SimTime::from_ms(39)).unwrap();
    assert!(
        state.lock().unwrap().contacts_energized,
        "must HOLD at 2.0 V (32 mA, inside hysteresis band)"
    );
    assert!(s.value("v(no)").unwrap() > 4.99);

    s.run_until(SimTime::from_ms(55)).unwrap();
    assert!(
        !state.lock().unwrap().contacts_energized,
        "must release at 0.2 V (3.2 mA)"
    );
    assert!(s.value("v(no)").unwrap() < 0.01);
    assert!(s.value("v(nc)").unwrap() > 4.99);
}

#[test]
fn inductive_flyback_kick_and_diode_clamp() {
    // Low-side switch (voltage-controlled switch S1) turns coil off at t = 12 ms.
    // Without a flyback diode, v(coil_n) spikes far above 5 V.
    // With a 1N4148 flyback diode across the coil, v(coil_n) is clamped near 5.8 V.
    let base = "Vsup coil_p 0 DC 5
Vctrl ctrl 0 PULSE(5 0 12m 1u 1u 20m 40m)
.model swmod SW(Vt=2.5 Vh=0.1 Ron=0.1 Roff=10k)
S1 coil_n 0 ctrl 0 swmod
Vcom com 0 DC 5
Rno no 0 1k
Rnc nc 0 1k";

    let run_peak = |extra: &str| -> f64 {
        let deck = format!("{base}\n{extra}");
        let (mut s, _) = build_spdt(&deck, &[], 5e-6);
        let mut peak = 0.0f64;
        // Advance past steady state to 11.996 ms, then sample every 2 µs across turn-off.
        s.run_until(SimTime::from_us(11_996)).unwrap();
        for step in 1..=30 {
            s.run_until(SimTime::from_us(11_996 + step * 2)).unwrap();
            let v = s.value("v(coil_n)").unwrap();
            if v > peak {
                peak = v;
            }
        }
        peak
    };

    let unclamped_peak = run_peak("");
    let clamped_peak = run_peak(".model dclamp D(Is=2.52e-9 N=1.752 Rs=0.568)\nDfly coil_n coil_p dclamp");

    assert!(
        unclamped_peak > 50.0,
        "unclamped relay coil turn-off should produce a large inductive flyback spike, got {unclamped_peak} V"
    );
    assert!(
        clamped_peak > 5.3 && clamped_peak < 7.0,
        "flyback diode should clamp spike to ~5.7-6.2 V, got {clamped_peak} V"
    );
}

#[test]
fn dc_energized_at_t0_and_reversed_polarity() {
    // Reversed polarity (-5 V across coil) present at t = 0: pulls in immediately in DC.
    let deck = "Vcoil coil_n 0 DC 5
Rtie coil_p 0 1m
Vcom com 0 DC 5
Rno no 0 1k
Rnc nc 0 1k";
    let (mut s, state) = build_spdt(deck, &[], 50e-6);
    s.run_until(SimTime::from_us(200)).unwrap();
    assert!(state.lock().unwrap().contacts_energized);
    assert!(s.value("v(no)").unwrap() > 4.99);
    assert!(s.value("v(nc)").unwrap() < 0.01);
}

#[test]
fn readings_and_spice_export() {
    let deck = "Vcoil coil_p 0 DC 5
Rtie coil_n 0 1m
Vcom com 0 DC 5
Rno no 0 1k
Rnc nc 0 1k";
    let (mut s, _) = build_spdt(deck, &[], 50e-6);
    s.run_until(SimTime::from_us(200)).unwrap();
    let readings = s.readings("K1");
    let get = |k: &str| readings.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
    assert_eq!(get("energized"), Some(1.0), "{readings:?}");
    assert_eq!(get("coil_energized"), Some(1.0), "{readings:?}");
    assert!((get("coil_current").unwrap() - 0.080).abs() < 0.002, "{readings:?}");

    let lib = common::library();
    let board = slabvolt_components::analog::Board {
        placements: vec![slabvolt_components::analog::Placement::new(
            "K1",
            PART,
            &[
                ("COIL+", "cp"),
                ("COIL-", "0"),
                ("COM", "com"),
                ("NO", "no"),
                ("NC", "nc"),
            ],
        )],
        ..Default::default()
    };
    let spice = slabvolt_components::analog::to_spice(&lib, &board).unwrap();
    assert!(
        spice.contains("Rk1_c") && spice.contains("Lk1_c") && spice.contains("Rk1_no") && spice.contains("Rk1_nc"),
        "{spice}"
    );
}
