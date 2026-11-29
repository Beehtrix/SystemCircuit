//! Evidence record, outcome specification, and workload specification contracts.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ArtifactHash, ConfidenceClass, EvidenceClass, NodeStatus};

/// Immutable, provenance-bearing evidence record backing an analytical or experimental claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EvidenceRecord {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Unique identifier for this evidence record.
    pub evidence_id: String,
    /// Epistemic classification of the claim.
    pub evidence_class: EvidenceClass,
    /// Concise statement of the observed, derived, simulated, or experimental claim.
    pub claim: String,
    /// Reference to the source artifact or telemetry bundle.
    pub source_ref: String,
    /// Cryptographic digest of the source artifact.
    pub source_hash: ArtifactHash,
    /// Version of the algorithm or harness that produced this record.
    pub algorithm_version: String,
    /// Confidence class associated with the claim.
    pub confidence: ConfidenceClass,
    /// Optional timing uncertainty bound in nanoseconds.
    pub uncertainty_ns: Option<u64>,
    /// Optional telemetry coverage expressed in basis points (`0..=10_000`).
    pub coverage_bps: Option<u32>,
    /// Explicit limitations, caveats, and non-goals for this claim.
    pub limitations: Vec<String>,
    /// Creation timestamp in UTC nanoseconds.
    pub created_at_utc_ns: i64,
    /// Additional sanitized metadata in deterministic key order.
    pub metadata: BTreeMap<String, String>,
}

/// Specification of a target request outcome within an execution graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeSpec {
    /// Unique outcome identifier.
    pub outcome_id: String,
    /// Human-readable name of the outcome (e.g. `"POST /orders"`).
    pub name: String,
    /// Entry/root node ID for this outcome.
    pub root_node_id: String,
    /// Terminal node IDs whose completion defines outcome completion.
    pub terminal_node_ids: Vec<String>,
    /// Final status of the outcome.
    pub status: NodeStatus,
    /// Observed end-to-end wall duration in nanoseconds.
    pub observed_wall_duration_ns: u64,
}

/// Alias for [`OutcomeSpec`].
pub type Outcome = OutcomeSpec;

/// Pre-registered workload specification for reproducible benchmarking and migration comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkloadSpec {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Unique workload identifier.
    pub workload_id: String,
    /// Scenario identifier paired across baseline and candidate runs.
    pub scenario_id: String,
    /// Human-readable description of the workload.
    pub description: String,
    /// Deterministic RNG seed used by the load generator or fixture runner.
    pub seed: u64,
    /// Number of independent benchmark repetitions.
    pub repetitions: u32,
    /// Number of warmup requests excluded from steady-state measurements.
    pub warmup_requests: u32,
    /// Optional offered load target in requests per second.
    pub target_rps: Option<u32>,
    /// Target endpoints exercised by the workload.
    pub endpoints: Vec<String>,
    /// Frozen environment key-value descriptors in deterministic key order.
    pub environment: BTreeMap<String, String>,
}
