//! Ocena skutecznosci na nagraniach i eksperymenty na parametrach
//! (port pakietu Python `wifi_sensing.evaluation`).
//!
//! ```text
//! replay_for_evaluation(sciezka, overrides, calibration, calib_recording) -> EvalReplay
//! count_trace(trace, tolerance_s) -> surowe liczniki; merge_counts; summarize
//! run_experiment(nagrania, grid) -> wiersze tabeli
//! ```

pub mod commands;
pub mod experiments;
pub mod metrics;
pub mod plots;
pub mod replay;
pub mod report;

mod pyfmt;

pub use commands::{run_evaluate, run_experiment_command, EvaluateArgs, ExperimentArgs};
pub use experiments::{parse_grid, run_experiment, ExperimentRow};
pub use metrics::{count_trace, evaluate_trace, merge_counts, summarize, Counts, DEFAULT_TOLERANCE_S};
pub use replay::{expand_paths, replay_for_evaluation, EvalError, EvalReplay};
