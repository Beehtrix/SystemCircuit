//! Cross-version and cross-language canonical operation alignment and regression comparison (M3).
//!
//! Aligns baseline and candidate [`GraphSnapshot`] executions using explicit [`OperationMapping`]
//! entries (supporting 1:1, 1:N, N:1, renamed, and removed operations), computes exact
//! integer-nanosecond latency distributions without ever summing span percentiles across traces,
//! stratifies matched successful outcomes separately from all outcomes so faster failures are
//! never mistaken for performance improvements, and emits a schema-valid [`ComparisonReport`].

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use systemcircuit_contracts::{
    checked_add_ns, sha256_hex, ArtifactHash, ClockQuality, ComparisonNodeStatus, ComparisonReport,
    CompletenessStatus, ConfidenceClass, ContractError, EvidenceClass, GraphNode, GraphSnapshot,
    GraphWarning, LatencyDistributionNs, NodeStatus, OperationComparison, OperationMapping,
    SCHEMA_VERSION_V1,
};

use crate::critical_path::critical_path;
use crate::ALGORITHM_VERSION;

/// Warning code emitted when either baseline or candidate graphs are incomplete or sampled.
pub const WARNING_COMPARISON_INCOMPLETE_DATA: &str = "COMPARISON_INCOMPLETE_DATA";
/// Warning code emitted when clock skew is suspected in either baseline or candidate snapshots.
pub const WARNING_COMPARISON_CLOCK_SKEW: &str = "COMPARISON_CLOCK_SKEW_SUSPECTED";
/// Warning code emitted when baseline and candidate snapshots report different `workload_id`s.
pub const WARNING_COMPARISON_WORKLOAD_MISMATCH: &str = "COMPARISON_WORKLOAD_MISMATCH";
/// Warning code emitted when baseline and candidate snapshots report different `scenario_id`s.
pub const WARNING_COMPARISON_SCENARIO_MISMATCH: &str = "COMPARISON_SCENARIO_MISMATCH";
/// Warning code emitted when one or more traces ended in an error outcome.
pub const WARNING_OUTCOME_STRATIFICATION_ERRORS: &str = "OUTCOME_STRATIFICATION_ERRORS";
/// Warning code emitted when candidate error count exceeds baseline error count.
pub const WARNING_CANDIDATE_ERROR_RATE_INCREASED: &str = "CANDIDATE_ERROR_RATE_INCREASED";
/// Warning code emitted when an operation explicitly marked as removed is present only in baseline.
pub const WARNING_OPERATION_REMOVED: &str = "OPERATION_REMOVED";
/// Warning code emitted when a baseline operation has no matched counterpart in candidate.
pub const WARNING_UNMATCHED_BASELINE_OPERATION: &str = "UNMATCHED_BASELINE_OPERATION";
/// Warning code emitted when a candidate operation has no matched counterpart in baseline.
pub const WARNING_UNMATCHED_CANDIDATE_OPERATION: &str = "UNMATCHED_CANDIDATE_OPERATION";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Baseline,
    Candidate,
}

struct MappingIndex<'a> {
    by_canonical: BTreeMap<&'a str, &'a OperationMapping>,
    baseline_names: BTreeMap<&'a str, &'a str>,
    candidate_names: BTreeMap<&'a str, &'a str>,
    removed_canonicals: BTreeSet<&'a str>,
    multi_span_canonicals: BTreeSet<&'a str>,
}

