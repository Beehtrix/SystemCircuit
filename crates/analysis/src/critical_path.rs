//! Deterministic O(V + E) topological DP critical-path and slack analysis for execution DAGs.
//!
//! Enforces strict outcome-scoped blocking dependency semantics:
//! - Blocking edges: [`EdgeType::FollowsFrom`], [`EdgeType::Awaits`], and
//!   [`EdgeType::ResourceDependency`].
//! - Non-blocking edges: [`EdgeType::ParentOf`] (hierarchical containment only),
//!   [`EdgeType::Message`] (fire-and-forget async unless joined via `Awaits`), and
//!   [`EdgeType::Inferred`] (low-confidence heuristic).
//! - Activity weights use each node's exclusive duration (`exclusive_duration_ns.unwrap_or(duration_ns)`)
//!   so nested parent and child spans are never double-counted.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    checked_add_ns, checked_duration_ns, checked_sub_ns, ArtifactHash, ClockQuality,
    CompletenessStatus, ConfidenceClass, ContractError, EdgeType, EvidenceClass, EvidenceRecord,
    GraphNode, GraphSnapshot, GraphWarning, SCHEMA_VERSION_V1,
};

use crate::ALGORITHM_VERSION;

/// Per-node earliest/latest schedule timings, slack, and criticality flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTiming {
    /// Stable node identifier within the analyzed snapshot.
    pub node_id: String,
    /// Optional canonical operation identifier (e.g. `"order.inventory"`).
    pub canonical_operation_id: Option<String>,
    /// Logical service name emitting the span.
    pub service: String,
    /// Inclusive wall duration of the node in nanoseconds.
    pub duration_ns: u64,
    /// Exclusive activity weight used in DAG longest-path DP in nanoseconds.
    pub exclusive_duration_ns: u64,
    /// Earliest start offset from the beginning of the DAG in nanoseconds.
    pub earliest_start_ns: u64,
    /// Earliest finish offset (`earliest_start_ns + exclusive_duration_ns`) in nanoseconds.
    pub earliest_finish_ns: u64,
    /// Latest start offset without delaying the critical path in nanoseconds.
    pub latest_start_ns: u64,
    /// Latest finish offset without delaying the critical path in nanoseconds.
    pub latest_finish_ns: u64,
    /// Total schedule slack (`latest_start_ns - earliest_start_ns`) in nanoseconds.
    pub slack_ns: u64,
    /// `true` if `slack_ns == 0` (the node lies on at least one critical path).
    pub is_critical: bool,
    /// `true` if the node is critical and participates in a critical-path tie.
    pub is_tie_critical: bool,
}

/// Deterministic critical-path, slack, and evidence result for a [`GraphSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathResult {
    /// Trace identifier of the analyzed snapshot.
    pub trace_id: String,
    /// Optional target outcome node ID used to scope the ancestor blocking subgraph.
    pub outcome_node_id: Option<String>,
    /// Longest blocking activity path duration in nanoseconds.
    pub critical_path_duration_ns: u64,
    /// Observed wall-clock duration across active nodes (`max_end - min_start`) in nanoseconds.
    pub observed_wall_duration_ns: u64,
    /// Saturating difference `observed_wall_duration_ns - critical_path_duration_ns`.
    pub unexplained_gap_ns: u64,
    /// `true` whenever graph completeness is not `Complete` or clock skew is suspected.
    pub is_lower_bound_only: bool,
    /// `true` if two or more distinct critical paths of equal maximum length exist.
    pub has_critical_path_ties: bool,
    /// Canonical ordered node IDs along the selected critical path from start to outcome.
    pub critical_path_node_ids: Vec<String>,
    /// Per-node timing schedule keyed by deterministic node ID.
    pub node_timings: BTreeMap<String, NodeTiming>,
    /// Completeness status carried from the source snapshot.
    pub completeness: CompletenessStatus,
    /// Clock quality carried from the source snapshot.
    pub clock_quality: ClockQuality,
    /// Warnings preserved from the source snapshot plus any analytical diagnostics.
    pub warnings: Vec<GraphWarning>,
    /// Immutable derived evidence record documenting provenance, uncertainty, and limitations.
    pub evidence: EvidenceRecord,
}

/// Returns `true` if `edge_type` is a blocking happens-before dependency in an execution DAG.
///
/// `ParentOf` containment, fire-and-forget `Message`, and heuristic `Inferred` edges are NOT
/// blocking dependencies.
pub fn is_blocking_edge(edge_type: EdgeType) -> bool {
    matches!(
        edge_type,
        EdgeType::FollowsFrom | EdgeType::Awaits | EdgeType::ResourceDependency
    )
}

