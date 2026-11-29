//! Display-only execution graph pruning.
//!
//! Collapses low-impact non-critical nodes into deterministic [`AggregatePrunedNode`] groups
//! for visualization while strictly preserving:
//! - Root node(s) and outcome node (if scoped),
//! - All critical-path (and tie-critical) nodes,
//! - All anomaly / warning-referenced nodes and error nodes,
//! - All nodes meeting or exceeding `min_share_bps` of total exclusive duration,
//! - Exact total exclusive weight conservation
//!   (`retained_plus_collapsed_exclusive_ns == original_total_exclusive_ns`).
//!
//! Pruning is strictly display-only and never mutates the underlying [`GraphSnapshot`] or
//! [`PathResult`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_analysis::PathResult;
use systemcircuit_contracts::{
    checked_add_ns, ContractError, GraphNode, GraphSnapshot, NodeStatus,
};

/// Maximum valid basis-points threshold (100.00%).
pub const MAX_SHARE_BPS: u32 = 10_000;

/// Deterministic aggregate node representing one or more low-impact nodes collapsed for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatePrunedNode {
    /// Deterministic identifier for this collapsed group (e.g. `"pruned:payment-service"`).
    pub aggregate_id: String,
    /// Sorted list of original node IDs collapsed into this aggregate node.
    pub member_node_ids: Vec<String>,
    /// Exact sum of exclusive durations (in nanoseconds) across all collapsed member nodes.
    pub omitted_exclusive_ns: u64,
    /// Human-readable explanation of why these nodes were collapsed.
    pub reason: String,
}

/// Display-only pruned view of a [`GraphSnapshot`] and its [`PathResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrunedGraphView {
    /// Trace identifier of the source snapshot.
    pub trace_id: String,
    /// Minimum exclusive-duration share threshold in basis points (`0..=10_000`) used for retention.
    pub min_share_bps: u32,
    /// Sorted list of node IDs retained verbatim in the display view.
    pub retained_node_ids: Vec<String>,
    /// Deterministic aggregate nodes representing collapsed low-impact nodes.
    pub collapsed_groups: Vec<AggregatePrunedNode>,
    /// Unmodified critical-path duration from [`PathResult`] in nanoseconds.
    pub original_critical_path_ns: u64,
    /// Exact sum of exclusive durations across all nodes in the original snapshot.
    pub original_total_exclusive_ns: u64,
    /// Exact sum of retained exclusive durations plus all collapsed `omitted_exclusive_ns`.
    pub retained_plus_collapsed_exclusive_ns: u64,
}