impl<'a> MappingIndex<'a> {
    fn build(mappings: &'a [OperationMapping]) -> Result<Self, ContractError> {
        let mut by_canonical = BTreeMap::new();
        let mut baseline_names = BTreeMap::new();
        let mut candidate_names = BTreeMap::new();
        let mut removed_canonicals = BTreeSet::new();
        let mut multi_span_canonicals = BTreeSet::new();

        for entry in mappings {
            let op_id = entry.canonical_operation_id.trim();
            if op_id.is_empty() {
                return Err(ContractError::Validation(
                    "OperationMapping.canonical_operation_id must not be empty".to_owned(),
                ));
            }
            by_canonical.insert(op_id, entry);

            if !entry.baseline_span_names.is_empty() && entry.candidate_span_names.is_empty() {
                removed_canonicals.insert(op_id);
            }
            if entry.baseline_span_names.len() > 1 || entry.candidate_span_names.len() > 1 {
                multi_span_canonicals.insert(op_id);
            }

            for name in &entry.baseline_span_names {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    baseline_names.insert(trimmed, op_id);
                }
            }
            for name in &entry.candidate_span_names {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    candidate_names.insert(trimmed, op_id);
                }
            }
        }

        Ok(Self {
            by_canonical,
            baseline_names,
            candidate_names,
            removed_canonicals,
            multi_span_canonicals,
        })
    }

    fn resolve_node_operation(&self, node: &GraphNode, side: Side) -> String {
        let side_map = match side {
            Side::Baseline => &self.baseline_names,
            Side::Candidate => &self.candidate_names,
        };

        if let Some(op) = node.canonical_operation_id.as_deref() {
            let trimmed = op.trim();
            if !trimmed.is_empty() {
                if self.by_canonical.contains_key(trimmed) {
                    return trimmed.to_owned();
                }
                if let Some(&mapped) = side_map.get(trimmed) {
                    return mapped.to_owned();
                }
                return trimmed.to_owned();
            }
        }

        for attr_key in ["span.name", "otel.span.name", "name"] {
            if let Some(val) = node.attributes.get(attr_key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    if let Some(&mapped) = side_map.get(trimmed) {
                        return mapped.to_owned();
                    }
                    if self.by_canonical.contains_key(trimmed) {
                        return trimmed.to_owned();
                    }
                }
            }
        }

        let node_id = node.id.trim();
        if let Some(&mapped) = side_map.get(node_id) {
            return mapped.to_owned();
        }
        if self.by_canonical.contains_key(node_id) {
            return node_id.to_owned();
        }

        let node_kind = node.kind.trim();
        if let Some(&mapped) = side_map.get(node_kind) {
            return mapped.to_owned();
        }

        if let Some(span_name) = node.attributes.get("span.name") {
            let trimmed = span_name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }

        node.id.clone()
    }
}

struct TraceOpMetrics {
    exclusive_ns: u64,
    critical_path_ns: u64,
    node_count: usize,
}

struct ExtractedTrace {
    trace_id: String,
    scenario_id: String,
    is_success: bool,
    wall_duration_ns: u64,
    unexplained_gap_ns: u64,
    completeness: CompletenessStatus,
    clock_quality: ClockQuality,
    op_metrics: BTreeMap<String, TraceOpMetrics>,
    warnings: Vec<GraphWarning>,
    evidence_id: String,
    snapshot_sha256: String,
}

#[derive(Default)]
struct SideOpAggregate {
    exclusive_samples: Vec<u64>,
    critical_path_samples: Vec<u64>,
    has_multi_span: bool,
}

struct SideSummary {
    run_id: String,
    revision: String,
    workload_id: String,
    scenario_ids: BTreeSet<String>,
    worst_completeness: CompletenessStatus,
    has_clock_skew: bool,
    has_unexplained_gap: bool,
    success_count: usize,
    error_count: usize,
    all_wall_ns: Vec<u64>,
    success_wall_ns: Vec<u64>,
    op_aggregates: BTreeMap<String, SideOpAggregate>,
    warnings: Vec<GraphWarning>,
    evidence_ids: Vec<String>,
    snapshot_hashes: BTreeMap<String, String>,
}

/// Parses an operation mapping JSON document into canonical [`OperationMapping`] entries.
///
/// Supports both:
/// - A JSON array of [`OperationMapping`] objects, and
/// - A versioned mapping envelope object containing a `"mappings"` array (including the
///   migration fixture schema using `operation_id`, `csharp_spans`, and `rust_spans`).
pub fn parse_operation_mappings(raw_bytes: &[u8]) -> Result<Vec<OperationMapping>, ContractError> {
    let value: Value = serde_json::from_slice(raw_bytes).map_err(|err| {
        ContractError::Serialization(format!("failed to parse operation mapping JSON: {err}"))
    })?;

    let mut mappings = match value {
        Value::Array(_) => {
            serde_json::from_value::<Vec<OperationMapping>>(value).map_err(|err| {
                ContractError::Serialization(format!(
                    "failed to decode OperationMapping array: {err}"
                ))
            })?
        }
        Value::Object(mut obj) => {
            let entries = obj
                .remove("mappings")
                .and_then(|v| match v {
                    Value::Array(arr) => Some(arr),
                    _ => None,
                })
                .ok_or_else(|| {
                    ContractError::Validation(
                        "operation mapping JSON object must contain a 'mappings' array".to_owned(),
                    )
                })?;

            let mut parsed = Vec::with_capacity(entries.len());
            for entry in entries {
                parsed.push(parse_mapping_entry(entry)?);
            }
            parsed
        }
        _ => {
            return Err(ContractError::Validation(
                "operation mapping JSON must be an array or an object with 'mappings'".to_owned(),
            ));
        }
    };

    for m in &mappings {
        if m.canonical_operation_id.trim().is_empty() {
            return Err(ContractError::Validation(
                "OperationMapping.canonical_operation_id must not be empty".to_owned(),
            ));
        }
    }

    mappings.sort_by(|a, b| a.canonical_operation_id.cmp(&b.canonical_operation_id));
    Ok(mappings)
}