/// Intermediate active DAG representation built from blocking edges.
struct ActiveDag<'a> {
    nodes: BTreeMap<String, &'a GraphNode>,
    weights: BTreeMap<String, u64>,
    adj: BTreeMap<String, BTreeSet<String>>,
    rev: BTreeMap<String, BTreeSet<String>>,
    in_degree: BTreeMap<String, usize>,
}

/// Intermediate forward/backward topological DP schedule.
struct DpSchedule {
    critical_path_duration_ns: u64,
    earliest_start: BTreeMap<String, u64>,
    earliest_finish: BTreeMap<String, u64>,
    latest_start: BTreeMap<String, u64>,
    latest_finish: BTreeMap<String, u64>,
    slack: BTreeMap<String, u64>,
}

/// Computes the deterministic longest weighted path (critical path), per-node slack,
/// tie detection, and provenance-bearing [`EvidenceRecord`] for a [`GraphSnapshot`].
///
/// When `outcome_node_id` is `Some(target)`, the analysis is restricted to the ancestor
/// subgraph reaching `target` via blocking dependency edges (`FollowsFrom`, `Awaits`,
/// `ResourceDependency`), ensuring non-blocking fire-and-forget `Message` branches never
/// contaminate the outcome's critical path.
pub fn critical_path(
    snapshot: &GraphSnapshot,
    outcome_node_id: Option<&str>,
) -> Result<PathResult, ContractError> {
    let dag = build_active_dag(snapshot, outcome_node_id)?;
    let topo_order = topological_sort_kahn(&dag)?;
    let schedule = run_dp(&topo_order, &dag, outcome_node_id)?;

    let (has_critical_path_ties, tie_critical_nodes) =
        detect_critical_ties(&topo_order, &dag, &schedule);
    let critical_path_node_ids = extract_canonical_path(&dag, &schedule, outcome_node_id);

    let observed_wall_duration_ns = compute_observed_wall_ns(&dag.nodes)?;
    let unexplained_gap_ns =
        observed_wall_duration_ns.saturating_sub(schedule.critical_path_duration_ns);
    let is_lower_bound_only = snapshot.completeness != CompletenessStatus::Complete
        || snapshot.clock_quality == ClockQuality::UnsynchronizedSkewSuspected;

    let mut node_timings = BTreeMap::new();
    for (id, node) in &dag.nodes {
        let slack_ns = schedule.slack[id];
        let is_critical = slack_ns == 0;
        node_timings.insert(
            id.clone(),
            NodeTiming {
                node_id: id.clone(),
                canonical_operation_id: node.canonical_operation_id.clone(),
                service: node.service.clone(),
                duration_ns: node.duration_ns,
                exclusive_duration_ns: dag.weights[id],
                earliest_start_ns: schedule.earliest_start[id],
                earliest_finish_ns: schedule.earliest_finish[id],
                latest_start_ns: schedule.latest_start[id],
                latest_finish_ns: schedule.latest_finish[id],
                slack_ns,
                is_critical,
                is_tie_critical: is_critical && tie_critical_nodes.contains(id),
            },
        );
    }

    let evidence = build_critical_path_evidence(
        snapshot,
        outcome_node_id,
        schedule.critical_path_duration_ns,
        observed_wall_duration_ns,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
    )?;

    Ok(PathResult {
        trace_id: snapshot.trace_id.clone(),
        outcome_node_id: outcome_node_id.map(str::to_owned),
        critical_path_duration_ns: schedule.critical_path_duration_ns,
        observed_wall_duration_ns,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
        critical_path_node_ids,
        node_timings,
        completeness: snapshot.completeness,
        clock_quality: snapshot.clock_quality,
        warnings: snapshot.warnings.clone(),
        evidence,
    })
}

