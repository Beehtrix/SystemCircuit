//! Deterministic exclusive-time and critical-path outcome attribution per canonical operation.
//!
//! Guarantees zero double counting: across all attributed operations,
//! `sum(critical_path_exclusive_ns) + sum(noncritical_exclusive_ns) == sum(total_exclusive_ns)`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    checked_add_ns, ArtifactHash, ConfidenceClass, ContractError, EvidenceClass, EvidenceRecord,
    GraphSnapshot, GraphWarning, SCHEMA_VERSION_V1,
};

use crate::critical_path::PathResult;
use crate::ALGORITHM_VERSION;

/// Per-operation inclusive, exclusive, critical-path, and noncritical duration breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationAttribution {
    /// Canonical operation identifier, falling back to `node.id` when absent.
    pub operation_id: String,
    /// Number of graph nodes grouped into this operation.
    pub node_count: usize,
    /// Sum of inclusive wall durations of nodes in this operation in nanoseconds.
    pub total_inclusive_ns: u64,
    /// Sum of exclusive durations of nodes in this operation in nanoseconds.
    pub total_exclusive_ns: u64,
    /// Sum of exclusive durations contributed along the canonical critical path in nanoseconds.
    pub critical_path_exclusive_ns: u64,
    /// Sum of exclusive durations not on the canonical critical path in nanoseconds.
    pub noncritical_exclusive_ns: u64,
    /// Share of `critical_path_duration_ns` in integer basis points (`0..=10_000`).
    pub critical_share_bps: u32,
}

/// Trace-level outcome attribution report grouped by canonical operation ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributionReport {
    /// Trace identifier of the attributed snapshot.
    pub trace_id: String,
    /// Total exclusive duration summed across all nodes in the snapshot in nanoseconds.
    pub total_exclusive_ns: u64,
    /// Critical-path duration from the paired [`PathResult`] in nanoseconds.
    pub critical_path_duration_ns: u64,
    /// Per-operation attributions sorted deterministically by critical contribution descending.
    pub operations: Vec<OperationAttribution>,
    /// Warnings preserved from the critical-path analysis.
    pub warnings: Vec<GraphWarning>,
    /// Immutable derived evidence record for this attribution report.
    pub evidence: EvidenceRecord,
}

#[derive(Default)]
struct OpAccumulator {
    node_count: usize,
    total_inclusive_ns: u64,
    total_exclusive_ns: u64,
    critical_path_exclusive_ns: u64,
    noncritical_exclusive_ns: u64,
}

/// Attributes exclusive duration and critical-path share per canonical operation for a trace.
///
/// Groups nodes by `node.canonical_operation_id.unwrap_or(node.id)` and partitions each node's
/// exclusive duration cleanly between `critical_path_exclusive_ns` (nodes on the canonical
/// critical path) and `noncritical_exclusive_ns` (all other nodes), guaranteeing:
/// `sum(critical_path_exclusive_ns) + sum(noncritical_exclusive_ns) == sum(total_exclusive_ns)`.
pub fn attribute_trace(
    snapshot: &GraphSnapshot,
    path: &PathResult,
) -> Result<AttributionReport, ContractError> {
    if snapshot.trace_id != path.trace_id {
        return Err(ContractError::Validation(format!(
            "trace_id mismatch between snapshot '{}' and path result '{}'",
            snapshot.trace_id, path.trace_id
        )));
    }

    let canonical_cp_nodes: BTreeSet<&str> = path
        .critical_path_node_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut grouped: BTreeMap<String, OpAccumulator> = BTreeMap::new();
    let mut total_exclusive_ns: u64 = 0;

    for node in &snapshot.nodes {
        let op_id = node
            .canonical_operation_id
            .clone()
            .unwrap_or_else(|| node.id.clone());
        let exclusive_ns = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
        total_exclusive_ns = checked_add_ns(total_exclusive_ns, exclusive_ns)?;

        let acc = grouped.entry(op_id).or_default();
        acc.node_count += 1;
        acc.total_inclusive_ns = checked_add_ns(acc.total_inclusive_ns, node.duration_ns)?;
        acc.total_exclusive_ns = checked_add_ns(acc.total_exclusive_ns, exclusive_ns)?;

        if canonical_cp_nodes.contains(node.id.as_str()) {
            acc.critical_path_exclusive_ns =
                checked_add_ns(acc.critical_path_exclusive_ns, exclusive_ns)?;
        } else {
            acc.noncritical_exclusive_ns =
                checked_add_ns(acc.noncritical_exclusive_ns, exclusive_ns)?;
        }
    }

    let mut operations: Vec<OperationAttribution> = grouped
        .into_iter()
        .map(|(operation_id, acc)| {
            let critical_share_bps = if path.critical_path_duration_ns > 0 {
                let bps = (u128::from(acc.critical_path_exclusive_ns) * 10_000)
                    / u128::from(path.critical_path_duration_ns);
                u32::try_from(bps).unwrap_or(10_000).min(10_000)
            } else {
                0
            };

            OperationAttribution {
                operation_id,
                node_count: acc.node_count,
                total_inclusive_ns: acc.total_inclusive_ns,
                total_exclusive_ns: acc.total_exclusive_ns,
                critical_path_exclusive_ns: acc.critical_path_exclusive_ns,
                noncritical_exclusive_ns: acc.noncritical_exclusive_ns,
                critical_share_bps,
            }
        })
        .collect();

    operations.sort_by(|a, b| {
        (
            Reverse(a.critical_path_exclusive_ns),
            Reverse(a.total_exclusive_ns),
            &a.operation_id,
        )
            .cmp(&(
                Reverse(b.critical_path_exclusive_ns),
                Reverse(b.total_exclusive_ns),
                &b.operation_id,
            ))
    });

    let evidence =
        build_attribution_evidence(snapshot, path, total_exclusive_ns, operations.len())?;

    Ok(AttributionReport {
        trace_id: snapshot.trace_id.clone(),
        total_exclusive_ns,
        critical_path_duration_ns: path.critical_path_duration_ns,
        operations,
        warnings: path.warnings.clone(),
        evidence,
    })
}

