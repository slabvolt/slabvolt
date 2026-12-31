//! Unit and integration tests for sweep TOML parsing, measure evaluation, expansion, and formatting.

use slabvolt_parts::ParamSpec;
use slabvolt_sweep::expand::{ParamLookup, derive_seed, expand_scenarios};
use slabvolt_sweep::{
    AnalysisSpec, CheckSpec, MeasureExpr, MeasureSignal, Reducer, RunResult, RunStatus, SweepMode, SweepReport,
    SweepSpec, ToleranceSpec, VarSource, VarTarget, evaluate_check, evaluate_measure, format_csv, format_json,
    format_junit, format_text, parse_time,
};

#[test]
fn parse_time_handles_si_units() {
    assert!((parse_time("20ms").unwrap() - 20e-3).abs() < 1e-12);
    assert!((parse_time("10us").unwrap() - 10e-6).abs() < 1e-15);
    assert!((parse_time("10\u{00b5}s").unwrap() - 10e-6).abs() < 1e-15);
    assert!((parse_time("500ns").unwrap() - 500e-9).abs() < 1e-18);
    assert!((parse_time("1.5s").unwrap() - 1.5).abs() < 1e-12);
    assert!(parse_time("bad").is_err());
    assert!(parse_time("-5ms").is_err());
}

#[test]
fn parses_grid_sweep_toml() {
    let toml = r#"
[sweep]
name = "Divider check"
circuit = "divider.circuit.toml"
analysis = { kind = "op" }
seed = 42
mode = "grid"

[[var]]
target = "PSU.volts"
grid = { from = 3.0, to = 5.0, steps = 3 }

[[var]]
target = "temperature"
values = [-20, 25, 85]

[[check]]
name = "Midpoint voltage"
measure = "v(mid)"
min = 1.4
max = 2.6
"#;
    let spec = SweepSpec::from_toml(toml).expect("valid grid sweep");
    assert_eq!(spec.name, "Divider check");
    assert_eq!(spec.analysis, AnalysisSpec::Op);
    assert_eq!(spec.seed, 42);
    assert_eq!(spec.mode, SweepMode::Grid);
    assert_eq!(spec.vars.len(), 2);
    assert_eq!(
        spec.vars[0].target,
        VarTarget::Param {
            refdes: "PSU".into(),
            key: "volts".into()
        }
    );
    assert_eq!(spec.vars[1].target, VarTarget::Temperature);
    assert_eq!(spec.checks.len(), 1);
    assert_eq!(spec.checks[0].min, Some(1.4));
    assert_eq!(spec.checks[0].max, Some(2.6));
}

#[test]
fn parses_corners_and_tran_sweep_toml() {
    let toml = r#"
[sweep]
name = "Corner tolerances"
circuit = "rc.circuit.toml"
analysis = { kind = "tran", stop = "20ms", step = "100us" }
mode = "corners"
include_typical = true

[[var]]
target = "R1.resistance"
tolerance = "part"

[[var]]
target = "R2.resistance"
tolerance = 0.05

[[check]]
name = "Average current"
measure = "avg(i(R1), 5ms..20ms)"
min = 1e-3
max = 20e-3
"#;
    let spec = SweepSpec::from_toml(toml).expect("valid corner sweep");
    assert_eq!(spec.mode, SweepMode::Corners);
    assert!(spec.include_typical);
    match spec.analysis {
        AnalysisSpec::Tran { stop, step } => {
            assert!((stop - 20e-3).abs() < 1e-12);
            assert!((step - 100e-6).abs() < 1e-12);
        }
        AnalysisSpec::Op => panic!("expected tran"),
    }
    assert_eq!(spec.vars[0].source, VarSource::Tolerance(ToleranceSpec::Part));
    assert_eq!(spec.vars[1].source, VarSource::Tolerance(ToleranceSpec::Relative(0.05)));
    assert_eq!(spec.checks[0].measure.reducer, Reducer::Avg);
    assert_eq!(spec.checks[0].measure.window, Some((5e-3, 20e-3)));
}