fn build_active_dag<'a>(
    snapshot: &'a GraphSnapshot,
    outcome_node_id: Option<&str>,
) -> Result<ActiveDag<'a>, ContractError> {
    let mut all_nodes: BTreeMap<String, &'a GraphNode> = BTreeMap::new();
    let mut all_weights: BTreeMap<String, u64> = BTreeMap::new();

    for node in &snapshot.nodes {
        if all_nodes.contains_key(&node.id) {
            return Err(ContractError::Validation(format!(
                "duplicate node id '{}' in snapshot",
                node.id
            )));
        }
        let _ = checked_duration_ns(node.start_utc_ns, node.end_utc_ns)?;
        let weight = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
        all_nodes.insert(node.id.clone(), node);
        all_weights.insert(node.id.clone(), weight);
    }

    let mut full_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut full_rev: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for id in all_nodes.keys() {
        full_adj.insert(id.clone(), BTreeSet::new());
        full_rev.insert(id.clone(), BTreeSet::new());
    }

    for edge in &snapshot.edges {
        if !is_blocking_edge(edge.edge_type) {
            continue;
        }
        if !all_nodes.contains_key(&edge.source) {
            return Err(ContractError::Validation(format!(
                "blocking edge source node '{}' not found in snapshot",
                edge.source
            )));
        }
        if !all_nodes.contains_key(&edge.target) {
            return Err(ContractError::Validation(format!(
                "blocking edge target node '{}' not found in snapshot",
                edge.target
            )));
        }
        full_adj
            .entry(edge.source.clone())
            .or_default()
            .insert(edge.target.clone());
        full_rev
            .entry(edge.target.clone())
            .or_default()
            .insert(edge.source.clone());
    }

    let active_ids: BTreeSet<String> = if let Some(target) = outcome_node_id {
        if !all_nodes.contains_key(target) {
            return Err(ContractError::Validation(format!(
                "outcome node '{target}' not found in snapshot"
            )));
        }
        let mut visited = BTreeSet::new();
        let mut stack = vec![target.to_owned()];
        while let Some(curr) = stack.pop() {
            if visited.insert(curr.clone()) {
                for pred in &full_rev[&curr] {
                    if !visited.contains(pred) {
                        stack.push(pred.clone());
                    }
                }
            }
        }
        visited
    } else {
        all_nodes.keys().cloned().collect()
    };

    let mut nodes = BTreeMap::new();
    let mut weights = BTreeMap::new();
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut rev: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();

    for id in &active_ids {
        nodes.insert(id.clone(), all_nodes[id]);
        weights.insert(id.clone(), all_weights[id]);
        adj.insert(id.clone(), BTreeSet::new());
        rev.insert(id.clone(), BTreeSet::new());
        in_degree.insert(id.clone(), 0);
    }

    for u in &active_ids {
        for v in &full_adj[u] {
            if active_ids.contains(v) && adj.entry(u.clone()).or_default().insert(v.clone()) {
                rev.entry(v.clone()).or_default().insert(u.clone());
                *in_degree.entry(v.clone()).or_insert(0) += 1;
            }
        }
    }

    Ok(ActiveDag {
        nodes,
        weights,
        adj,
        rev,
        in_degree,
    })
}

fn topological_sort_kahn(dag: &ActiveDag<'_>) -> Result<Vec<String>, ContractError> {
    let mut in_degree = dag.in_degree.clone();
    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::with_capacity(dag.nodes.len());

    while let Some(u) = ready.pop_first() {
        order.push(u.clone());
        for v in &dag.adj[&u] {
            if let Some(deg) = in_degree.get_mut(v) {
                *deg -= 1;
                if *deg == 0 {
                    ready.insert(v.clone());
                }
            }
        }
    }

    if order.len() != dag.nodes.len() {
        return Err(ContractError::Validation(
            "cycle detected in execution graph".to_owned(),
        ));
    }

    Ok(order)
}

fn run_dp(
    topo_order: &[String],
    dag: &ActiveDag<'_>,
    outcome_node_id: Option<&str>,
) -> Result<DpSchedule, ContractError> {
    let mut earliest_start = BTreeMap::new();
    let mut earliest_finish = BTreeMap::new();

    for u in topo_order {
        let es = dag.rev[u]
            .iter()
            .map(|p| earliest_finish[p])
            .max()
            .unwrap_or(0);
        let ef = checked_add_ns(es, dag.weights[u])?;
        earliest_start.insert(u.clone(), es);
        earliest_finish.insert(u.clone(), ef);
    }

    let critical_path_duration_ns = if let Some(target) = outcome_node_id {
        earliest_finish[target]
    } else {
        earliest_finish.values().copied().max().unwrap_or(0)
    };

    let mut latest_finish = BTreeMap::new();
    let mut latest_start = BTreeMap::new();
    let mut slack = BTreeMap::new();

    for u in topo_order.iter().rev() {
        let lf = dag.adj[u]
            .iter()
            .map(|v| latest_start[v])
            .min()
            .unwrap_or(critical_path_duration_ns);
        let ls = checked_sub_ns(lf, dag.weights[u])?;
        let s = checked_sub_ns(ls, earliest_start[u])?;

        latest_finish.insert(u.clone(), lf);
        latest_start.insert(u.clone(), ls);
        slack.insert(u.clone(), s);
    }

    Ok(DpSchedule {
        critical_path_duration_ns,
        earliest_start,
        earliest_finish,
        latest_start,
        latest_finish,
        slack,
    })
}