fn parse_mapping_entry(entry: Value) -> Result<OperationMapping, ContractError> {
    let Some(obj) = entry.as_object() else {
        return Err(ContractError::Validation(
            "each entry in 'mappings' must be a JSON object".to_owned(),
        ));
    };

    if obj.contains_key("canonical_operation_id") {
        return serde_json::from_value::<OperationMapping>(entry).map_err(|err| {
            ContractError::Serialization(format!("failed to decode OperationMapping entry: {err}"))
        });
    }

    let canonical_operation_id = obj
        .get("operation_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ContractError::Validation(
                "mapping entry must define 'canonical_operation_id' or 'operation_id'".to_owned(),
            )
        })?
        .to_owned();

    let baseline_span_names = extract_string_array(
        obj.get("baseline_span_names")
            .or_else(|| obj.get("baseline_spans"))
            .or_else(|| obj.get("csharp_spans")),
        "baseline_span_names",
    )?;
    let candidate_span_names = extract_string_array(
        obj.get("candidate_span_names")
            .or_else(|| obj.get("candidate_spans"))
            .or_else(|| obj.get("rust_spans")),
        "candidate_span_names",
    )?;

    let cardinality = obj.get("cardinality").and_then(Value::as_str);
    let description = obj
        .get("mapping_notes")
        .or_else(|| obj.get("description"))
        .and_then(Value::as_str);

    let mapping_notes = match (cardinality, description) {
        (Some(card), Some(desc)) => Some(format!("[{card}] {desc}")),
        (None, Some(desc)) => Some(desc.to_owned()),
        (Some(card), None) => Some(format!("[{card}]")),
        (None, None) => None,
    };

    Ok(OperationMapping {
        canonical_operation_id,
        baseline_span_names,
        candidate_span_names,
        mapping_notes,
    })
}

fn extract_string_array(value: Option<&Value>, field: &str) -> Result<Vec<String>, ContractError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or_else(|| {
        ContractError::Validation(format!(
            "mapping field '{field}' must be an array of strings"
        ))
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            ContractError::Validation(format!(
                "mapping field '{field}' must contain only string elements"
            ))
        })?;
        out.push(s.to_owned());
    }
    Ok(out)
}

/// Computes an exact, integer-nanosecond [`LatencyDistributionNs`] using nearest-rank percentiles
/// over a slice of per-trace observations.
///
/// Never sums span percentiles; callers must pass per-trace aggregated durations.
pub fn compute_latency_distribution(samples: &[u64]) -> Option<LatencyDistributionNs> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();

    let n = sorted.len();
    Some(LatencyDistributionNs {
        sample_count: u64::try_from(n).unwrap_or(u64::MAX),
        min_ns: sorted[0],
        p50_ns: nearest_rank(&sorted, 50),
        p95_ns: nearest_rank(&sorted, 95),
        p99_ns: nearest_rank(&sorted, 99),
        max_ns: sorted[n - 1],
    })
}

fn nearest_rank(sorted: &[u64], percentile: u64) -> u64 {
    let n = sorted.len() as u128;
    let rank = (u128::from(percentile) * n).div_ceil(100).clamp(1, n);
    let idx = usize::try_from(rank - 1).unwrap_or(0);
    sorted[idx]
}

fn checked_signed_delta_ns(candidate: u64, baseline: u64) -> Result<i64, ContractError> {
    let diff = i128::from(candidate) - i128::from(baseline);
    i64::try_from(diff).map_err(|_| {
        ContractError::ArithmeticOverflow(format!(
            "signed latency delta overflow: candidate ({candidate}) - baseline ({baseline})"
        ))
    })
}

