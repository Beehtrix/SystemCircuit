//! Critical path, slack, outcome attribution, and evidence generation (M2).
//!
//! Provides deterministic, integer-nanosecond topological DP critical-path analysis,
//! slack computation, critical-path tie detection, and zero-double-counting operation
//! attribution backed by immutable [`systemcircuit_contracts::EvidenceRecord`] provenance.

#![forbid(unsafe_code)]

pub mod attribution;
pub mod compare;
pub mod critical_path;

/// Version string stamped onto all [`systemcircuit_contracts::EvidenceRecord`] outputs
/// produced by `systemcircuit-analysis`.
pub const ALGORITHM_VERSION: &str = "systemcircuit-analysis/0.1.0";

pub use crate::attribution::{attribute_trace, AttributionReport, OperationAttribution};
pub use crate::compare::{
    compare, compare_runs, compute_latency_distribution, parse_operation_mappings,
    WARNING_CANDIDATE_ERROR_RATE_INCREASED, WARNING_COMPARISON_CLOCK_SKEW,
    WARNING_COMPARISON_INCOMPLETE_DATA, WARNING_COMPARISON_SCENARIO_MISMATCH,
    WARNING_COMPARISON_WORKLOAD_MISMATCH, WARNING_OPERATION_REMOVED,
    WARNING_OUTCOME_STRATIFICATION_ERRORS, WARNING_UNMATCHED_BASELINE_OPERATION,
    WARNING_UNMATCHED_CANDIDATE_OPERATION,
};
pub use crate::critical_path::{
    critical_path, critical_path_with_weight_overrides, is_blocking_edge, NodeTiming, PathResult,
    WARNING_CAUSALITY_CONFLICT, WARNING_INFERRED_SIBLING_ORDER,
};
