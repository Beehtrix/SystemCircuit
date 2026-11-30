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
//!
//! Dependencies derived from timestamps (so plain OpenTelemetry parent/child trees, which carry no
//! explicit blocking edges, still yield a complete critical path):
//! - **Containment completion**: a child that starts and ends inside its parent's interval must
//!   finish before the parent can finish (child → parent). Children that outlive their parent are
//!   detached (fire-and-forget) and get no edge.
//! - **Sibling sequencing**: under the same parent, a child that starts after a sibling ended is
//!   treated as waiting for it (sibling → child), using only the minimal set of such edges.
//!   Because this ordering is inferred from timing, evidence confidence is capped at `High`.
//!
//! Explicit blocking edges whose timestamps contradict happens-before (the target starts before
//! the source finishes, beyond a clock tolerance) are ignored and reported with
//! [`WARNING_CAUSALITY_CONFLICT`]; the result's confidence is then capped at `Medium`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    checked_add_ns, checked_duration_ns, checked_sub_ns, ArtifactHash, ClockQuality,
    CompletenessStatus, ConfidenceClass, ContractError, EdgeType, EvidenceClass, EvidenceRecord,
    GraphNode, GraphSnapshot, GraphWarning, SCHEMA_VERSION_V1,
};

use crate::ALGORITHM_VERSION;

/// Warning code: an explicit blocking edge was ignored because its timestamps contradict it
/// (the target started before the source finished).
pub const WARNING_CAUSALITY_CONFLICT: &str = "CAUSALITY_CONFLICT";

/// Warning code: sibling ordering was inferred from timestamps (no explicit blocking edges).
pub const WARNING_INFERRED_SIBLING_ORDER: &str = "INFERRED_SIBLING_ORDER";

/// Clock tolerance applied to timestamp comparisons. Zero for a single monotonic clock; spans
/// from different hosts may disagree by small amounts even when clocks are synchronized.
fn causality_tolerance_ns(clock_quality: ClockQuality) -> i64 {
    match clock_quality {
        ClockQuality::MonotonicLocal => 0,
        ClockQuality::SynchronizedUtc
        | ClockQuality::UnsynchronizedSkewSuspected
        | ClockQuality::Unknown => 1_000_000,
    }
}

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
    /// Explicit blocking edges ignored because timestamps contradict them.
    conflicting_edges: Vec<(String, String)>,
    /// Number of sibling-sequencing edges inferred from timestamps.
    inferred_sibling_edges: usize,
}

/// Dependencies derived from `ParentOf` containment and sibling timing (see module docs).
fn derived_containment_edges(
    snapshot: &GraphSnapshot,
    nodes: &BTreeMap<String, &GraphNode>,
    tolerance_ns: i64,
) -> (Vec<(String, String)>, usize) {
    let mut children: BTreeMap<&str, Vec<&GraphNode>> = BTreeMap::new();
    for edge in &snapshot.edges {
        if edge.edge_type != EdgeType::ParentOf {
            continue;
        }
        let (Some(parent), Some(child)) = (nodes.get(&edge.source), nodes.get(&edge.target)) else {
            continue;
        };
        // Only children contained in the parent's interval block its completion.
        if child.end_utc_ns <= parent.end_utc_ns.saturating_add(tolerance_ns)
            && child.start_utc_ns.saturating_add(tolerance_ns) >= parent.start_utc_ns
        {
            children.entry(parent.id.as_str()).or_default().push(child);
        }
    }

    let mut edges = Vec::new();
    let mut sibling_edges = 0usize;
    for (parent_id, mut kids) in children {
        kids.sort_by(|a, b| (a.end_utc_ns, a.id.as_str()).cmp(&(b.end_utc_ns, b.id.as_str())));
        for kid in &kids {
            edges.push((kid.id.clone(), parent_id.to_owned()));
            // Candidates: other siblings that started before `kid` and finished by the time it
            // started (within clock tolerance). `kids` is sorted by end, so they form a prefix.
            let cutoff = kid.start_utc_ns.saturating_add(tolerance_ns);
            let prefix = &kids[..kids.partition_point(|s| s.end_utc_ns <= cutoff)];
            let is_candidate =
                |s: &&&GraphNode| s.id != kid.id && s.start_utc_ns < kid.start_utc_ns;
            let Some(latest_candidate_start) = prefix
                .iter()
                .filter(is_candidate)
                .map(|s| s.start_utc_ns)
                .max()
            else {
                continue;
            };
            // Minimal predecessor set: candidates still running when the last candidate started
            // (anything that ended earlier is already implied through that candidate).
            for sibling in prefix.iter().filter(is_candidate) {
                if sibling.end_utc_ns >= latest_candidate_start {
                    edges.push((sibling.id.clone(), kid.id.clone()));
                    sibling_edges += 1;
                }
            }
        }
    }
    (edges, sibling_edges)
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
    critical_path_inner(snapshot, outcome_node_id, None)
}