fn detect_critical_ties(
    topo_order: &[String],
    dag: &ActiveDag<'_>,
    schedule: &DpSchedule,
) -> (bool, BTreeSet<String>) {
    let mut crit_preds: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut crit_succs: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for u in topo_order {
        if schedule.slack[u] != 0 {
            continue;
        }
        let preds: Vec<String> = dag.rev[u]
            .iter()
            .filter(|p| {
                schedule.slack[*p] == 0
                    && schedule.earliest_finish[*p] == schedule.earliest_start[u]
            })
            .cloned()
            .collect();
        let succs: Vec<String> = dag.adj[u]
            .iter()
            .filter(|v| {
                schedule.slack[*v] == 0
                    && schedule.earliest_finish[u] == schedule.earliest_start[*v]
            })
            .cloned()
            .collect();
        crit_preds.insert(u.clone(), preds);
        crit_succs.insert(u.clone(), succs);
    }

    // Count distinct critical paths to/from each critical node using saturating arithmetic.
    let mut paths_to: BTreeMap<String, u128> = BTreeMap::new();
    for u in topo_order {
        if let Some(preds) = crit_preds.get(u) {
            let count = if preds.is_empty() {
                1
            } else {
                preds
                    .iter()
                    .fold(0_u128, |acc, p| acc.saturating_add(paths_to[p]))
            };
            paths_to.insert(u.clone(), count);
        }
    }

    let mut paths_from: BTreeMap<String, u128> = BTreeMap::new();
    let mut total_critical_paths: u128 = 0;
    for u in topo_order.iter().rev() {
        if let Some(succs) = crit_succs.get(u) {
            let count = if succs.is_empty() {
                total_critical_paths = total_critical_paths.saturating_add(paths_to[u]);
                1
            } else {
                succs
                    .iter()
                    .fold(0_u128, |acc, v| acc.saturating_add(paths_from[v]))
            };
            paths_from.insert(u.clone(), count);
        }
    }

    let has_ties = total_critical_paths > 1;
    let mut tie_nodes = BTreeSet::new();

    if has_ties {
        for u in crit_preds.keys() {
            let through_u = paths_to[u].saturating_mul(paths_from[u]);
            if crit_preds[u].len() > 1
                || crit_succs[u].len() > 1
                || through_u < total_critical_paths
            {
                tie_nodes.insert(u.clone());
            }
        }
    }

    (has_ties, tie_nodes)
}

fn extract_canonical_path(
    dag: &ActiveDag<'_>,
    schedule: &DpSchedule,
    outcome_node_id: Option<&str>,
) -> Vec<String> {
    if dag.nodes.is_empty() {
        return Vec::new();
    }

    let terminal = if let Some(target) = outcome_node_id {
        Some(target.to_owned())
    } else {
        dag.nodes
            .keys()
            .find(|id| {
                schedule.slack[*id] == 0
                    && schedule.earliest_finish[*id] == schedule.critical_path_duration_ns
                    && !dag.adj[*id].iter().any(|v| {
                        schedule.slack[v] == 0
                            && schedule.earliest_finish[*id] == schedule.earliest_start[v]
                    })
            })
            .cloned()
    };

    let Some(mut curr) = terminal else {
        return Vec::new();
    };

    let mut rev_path = vec![curr.clone()];
    while let Some(next_pred) = dag.rev[&curr]
        .iter()
        .find(|p| {
            schedule.slack[*p] == 0
                && schedule.earliest_finish[*p] == schedule.earliest_start[&curr]
        })
        .cloned()
    {
        rev_path.push(next_pred.clone());
        curr = next_pred;
    }

    rev_path.reverse();
    rev_path
}

fn compute_observed_wall_ns(nodes: &BTreeMap<String, &GraphNode>) -> Result<u64, ContractError> {
    let Some(min_start) = nodes.values().map(|n| n.start_utc_ns).min() else {
        return Ok(0);
    };
    let Some(max_end) = nodes.values().map(|n| n.end_utc_ns).max() else {
        return Ok(0);
    };
    checked_duration_ns(min_start, max_end)
}

