//! Fixed-DAG counterfactual simulation request and result contracts.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CompletenessStatus, EvidenceClass, GraphWarning};

/// Duration override applied to a single node during fixed-DAG counterfactual simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeDurationOverride {
    /// Target node ID in the execution graph.
    pub node_id: String,
    /// Hypothetical duration in nanoseconds for the node.
    pub target_duration_ns: u64,
}

/// Request to evaluate conditional duration overrides on a fixed execution DAG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SimulationRequest {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Unique identifier for this simulation request.
    pub request_id: String,
    /// Run identifier containing the target trace.
    pub run_id: String,
    /// Trace identifier of the execution graph to simulate.
    pub trace_id: String,
    /// Optional outcome identifier selecting a specific subgraph/terminal set.
    pub outcome_id: Option<String>,
    /// Duration overrides to apply while holding graph topology fixed.
    pub overrides: Vec<NodeDurationOverride>,
}

/// Conditional result of a fixed-DAG counterfactual simulation.
///
/// Results carry [`EvidenceClass::Simulated`] provenance and explicit assumptions; they are not
/// causal guarantees until validated by a controlled experiment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SimulationResult {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Identifier of the corresponding [`SimulationRequest`].
    pub request_id: String,
    /// Epistemic provenance (must be [`EvidenceClass::Simulated`]).
    pub provenance: EvidenceClass,
    /// Completeness status inherited from the source graph snapshot.
    pub completeness: CompletenessStatus,
    /// Baseline critical-path length in nanoseconds before overrides.
    pub baseline_critical_path_ns: u64,
    /// Simulated critical-path length in nanoseconds after overrides.
    pub simulated_critical_path_ns: u64,
    /// Predicted savings (`baseline - simulated`) in nanoseconds; negative indicates regression.
    pub predicted_savings_ns: i64,
    /// Node IDs on the baseline critical path.
    pub baseline_critical_nodes: Vec<String>,
    /// Node IDs on the simulated critical path.
    pub simulated_critical_nodes: Vec<String>,
    /// Whether the critical path switched to a different bottleneck branch.
    pub path_switched: bool,
    /// Explicit fixed-DAG modeling assumptions (fixed dependencies, load, resources, success).
    pub assumptions: Vec<String>,
    /// Warnings emitted during simulation (e.g. tie breaks, incomplete graph caveats).
    pub warnings: Vec<GraphWarning>,
    /// Map of input/output artifact names to SHA-256 hex digests in deterministic key order.
    pub artifact_hashes: BTreeMap<String, String>,
}
