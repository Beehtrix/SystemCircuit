//! Structural validation, cycle detection, clock-skew detection, and completeness diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use petgraph::algo::{is_cyclic_directed, tarjan_scc};
use petgraph::graph::{DiGraph, NodeIndex};
use systemcircuit_contracts::{
    ClockQuality, EdgeType, GraphEdge, GraphNode, GraphWarning, NodeStatus,
};
use systemcircuit_ingest::NormalizedSpan;

/// Warning code emitted when a span references a `parent_span_id` not present in the trace.
pub const WARNING_MISSING_PARENT_SPAN: &str = "MISSING_PARENT_SPAN";

/// Warning code emitted when a trace contains more than one root span.
pub const WARNING_MULTIPLE_ROOTS: &str = "MULTIPLE_ROOTS";

/// Warning code emitted when a child span starts before or ends after its parent beyond tolerance.
pub const WARNING_CLOCK_SKEW_DETECTED: &str = "CLOCK_SKEW_DETECTED";

/// Warning code emitted when a directed cycle is detected in the constructed execution graph.
pub const WARNING_CYCLE_DETECTED: &str = "CYCLE_DETECTED";

/// Warning code emitted when an unexplained wall-clock gap exceeds the configured threshold.
pub const WARNING_UNKNOWN_TIME_GAP: &str = "UNKNOWN_TIME_GAP";

/// Warning code emitted when the trace was captured under a non-100% sampling policy.
pub const WARNING_SAMPLED_TRACE_BIAS: &str = "SAMPLED_TRACE_BIAS";

/// Checks parent-child timestamp bounds without mutating raw timestamps.
///
/// Returns `true` if clock skew was detected on at least one parent-child pair.
pub fn detect_clock_skew(
    spans_by_id: &BTreeMap<&str, &NormalizedSpan>,
    tolerance_ns: u64,
    warnings: &mut Vec<GraphWarning>,
) -> bool {
    let tolerance = i128::from(tolerance_ns);
    let mut skew_detected = false;

    for child in spans_by_id.values() {
        let Some(parent_id) = child.parent_span_id.as_deref() else {
            continue;
        };
        let Some(parent) = spans_by_id.get(parent_id) else {
            continue;
        };

        let child_start = i128::from(child.start_utc_ns);
        let child_end = i128::from(child.end_utc_ns);
        let parent_start = i128::from(parent.start_utc_ns);
        let parent_end = i128::from(parent.end_utc_ns);

        let starts_before = child_start < parent_start - tolerance;
        let ends_after = child_end > parent_end + tolerance;

        if starts_before || ends_after {
            skew_detected = true;
            let parent_host = parent.host.as_deref().unwrap_or("unknown-host");
            let child_host = child.host.as_deref().unwrap_or("unknown-host");

            let detail = match (starts_before, ends_after) {
                (true, true) => format!(
                    "starts {}ns before parent start and ends {}ns after parent end",
                    parent_start - child_start,
                    child_end - parent_end
                ),
                (true, false) => format!(
                    "starts {}ns before parent start",
                    parent_start - child_start
                ),
                (false, true) => format!("ends {}ns after parent end", child_end - parent_end),
                (false, false) => unreachable!(),
            };

            warnings.push(GraphWarning {
                code: WARNING_CLOCK_SKEW_DETECTED.to_owned(),
                message: format!(
                    "Child span '{}' (service '{}', host '{}') {detail} relative to parent '{}' (service '{}', host '{}'); raw timestamps preserved.",
                    child.span_id,
                    child.service,
                    child_host,
                    parent.span_id,
                    parent.service,
                    parent_host
                ),
                node_ids: vec![parent.span_id.clone(), child.span_id.clone()],
            });
        }
    }

    skew_detected
}

