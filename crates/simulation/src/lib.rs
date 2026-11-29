//! Bounded deterministic fixed-DAG counterfactual simulation and display-only graph pruning (M4 / B14).
//!
//! Provides:
//! - [`simulate`]: deterministic fixed-DAG counterfactual replay under [`EvidenceClass::Simulated`]
//!   provenance with explicit modeling assumptions, path-switch detection, and uncertainty warnings.
//! - [`prune_for_display`]: display-only graph pruning that collapses low-impact nodes into
//!   deterministic [`AggregatePrunedNode`] groups while preserving roots, critical paths, warning
//!   nodes, and exact total exclusive duration conservation.

#![forbid(unsafe_code)]

pub mod counterfactual;
pub mod pruning;

pub use crate::counterfactual::{
    build_simulation_evidence, delta_ns, simulate, SIMULATION_ALGORITHM_VERSION,
    WARNING_SIMULATION_CLOCK_SKEW, WARNING_SIMULATION_CRITICAL_PATH_TIE,
    WARNING_SIMULATION_INCOMPLETE_GRAPH, WARNING_SIMULATION_PATH_SWITCHED,
    WARNING_SIMULATION_ZERO_SAVINGS,
};
pub use crate::pruning::{prune_for_display, AggregatePrunedNode, PrunedGraphView, MAX_SHARE_BPS};