/// Compares a single baseline [`GraphSnapshot`] against a single candidate [`GraphSnapshot`]
/// using the provided canonical [`OperationMapping`] definitions.
pub fn compare(
    baseline: &GraphSnapshot,
    candidate: &GraphSnapshot,
    mapping: &[OperationMapping],
) -> Result<ComparisonReport, ContractError> {
    compare_runs(
        std::slice::from_ref(baseline),
        std::slice::from_ref(candidate),
        mapping,
    )
}

/// Compares a slice of baseline [`GraphSnapshot`]s against a slice of candidate
/// [`GraphSnapshot`]s paired by scenario, computing per-operation and end-to-end
/// [`LatencyDistributionNs`] across traces without ever summing span percentiles.
pub fn compare_runs(
    baseline: &[GraphSnapshot],
    candidate: &[GraphSnapshot],
    mapping: &[OperationMapping],
) -> Result<ComparisonReport, ContractError> {
    if baseline.is_empty() {
        return Err(ContractError::Validation(
            "baseline snapshot slice must not be empty".to_owned(),
        ));
    }
    if candidate.is_empty() {
        return Err(ContractError::Validation(
            "candidate snapshot slice must not be empty".to_owned(),
        ));
    }

    let mut sorted_mappings = mapping.to_vec();
    sorted_mappings.sort_by(|a, b| a.canonical_operation_id.cmp(&b.canonical_operation_id));
    let index = MappingIndex::build(&sorted_mappings)?;

    let baseline_summary = summarize_side(baseline, Side::Baseline, &index)?;
    let candidate_summary = summarize_side(candidate, Side::Candidate, &index)?;

    let mut warnings = Vec::new();
    warnings.extend(baseline_summary.warnings.iter().cloned());
    warnings.extend(candidate_summary.warnings.iter().cloned());

    let overall_completeness = worst_completeness(
        baseline_summary.worst_completeness,
        candidate_summary.worst_completeness,
    );
    let any_clock_skew = baseline_summary.has_clock_skew || candidate_summary.has_clock_skew;
    let any_unexplained_gap =
        baseline_summary.has_unexplained_gap || candidate_summary.has_unexplained_gap;

    let scenario_id = collect_run_level_warnings(
        &baseline_summary,
        &candidate_summary,
        overall_completeness,
        any_clock_skew,
        &mut warnings,
    );

    let ops_outcome = build_operation_comparisons(
        &baseline_summary,
        &candidate_summary,
        &index,
        overall_completeness,
        any_clock_skew,
        any_unexplained_gap,
        &mut warnings,
    )?;

    dedup_and_sort_warnings(&mut warnings);

    let mut evidence_refs = Vec::with_capacity(
        1 + baseline_summary.evidence_ids.len() + candidate_summary.evidence_ids.len(),
    );
    evidence_refs.push(format!("algorithm:{ALGORITHM_VERSION}"));
    evidence_refs.extend(baseline_summary.evidence_ids);
    evidence_refs.extend(candidate_summary.evidence_ids);
    evidence_refs.sort();
    evidence_refs.dedup();

    let mut artifact_hashes = BTreeMap::new();
    artifact_hashes.extend(baseline_summary.snapshot_hashes);
    artifact_hashes.extend(candidate_summary.snapshot_hashes);
    let mappings_hash = ArtifactHash::from_canonical_json(&sorted_mappings)?;
    artifact_hashes.insert("mappings_sha256".to_owned(), mappings_hash.value);

    let report_id = compute_report_id(
        &baseline_summary.run_id,
        &candidate_summary.run_id,
        &artifact_hashes,
    )?;

    Ok(ComparisonReport {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        report_id,
        scenario_id,
        workload_id: baseline_summary.workload_id,
        baseline_run_id: baseline_summary.run_id,
        candidate_run_id: candidate_summary.run_id,
        baseline_revision: baseline_summary.revision,
        candidate_revision: candidate_summary.revision,
        completeness: overall_completeness,
        provenance: EvidenceClass::Derived,
        mappings: sorted_mappings,
        operation_comparisons: ops_outcome.comparisons,
        unmatched_baseline_operations: ops_outcome.unmatched_baseline,
        unmatched_candidate_operations: ops_outcome.unmatched_candidate,
        matched_success_baseline: compute_latency_distribution(&baseline_summary.success_wall_ns),
        matched_success_candidate: compute_latency_distribution(&candidate_summary.success_wall_ns),
        all_outcomes_baseline: compute_latency_distribution(&baseline_summary.all_wall_ns),
        all_outcomes_candidate: compute_latency_distribution(&candidate_summary.all_wall_ns),
        warnings,
        evidence_refs,
        artifact_hashes,
    })
}