/// Infers the snapshot [`ClockQuality`] from skew detection and observed host domains.
pub fn infer_clock_quality(spans: &[&NormalizedSpan], clock_skew_detected: bool) -> ClockQuality {
    if clock_skew_detected {
        return ClockQuality::UnsynchronizedSkewSuspected;
    }

    let hosts: BTreeSet<&str> = spans.iter().filter_map(|s| s.host.as_deref()).collect();
    match hosts.len() {
        0 => ClockQuality::Unknown,
        1 => ClockQuality::MonotonicLocal,
        _ => ClockQuality::SynchronizedUtc,
    }
}

/// Detects multiple root spans (`parent_span_id.is_none()`) and emits [`WARNING_MULTIPLE_ROOTS`].
///
/// Returns the sorted list of root span IDs.
pub fn detect_multiple_roots(
    spans: &[&NormalizedSpan],
    warnings: &mut Vec<GraphWarning>,
) -> Vec<String> {
    let mut root_ids: Vec<String> = spans
        .iter()
        .filter(|s| s.parent_span_id.is_none())
        .map(|s| s.span_id.clone())
        .collect();
    root_ids.sort();

    if root_ids.len() > 1 {
        warnings.push(GraphWarning {
            code: WARNING_MULTIPLE_ROOTS.to_owned(),
            message: format!(
                "Trace contains {} independent root spans; outcome selection must identify the target root explicitly.",
                root_ids.len()
            ),
            node_ids: root_ids.clone(),
        });
    }

    root_ids
}

/// Detects directed cycles in the constructed graph using `petgraph::algo::is_cyclic_directed`.
///
/// Returns `true` if the graph is acyclic (`is_dag`), or `false` if a cycle is detected (in which
/// case a [`WARNING_CYCLE_DETECTED`] warning is emitted with all cycle-participating node IDs).
pub fn validate_acyclic(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    warnings: &mut Vec<GraphWarning>,
) -> bool {
    let mut di_graph: DiGraph<&str, EdgeType> = DiGraph::with_capacity(nodes.len(), edges.len());
    let mut index_by_id: BTreeMap<&str, NodeIndex> = BTreeMap::new();

    for node in nodes {
        let idx = di_graph.add_node(node.id.as_str());
        index_by_id.insert(node.id.as_str(), idx);
    }

    for edge in edges {
        if let (Some(&src), Some(&dst)) = (
            index_by_id.get(edge.source.as_str()),
            index_by_id.get(edge.target.as_str()),
        ) {
            di_graph.add_edge(src, dst, edge.edge_type);
        }
    }

    if !is_cyclic_directed(&di_graph) {
        return true;
    }

    let mut cycle_nodes: BTreeSet<String> = BTreeSet::new();
    for scc in tarjan_scc(&di_graph) {
        if scc.len() > 1 {
            for idx in scc {
                cycle_nodes.insert(di_graph[idx].to_owned());
            }
        } else if let Some(&idx) = scc.first() {
            if di_graph.contains_edge(idx, idx) {
                cycle_nodes.insert(di_graph[idx].to_owned());
            }
        }
    }

    let node_ids: Vec<String> = cycle_nodes.into_iter().collect();
    warnings.push(GraphWarning {
        code: WARNING_CYCLE_DETECTED.to_owned(),
        message: format!(
            "Directed cycle detected involving {} node(s); outcome DAG critical-path DP must not run on this graph.",
            node_ids.len()
        ),
        node_ids,
    });

    false
}

