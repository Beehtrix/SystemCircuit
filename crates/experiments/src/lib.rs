//! Isolated experiment orchestration, behavioral parity runner (B11), statistical rigor
//! primitives (B13 / M5 / M6), policy-gated A/B experiment runner (B16), and profiler/evidence
//! bundle adapters (B17).
//!
//! Read-only by default; execution is denied unless an approved manifest matches policy.

#![forbid(unsafe_code)]

pub mod bundle;
pub mod parity;
pub mod profiler;
pub mod runner;
pub mod stats;

pub use bundle::write_experiment_bundle;
pub use parity::{
    compare_order_response, ParityReport, ParityVectorResult, CANONICAL_ORDER_FIELDS,
};
pub use profiler::{parse_folded_stacks, ProfileFrameSummary, ProfileSummary};
pub use runner::{
    authorize_manifest, run_interleaved_experiment, validate_iso8601_utc, ArmRunMeasurement,
    EnvironmentPolicy, ExperimentDecision, ExperimentResult, DEFAULT_BOOTSTRAP_RESAMPLES,
};
pub use stats::{
    bootstrap_ci_diff_mean_ns, generate_interleaved_schedule, mean_ns, percentile_ns, Arm,
    BootstrapInterval, SplitMix64,
};
pub use systemcircuit_contracts::{ContractError, EvidenceClass};