fn collect_run_level_warnings(
    baseline: &SideSummary,
    candidate: &SideSummary,
    overall_completeness: CompletenessStatus,
    any_clock_skew: bool,
    warnings: &mut Vec<GraphWarning>,
) -> String {
    if overall_completeness != CompletenessStatus::Complete {
        warnings.push(GraphWarning {
            code: WARNING_COMPARISON_INCOMPLETE_DATA.to_owned(),
            message: format!(
                "One or more snapshots have non-complete status ({overall_completeness:?}); comparison results are lower-bound / caveat-bearing."
            ),
            node_ids: Vec::new(),
        });
    }

    if any_clock_skew {
        warnings.push(GraphWarning {
            code: WARNING_COMPARISON_CLOCK_SKEW.to_owned(),
            message: "Clock skew is suspected in baseline or candidate snapshots; cross-host timing deltas carry reduced confidence.".to_owned(),
            node_ids: Vec::new(),
        });
    }

    if baseline.workload_id != candidate.workload_id {
        warnings.push(GraphWarning {
            code: WARNING_COMPARISON_WORKLOAD_MISMATCH.to_owned(),
            message: format!(
                "Baseline workload_id '{}' differs from candidate workload_id '{}'.",
                baseline.workload_id, candidate.workload_id
            ),
            node_ids: Vec::new(),
        });
    }

    let scenario_id =
        resolve_paired_scenario(&baseline.scenario_ids, &candidate.scenario_ids, warnings);

    if baseline.error_count > 0 || candidate.error_count > 0 {
        warnings.push(GraphWarning {
            code: WARNING_OUTCOME_STRATIFICATION_ERRORS.to_owned(),
            message: format!(
                "Error outcomes detected (baseline: {} success / {} error; candidate: {} success / {} error). Matched-success and all-outcome distributions are stratified separately so faster failures are never mistaken for improvements.",
                baseline.success_count,
                baseline.error_count,
                candidate.success_count,
                candidate.error_count,
            ),
            node_ids: Vec::new(),
        });
    }

    if candidate.error_count > baseline.error_count {
        warnings.push(GraphWarning {
            code: WARNING_CANDIDATE_ERROR_RATE_INCREASED.to_owned(),
            message: format!(
                "Candidate error count ({}) exceeds baseline error count ({}); inspect error traces before attributing latency changes to optimization.",
                candidate.error_count, baseline.error_count
            ),
            node_ids: Vec::new(),
        });
    }

    scenario_id
}