/// Detects unexplained wall-clock gaps without triggering false positives on normal local work.
///
/// Flags [`WARNING_UNKNOWN_TIME_GAP`] when:
/// 1. A span explicitly carries an unknown-gap attribute (`systemcircuit.unknown_gap = "true"` or
///    `systemcircuit.gap.reason`).
/// 2. A non-containment dependency edge (`follows_from`, `awaits`, `message`) has a positive gap
///    `target.start_utc_ns - source.end_utc_ns > threshold_ns` that is not covered by any
///    enclosing span in the trace.
/// 3. A parent span with children has `kind == "unspecified"` or `status == NodeStatus::Unknown`
///    and an unexplained exclusive duration exceeding `threshold_ns`.
///
/// Returns `true` if at least one unknown time gap was flagged.
pub fn detect_unknown_gaps(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    spans_by_id: &BTreeMap<&str, &NormalizedSpan>,
    children_by_parent: &BTreeMap<&str, Vec<&NormalizedSpan>>,
    threshold_ns: u64,
    warnings: &mut Vec<GraphWarning>,
) -> bool {
    let mut gap_detected = false;
    let threshold = i128::from(threshold_ns);

    // 1. Explicit unknown-gap markers or unspecified/unknown parent spans with unexplained gaps.
    for node in nodes {
        let explicit_flag = node
            .attributes
            .get("systemcircuit.unknown_gap")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
            || node.attributes.contains_key("systemcircuit.gap.reason");

        if explicit_flag {
            gap_detected = true;
            warnings.push(GraphWarning {
                code: WARNING_UNKNOWN_TIME_GAP.to_owned(),
                message: format!(
                    "Node '{}' explicitly reports an unobserved time gap; critical-path length is a lower bound only.",
                    node.id
                ),
                node_ids: vec![node.id.clone()],
            });
            continue;
        }

        let has_children = children_by_parent
            .get(node.id.as_str())
            .is_some_and(|c| !c.is_empty());
        let ambiguous_parent = node.kind == "unspecified" || node.status == NodeStatus::Unknown;
        if has_children
            && ambiguous_parent
            && node
                .exclusive_duration_ns
                .is_some_and(|ex| ex > threshold_ns)
        {
            gap_detected = true;
            warnings.push(GraphWarning {
                code: WARNING_UNKNOWN_TIME_GAP.to_owned(),
                message: format!(
                    "Parent node '{}' ({}, status {:?}) has {}ns of unexplained exclusive time exceeding threshold ({}ns).",
                    node.id,
                    node.kind,
                    node.status,
                    node.exclusive_duration_ns.unwrap_or(0),
                    threshold_ns
                ),
                node_ids: vec![node.id.clone()],
            });
        }
    }

    // 2. Uncovered gaps across explicit dependency edges.
    for edge in edges {
        if !matches!(
            edge.edge_type,
            EdgeType::FollowsFrom | EdgeType::Awaits | EdgeType::Message
        ) {
            continue;
        }
        let (Some(src), Some(dst)) = (
            spans_by_id.get(edge.source.as_str()),
            spans_by_id.get(edge.target.as_str()),
        ) else {
            continue;
        };

        let gap = i128::from(dst.start_utc_ns) - i128::from(src.end_utc_ns);
        if gap <= threshold {
            continue;
        }

        let covered_by_enclosing_span = spans_by_id.values().any(|other| {
            other.span_id != src.span_id
                && other.span_id != dst.span_id
                && other.start_utc_ns <= src.end_utc_ns
                && other.end_utc_ns >= dst.start_utc_ns
        });

        if !covered_by_enclosing_span {
            gap_detected = true;
            warnings.push(GraphWarning {
                code: WARNING_UNKNOWN_TIME_GAP.to_owned(),
                message: format!(
                    "Unobserved {gap}ns gap between '{}' end and '{}' start exceeds threshold ({threshold_ns}ns); critical-path length is a lower bound only.",
                    src.span_id, dst.span_id
                ),
                node_ids: vec![src.span_id.clone(), dst.span_id.clone()],
            });
        }
    }

    gap_detected
}

/// Returns `true` when `sampling_policy` indicates head/tail sampling rather than 100% capture.
pub fn is_sampled_policy(sampling_policy: &str) -> bool {
    let normalized = sampling_policy.trim().to_ascii_lowercase();
    !matches!(normalized.as_str(), "always_on" | "unsampled" | "1.0")
}

/// Deterministically sorts warnings by `(code, message, node_ids)`.
pub fn sort_warnings(warnings: &mut [GraphWarning]) {
    warnings.sort_by(|a, b| {
        (&a.code, &a.message, &a.node_ids).cmp(&(&b.code, &b.message, &b.node_ids))
    });
}