/// Produces a deterministic display-only [`PrunedGraphView`] without modifying `snapshot` or
/// `path`.
///
/// # Mandatory Retention Invariants
/// Always retains:
/// 1. Root node(s) (in-degree 0 across all snapshot edges).
/// 2. Scoped outcome node (if `path.outcome_node_id` is `Some`).
/// 3. All critical-path nodes (`path.critical_path_node_ids` and any node with `is_critical`).
/// 4. All nodes referenced by any [`systemcircuit_contracts::GraphWarning`] in `snapshot.warnings`
///    or `path.warnings`, plus any node with [`NodeStatus::Error`].
/// 5. Any node whose exclusive duration share is `>= min_share_bps` basis points of total
///    exclusive duration.
///
/// All remaining nodes are grouped deterministically by service into [`AggregatePrunedNode`]
/// records with exact `omitted_exclusive_ns` such that:
/// `retained_plus_collapsed_exclusive_ns == original_total_exclusive_ns`.
pub fn prune_for_display(
    snapshot: &GraphSnapshot,
    path: &PathResult,
    min_share_bps: u32,
) -> Result<PrunedGraphView, ContractError> {
    if min_share_bps > MAX_SHARE_BPS {
        return Err(ContractError::Validation(format!(
            "min_share_bps ({min_share_bps}) exceeds maximum {MAX_SHARE_BPS}"
        )));
    }
    if snapshot.trace_id != path.trace_id {
        return Err(ContractError::Validation(format!(
            "snapshot trace_id '{}' does not match path result trace_id '{}'",
            snapshot.trace_id, path.trace_id
        )));
    }

    let mut nodes_by_id: BTreeMap<String, &GraphNode> = BTreeMap::new();
    let mut exclusive_by_id: BTreeMap<String, u64> = BTreeMap::new();
    let mut original_total_exclusive_ns: u64 = 0;

    for node in &snapshot.nodes {
        if nodes_by_id.insert(node.id.clone(), node).is_some() {
            return Err(ContractError::Validation(format!(
                "duplicate node id '{}' in snapshot",
                node.id
            )));
        }
        let excl = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
        exclusive_by_id.insert(node.id.clone(), excl);
        original_total_exclusive_ns = checked_add_ns(original_total_exclusive_ns, excl)?;
    }

    let mandatory_ids = collect_mandatory_nodes(snapshot, path, &nodes_by_id);

    let mut retained_set: BTreeSet<String> = BTreeSet::new();
    let mut pruned_by_service: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (node_id, node) in &nodes_by_id {
        let excl = exclusive_by_id[node_id];
        let meets_threshold =
            meets_share_threshold(excl, original_total_exclusive_ns, min_share_bps);
        if mandatory_ids.contains(node_id) || meets_threshold {
            retained_set.insert(node_id.clone());
        } else {
            pruned_by_service
                .entry(node.service.clone())
                .or_default()
                .push(node_id.clone());
        }
    }

    let mut retained_exclusive_ns: u64 = 0;
    for id in &retained_set {
        retained_exclusive_ns = checked_add_ns(retained_exclusive_ns, exclusive_by_id[id])?;
    }

    let mut collapsed_groups = Vec::with_capacity(pruned_by_service.len());
    let mut collapsed_exclusive_ns: u64 = 0;

    for (service, mut members) in pruned_by_service {
        members.sort();
        let mut group_excl: u64 = 0;
        for id in &members {
            group_excl = checked_add_ns(group_excl, exclusive_by_id[id])?;
        }
        collapsed_exclusive_ns = checked_add_ns(collapsed_exclusive_ns, group_excl)?;

        let service_label = if service.is_empty() {
            "unknown"
        } else {
            service.as_str()
        };
        let member_count = members.len();
        collapsed_groups.push(AggregatePrunedNode {
            aggregate_id: format!("pruned:{service_label}"),
            member_node_ids: members,
            omitted_exclusive_ns: group_excl,
            reason: format!(
                "collapsed {member_count} low-impact node(s) in service '{service_label}' below {min_share_bps} bps exclusive share threshold"
            ),
        });
    }

    let retained_plus_collapsed_exclusive_ns =
        checked_add_ns(retained_exclusive_ns, collapsed_exclusive_ns)?;

    Ok(PrunedGraphView {
        trace_id: snapshot.trace_id.clone(),
        min_share_bps,
        retained_node_ids: retained_set.into_iter().collect(),
        collapsed_groups,
        original_critical_path_ns: path.critical_path_duration_ns,
        original_total_exclusive_ns,
        retained_plus_collapsed_exclusive_ns,
    })
}

fn collect_mandatory_nodes(
    snapshot: &GraphSnapshot,
    path: &PathResult,
    nodes_by_id: &BTreeMap<String, &GraphNode>,
) -> BTreeSet<String> {
    let mut mandatory = BTreeSet::new();

    // 1. Root nodes: in-degree 0 across all edges whose endpoints exist in the snapshot.
    let mut has_incoming: BTreeSet<&str> = BTreeSet::new();
    for edge in &snapshot.edges {
        if nodes_by_id.contains_key(&edge.source) && nodes_by_id.contains_key(&edge.target) {
            has_incoming.insert(edge.target.as_str());
        }
    }
    for id in nodes_by_id.keys() {
        if !has_incoming.contains(id.as_str()) {
            mandatory.insert(id.clone());
        }
    }

    // 2. Scoped outcome node (if any).
    if let Some(outcome_id) = &path.outcome_node_id {
        if nodes_by_id.contains_key(outcome_id) {
            mandatory.insert(outcome_id.clone());
        }
    }

    // 3. All critical-path nodes (including tie-critical nodes).
    for id in &path.critical_path_node_ids {
        if nodes_by_id.contains_key(id) {
            mandatory.insert(id.clone());
        }
    }
    for (id, timing) in &path.node_timings {
        if timing.is_critical && nodes_by_id.contains_key(id) {
            mandatory.insert(id.clone());
        }
    }

    // 4. All warning-referenced nodes (from both snapshot and path) and error nodes.
    for warning in snapshot.warnings.iter().chain(path.warnings.iter()) {
        for id in &warning.node_ids {
            if nodes_by_id.contains_key(id) {
                mandatory.insert(id.clone());
            }
        }
    }
    for (id, node) in nodes_by_id {
        if node.status == NodeStatus::Error {
            mandatory.insert(id.clone());
        }
    }

    mandatory
}

fn meets_share_threshold(exclusive_ns: u64, total_exclusive_ns: u64, min_share_bps: u32) -> bool {
    if min_share_bps == 0 {
        return true;
    }
    if total_exclusive_ns == 0 {
        return false;
    }
    let share_bps =
        (u128::from(exclusive_ns) * u128::from(MAX_SHARE_BPS)) / u128::from(total_exclusive_ns);
    share_bps >= u128::from(min_share_bps)
}