fn summarize_side(
    snapshots: &[GraphSnapshot],
    side: Side,
    index: &MappingIndex<'_>,
) -> Result<SideSummary, ContractError> {
    let mut sorted_refs: Vec<&GraphSnapshot> = snapshots.iter().collect();
    sorted_refs.sort_by(|a, b| (&a.trace_id, &a.run_id).cmp(&(&b.trace_id, &b.run_id)));

    let first = sorted_refs[0];
    let run_id = first.run_id.clone();
    let revision = first.source_revision.clone();
    let workload_id = first.workload_id.clone();

    let mut extracted = Vec::with_capacity(sorted_refs.len());
    for snapshot in sorted_refs {
        extracted.push(extract_trace(snapshot, side, index)?);
    }

    let side_prefix = match side {
        Side::Baseline => "baseline",
        Side::Candidate => "candidate",
    };

    let mut scenario_ids = BTreeSet::new();
    let mut worst_comp = CompletenessStatus::Complete;
    let mut has_clock_skew = false;
    let mut has_unexplained_gap = false;
    let mut success_count: usize = 0;
    let mut error_count: usize = 0;
    let mut all_wall_ns = Vec::with_capacity(extracted.len());
    let mut success_wall_ns = Vec::new();
    let mut warnings = Vec::new();
    let mut evidence_ids = Vec::with_capacity(extracted.len());
    let mut snapshot_hashes = BTreeMap::new();

    for trace in &extracted {
        scenario_ids.insert(trace.scenario_id.clone());
        worst_comp = worst_completeness(worst_comp, trace.completeness);
        if trace.clock_quality == ClockQuality::UnsynchronizedSkewSuspected {
            has_clock_skew = true;
        }
        if trace.unexplained_gap_ns > 0 {
            has_unexplained_gap = true;
        }
        all_wall_ns.push(trace.wall_duration_ns);
        if trace.is_success {
            success_count += 1;
            success_wall_ns.push(trace.wall_duration_ns);
        } else {
            error_count += 1;
        }
        warnings.extend(trace.warnings.iter().cloned());
        evidence_ids.push(trace.evidence_id.clone());
        snapshot_hashes.insert(
            format!("{side_prefix}.{}.snapshot_sha256", trace.trace_id),
            trace.snapshot_sha256.clone(),
        );
    }

    // Use successful traces for per-operation latency distributions when available so faster
    // failures never masquerade as latency improvements. Fall back to all traces only if the
    // side has zero successful traces (caller marks confidence Low).
    let use_success_only = success_count > 0;
    let mut op_aggregates: BTreeMap<String, SideOpAggregate> = BTreeMap::new();
    for trace in &extracted {
        if use_success_only && !trace.is_success {
            continue;
        }
        for (op_id, metrics) in &trace.op_metrics {
            let agg = op_aggregates.entry(op_id.clone()).or_default();
            agg.exclusive_samples.push(metrics.exclusive_ns);
            agg.critical_path_samples.push(metrics.critical_path_ns);
            if metrics.node_count > 1 {
                agg.has_multi_span = true;
            }
        }
    }

    Ok(SideSummary {
        run_id,
        revision,
        workload_id,
        scenario_ids,
        worst_completeness: worst_comp,
        has_clock_skew,
        has_unexplained_gap,
        success_count,
        error_count,
        all_wall_ns,
        success_wall_ns,
        op_aggregates,
        warnings,
        evidence_ids,
        snapshot_hashes,
    })
}

fn extract_trace(
    snapshot: &GraphSnapshot,
    side: Side,
    index: &MappingIndex<'_>,
) -> Result<ExtractedTrace, ContractError> {
    let path = critical_path(snapshot, None)?;
    let snapshot_sha256 = ArtifactHash::from_canonical_json(snapshot)?.value;

    let is_success = !snapshot
        .nodes
        .iter()
        .any(|node| node.status == NodeStatus::Error);

    let scenario_id = extract_scenario_id(snapshot);

    let cp_nodes: BTreeSet<&str> = path
        .critical_path_node_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut op_metrics: BTreeMap<String, TraceOpMetrics> = BTreeMap::new();
    for node in &snapshot.nodes {
        let op_id = index.resolve_node_operation(node, side);
        let exclusive_ns = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
        let on_cp = cp_nodes.contains(node.id.as_str());

        let entry = op_metrics.entry(op_id).or_insert(TraceOpMetrics {
            exclusive_ns: 0,
            critical_path_ns: 0,
            node_count: 0,
        });
        entry.exclusive_ns = checked_add_ns(entry.exclusive_ns, exclusive_ns)?;
        if on_cp {
            entry.critical_path_ns = checked_add_ns(entry.critical_path_ns, exclusive_ns)?;
        }
        entry.node_count += 1;
    }

    Ok(ExtractedTrace {
        trace_id: snapshot.trace_id.clone(),
        scenario_id,
        is_success,
        wall_duration_ns: path.observed_wall_duration_ns,
        unexplained_gap_ns: path.unexplained_gap_ns,
        completeness: snapshot.completeness,
        clock_quality: snapshot.clock_quality,
        op_metrics,
        warnings: path.warnings,
        evidence_id: path.evidence.evidence_id,
        snapshot_sha256,
    })
}