/// Fixed-DAG variant of [`critical_path`] for counterfactual simulation.
///
/// The dependency graph (explicit edges, ignored conflicting edges, and timestamp-derived
/// containment/sibling edges) is built from the *observed* `snapshot`; only the scheduling weights
/// (exclusive durations) of the nodes in `exclusive_overrides_ns` are replaced. Changing a
/// duration therefore never changes which dependencies exist.
pub fn critical_path_with_weight_overrides(
    snapshot: &GraphSnapshot,
    outcome_node_id: Option<&str>,
    exclusive_overrides_ns: &BTreeMap<String, u64>,
) -> Result<PathResult, ContractError> {
    critical_path_inner(snapshot, outcome_node_id, Some(exclusive_overrides_ns))
}

fn critical_path_inner(
    snapshot: &GraphSnapshot,
    outcome_node_id: Option<&str>,
    exclusive_overrides_ns: Option<&BTreeMap<String, u64>>,
) -> Result<PathResult, ContractError> {
    // A trace with a parent/child hierarchy and a single root measures that root's completion:
    // the request's latency. Work that outlives the root (fire-and-forget) is excluded.
    let implicit_root = if outcome_node_id.is_none() {
        single_parent_root(snapshot)
    } else {
        None
    };
    let outcome_node_id = outcome_node_id.or(implicit_root.as_deref());
    // A declared cycle is invalid input: reject it before any timestamp-based filtering.
    reject_declared_cycles(snapshot)?;
    let mut dag = build_active_dag(snapshot, outcome_node_id, true)?;
    let topo_order = match topological_sort_kahn(&dag) {
        Ok(order) => order,
        // Timestamp-derived edges are consistent by construction, but if clock tolerance ever
        // lets them close a cycle with explicit edges, fall back to explicit edges only.
        Err(_) if dag.inferred_sibling_edges > 0 || has_parent_of(snapshot) => {
            dag = build_active_dag(snapshot, outcome_node_id, false)?;
            topological_sort_kahn(&dag)?
        }
        Err(err) => return Err(err),
    };
    if let Some(overrides) = exclusive_overrides_ns {
        for (id, weight) in overrides {
            if let Some(slot) = dag.weights.get_mut(id) {
                *slot = *weight;
            }
        }
    }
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

    let warnings = analysis_warnings(snapshot, &dag);

    let summary = PathSummary {
        critical_path_duration_ns: schedule.critical_path_duration_ns,
        observed_wall_duration_ns,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
    };
    let evidence = build_critical_path_evidence(snapshot, outcome_node_id, &summary, &dag)?;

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
        warnings,
        evidence,
    })
}

