//! Headless deterministic scenario sweep spec, expander, evaluator, and parallel runner.

pub mod error;
pub mod expand;
pub mod measure;
pub mod report;
#[cfg(feature = "host")]
pub mod runner;
pub mod spec;

pub use error::SweepError;
pub use expand::{Scenario, expand_scenarios};
pub use measure::{CheckOutcome, MeasureExpr, MeasureSignal, Reducer, evaluate_check, evaluate_measure};
pub use report::{RunResult, RunStatus, SweepReport, SweepSummary, format_csv, format_json, format_junit, format_text};
#[cfg(feature = "host")]
pub use runner::{RunOptions, run_sweep, run_sweep_file};
pub use spec::{
    AnalysisSpec, CheckSpec, SweepMode, SweepSpec, ToleranceSpec, VarSource, VarSpec, VarTarget, parse_time,
};