fn extract_scenario_id(snapshot: &GraphSnapshot) -> String {
    for node in &snapshot.nodes {
        if let Some(scenario) = node.attributes.get("systemcircuit.scenario.id") {
            let trimmed = scenario.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    let wl = snapshot.workload_id.trim();
    if !wl.is_empty() && wl != "unknown" {
        return wl.to_owned();
    }
    "default".to_owned()
}

fn resolve_paired_scenario(
    baseline_scenarios: &BTreeSet<String>,
    candidate_scenarios: &BTreeSet<String>,
    warnings: &mut Vec<GraphWarning>,
) -> String {
    let shared: Vec<&String> = baseline_scenarios
        .intersection(candidate_scenarios)
        .collect();
    if shared.len() == 1 && baseline_scenarios.len() == 1 && candidate_scenarios.len() == 1 {
        return shared[0].clone();
    }
    if baseline_scenarios != candidate_scenarios {
        warnings.push(GraphWarning {
            code: WARNING_COMPARISON_SCENARIO_MISMATCH.to_owned(),
            message: format!(
                "Baseline scenarios ({baseline_scenarios:?}) differ from candidate scenarios ({candidate_scenarios:?})."
            ),
            node_ids: Vec::new(),
        });
    }
    if let Some(first_shared) = shared.first() {
        (*first_shared).clone()
    } else if let Some(first_base) = baseline_scenarios.iter().next() {
        first_base.clone()
    } else {
        "default".to_owned()
    }
}

struct OperationComparisonBundle {
    comparisons: Vec<OperationComparison>,
    unmatched_baseline: Vec<String>,
    unmatched_candidate: Vec<String>,
}

fn build_operation_comparisons(
    baseline: &SideSummary,
    candidate: &SideSummary,
    index: &MappingIndex<'_>,
    overall_completeness: CompletenessStatus,
    any_clock_skew: bool,
    any_unexplained_gap: bool,
    warnings: &mut Vec<GraphWarning>,
) -> Result<OperationComparisonBundle, ContractError> {
    let mut all_ops: BTreeSet<String> = BTreeSet::new();
    all_ops.extend(baseline.op_aggregates.keys().cloned());
    all_ops.extend(candidate.op_aggregates.keys().cloned());

    let mut comparisons = Vec::with_capacity(all_ops.len());
    let mut unmatched_baseline = Vec::new();
    let mut unmatched_candidate = Vec::new();
    let zero_success_on_either_side = baseline.success_count == 0 || candidate.success_count == 0;
    let any_errors = baseline.error_count > 0 || candidate.error_count > 0;

    for op_id in all_ops {
        let base_agg = baseline.op_aggregates.get(&op_id);
        let cand_agg = candidate.op_aggregates.get(&op_id);

        match (base_agg, cand_agg) {
            (Some(b), Some(c)) => {
                let is_structural_multi = b.has_multi_span
                    || c.has_multi_span
                    || index.multi_span_canonicals.contains(op_id.as_str());
                let confidence = matched_confidence(
                    overall_completeness,
                    any_clock_skew,
                    zero_success_on_either_side,
                    any_errors,
                    any_unexplained_gap,
                    is_structural_multi,
                );
                comparisons.push(build_matched_comparison(op_id, b, c, confidence)?);
            }
            (Some(b), None) => {
                unmatched_baseline.push(op_id.clone());
                push_baseline_only_warning(&op_id, index, warnings);
                comparisons.push(OperationComparison {
                    canonical_operation_id: op_id,
                    baseline_exclusive_ns: compute_latency_distribution(&b.exclusive_samples),
                    candidate_exclusive_ns: None,
                    baseline_critical_path_ns: compute_latency_distribution(
                        &b.critical_path_samples,
                    )
                    .map(|d| d.p50_ns),
                    candidate_critical_path_ns: None,
                    delta_p50_ns: None,
                    delta_p95_ns: None,
                    status: ComparisonNodeStatus::BaselineOnly,
                    confidence: ConfidenceClass::Low,
                });
            }
            (None, Some(c)) => {
                unmatched_candidate.push(op_id.clone());
                warnings.push(GraphWarning {
                    code: WARNING_UNMATCHED_CANDIDATE_OPERATION.to_owned(),
                    message: format!(
                        "Candidate operation '{op_id}' has no matched counterpart in baseline run."
                    ),
                    node_ids: vec![op_id.clone()],
                });
                comparisons.push(OperationComparison {
                    canonical_operation_id: op_id,
                    baseline_exclusive_ns: None,
                    candidate_exclusive_ns: compute_latency_distribution(&c.exclusive_samples),
                    baseline_critical_path_ns: None,
                    candidate_critical_path_ns: compute_latency_distribution(
                        &c.critical_path_samples,
                    )
                    .map(|d| d.p50_ns),
                    delta_p50_ns: None,
                    delta_p95_ns: None,
                    status: ComparisonNodeStatus::CandidateOnly,
                    confidence: ConfidenceClass::Low,
                });
            }
            (None, None) => {}
        }
    }

    Ok(OperationComparisonBundle {
        comparisons,
        unmatched_baseline,
        unmatched_candidate,
    })
}

fn build_matched_comparison(
    op_id: String,
    b: &SideOpAggregate,
    c: &SideOpAggregate,
    confidence: ConfidenceClass,
) -> Result<OperationComparison, ContractError> {
    let b_dist = compute_latency_distribution(&b.exclusive_samples);
    let c_dist = compute_latency_distribution(&c.exclusive_samples);
    let b_cp = compute_latency_distribution(&b.critical_path_samples).map(|d| d.p50_ns);
    let c_cp = compute_latency_distribution(&c.critical_path_samples).map(|d| d.p50_ns);

    let (delta_p50_ns, delta_p95_ns) = match (&b_dist, &c_dist) {
        (Some(bd), Some(cd)) => (
            Some(checked_signed_delta_ns(cd.p50_ns, bd.p50_ns)?),
            Some(checked_signed_delta_ns(cd.p95_ns, bd.p95_ns)?),
        ),
        _ => (None, None),
    };

    Ok(OperationComparison {
        canonical_operation_id: op_id,
        baseline_exclusive_ns: b_dist,
        candidate_exclusive_ns: c_dist,
        baseline_critical_path_ns: b_cp,
        candidate_critical_path_ns: c_cp,
        delta_p50_ns,
        delta_p95_ns,
        status: ComparisonNodeStatus::Matched,
        confidence,
    })
}

#[allow(clippy::fn_params_excessive_bools)]
fn matched_confidence(
    overall_completeness: CompletenessStatus,
    any_clock_skew: bool,
    zero_success_on_either_side: bool,
    any_errors: bool,
    any_unexplained_gap: bool,
    is_structural_multi: bool,
) -> ConfidenceClass {
    if overall_completeness != CompletenessStatus::Complete
        || any_clock_skew
        || zero_success_on_either_side
    {
        ConfidenceClass::Low
    } else if any_errors || any_unexplained_gap {
        ConfidenceClass::Medium
    } else if is_structural_multi {
        ConfidenceClass::High
    } else {
        ConfidenceClass::Exact
    }
}

fn push_baseline_only_warning(
    op_id: &str,
    index: &MappingIndex<'_>,
    warnings: &mut Vec<GraphWarning>,
) {
    if index.removed_canonicals.contains(op_id) {
        warnings.push(GraphWarning {
            code: WARNING_OPERATION_REMOVED.to_owned(),
            message: format!(
                "Operation '{op_id}' is present only in baseline and marked as removed in mapping."
            ),
            node_ids: vec![op_id.to_owned()],
        });
    } else {
        warnings.push(GraphWarning {
            code: WARNING_UNMATCHED_BASELINE_OPERATION.to_owned(),
            message: format!(
                "Baseline operation '{op_id}' has no matched counterpart in candidate run."
            ),
            node_ids: vec![op_id.to_owned()],
        });
    }
}

fn worst_completeness(a: CompletenessStatus, b: CompletenessStatus) -> CompletenessStatus {
    fn severity(status: CompletenessStatus) -> u8 {
        match status {
            CompletenessStatus::Complete => 0,
            CompletenessStatus::Sampled => 1,
            CompletenessStatus::PartialMissingSpans => 2,
            CompletenessStatus::IncompleteUnknownGap => 3,
        }
    }
    if severity(a) >= severity(b) {
        a
    } else {
        b
    }
}

fn dedup_and_sort_warnings(warnings: &mut Vec<GraphWarning>) {
    warnings.sort_by(|a, b| {
        (&a.code, &a.message, &a.node_ids).cmp(&(&b.code, &b.message, &b.node_ids))
    });
    warnings.dedup();
}

fn compute_report_id(
    baseline_run_id: &str,
    candidate_run_id: &str,
    artifact_hashes: &BTreeMap<String, String>,
) -> Result<String, ContractError> {
    let hash_bytes = ArtifactHash::from_canonical_json(artifact_hashes)?;
    let seed = format!("{baseline_run_id}:{candidate_run_id}:{}", hash_bytes.value);
    let digest = sha256_hex(seed.as_bytes());
    Ok(format!(
        "cmp-{baseline_run_id}-vs-{candidate_run_id}-{}",
        &digest[..12]
    ))
}