fn build_critical_path_limitations(
    snapshot: &GraphSnapshot,
    unexplained_gap_ns: u64,
    is_lower_bound_only: bool,
    has_critical_path_ties: bool,
) -> Vec<String> {
    let mut limitations = vec![
        "Observational critical path derived from recorded telemetry; does not establish causal effect without controlled experimentation.".to_owned(),
        "Blocking dependency semantics include FollowsFrom, Awaits, and ResourceDependency edges only; ParentOf containment and fire-and-forget Message edges are excluded.".to_owned(),
    ];
    if is_lower_bound_only {
        limitations.push(format!(
            "Critical-path duration is a lower bound only due to completeness={:?} and clock_quality={:?}.",
            snapshot.completeness, snapshot.clock_quality
        ));
    }
    if has_critical_path_ties {
        limitations.push(
            "Multiple equal-length critical paths exist; critical_path_node_ids is a deterministic canonical representative.".to_owned(),
        );
    }
    if unexplained_gap_ns > 0 {
        let gap_flagged = snapshot
            .warnings
            .iter()
            .any(|w| w.code == systemcircuit_graph::WARNING_UNKNOWN_TIME_GAP);
        limitations.push(format!(
            "Observed wall duration exceeds blocking critical path by {unexplained_gap_ns} ns (gap_warning_present={gap_flagged})."
        ));
    }
    limitations
}

fn build_critical_path_evidence(
    snapshot: &GraphSnapshot,
    outcome_node_id: Option<&str>,
    critical_path_duration_ns: u64,
    observed_wall_duration_ns: u64,
    unexplained_gap_ns: u64,
    is_lower_bound_only: bool,
    has_critical_path_ties: bool,
) -> Result<EvidenceRecord, ContractError> {
    let source_hash = ArtifactHash::from_canonical_json(snapshot)?;
    let hash_prefix = &source_hash.value[..12];

    let confidence = if is_lower_bound_only {
        ConfidenceClass::Low
    } else if snapshot.clock_quality == ClockQuality::Unknown || unexplained_gap_ns > 0 {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::Exact
    };

    let uncertainty_ns = if unexplained_gap_ns > 0 {
        Some(unexplained_gap_ns)
    } else if is_lower_bound_only {
        None
    } else {
        Some(0)
    };

    let coverage_bps = if observed_wall_duration_ns > 0 {
        let covered = critical_path_duration_ns.min(observed_wall_duration_ns);
        let bps = (u128::from(covered) * 10_000) / u128::from(observed_wall_duration_ns);
        Some(u32::try_from(bps).unwrap_or(10_000).min(10_000))
    } else {
        Some(10_000)
    };

    let uncertainty_note = if is_lower_bound_only {
        format!(
            "lower_bound_only: completeness={:?}, clock_quality={:?}, unexplained_gap_ns={unexplained_gap_ns}",
            snapshot.completeness, snapshot.clock_quality
        )
    } else if unexplained_gap_ns > 0 {
        format!(
            "unexplained_wall_gap_ns={unexplained_gap_ns} between observed wall duration and blocking critical path"
        )
    } else {
        "exact deterministic topological DP over complete monotonic/synchronized blocking DAG"
            .to_owned()
    };

    let limitations = build_critical_path_limitations(
        snapshot,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
    );

    let qualifier = if is_lower_bound_only {
        "lower-bound critical path"
    } else {
        "critical path"
    };
    let claim = format!(
        "Derived {qualifier} of {critical_path_duration_ns} ns (observed wall {observed_wall_duration_ns} ns) for trace {}",
        snapshot.trace_id
    );

    let created_at_utc_ns = snapshot
        .nodes
        .iter()
        .map(|n| n.end_utc_ns)
        .max()
        .unwrap_or(0);

    let mut metadata = BTreeMap::new();
    metadata.insert("run_id".to_owned(), snapshot.run_id.clone());
    metadata.insert("trace_id".to_owned(), snapshot.trace_id.clone());
    metadata.insert(
        "is_lower_bound_only".to_owned(),
        is_lower_bound_only.to_string(),
    );
    metadata.insert(
        "has_critical_path_ties".to_owned(),
        has_critical_path_ties.to_string(),
    );
    metadata.insert("uncertainty_note".to_owned(), uncertainty_note);
    if let Some(target) = outcome_node_id {
        metadata.insert("outcome_node_id".to_owned(), target.to_owned());
    }
    for (name, digest) in &snapshot.artifact_hashes {
        metadata.insert(format!("source_artifact_hash.{name}"), digest.clone());
    }

    Ok(EvidenceRecord {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        evidence_id: format!("ev-cp-{}-{hash_prefix}", snapshot.trace_id),
        evidence_class: EvidenceClass::Derived,
        claim,
        source_ref: format!("run:{}/trace:{}", snapshot.run_id, snapshot.trace_id),
        source_hash,
        algorithm_version: ALGORITHM_VERSION.to_owned(),
        confidence,
        uncertainty_ns,
        coverage_bps,
        limitations,
        created_at_utc_ns,
        metadata,
    })
}