fn build_attribution_evidence(
    snapshot: &GraphSnapshot,
    path: &PathResult,
    total_exclusive_ns: u64,
    operation_count: usize,
) -> Result<EvidenceRecord, ContractError> {
    let source_hash = ArtifactHash::from_canonical_json(snapshot)?;
    let hash_prefix = &source_hash.value[..12];

    let confidence = if path.is_lower_bound_only {
        ConfidenceClass::Low
    } else if path.unexplained_gap_ns > 0 {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::Exact
    };

    let mut limitations = vec![
        "Exclusive-time attribution partitions observed span durations; it does not directly measure CPU, memory allocation, or shared-resource contention.".to_owned(),
        "Never sum per-operation percentiles across requests to infer population p95/p99 latency.".to_owned(),
    ];
    if path.is_lower_bound_only {
        limitations.push(
            "Underlying critical path is a lower bound only; critical_share_bps reflects observed blocking segments only.".to_owned(),
        );
    }
    if path.has_critical_path_ties {
        limitations.push(
            "Critical-path ties exist; critical_path_exclusive_ns attributes against the deterministic canonical critical path to prevent double counting.".to_owned(),
        );
    }

    let created_at_utc_ns = snapshot
        .nodes
        .iter()
        .map(|n| n.end_utc_ns)
        .max()
        .unwrap_or(0);

    let mut metadata = BTreeMap::new();
    metadata.insert("run_id".to_owned(), snapshot.run_id.clone());
    metadata.insert("trace_id".to_owned(), snapshot.trace_id.clone());
    metadata.insert("operation_count".to_owned(), operation_count.to_string());
    metadata.insert(
        "critical_path_evidence_id".to_owned(),
        path.evidence.evidence_id.clone(),
    );
    metadata.insert(
        "is_lower_bound_only".to_owned(),
        path.is_lower_bound_only.to_string(),
    );
    for (name, digest) in &snapshot.artifact_hashes {
        metadata.insert(format!("source_artifact_hash.{name}"), digest.clone());
    }

    Ok(EvidenceRecord {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        evidence_id: format!("ev-attr-{}-{hash_prefix}", snapshot.trace_id),
        evidence_class: EvidenceClass::Derived,
        claim: format!(
            "Attributed {total_exclusive_ns} ns exclusive work across {operation_count} operations (critical path {} ns) for trace {}",
            path.critical_path_duration_ns, snapshot.trace_id
        ),
        source_ref: format!("run:{}/trace:{}", snapshot.run_id, snapshot.trace_id),
        source_hash,
        algorithm_version: ALGORITHM_VERSION.to_owned(),
        confidence,
        uncertainty_ns: path.evidence.uncertainty_ns,
        coverage_bps: path.evidence.coverage_bps,
        limitations,
        created_at_utc_ns,
        metadata,
    })
}
