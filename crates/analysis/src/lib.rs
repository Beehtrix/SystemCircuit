//! Critical path, slack, outcome attribution, and evidence generation (M2).
//!
//! Provides deterministic, integer-nanosecond topological DP critical-path analysis,
//! slack computation, critical-path tie detection, and zero-double-counting operation
//! attribution backed by immutable [`systemcircuit_contracts::EvidenceRecord`] provenance.

#![forbid(unsafe_code)]

pub mod attribution;
pub mod critical_path;

/// Version string stamped onto all [`systemcircuit_contracts::EvidenceRecord`] outputs
/// produced by `systemcircuit-analysis`.
pub const ALGORITHM_VERSION: &str = "systemcircuit-analysis/0.1.0";

pub use crate::attribution::{attribute_trace, AttributionReport, OperationAttribution};
pub use crate::critical_path::{critical_path, is_blocking_edge, NodeTiming, PathResult};