#[test]
fn rejects_invalid_specs() {
    let bad_bounds = r#"
[sweep]
name = "Bad"
circuit = "a.circuit.toml"
analysis = { kind = "op" }
mode = "grid"

[[check]]
name = "Impossible"
measure = "v(out)"
min = 5.0
max = 3.0
"#;
    assert!(SweepSpec::from_toml(bad_bounds).is_err());

    let bad_tran = r#"
[sweep]
name = "Bad tran"
circuit = "a.circuit.toml"
analysis = { kind = "tran", stop = "1ms", step = "2ms" }
mode = "grid"
"#;
    assert!(SweepSpec::from_toml(bad_tran).is_err());
}

#[test]
fn measure_parser_and_evaluators_work() {
    let e_v: MeasureExpr = "v(out)".parse().unwrap();
    assert_eq!(e_v.reducer, Reducer::Steady);

    let e_p: MeasureExpr = "max(p(R1))".parse().unwrap();
    assert_eq!(e_p.reducer, Reducer::Max);
    assert_eq!(e_p.signal, MeasureSignal::Power("R1".into()));

    // Trapezoidal integral on [1ms..2ms] (avg 3) + [2ms..3ms] (avg 4) => 3.5
    let e_avg: MeasureExpr = "avg(v(out), 1ms..3ms)".parse().unwrap();
    let times = [0.0, 1e-3, 2e-3, 3e-3, 4e-3];
    let vals = [0.0, 2.0, 4.0, 4.0, 10.0];
    let avg = evaluate_measure(&e_avg, &times, &vals).unwrap();
    assert!((avg - 3.5).abs() < 1e-9, "expected 3.5, got {avg}");

    let e_min: MeasureExpr = "min(v(out), 1ms..4ms)".parse().unwrap();
    assert!((evaluate_measure(&e_min, &times, &vals).unwrap() - 2.0).abs() < 1e-9);

    let e_pp: MeasureExpr = "pp(v(out))".parse().unwrap();
    assert!((evaluate_measure(&e_pp, &times, &vals).unwrap() - 10.0).abs() < 1e-9);

    let e_rms: MeasureExpr = "rms(v(out), 2ms..3ms)".parse().unwrap();
    assert!((evaluate_measure(&e_rms, &times, &vals).unwrap() - 4.0).abs() < 1e-9);

    let e_at: MeasureExpr = "at(v(out), 1.5ms)".parse().unwrap();
    assert!((evaluate_measure(&e_at, &times, &vals).unwrap() - 3.0).abs() < 1e-9);

    // 1 kHz, 25% duty square wave over 5 ms (sampled every 10 us)
    let mut sq_t = Vec::new();
    let mut sq_v = Vec::new();
    for k in 0..=500 {
        let t = k as f64 * 10e-6;
        let phase = (t * 1000.0) % 1.0;
        sq_t.push(t);
        sq_v.push(if phase < 0.25 { 3.3 } else { 0.0 });
    }
    let e_freq: MeasureExpr = "freq(v(pwm))".parse().unwrap();
    let e_duty: MeasureExpr = "duty(v(pwm))".parse().unwrap();
    let f = evaluate_measure(&e_freq, &sq_t, &sq_v).unwrap();
    let d = evaluate_measure(&e_duty, &sq_t, &sq_v).unwrap();
    assert!((f - 1000.0).abs() < 15.0, "expected ~1000 Hz, got {f}");
    assert!((d - 0.25).abs() < 0.03, "expected ~0.25 duty, got {d}");

    let check = CheckSpec {
        name: "Mid".into(),
        measure: e_v,
        min: Some(2.0),
        max: Some(4.0),
    };
    let ok = evaluate_check(&check, 2.5);
    assert!(ok.passed);
    assert!((ok.margin - 0.5).abs() < 1e-12);

    let fail = evaluate_check(&check, 4.3);
    assert!(!fail.passed);
    assert!((fail.margin - (-0.3)).abs() < 1e-12);
}

