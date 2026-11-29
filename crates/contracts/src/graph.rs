//! Versioned execution graph snapshot contracts.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Epistemic classification of telemetry, analytical outputs, predictions, and experiments.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EvidenceClass {
    /// Direct telemetry observation from instrumentation or runtime measurements.
    Observed,
    /// Deterministic computation derived from observed inputs.
    Derived,
    /// Suspected causal or structural influence not yet experimentally verified.
    Hypothesis,
    /// Conditional counterfactual prediction under stated fixed-DAG assumptions.
    Simulated,
    /// Measured result verified by an authorized controlled experiment.
    Experimental,
}

/// Clock synchronization quality of timestamps recorded in a [`GraphSnapshot`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ClockQuality {
    /// Timestamps originate from a single local monotonic clock domain.
    MonotonicLocal,
    /// Timestamps originate from synchronized UTC clocks across hosts.
    SynchronizedUtc,
    /// Clock skew between spans or hosts is suspected or detected.
    UnsynchronizedSkewSuspected,
    /// Clock synchronization properties are unknown.
    Unknown,
}

/// Completeness status of the captured execution graph.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CompletenessStatus {
    /// All expected spans and dependency edges are present without detected gaps.
    Complete,
    /// One or more spans are missing (for example, dangling parent references).
    PartialMissingSpans,
    /// Trace was collected under a head/tail sampling policy; population estimates may be biased.
    Sampled,
    /// Unexplained wall-clock gaps or unknown waiting intervals exist in the graph.
    IncompleteUnknownGap,
}

/// Semantic relationship between two nodes in an execution graph.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EdgeType {
    /// Hierarchical span containment; does not by itself establish happens-before ordering.
    ParentOf,
    /// Explicit causal/sequential happens-before relationship.
    FollowsFrom,
    /// Explicit blocking wait/join dependency where target blocks on source completion.
    Awaits,
    /// Asynchronous producer-to-consumer message delivery edge.
    Message,
    /// Shared resource contention or external resource dependency.
    ResourceDependency,
    /// Heuristically inferred relationship; must carry lower confidence and explicit provenance.
    Inferred,
}

/// Confidence class associated with an edge, comparison, or evidence record.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceClass {
    /// Exact deterministic observation or computation.
    Exact,
    /// High confidence supported by strong corroborating telemetry.
    High,
    /// Moderate confidence with documented caveats.
    Medium,
    /// Low confidence; treat as advisory or hypothesis only.
    Low,
    /// Confidence cannot be determined from available evidence.
    Unknown,
}

/// Execution outcome status of a graph node or request outcome.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    /// Operation completed successfully.
    Ok,
    /// Operation failed with an error or timeout.
    Error,
    /// Instrumentation did not explicitly set a status.
    Unset,
    /// Status could not be determined.
    Unknown,
}

/// A single activity or span segment node within a [`GraphSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNode {
    /// Stable node identifier within the snapshot.
    pub id: String,
    /// Optional language-neutral canonical operation identifier (e.g. `"order.inventory"`).
    pub canonical_operation_id: Option<String>,
    /// Logical service name emitting the span.
    pub service: String,
    /// Span or activity kind (e.g. `"server"`, `"client"`, `"internal"`, `"producer"`, `"consumer"`).
    pub kind: String,
    /// Raw telemetry span identifier.
    pub span_id: String,
    /// Inclusive start timestamp in UTC nanoseconds.
    pub start_utc_ns: i64,
    /// Inclusive end timestamp in UTC nanoseconds.
    pub end_utc_ns: i64,
    /// Inclusive wall duration in nanoseconds (`end_utc_ns - start_utc_ns`).
    pub duration_ns: u64,
    /// Optional exclusive duration in nanoseconds after subtracting contained child union intervals.
    pub exclusive_duration_ns: Option<u64>,
    /// Optional host or instance identifier.
    pub host: Option<String>,
    /// Sanitized allowlisted key-value attributes in deterministic key order.
    pub attributes: BTreeMap<String, String>,
    /// Execution status of the node.
    pub status: NodeStatus,
    /// Epistemic provenance of this node.
    pub provenance: EvidenceClass,
}

/// Directed edge between two [`GraphNode`] entries in a [`GraphSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphEdge {
    /// Source node ID.
    pub source: String,
    /// Target node ID.
    pub target: String,
    /// Semantic type of the edge.
    pub edge_type: EdgeType,
    /// Optional reference to supporting evidence or telemetry link.
    pub evidence_ref: Option<String>,
    /// Confidence class of the edge.
    pub confidence: ConfidenceClass,
}

/// Structured warning emitted during ingestion, graph construction, analysis, or simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphWarning {
    /// Stable machine-readable warning code (e.g. `"CLOCK_SKEW_DETECTED"`).
    pub code: String,
    /// Human-readable explanation of the warning.
    pub message: String,
    /// Node IDs affected by this warning.
    pub node_ids: Vec<String>,
}

/// Alias for [`GraphWarning`] for concise downstream ergonomics.
pub type Warning = GraphWarning;

/// Versioned, immutable execution graph snapshot for a single trace within a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphSnapshot {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Run identifier grouping traces, profiles, and evidence.
    pub run_id: String,
    /// Trace identifier represented by this snapshot.
    pub trace_id: String,
    /// Source control revision (e.g. Git commit SHA) of the observed build.
    pub source_revision: String,
    /// Instrumentation or SDK version that emitted the telemetry.
    pub instrumentation_version: String,
    /// Workload identifier under which this trace was captured.
    pub workload_id: String,
    /// Clock synchronization quality of node timestamps.
    pub clock_quality: ClockQuality,
    /// Completeness status of the captured graph.
    pub completeness: CompletenessStatus,
    /// Sampling policy active during capture (e.g. `"always_on"`, `"parentbased_traceidratio_0.1"`).
    pub sampling_policy: String,
    /// Nodes in the execution graph.
    pub nodes: Vec<GraphNode>,
    /// Directed edges between nodes.
    pub edges: Vec<GraphEdge>,
    /// Non-fatal diagnostics and integrity warnings.
    pub warnings: Vec<GraphWarning>,
    /// Map of artifact names to SHA-256 hex digests in deterministic key order.
    pub artifact_hashes: BTreeMap<String, String>,
}
