//! Independent M0 QA Oracle Integration Tests (Ticket B04).
//!
//! Independently verifies:
//! 1. JSON Schema validation of all synthetic fixtures (and rejection of `malformed_payload.json`).
//! 2. Self-contained reference topological DP critical-path, slack, exclusive-duration, and
//!    fixed-DAG counterfactual oracle across all synthetic fixture topologies and anomaly modes.
//! 3. Security, privacy, deterministic hashing, checked integer arithmetic, deny-by-default
//!    experiment governance, `.gitignore` evidence protection, and zero-AI supply-chain invariants.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};
use systemcircuit_contracts::{
    canonical_json_bytes, checked_add_ns, checked_duration_ns, checked_sub_ns, is_sensitive_key,
    sanitize_attributes, ArtifactHash, ClockQuality, CompletenessStatus, ConfidenceClass,
    ContractError, EdgeType, ExperimentManifest, GraphNode, GraphSnapshot,
    DEFAULT_ATTRIBUTE_ALLOWLIST, SCHEMA_VERSION_V1,
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn load_fixture_value(name: &str) -> Value {
    let path = workspace_root()
        .join("fixtures")
        .join("synthetic")
        .join(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed parsing JSON {}: {err}", path.display()))
}

fn load_fixture_snapshot(name: &str) -> GraphSnapshot {
    let value = load_fixture_value(name);
    serde_json::from_value(value)
        .unwrap_or_else(|err| panic!("failed deserializing {name} as GraphSnapshot: {err}"))
}

// ============================================================================
// Self-Contained Reference Topological DP Critical-Path & Slack Oracle
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum OracleError {
    CycleDetected(Vec<String>),
    UnknownNode(String),
    Arithmetic(ContractError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OracleResult {
    critical_path_ns: u64,
    earliest_start_ns: BTreeMap<String, u64>,
    earliest_finish_ns: BTreeMap<String, u64>,
    latest_start_ns: BTreeMap<String, u64>,
    latest_finish_ns: BTreeMap<String, u64>,
    slack_ns: BTreeMap<String, u64>,
    critical_nodes: BTreeSet<String>,
}

/// Returns `true` if `edge_type` represents a blocking happens-before dependency
/// in an outcome-scoped execution DAG (per `ADR-0002` and `GRAPH-AND-ATTRIBUTION.md`).
///
/// - `ParentOf` is hierarchical containment only (NOT blocking happens-before).
/// - `Message` is asynchronous fire-and-forget delivery unless joined by an explicit `Awaits` edge.
fn is_blocking_edge(edge_type: EdgeType, include_inferred: bool) -> bool {
    match edge_type {
        EdgeType::FollowsFrom | EdgeType::Awaits | EdgeType::ResourceDependency => true,
        EdgeType::Inferred => include_inferred,
        EdgeType::ParentOf | EdgeType::Message => false,
    }
}

/// Computes exclusive duration for a parent node by subtracting the length of the
/// union of its direct `ParentOf` children's intervals clipped to `[parent.start, parent.end]`.
fn compute_exclusive_duration_ns(
    parent: &GraphNode,
    children: &[&GraphNode],
) -> Result<u64, ContractError> {
    let parent_dur = checked_duration_ns(parent.start_utc_ns, parent.end_utc_ns)?;
    let mut intervals: Vec<(i64, i64)> = Vec::new();
    for child in children {
        let clipped_start = child.start_utc_ns.max(parent.start_utc_ns);
        let clipped_end = child.end_utc_ns.min(parent.end_utc_ns);
        if clipped_end > clipped_start {
            intervals.push((clipped_start, clipped_end));
        }
    }
    intervals.sort_unstable();

    let mut union_ns: u64 = 0;
    let mut current: Option<(i64, i64)> = None;
    for (start, end) in intervals {
        match current {
            None => current = Some((start, end)),
            Some((cur_start, cur_end)) if start <= cur_end => {
                current = Some((cur_start, cur_end.max(end)));
            }
            Some((cur_start, cur_end)) => {
                let seg = checked_duration_ns(cur_start, cur_end)?;
                union_ns = checked_add_ns(union_ns, seg)?;
                current = Some((start, end));
            }
        }
    }
    if let Some((cur_start, cur_end)) = current {
        let seg = checked_duration_ns(cur_start, cur_end)?;
        union_ns = checked_add_ns(union_ns, seg)?;
    }

    checked_sub_ns(parent_dur, union_ns)
}

/// Runs deterministic Kahn's topological sort over `active_nodes` using `adj` and `in_degree`.
fn topological_sort_kahn(
    active_nodes: &BTreeSet<String>,
    adj: &BTreeMap<String, Vec<String>>,
    mut in_degree: BTreeMap<String, usize>,
) -> Result<Vec<String>, OracleError> {
    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut topo_order: Vec<String> = Vec::with_capacity(active_nodes.len());

    while let Some(u) = ready.pop_first() {
        topo_order.push(u.clone());
        for v in &adj[&u] {
            let deg = in_degree.get_mut(v).expect("v exists");
            *deg -= 1;
            if *deg == 0 {
                ready.insert(v.clone());
            }
        }
    }

    if topo_order.len() != active_nodes.len() {
        let cycle_nodes: Vec<String> = in_degree
            .into_iter()
            .filter_map(|(id, deg)| (deg > 0).then_some(id))
            .collect();
        return Err(OracleError::CycleDetected(cycle_nodes));
    }

    Ok(topo_order)
}

/// Computes forward/backward critical-path distances and slack given a valid topological order.
fn run_critical_path_dp(
    topo_order: &[String],
    node_weights: &BTreeMap<String, u64>,
    adj: &BTreeMap<String, Vec<String>>,
    rev: &BTreeMap<String, Vec<String>>,
    outcome_node_id: Option<&str>,
) -> Result<OracleResult, OracleError> {
    let mut earliest_start_ns: BTreeMap<String, u64> = BTreeMap::new();
    let mut earliest_finish_ns: BTreeMap<String, u64> = BTreeMap::new();

    for u in topo_order {
        let es = rev[u]
            .iter()
            .map(|p| earliest_finish_ns[p])
            .max()
            .unwrap_or(0);
        let ef = checked_add_ns(es, node_weights[u]).map_err(OracleError::Arithmetic)?;
        earliest_start_ns.insert(u.clone(), es);
        earliest_finish_ns.insert(u.clone(), ef);
    }

    let critical_path_ns = if let Some(target) = outcome_node_id {
        earliest_finish_ns[target]
    } else {
        earliest_finish_ns.values().copied().max().unwrap_or(0)
    };

    let mut latest_finish_ns: BTreeMap<String, u64> = BTreeMap::new();
    let mut latest_start_ns: BTreeMap<String, u64> = BTreeMap::new();
    let mut slack_ns: BTreeMap<String, u64> = BTreeMap::new();
    let mut critical_nodes: BTreeSet<String> = BTreeSet::new();

    for u in topo_order.iter().rev() {
        let lf = adj[u]
            .iter()
            .map(|v| latest_start_ns[v])
            .min()
            .unwrap_or(critical_path_ns);
        let ls = checked_sub_ns(lf, node_weights[u]).map_err(OracleError::Arithmetic)?;
        let slack = checked_sub_ns(ls, earliest_start_ns[u]).map_err(OracleError::Arithmetic)?;

        latest_finish_ns.insert(u.clone(), lf);
        latest_start_ns.insert(u.clone(), ls);
        slack_ns.insert(u.clone(), slack);
        if slack == 0 {
            critical_nodes.insert(u.clone());
        }
    }

    Ok(OracleResult {
        critical_path_ns,
        earliest_start_ns,
        earliest_finish_ns,
        latest_start_ns,
        latest_finish_ns,
        slack_ns,
        critical_nodes,
    })
}

/// Independent reference topological DP solver for outcome-scoped activity DAGs.
///
/// Supports optional per-node duration overrides for fixed-DAG counterfactual evaluation
/// and optional `outcome_node_id` scoping so non-blocking branches cannot pollute an outcome.
fn solve_critical_path_oracle(
    snapshot: &GraphSnapshot,
    duration_overrides: &BTreeMap<String, u64>,
    outcome_node_id: Option<&str>,
    include_inferred_edges: bool,
) -> Result<OracleResult, OracleError> {
    let mut node_weights: BTreeMap<String, u64> = BTreeMap::new();
    for node in &snapshot.nodes {
        let _ = checked_duration_ns(node.start_utc_ns, node.end_utc_ns)
            .map_err(OracleError::Arithmetic)?;
        let weight = duration_overrides
            .get(&node.id)
            .copied()
            .unwrap_or_else(|| node.exclusive_duration_ns.unwrap_or(node.duration_ns));
        node_weights.insert(node.id.clone(), weight);
    }

    let mut full_adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut full_rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in node_weights.keys() {
        full_adj.insert(id.clone(), Vec::new());
        full_rev.insert(id.clone(), Vec::new());
    }

    for edge in &snapshot.edges {
        if !is_blocking_edge(edge.edge_type, include_inferred_edges) {
            continue;
        }
        if !node_weights.contains_key(&edge.source) {
            return Err(OracleError::UnknownNode(edge.source.clone()));
        }
        if !node_weights.contains_key(&edge.target) {
            return Err(OracleError::UnknownNode(edge.target.clone()));
        }
        full_adj
            .get_mut(&edge.source)
            .expect("source exists")
            .push(edge.target.clone());
        full_rev
            .get_mut(&edge.target)
            .expect("target exists")
            .push(edge.source.clone());
    }

    let active_nodes: BTreeSet<String> = if let Some(target) = outcome_node_id {
        if !node_weights.contains_key(target) {
            return Err(OracleError::UnknownNode(target.to_owned()));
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
        node_weights.keys().cloned().collect()
    };

    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();

    for id in &active_nodes {
        adj.insert(id.clone(), Vec::new());
        rev.insert(id.clone(), Vec::new());
        in_degree.insert(id.clone(), 0);
    }

    for u in &active_nodes {
        for v in &full_adj[u] {
            if active_nodes.contains(v) {
                adj.get_mut(u).expect("u exists").push(v.clone());
                rev.get_mut(v).expect("v exists").push(u.clone());
                *in_degree.get_mut(v).expect("v exists") += 1;
            }
        }
    }

    let topo_order = topological_sort_kahn(&active_nodes, &adj, in_degree)?;
    run_critical_path_dp(&topo_order, &node_weights, &adj, &rev, outcome_node_id)
}

// ============================================================================
// 1. Schema Validation of All Synthetic Fixtures
// ============================================================================

#[test]
fn oracle_all_synthetic_fixtures_schema_validation_and_malformed_rejection() {
    let root = workspace_root();
    let schema_path = root.join("schemas").join("graph-snapshot.v1.schema.json");
    let schema_raw = fs::read_to_string(&schema_path).expect("read graph-snapshot schema");
    let schema_json: Value = serde_json::from_str(&schema_raw).expect("parse schema JSON");
    let validator = jsonschema::validator_for(&schema_json).expect("compile JSON schema");

    let fixtures_dir = root.join("fixtures").join("synthetic");
    let mut entries: Vec<String> = fs::read_dir(&fixtures_dir)
        .expect("read fixtures/synthetic")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| {
            std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    entries.sort();

    assert!(
        entries.len() >= 14,
        "expected at least 14 synthetic fixtures, found {}",
        entries.len()
    );

    for filename in entries {
        let value = load_fixture_value(&filename);
        if filename == "malformed_payload.json" {
            assert!(
                !validator.is_valid(&value),
                "malformed_payload.json MUST fail JSON Schema validation"
            );
            assert!(
                serde_json::from_value::<GraphSnapshot>(value).is_err(),
                "malformed_payload.json MUST fail Rust GraphSnapshot deserialization"
            );
        } else {
            assert!(
                validator.is_valid(&value),
                "synthetic fixture {filename} failed graph-snapshot.v1.schema.json validation"
            );
            let snapshot: GraphSnapshot = serde_json::from_value(value)
                .unwrap_or_else(|err| panic!("failed deserializing {filename}: {err}"));
            assert_eq!(snapshot.schema_version, SCHEMA_VERSION_V1);
        }
    }
}

// ============================================================================
// 2. Worked Example & Fixed-DAG Counterfactual Oracle
// ============================================================================

#[test]
fn oracle_worked_example_critical_path_slack_and_counterfactuals() {
    let snapshot = load_fixture_snapshot("worked_example.json");
    assert_eq!(snapshot.completeness, CompletenessStatus::Complete);
    assert_eq!(snapshot.clock_quality, ClockQuality::MonotonicLocal);
    assert_eq!(snapshot.warnings.len(), 0);

    // Observed wall duration from earliest start to latest end = 100ms.
    let min_start = snapshot
        .nodes
        .iter()
        .map(|n| n.start_utc_ns)
        .min()
        .expect("min start");
    let max_end = snapshot
        .nodes
        .iter()
        .map(|n| n.end_utc_ns)
        .max()
        .expect("max end");
    let observed_wall_ns = checked_duration_ns(min_start, max_end).expect("wall duration");
    assert_eq!(observed_wall_ns, 100_000_000);

    // Baseline critical path & slack.
    let baseline = solve_critical_path_oracle(&snapshot, &BTreeMap::new(), None, false)
        .expect("baseline oracle");
    assert_eq!(baseline.critical_path_ns, 100_000_000);
    assert_eq!(baseline.slack_ns["root_setup"], 0);
    assert_eq!(baseline.slack_ns["branch_a"], 0);
    assert_eq!(baseline.slack_ns["branch_b"], 30_000_000);
    assert_eq!(baseline.slack_ns["root_join_final"], 0);
    assert_eq!(
        baseline.critical_nodes,
        BTreeSet::from([
            "root_setup".to_owned(),
            "branch_a".to_owned(),
            "root_join_final".to_owned(),
        ])
    );

    // Counterfactual 1: optimizing B to 10ms alone saves 0ns (CP stays 100ms).
    let mut cf_b = BTreeMap::new();
    cf_b.insert("branch_b".to_owned(), 10_000_000);
    let res_b =
        solve_critical_path_oracle(&snapshot, &cf_b, None, false).expect("counterfactual B");
    assert_eq!(res_b.critical_path_ns, 100_000_000);
    assert_eq!(baseline.critical_path_ns - res_b.critical_path_ns, 0);
    assert_eq!(res_b.slack_ns["branch_a"], 0);
    assert_eq!(res_b.slack_ns["branch_b"], 60_000_000);

    // Counterfactual 2: optimizing A to 30ms yields 70ms and B becomes the new bottleneck!
    let mut cf_a = BTreeMap::new();
    cf_a.insert("branch_a".to_owned(), 30_000_000);
    let res_a =
        solve_critical_path_oracle(&snapshot, &cf_a, None, false).expect("counterfactual A");
    assert_eq!(res_a.critical_path_ns, 70_000_000);
    assert_eq!(
        baseline.critical_path_ns - res_a.critical_path_ns,
        30_000_000
    );
    assert_eq!(res_a.slack_ns["branch_b"], 0);
    assert_eq!(res_a.slack_ns["branch_a"], 10_000_000);
    assert_eq!(
        res_a.critical_nodes,
        BTreeSet::from([
            "root_setup".to_owned(),
            "branch_b".to_owned(),
            "root_join_final".to_owned(),
        ])
    );

    // Input-order invariance: reversing nodes and edges yields identical oracle results.
    let mut reversed = snapshot.clone();
    reversed.nodes.reverse();
    reversed.edges.reverse();
    let reversed_res = solve_critical_path_oracle(&reversed, &BTreeMap::new(), None, false)
        .expect("reversed oracle");
    assert_eq!(baseline, reversed_res);
}

// ============================================================================
// 3. Topology Fixtures: Sequential, Nested, Fan-out/Join, Async, Retries
// ============================================================================

#[test]
fn oracle_sequential_all_nodes_critical_zero_slack() {
    let snapshot = load_fixture_snapshot("sequential.json");
    let res = solve_critical_path_oracle(&snapshot, &BTreeMap::new(), None, false)
        .expect("sequential oracle");

    // 15ms + 25ms + 10ms = 50ms.
    assert_eq!(res.critical_path_ns, 50_000_000);
    for node in &snapshot.nodes {
        assert_eq!(
            res.slack_ns[&node.id], 0,
            "node {} must have 0 slack",
            node.id
        );
    }
    assert_eq!(res.critical_nodes.len(), 3);
}

#[test]
fn oracle_nested_does_not_double_count_parent_and_child() {
    let snapshot = load_fixture_snapshot("nested.json");
    let parent = snapshot
        .nodes
        .iter()
        .find(|n| n.id == "parent_op")
        .expect("parent_op");
    let child = snapshot
        .nodes
        .iter()
        .find(|n| n.id == "child_op")
        .expect("child_op");

    assert_eq!(parent.duration_ns, 100_000_000);
    assert_eq!(child.duration_ns, 70_000_000);

    // Independently compute parent exclusive duration by subtracting contained child interval.
    let computed_parent_exclusive =
        compute_exclusive_duration_ns(parent, &[child]).expect("exclusive duration");
    assert_eq!(computed_parent_exclusive, 30_000_000);
    assert_eq!(
        parent.exclusive_duration_ns,
        Some(computed_parent_exclusive)
    );

    // Total exclusive attribution across nested spans equals parent wall duration (100ms),
    // NOT parent inclusive + child inclusive (170ms).
    let total_exclusive = checked_add_ns(
        computed_parent_exclusive,
        child.exclusive_duration_ns.unwrap_or(child.duration_ns),
    )
    .expect("total exclusive");
    assert_eq!(total_exclusive, parent.duration_ns);
    assert_ne!(total_exclusive, parent.duration_ns + child.duration_ns);

    // `ParentOf` alone does not create a blocking follows_from edge that sums inclusive durations.
    let res = solve_critical_path_oracle(&snapshot, &BTreeMap::new(), None, false)
        .expect("nested oracle");
    assert!(
        res.critical_path_ns <= parent.duration_ns,
        "critical path {} must never exceed parent wall duration {}",
        res.critical_path_ns,
        parent.duration_ns
    );
}

#[test]
fn oracle_fanout_join_follows_slowest_branch_with_exact_slack() {
    let snapshot = load_fixture_snapshot("fanout_join.json");
    let res = solve_critical_path_oracle(&snapshot, &BTreeMap::new(), None, false)
        .expect("fanout_join oracle");

    // dispatch (5ms) + worker_2 (55ms) + aggregate (10ms) = 70ms.
    assert_eq!(res.critical_path_ns, 70_000_000);
    assert_eq!(res.slack_ns["dispatch"], 0);
    assert_eq!(res.slack_ns["worker_2"], 0);
    assert_eq!(res.slack_ns["aggregate"], 0);
    assert_eq!(res.slack_ns["worker_1"], 25_000_000);
    assert_eq!(res.slack_ns["worker_3"], 35_000_000);
}

#[test]
fn oracle_async_nonblocking_does_not_block_outcome_critical_path() {
    let snapshot = load_fixture_snapshot("async_nonblocking.json");

    // Outcome is `response_send`. The 80ms fire-and-forget `audit_worker` connected via
    // `EdgeType::Message` MUST NOT block `response_send` (30ms + 10ms = 40ms).
    let outcome_res =
        solve_critical_path_oracle(&snapshot, &BTreeMap::new(), Some("response_send"), false)
            .expect("async outcome oracle");

    assert_eq!(outcome_res.critical_path_ns, 40_000_000);
    assert_eq!(outcome_res.slack_ns["request_handler"], 0);
    assert_eq!(outcome_res.slack_ns["response_send"], 0);
    assert!(
        !outcome_res.slack_ns.contains_key("audit_worker"),
        "non-blocking fire-and-forget audit_worker must not be in response_send outcome DAG"
    );
}

#[test]
fn oracle_retries_preserves_failed_attempt_and_backoff_on_critical_path() {
    let snapshot = load_fixture_snapshot("retries.json");
    let res = solve_critical_path_oracle(&snapshot, &BTreeMap::new(), None, false)
        .expect("retries oracle");

    // attempt_1 (25ms) + backoff_wait (15ms) + attempt_2 (20ms) = 60ms.
    assert_eq!(res.critical_path_ns, 60_000_000);
    assert_eq!(res.slack_ns["attempt_1"], 0);
    assert_eq!(res.slack_ns["backoff_wait"], 0);
    assert_eq!(res.slack_ns["attempt_2"], 0);
}

// ============================================================================
// 4. Degraded / Anomaly Fixtures & Cycle Rejection
// ============================================================================

#[test]
fn oracle_degraded_and_anomaly_fixtures_explicitly_flag_conditions() {
    // Unknown gap
    let gap = load_fixture_snapshot("unknown_gap.json");
    assert_eq!(gap.completeness, CompletenessStatus::IncompleteUnknownGap);
    assert!(gap.warnings.iter().any(|w| w.code == "UNKNOWN_TIME_GAP"));
    assert!(gap
        .edges
        .iter()
        .any(|e| e.edge_type == EdgeType::Inferred && e.confidence == ConfidenceClass::Low));
    let gap_res = solve_critical_path_oracle(&gap, &BTreeMap::new(), None, true)
        .expect("unknown gap lower bound");
    let gap_wall = checked_duration_ns(
        gap.nodes.iter().map(|n| n.start_utc_ns).min().unwrap(),
        gap.nodes.iter().map(|n| n.end_utc_ns).max().unwrap(),
    )
    .unwrap();
    // Observed wall duration (80ms) strictly exceeds explained activity lower bound (30ms).
    assert_eq!(gap_res.critical_path_ns, 30_000_000);
    assert_eq!(gap_wall, 80_000_000);
    assert_eq!(gap_wall - gap_res.critical_path_ns, 50_000_000);

    // Missing parent
    let missing = load_fixture_snapshot("missing_parent.json");
    assert_eq!(
        missing.completeness,
        CompletenessStatus::PartialMissingSpans
    );
    assert!(missing.warnings.iter().any(
        |w| w.code == "MISSING_PARENT_SPAN" && w.node_ids.contains(&"orphan_child".to_owned())
    ));

    // Clock skew
    let skew = load_fixture_snapshot("clock_skew.json");
    assert_eq!(
        skew.clock_quality,
        ClockQuality::UnsynchronizedSkewSuspected
    );
    assert!(skew
        .warnings
        .iter()
        .any(|w| w.code == "CLOCK_SKEW_DETECTED"));
    let frontend = skew.nodes.iter().find(|n| n.id == "frontend").unwrap();
    let backend = skew.nodes.iter().find(|n| n.id == "backend").unwrap();
    assert!(
        backend.start_utc_ns < frontend.start_utc_ns,
        "raw skewed timestamps must be preserved without silent mutation"
    );

    // Duplicate spans
    let dup = load_fixture_snapshot("duplicate_spans.json");
    assert!(dup.warnings.iter().any(|w| w.code == "DUPLICATE_SPAN_ID"));
    let unique_span_ids: BTreeSet<&str> = dup.nodes.iter().map(|n| n.span_id.as_str()).collect();
    assert!(
        unique_span_ids.len() < dup.nodes.len(),
        "duplicate_spans fixture must contain colliding span_id values"
    );

    // Multiple roots
    let multi = load_fixture_snapshot("multiple_roots.json");
    assert!(multi.warnings.iter().any(|w| w.code == "MULTIPLE_ROOTS"));
    let targets: BTreeSet<&str> = multi.edges.iter().map(|e| e.target.as_str()).collect();
    let root_count = multi
        .nodes
        .iter()
        .filter(|n| !targets.contains(n.id.as_str()))
        .count();
    assert!(
        root_count >= 2,
        "multiple_roots fixture must have >= 2 root nodes"
    );

    // Sampled trace
    let sampled = load_fixture_snapshot("sampled_trace.json");
    assert_eq!(sampled.completeness, CompletenessStatus::Sampled);
    assert_ne!(sampled.sampling_policy, "always_on");
    assert!(sampled
        .warnings
        .iter()
        .any(|w| w.code == "SAMPLED_TRACE_BIAS"));
}

#[test]
fn oracle_cycle_fixture_is_detected_and_rejected() {
    let cycle = load_fixture_snapshot("cycle_rejected.json");
    assert!(cycle.warnings.iter().any(|w| w.code == "CYCLE_DETECTED"));

    let result = solve_critical_path_oracle(&cycle, &BTreeMap::new(), None, false);
    assert!(
        matches!(result, Err(OracleError::CycleDetected(ref nodes)) if nodes.len() == 2),
        "outcome DAG solver MUST detect and reject cyclic graphs, got {result:?}"
    );
}

// ============================================================================
// 5. Security, Privacy, Hashing, Arithmetic, Governance & Zero-AI Checks
// ============================================================================

#[test]
fn oracle_security_redaction_strips_all_sensitive_keys_even_if_allowlisted() {
    let sensitive_samples = [
        ("authorization", "Bearer tok_live_123"),
        ("Authorization", "Basic dXNlcjpwYXNz"),
        ("http.request.header.cookie", "session=abc"),
        ("db.password", "super-secret"),
        ("oauth.access_token", "ya29.secret"),
        ("api_secret_key", "sk_live_999"),
        ("db.connection_string", "Server=db;Password=pw;"),
        ("enduser.user_id", "user-42"),
        ("http.request.body", "{\"ssn\":\"123-45-6789\"}"),
        ("messaging.payload", "raw-customer-data"),
    ];

    let mut attrs = BTreeMap::new();
    attrs.insert(
        "systemcircuit.operation.id".to_owned(),
        "order.create".to_owned(),
    );
    let mut permissive_allowlist: Vec<&str> = DEFAULT_ATTRIBUTE_ALLOWLIST.to_vec();

    for (key, val) in sensitive_samples {
        assert!(
            is_sensitive_key(key),
            "expected '{key}' to be classified as sensitive"
        );
        attrs.insert(key.to_owned(), val.to_owned());
        permissive_allowlist.push(key);
    }

    let sanitized = sanitize_attributes(&attrs, &permissive_allowlist);
    assert_eq!(sanitized.len(), 1);
    assert_eq!(
        sanitized
            .get("systemcircuit.operation.id")
            .map(String::as_str),
        Some("order.create")
    );
}

#[test]
fn oracle_experiment_manifest_defaults_and_rejects_unapproved_execution() {
    let manifest_json = json!({
        "schema_version": SCHEMA_VERSION_V1,
        "experiment_id": "exp-oracle-001",
        "target": "synthetic-order-rust",
        "action": "ab_benchmark_compare",
        "limits": {
            "max_duration_secs": 60,
            "max_cpu_millicores": 1000,
            "max_memory_bytes": 268_435_456_u64,
            "max_error_rate_bps": 50
        },
        "expires_at_utc": "2026-12-31T23:59:59Z",
        "rollback_plan": "git checkout main",
        "owner": "qa-engineer",
        "environment": "local-sandbox",
        "hypothesis": "Validate deny-by-default manifest enforcement",
        "provenance": "EXPERIMENTAL",
        "artifact_hashes": {}
    });

    let manifest: ExperimentManifest =
        serde_json::from_value(manifest_json).expect("deserialize default manifest");
    assert!(!manifest.approved, "approved MUST default to false");
    assert!(
        !manifest.limits.allow_external_writes,
        "allow_external_writes MUST default to false"
    );
    assert!(matches!(
        manifest.validate_for_execution(&["local-sandbox"]),
        Err(ContractError::PermissionDenied(_))
    ));
}

#[test]
fn oracle_deterministic_hashing_and_checked_arithmetic() {
    let snapshot = load_fixture_snapshot("worked_example.json");
    let bytes_1 = canonical_json_bytes(&snapshot).expect("canonical bytes 1");
    let bytes_2 = canonical_json_bytes(&snapshot).expect("canonical bytes 2");
    assert_eq!(bytes_1, bytes_2);

    let hash_1 = ArtifactHash::from_canonical_json(&snapshot).expect("hash 1");
    let hash_2 = ArtifactHash::from_canonical_json(&snapshot).expect("hash 2");
    assert_eq!(hash_1, hash_2);
    assert_eq!(hash_1.validate(), Ok(()));

    // Checked arithmetic boundaries.
    assert!(matches!(
        checked_duration_ns(100, 99),
        Err(ContractError::Validation(_))
    ));
    assert!(matches!(
        checked_duration_ns(i64::MIN, i64::MAX),
        Err(ContractError::ArithmeticOverflow(_))
    ));
    assert!(matches!(
        checked_add_ns(u64::MAX, 1),
        Err(ContractError::ArithmeticOverflow(_))
    ));
    assert!(matches!(
        checked_sub_ns(0, 1),
        Err(ContractError::ArithmeticOverflow(_))
    ));
}

#[test]
fn oracle_zero_ai_dependencies_in_cargo_lock_and_runs_gitignored() {
    let root = workspace_root();

    // 1. Parse all package names from Cargo.lock and assert zero AI/LLM/neural runtime crates.
    let lock_path = root.join("Cargo.lock");
    let lock_text = fs::read_to_string(&lock_path).expect("read Cargo.lock");
    let locked_packages: Vec<String> = lock_text
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("name = \"")
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_ascii_lowercase)
        })
        .collect();

    assert!(
        !locked_packages.is_empty(),
        "Cargo.lock must contain resolved packages"
    );

    let forbidden_exact = [
        "openai",
        "async-openai",
        "anthropic",
        "ort",
        "candle",
        "candle-core",
        "candle-nn",
        "candle-transformers",
        "tch",
        "llm",
        "ollama-rs",
        "rig-core",
        "langchain-rust",
        "mistralrs",
        "onnxruntime",
    ];
    let forbidden_prefixes = [
        "openai-",
        "anthropic-",
        "ort-",
        "candle-",
        "tch-",
        "llm-",
        "llama-",
        "mistralrs-",
    ];

    for pkg in &locked_packages {
        assert!(
            !forbidden_exact.contains(&pkg.as_str())
                && !forbidden_prefixes.iter().any(|pfx| pkg.starts_with(pfx)),
            "forbidden AI/LLM/neural runtime crate detected in Cargo.lock: {pkg}"
        );
    }

    // 2. Verify `.gitignore` ignores `/runs/` so private evidence is not committed.
    let gitignore_path = root.join(".gitignore");
    let gitignore = fs::read_to_string(&gitignore_path).expect("read .gitignore");
    assert!(
        gitignore
            .lines()
            .any(|line| matches!(line.trim(), "/runs/" | "runs/" | "/runs")),
        ".gitignore MUST ignore /runs/ to protect private migration evidence"
    );
}
