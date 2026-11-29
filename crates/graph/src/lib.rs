//! Temporal execution DAG construction, completeness checks, and clock-skew detection.
//!
//! Converts normalized OpenTelemetry traces from [`systemcircuit_ingest`] into versioned
//! [`systemcircuit_contracts::GraphSnapshot`] artifacts using checked integer nanosecond
//! arithmetic, exact clipped child interval union exclusive durations, and deterministic sorting.

#![forbid(unsafe_code)]

pub mod builder;
pub mod exclusive;
pub mod validate;

pub use crate::builder::{
    build_graph, build_run_graphs, GraphPolicy, GraphWithWarnings, DEFAULT_CLOCK_SKEW_TOLERANCE_NS,
    DEFAULT_MAX_EDGES, DEFAULT_MAX_NODES, DEFAULT_UNKNOWN_GAP_THRESHOLD_NS,
};
pub use crate::exclusive::{compute_exclusive_duration_ns, merged_interval_union_ns};
pub use crate::validate::{
    WARNING_CLOCK_SKEW_DETECTED, WARNING_CYCLE_DETECTED, WARNING_MISSING_PARENT_SPAN,
    WARNING_MULTIPLE_ROOTS, WARNING_SAMPLED_TRACE_BIAS, WARNING_UNKNOWN_TIME_GAP,
};

/// Validate that `petgraph` integrates cleanly with the workspace.
pub fn graph_engine_ready() -> bool {
    let g = petgraph::graph::DiGraph::<(), ()>::new();
    g.node_count() == 0
}