#[test]
fn grid_and_corner_expansion_are_deterministic() {
    let toml = r#"
[sweep]
name = "Corners"
circuit = "a.circuit.toml"
analysis = { kind = "op" }
seed = 1234
mode = "corners"

[[var]]
target = "R1.resistance"
tolerance = "part"

[[var]]
target = "R2.resistance"
tolerance = "part"
"#;
    let spec = SweepSpec::from_toml(toml).unwrap();
    let mut lookup = ParamLookup::default();
    lookup.placements.insert(("R1".into(), "resistance".into()), 330.0);
    lookup.placements.insert(("R2".into(), "resistance".into()), 1000.0);
    lookup.part_specs.insert(
        ("R1".into(), "resistance".into()),
        ParamSpec {
            typ: Some(1000.0),
            tol: Some(0.01),
            ..ParamSpec::default()
        },
    );
    lookup.part_specs.insert(
        ("R2".into(), "resistance".into()),
        ParamSpec {
            typ: Some(1000.0),
            tol: Some(0.05),
            ..ParamSpec::default()
        },
    );

    let scenarios = expand_scenarios(&spec, &lookup).unwrap();
    assert_eq!(scenarios.len(), 4);
    assert!((scenarios[0].values[0].1 - 326.7).abs() < 1e-9);
    assert!((scenarios[0].values[1].1 - 950.0).abs() < 1e-9);
    assert!((scenarios[3].values[0].1 - 333.3).abs() < 1e-9);
    assert!((scenarios[3].values[1].1 - 1050.0).abs() < 1e-9);
    assert_eq!(scenarios[0].seed, derive_seed(1234, 0));
    assert_ne!(scenarios[0].seed, scenarios[1].seed);

    // max_scenarios cap enforced
    let mut capped = spec.clone();
    capped.max_scenarios = 3;
    assert!(expand_scenarios(&capped, &lookup).is_err());
}

#[test]
fn report_formatters_emit_expected_outputs() {
    let check_spec = CheckSpec {
        name: "Vout".into(),
        measure: "v(out)".parse().unwrap(),
        min: Some(1.5),
        max: Some(2.5),
    };
    let report = SweepReport {
        name: "Test sweep".into(),
        circuit: "div.circuit.toml".into(),
        targets: vec![VarTarget::Param {
            refdes: "PSU".into(),
            key: "volts".into(),
        }],
        results: vec![
            RunResult {
                index: 0,
                seed: 1,
                values: vec![(
                    VarTarget::Param {
                        refdes: "PSU".into(),
                        key: "volts".into(),
                    },
                    4.0,
                )],
                status: RunStatus::Pass,
                measures: vec![("Vout".into(), 2.0)],
                checks: vec![evaluate_check(&check_spec, 2.0)],
            },
            RunResult {
                index: 1,
                seed: 2,
                values: vec![(
                    VarTarget::Param {
                        refdes: "PSU".into(),
                        key: "volts".into(),
                    },
                    6.0,
                )],
                status: RunStatus::Fail,
                measures: vec![("Vout".into(), 3.0)],
                checks: vec![evaluate_check(&check_spec, 3.0)],
            },
        ],
    };
    assert!(!report.all_passed());
    let txt = format_text(&report);
    assert!(txt.contains("FAIL  scenario #1"));
    assert!(txt.contains("Vout"));
    let csv = format_csv(&report);
    assert!(csv.starts_with("index,status,PSU.volts,Vout:value,Vout:margin,Vout:pass,error\n"));
    let json = format_json(&report);
    assert!(json.contains("\"failed\": 1"));
    let junit = format_junit(&report);
    assert!(junit.contains("<failure message="));
}