/// Rejects snapshots whose explicit blocking edges form a cycle.
fn reject_declared_cycles(snapshot: &GraphSnapshot) -> Result<(), ContractError> {
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    for node in &snapshot.nodes {
        in_degree.entry(node.id.as_str()).or_insert(0);
    }
    for edge in &snapshot.edges {
        if is_blocking_edge(edge.edge_type) {
            adj.entry(edge.source.as_str())
                .or_default()
                .push(edge.target.as_str());
            *in_degree.entry(edge.target.as_str()).or_insert(0) += 1;
            in_degree.entry(edge.source.as_str()).or_insert(0);
        }
    }
    let mut ready: Vec<&str> = in_degree
        .iter()
        .filter(|&(_, &d)| d == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut visited = 0usize;
    while let Some(u) = ready.pop() {
        visited += 1;
        for v in adj.get(u).map(Vec::as_slice).unwrap_or_default() {
            if let Some(d) = in_degree.get_mut(v) {
                *d -= 1;
                if *d == 0 {
                    ready.push(v);
                }
            }
        }
    }
    if visited != in_degree.len() {
        return Err(ContractError::Validation(
            "cycle detected in execution graph".to_owned(),
        ));
    }
    Ok(())
}

/// Returns the single node with no `ParentOf` parent when the snapshot has a parent/child
/// hierarchy and exactly one root.
fn single_parent_root(snapshot: &GraphSnapshot) -> Option<String> {
    if !has_parent_of(snapshot) {
        return None;
    }
    let children: BTreeSet<&str> = snapshot
        .edges
        .iter()
        .filter(|e| e.edge_type == EdgeType::ParentOf)
        .map(|e| e.target.as_str())
        .collect();
    let mut roots = snapshot
        .nodes
        .iter()
        .filter(|n| !children.contains(n.id.as_str()));
    let root = roots.next()?;
    if roots.next().is_some() {
        return None;
    }
    Some(root.id.clone())
}

fn has_parent_of(snapshot: &GraphSnapshot) -> bool {
    snapshot
        .edges
        .iter()
        .any(|e| e.edge_type == EdgeType::ParentOf)
}

/// Source snapshot warnings plus diagnostics produced while building the active DAG.
fn analysis_warnings(snapshot: &GraphSnapshot, dag: &ActiveDag<'_>) -> Vec<GraphWarning> {
    let mut warnings = snapshot.warnings.clone();
    if !dag.conflicting_edges.is_empty() {
        let mut node_ids: Vec<String> = dag
            .conflicting_edges
            .iter()
            .flat_map(|(s, t)| [s.clone(), t.clone()])
            .collect();
        node_ids.sort();
        node_ids.dedup();
        warnings.push(GraphWarning {
            code: WARNING_CAUSALITY_CONFLICT.to_owned(),
            message: format!(
                "Ignored {} blocking edge(s) whose target started before the source finished: {}",
                dag.conflicting_edges.len(),
                dag.conflicting_edges
                    .iter()
                    .map(|(s, t)| format!("{s} -> {t}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            node_ids,
        });
    }
    if dag.inferred_sibling_edges > 0 {
        warnings.push(GraphWarning {
            code: WARNING_INFERRED_SIBLING_ORDER.to_owned(),
            message: format!(
                "Inferred {} sibling ordering(s) from timestamps (no explicit blocking edges between sibling spans)",
                dag.inferred_sibling_edges
            ),
            node_ids: Vec::new(),
        });
    }
    warnings
}

/// Explicit blocking edges, split into those kept and those ignored because the target started
/// before the source finished (beyond `tolerance_ns`).
#[allow(clippy::type_complexity)]
fn explicit_blocking_edges(
    snapshot: &GraphSnapshot,
    all_nodes: &BTreeMap<String, &GraphNode>,
    tolerance_ns: i64,
) -> Result<(Vec<(String, String)>, Vec<(String, String)>), ContractError> {
    let mut conflicting_edges = Vec::new();
    let mut blocking: Vec<(String, String)> = Vec::new();
    for edge in &snapshot.edges {
        if !is_blocking_edge(edge.edge_type) {
            continue;
        }
        let Some(source) = all_nodes.get(&edge.source) else {
            return Err(ContractError::Validation(format!(
                "blocking edge source node '{}' not found in snapshot",
                edge.source
            )));
        };
        let Some(target) = all_nodes.get(&edge.target) else {
            return Err(ContractError::Validation(format!(
                "blocking edge target node '{}' not found in snapshot",
                edge.target
            )));
        };
        // A happens-before edge whose target started before its source finished contradicts
        // the recorded timing; chaining both would overstate the critical path.
        if target.start_utc_ns.saturating_add(tolerance_ns) < source.end_utc_ns {
            conflicting_edges.push((edge.source.clone(), edge.target.clone()));
            continue;
        }
        blocking.push((edge.source.clone(), edge.target.clone()));
    }
    Ok((blocking, conflicting_edges))
}

/// Evidence confidence and the human-readable uncertainty note for a result.
fn confidence_and_note(
    snapshot: &GraphSnapshot,
    summary: &PathSummary,
    dag: &ActiveDag<'_>,
) -> (ConfidenceClass, String) {
    let PathSummary {
        unexplained_gap_ns,
        is_lower_bound_only,
        ..
    } = *summary;
    let confidence = if is_lower_bound_only {
        ConfidenceClass::Low
    } else if snapshot.clock_quality == ClockQuality::Unknown
        || unexplained_gap_ns > 0
        || !dag.conflicting_edges.is_empty()
    {
        ConfidenceClass::Medium
    } else if dag.inferred_sibling_edges > 0 {
        ConfidenceClass::High
    } else {
        ConfidenceClass::Exact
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
    } else if !dag.conflicting_edges.is_empty() {
        format!(
            "ignored {} blocking edge(s) whose timestamps contradict happens-before",
            dag.conflicting_edges.len()
        )
    } else if dag.inferred_sibling_edges > 0 {
        "deterministic topological DP; sibling ordering inferred from timestamps".to_owned()
    } else {
        "exact deterministic topological DP over complete monotonic/synchronized blocking DAG"
            .to_owned()
    };
    (confidence, uncertainty_note)
}

fn build_active_dag<'a>(
    snapshot: &'a GraphSnapshot,
    outcome_node_id: Option<&str>,
    derive_from_timestamps: bool,
) -> Result<ActiveDag<'a>, ContractError> {
    let tolerance_ns = causality_tolerance_ns(snapshot.clock_quality);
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

    let (mut blocking, conflicting_edges) =
        explicit_blocking_edges(snapshot, &all_nodes, tolerance_ns)?;

    let mut inferred_sibling_edges = 0;
    if derive_from_timestamps {
        let (derived, siblings) = derived_containment_edges(snapshot, &all_nodes, tolerance_ns);
        inferred_sibling_edges = siblings;
        blocking.extend(derived);
    }

    for (source, target) in blocking {
        full_rev
            .entry(target.clone())
            .or_default()
            .insert(source.clone());
        full_adj.entry(source).or_default().insert(target);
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
        conflicting_edges,
        inferred_sibling_edges,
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
    dag: &ActiveDag<'_>,
    outcome_node_id: Option<&str>,
) -> Vec<String> {
    let mut limitations = vec![
        "Observational critical path derived from recorded telemetry; does not establish causal effect without controlled experimentation.".to_owned(),
        "Blocking dependencies: explicit FollowsFrom, Awaits, and ResourceDependency edges, plus timestamp-derived containment completion (a contained child finishes before its parent) and sibling sequencing; fire-and-forget Message edges and children that outlive their parent are excluded.".to_owned(),
    ];
    if let Some(target) = outcome_node_id {
        limitations.push(format!(
            "Scoped to outcome node '{target}' (the trace's single root span unless an outcome was requested); spans that are not its blocking ancestors, such as work that outlives it, are excluded."
        ));
    }
    if dag.inferred_sibling_edges > 0 {
        limitations.push(format!(
            "{} sibling ordering(s) were inferred from timestamps: siblings that did not overlap are assumed to have run in sequence.",
            dag.inferred_sibling_edges
        ));
    }
    if !dag.conflicting_edges.is_empty() {
        limitations.push(format!(
            "{} explicit blocking edge(s) were ignored because their timestamps contradict them (see warning {WARNING_CAUSALITY_CONFLICT}).",
            dag.conflicting_edges.len()
        ));
    }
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

/// Headline numbers of a critical-path result, used to build its evidence record.
struct PathSummary {
    critical_path_duration_ns: u64,
    observed_wall_duration_ns: u64,
    unexplained_gap_ns: u64,
    is_lower_bound_only: bool,
    has_critical_path_ties: bool,
}

fn build_critical_path_evidence(
    snapshot: &GraphSnapshot,
    outcome_node_id: Option<&str>,
    summary: &PathSummary,
    dag: &ActiveDag<'_>,
) -> Result<EvidenceRecord, ContractError> {
    let PathSummary {
        critical_path_duration_ns,
        observed_wall_duration_ns,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
    } = *summary;
    let source_hash = ArtifactHash::from_canonical_json(snapshot)?;
    let hash_prefix = &source_hash.value[..12];

    let (confidence, uncertainty_note) = confidence_and_note(snapshot, summary, dag);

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

    let limitations = build_critical_path_limitations(
        snapshot,
        unexplained_gap_ns,
        is_lower_bound_only,
        has_critical_path_ties,
        dag,
        outcome_node_id,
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
