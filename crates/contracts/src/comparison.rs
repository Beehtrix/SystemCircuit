//! Cross-version and cross-language comparison contracts.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CompletenessStatus, ConfidenceClass, EvidenceClass, GraphWarning};

/// Mapping between a language-neutral canonical operation ID and baseline/candidate span names.
///
/// Supports one-to-many mappings, renamed operations, and removed operations across migrations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OperationMapping {
    /// Language-neutral canonical operation identifier (e.g. `"order.inventory"`).
    pub canonical_operation_id: String,
    /// Span names or node identifiers in the baseline implementation (e.g. C#).
    pub baseline_span_names: Vec<String>,
    /// Span names or node identifiers in the candidate implementation (e.g. Rust).
    pub candidate_span_names: Vec<String>,
    /// Optional notes explaining structural or semantic mapping differences.
    pub mapping_notes: Option<String>,
}

/// Summary distribution of integer nanosecond latencies for a matched sample set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LatencyDistributionNs {
    /// Number of observations in the distribution.
    pub sample_count: u64,
    /// Minimum observed latency in nanoseconds.
    pub min_ns: u64,
    /// 50th percentile (median) latency in nanoseconds.
    pub p50_ns: u64,
    /// 95th percentile latency in nanoseconds.
    pub p95_ns: u64,
    /// 99th percentile latency in nanoseconds.
    pub p99_ns: u64,
    /// Maximum observed latency in nanoseconds.
    pub max_ns: u64,
}

/// Matching status of an operation between baseline and candidate runs.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonNodeStatus {
    /// Present in both baseline and candidate runs.
    Matched,
    /// Present only in the baseline run (removed or renamed without mapping).
    BaselineOnly,
    /// Present only in the candidate run (newly introduced or unmapped).
    CandidateOnly,
    /// Could not be reliably aligned.
    Unmatched,
}

/// Per-operation comparison between baseline and candidate runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OperationComparison {
    /// Canonical operation identifier.
    pub canonical_operation_id: String,
    /// Exclusive latency distribution in the baseline run, if present.
    pub baseline_exclusive_ns: Option<LatencyDistributionNs>,
    /// Exclusive latency distribution in the candidate run, if present.
    pub candidate_exclusive_ns: Option<LatencyDistributionNs>,
    /// Representative critical-path contribution in nanoseconds for the baseline run.
    pub baseline_critical_path_ns: Option<u64>,
    /// Representative critical-path contribution in nanoseconds for the candidate run.
    pub candidate_critical_path_ns: Option<u64>,
    /// Signed p50 delta (`candidate - baseline`) in nanoseconds; negative indicates faster candidate.
    pub delta_p50_ns: Option<i64>,
    /// Signed p95 delta (`candidate - baseline`) in nanoseconds; negative indicates faster candidate.
    pub delta_p95_ns: Option<i64>,
    /// Alignment status of this operation.
    pub status: ComparisonNodeStatus,
    /// Confidence class of the comparison.
    pub confidence: ConfidenceClass,
}

/// Versioned comparison report pairing baseline and candidate runs by scenario and workload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ComparisonReport {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Unique identifier for this comparison report.
    pub report_id: String,
    /// Scenario identifier paired across baseline and candidate runs.
    pub scenario_id: String,
    /// Workload identifier shared by both runs.
    pub workload_id: String,
    /// Baseline run identifier (e.g. C# reference build).
    pub baseline_run_id: String,
    /// Candidate run identifier (e.g. Rust port or optimized build).
    pub candidate_run_id: String,
    /// Source control revision of the baseline build.
    pub baseline_revision: String,
    /// Source control revision of the candidate build.
    pub candidate_revision: String,
    /// Overall completeness status of the underlying graphs.
    pub completeness: CompletenessStatus,
    /// Epistemic provenance of the comparison report.
    pub provenance: EvidenceClass,
    /// Operation mappings applied during alignment.
    pub mappings: Vec<OperationMapping>,
    /// Per-operation comparison results.
    pub operation_comparisons: Vec<OperationComparison>,
    /// Baseline operations that could not be matched to candidate operations.
    pub unmatched_baseline_operations: Vec<String>,
    /// Candidate operations that could not be matched to baseline operations.
    pub unmatched_candidate_operations: Vec<String>,
    /// End-to-end latency distribution for matched successful requests (baseline).
    pub matched_success_baseline: Option<LatencyDistributionNs>,
    /// End-to-end latency distribution for matched successful requests (candidate).
    pub matched_success_candidate: Option<LatencyDistributionNs>,
    /// End-to-end latency distribution across all outcomes including errors/timeouts (baseline).
    pub all_outcomes_baseline: Option<LatencyDistributionNs>,
    /// End-to-end latency distribution across all outcomes including errors/timeouts (candidate).
    pub all_outcomes_candidate: Option<LatencyDistributionNs>,
    /// Warnings emitted during alignment or comparison.
    pub warnings: Vec<GraphWarning>,
    /// References to supporting [`crate::EvidenceRecord`] entries.
    pub evidence_refs: Vec<String>,
    /// Map of input/output artifact names to SHA-256 hex digests in deterministic key order.
    pub artifact_hashes: BTreeMap<String, String>,
}
