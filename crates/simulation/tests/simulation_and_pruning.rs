//! Fixed-DAG counterfactual simulation and display-only graph pruning tests (M4 / B14).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use systemcircuit_analysis::{critical_path, PathResult};
use systemcircuit_contracts::{
    canonical_json_bytes, CompletenessStatus, ContractError, EvidenceClass, GraphSnapshot,
    NodeDurationOverride, SimulationRequest, SCHEMA_VERSION_V1,
};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::{normalize_with_policy, IngestPolicy};
use systemcircuit_simulation::{
    build_simulation_evidence, delta_ns, prune_for_display, simulate, PrunedGraphView,
    SIMULATION_ALGORITHM_VERSION, WARNING_SIMULATION_CLOCK_SKEW,
    WARNING_SIMULATION_CRITICAL_PATH_TIE, WARNING_SIMULATION_INCOMPLETE_GRAPH,
    WARNING_SIMULATION_PATH_SWITCHED, WARNING_SIMULATION_ZERO_SAVINGS,
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_synthetic_snapshot(name: &str) -> GraphSnapshot {
    let path = workspace_root().join("fixtures/synthetic").join(name);
    let bytes = fs::read(&path).expect("read synthetic fixture");
    serde_json::from_slice(&bytes).expect("parse GraphSnapshot fixture")
}

fn load_otlp_snapshot(rel_path: &str, run_id: &str, rev: &str, workload: &str) -> GraphSnapshot {
    let bytes = fs::read(workspace_root().join(rel_path)).expect("read OTLP fixture");
    let policy = IngestPolicy {
        run_id: run_id.to_owned(),
        source_revision: rev.to_owned(),
        workload_id: workload.to_owned(),
        ..IngestPolicy::default()
    };
    let normalized = normalize_with_policy(&bytes, &policy).expect("normalize OTLP");
    let graph_policy = GraphPolicy::from_run(&normalized);
    let mut built = build_run_graphs(&normalized, &graph_policy).expect("build graphs");
    assert!(
        !built.is_empty(),
        "expected at least one trace in {rel_path}"
    );
    built.remove(0).snapshot
}

fn make_request(
    snapshot: &GraphSnapshot,
    request_id: &str,
    overrides: Vec<(&str, u64)>,
) -> SimulationRequest {
    SimulationRequest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        request_id: request_id.to_owned(),
        run_id: snapshot.run_id.clone(),
        trace_id: snapshot.trace_id.clone(),
        outcome_id: None,
        overrides: overrides
            .into_iter()
            .map(|(node_id, target_duration_ns)| NodeDurationOverride {
                node_id: node_id.to_owned(),
                target_duration_ns,
            })
            .collect(),
    }
}

/// Deterministic xorshift64 PRNG for seeded property tests (zero external RNG dependencies).
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }
}

#[test]
fn worked_example_branch_b_reduction_saves_zero() {
    let snapshot = load_synthetic_snapshot("worked_example.json");
    let request = make_request(
        &snapshot,
        "sim-worked-b-10ms",
        vec![("branch_b", 10_000_000)],
    );

    let result = simulate(&snapshot, &request).expect("simulate branch_b -> 10ms");

    assert_eq!(result.provenance, EvidenceClass::Simulated);
    assert_eq!(result.completeness, CompletenessStatus::Complete);
    assert_eq!(result.baseline_critical_path_ns, 100_000_000);
    assert_eq!(result.simulated_critical_path_ns, 100_000_000);
    assert_eq!(result.predicted_savings_ns, 0);
    assert_eq!(delta_ns(&result).expect("delta"), 0);
    assert!(!result.path_switched);
    assert_eq!(
        result.baseline_critical_nodes,
        vec!["root_setup", "branch_a", "root_join_final"]
    );
    assert_eq!(
        result.simulated_critical_nodes,
        vec!["root_setup", "branch_a", "root_join_final"]
    );
    assert!(result
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_ZERO_SAVINGS));
    assert!(
        !result.assumptions.is_empty(),
        "assumptions must be present"
    );
    assert!(result
        .assumptions
        .iter()
        .any(|a| a.contains(SIMULATION_ALGORITHM_VERSION)));
    assert!(result.artifact_hashes.contains_key("source_snapshot"));
    assert!(result.artifact_hashes.contains_key("simulation_request"));
    assert!(result.artifact_hashes.contains_key("simulated_snapshot"));
}

#[test]
fn worked_example_branch_a_reduction_switches_bottleneck_to_branch_b() {
    let snapshot = load_synthetic_snapshot("worked_example.json");
    let request = make_request(
        &snapshot,
        "sim-worked-a-30ms",
        vec![("branch_a", 30_000_000)],
    );

    let result = simulate(&snapshot, &request).expect("simulate branch_a -> 30ms");

    assert_eq!(result.provenance, EvidenceClass::Simulated);
    assert_eq!(result.baseline_critical_path_ns, 100_000_000);
    assert_eq!(result.simulated_critical_path_ns, 70_000_000);
    assert_eq!(result.predicted_savings_ns, 30_000_000);
    assert_eq!(delta_ns(&result).expect("delta"), -30_000_000);
    assert!(result.path_switched);
    assert_eq!(
        result.baseline_critical_nodes,
        vec!["root_setup", "branch_a", "root_join_final"]
    );
    assert_eq!(
        result.simulated_critical_nodes,
        vec!["root_setup", "branch_b", "root_join_final"]
    );
    assert!(result
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_PATH_SWITCHED));

    let evidence = build_simulation_evidence(&snapshot, &result).expect("simulation evidence");
    assert_eq!(evidence.evidence_class, EvidenceClass::Simulated);
    assert_eq!(evidence.algorithm_version, SIMULATION_ALGORITHM_VERSION);
    assert_eq!(evidence.source_hash.value.len(), 64);
}

#[test]
fn worked_example_tie_and_regression_are_reported_accurately() {
    let snapshot = load_synthetic_snapshot("worked_example.json");

    // Reducing branch_a to 40ms ties branch_b (40ms): simulated_cp = 70ms with tie warning.
    let tie_request = make_request(&snapshot, "sim-worked-tie", vec![("branch_a", 40_000_000)]);
    let tie_result = simulate(&snapshot, &tie_request).expect("simulate tie");
    assert_eq!(tie_result.simulated_critical_path_ns, 70_000_000);
    assert_eq!(delta_ns(&tie_result).expect("delta"), -30_000_000);
    assert!(tie_result
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_CRITICAL_PATH_TIE));

    // Increasing branch_b to 90ms causes a 20ms regression and switches the critical path.
    let regression_request = make_request(
        &snapshot,
        "sim-worked-regression",
        vec![("branch_b", 90_000_000)],
    );
    let regression_result = simulate(&snapshot, &regression_request).expect("simulate regression");
    assert_eq!(regression_result.baseline_critical_path_ns, 100_000_000);
    assert_eq!(regression_result.simulated_critical_path_ns, 120_000_000);
    assert_eq!(regression_result.predicted_savings_ns, -20_000_000);
    assert_eq!(delta_ns(&regression_result).expect("delta"), 20_000_000);
    assert!(regression_result.path_switched);
}

#[test]
fn rejects_unknown_node_empty_overrides_duplicate_override_unsupported_schema_and_cycle() {
    let snapshot = load_synthetic_snapshot("worked_example.json");

    // Unknown node ID -> Validation error.
    let unknown_req = make_request(
        &snapshot,
        "sim-unknown-node",
        vec![("nonexistent_node", 1_000_000)],
    );
    assert!(matches!(
        simulate(&snapshot, &unknown_req),
        Err(ContractError::Validation(_))
    ));

    // Empty overrides -> Validation error.
    let empty_req = make_request(&snapshot, "sim-empty", vec![]);
    assert!(matches!(
        simulate(&snapshot, &empty_req),
        Err(ContractError::Validation(_))
    ));

    // Duplicate override for same node -> Validation error.
    let dup_req = make_request(
        &snapshot,
        "sim-dup",
        vec![("branch_a", 20_000_000), ("branch_a", 10_000_000)],
    );
    assert!(matches!(
        simulate(&snapshot, &dup_req),
        Err(ContractError::Validation(_))
    ));

    // Unsupported schema version -> Unsupported error.
    let mut bad_schema_req = make_request(&snapshot, "sim-bad-schema", vec![("branch_a", 10)]);
    bad_schema_req.schema_version = "2.0.0".to_owned();
    assert!(matches!(
        simulate(&snapshot, &bad_schema_req),
        Err(ContractError::Unsupported(_))
    ));

    // Cyclic graph -> Validation error.
    let cyclic = load_synthetic_snapshot("cycle_rejected.json");
    let cyclic_req = make_request(&cyclic, "sim-cycle", vec![("node_a", 5_000_000)]);
    assert!(matches!(
        simulate(&cyclic, &cyclic_req),
        Err(ContractError::Validation(_))
    ));
}

#[test]
fn emits_uncertainty_warnings_for_incomplete_and_clock_skew_graphs() {
    let unknown_gap = load_synthetic_snapshot("unknown_gap.json");
    let gap_request = make_request(
        &unknown_gap,
        "sim-gap",
        vec![("downstream_call", 5_000_000)],
    );
    let gap_result = simulate(&unknown_gap, &gap_request).expect("simulate incomplete graph");
    assert_eq!(gap_result.provenance, EvidenceClass::Simulated);
    assert_eq!(
        gap_result.completeness,
        CompletenessStatus::IncompleteUnknownGap
    );
    assert!(gap_result
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_INCOMPLETE_GRAPH));

    let skew = load_synthetic_snapshot("clock_skew.json");
    let skew_request = make_request(&skew, "sim-skew", vec![("backend", 10_000_000)]);
    let skew_result = simulate(&skew, &skew_request).expect("simulate skewed graph");
    assert_eq!(skew_result.provenance, EvidenceClass::Simulated);
    assert!(skew_result
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_CLOCK_SKEW));
}

#[test]
fn simulation_is_byte_deterministic() {
    let snapshot = load_synthetic_snapshot("fanout_join.json");
    let request = make_request(
        &snapshot,
        "sim-determinism",
        vec![("worker_2", 15_000_000), ("aggregate", 5_000_000)],
    );

    let r1 = simulate(&snapshot, &request).expect("first simulation");
    let r2 = simulate(&snapshot, &request).expect("second simulation");

    assert_eq!(r1, r2);
    assert_eq!(
        canonical_json_bytes(&r1).expect("json 1"),
        canonical_json_bytes(&r2).expect("json 2")
    );
}

#[test]
fn property_monotonicity_duration_decreases_never_increase_critical_path() {
    let fixtures = ["worked_example.json", "fanout_join.json"];
    let mut rng = XorShift64::new(0x5157_E3C1_0000_B140);

    for fixture_name in fixtures {
        let snapshot = load_synthetic_snapshot(fixture_name);
        let node_count = snapshot.nodes.len();

        for trial in 0..40_u64 {
            // Pick 1..=node_count distinct nodes and strictly decrease (or keep equal) their durations.
            let num_overrides = usize::try_from((rng.next_u64() % (node_count as u64)) + 1)
                .expect("override count");
            let mut chosen = BTreeSet::new();
            let mut overrides = Vec::with_capacity(num_overrides);

            while overrides.len() < num_overrides {
                let idx = usize::try_from(rng.next_u64() % (node_count as u64)).expect("index");
                if chosen.insert(idx) {
                    let node = &snapshot.nodes[idx];
                    let orig_excl = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
                    let new_excl = if orig_excl == 0 {
                        0
                    } else {
                        rng.next_u64() % (orig_excl + 1)
                    };
                    overrides.push(NodeDurationOverride {
                        node_id: node.id.clone(),
                        target_duration_ns: new_excl,
                    });
                }
            }

            let request = SimulationRequest {
                schema_version: SCHEMA_VERSION_V1.to_owned(),
                request_id: format!("mono-{fixture_name}-{trial}"),
                run_id: snapshot.run_id.clone(),
                trace_id: snapshot.trace_id.clone(),
                outcome_id: None,
                overrides,
            };

            let result = simulate(&snapshot, &request).expect("monotonicity simulation");
            assert_eq!(result.provenance, EvidenceClass::Simulated);
            assert!(
                result.simulated_critical_path_ns <= result.baseline_critical_path_ns,
                "monotonicity violated on {fixture_name} trial {trial}: baseline={}, simulated={}",
                result.baseline_critical_path_ns,
                result.simulated_critical_path_ns
            );
            assert!(result.predicted_savings_ns >= 0);
            assert!(delta_ns(&result).expect("delta") <= 0);
        }
    }
}

fn assert_pruning_invariants(snapshot: &GraphSnapshot, path: &PathResult, view: &PrunedGraphView) {
    // 1. Exact exclusive weight conservation.
    assert_eq!(
        view.retained_plus_collapsed_exclusive_ns, view.original_total_exclusive_ns,
        "exclusive duration conservation violated for trace {}",
        snapshot.trace_id
    );
    assert_eq!(
        view.original_critical_path_ns,
        path.critical_path_duration_ns
    );

    // 2. Disjoint exact partition of all snapshot nodes.
    let retained: BTreeSet<&str> = view.retained_node_ids.iter().map(String::as_str).collect();
    let mut seen: BTreeSet<&str> = retained.clone();
    for group in &view.collapsed_groups {
        assert!(
            !group.member_node_ids.is_empty(),
            "collapsed group must contain at least one member"
        );
        for member in &group.member_node_ids {
            assert!(
                seen.insert(member.as_str()),
                "node '{member}' appeared in both retained and collapsed or in multiple collapsed groups"
            );
        }
    }
    let all_nodes: BTreeSet<&str> = snapshot.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(
        seen, all_nodes,
        "pruned view must partition all snapshot nodes"
    );

    // 3. All root nodes (in-degree 0) MUST be retained.
    let mut has_incoming: BTreeSet<&str> = BTreeSet::new();
    for edge in &snapshot.edges {
        if all_nodes.contains(edge.source.as_str()) && all_nodes.contains(edge.target.as_str()) {
            has_incoming.insert(edge.target.as_str());
        }
    }
    for node_id in &all_nodes {
        if !has_incoming.contains(node_id) {
            assert!(
                retained.contains(node_id),
                "root node '{node_id}' was pruned on trace {}",
                snapshot.trace_id
            );
        }
    }

    // 4. All critical-path nodes MUST be retained.
    for cp_node in &path.critical_path_node_ids {
        assert!(
            retained.contains(cp_node.as_str()),
            "critical-path node '{cp_node}' was pruned on trace {}",
            snapshot.trace_id
        );
    }

    // 5. All warning-referenced nodes MUST be retained.
    for warning in snapshot.warnings.iter().chain(path.warnings.iter()) {
        for warn_node in &warning.node_ids {
            if all_nodes.contains(warn_node.as_str()) {
                assert!(
                    retained.contains(warn_node.as_str()),
                    "warning-referenced node '{warn_node}' was pruned on trace {}",
                    snapshot.trace_id
                );
            }
        }
    }

    // 6. Re-running critical_path on the original snapshot produces an identical PathResult.
    let rerun = critical_path(snapshot, path.outcome_node_id.as_deref()).expect("rerun cp");
    assert_eq!(&rerun, path);
}

#[test]
fn pruning_preserves_invariants_across_synthetic_and_real_otlp_graphs() {
    let snapshots = vec![
        load_synthetic_snapshot("worked_example.json"),
        load_synthetic_snapshot("fanout_join.json"),
        load_synthetic_snapshot("unknown_gap.json"),
        load_otlp_snapshot(
            "fixtures/migration/traces/csharp-order-gold.otlp.json",
            "run-csharp-gold",
            "csharp-rev-1",
            "order-checkout-v1",
        ),
        load_otlp_snapshot(
            "fixtures/migration/traces/rust-order-gold.otlp.json",
            "run-rust-gold",
            "rust-rev-1",
            "order-checkout-v1",
        ),
    ];

    for snapshot in &snapshots {
        let path = critical_path(snapshot, None).expect("compute critical path");
        for min_share_bps in [0_u32, 1_000, 2_500, 5_000, 10_000] {
            let view =
                prune_for_display(snapshot, &path, min_share_bps).expect("prune for display");
            assert_pruning_invariants(snapshot, &path, &view);
        }
    }
}

#[test]
fn pruning_collapses_low_impact_noncritical_nodes_and_validates_threshold() {
    let fanout = load_synthetic_snapshot("fanout_join.json");
    let path = critical_path(&fanout, None).expect("fanout critical path");

    // In fanout_join.json: dispatch(5) -> worker_2(55) -> aggregate(10) is critical (70ms).
    // worker_1(30ms) and worker_3(20ms) are non-critical; total exclusive = 120ms.
    // At min_share_bps = 5_000 (50%), worker_1 (25%) and worker_3 (16.6%) must collapse into a single
    // service group ("pruned:search-shard") with omitted_exclusive_ns = 50_000_000.
    let view = prune_for_display(&fanout, &path, 5_000).expect("prune fanout");
    assert_pruning_invariants(&fanout, &path, &view);
    assert_eq!(
        view.retained_node_ids,
        vec!["aggregate", "dispatch", "worker_2"]
    );
    assert_eq!(view.collapsed_groups.len(), 1);
    let group = &view.collapsed_groups[0];
    assert_eq!(group.aggregate_id, "pruned:search-shard");
    assert_eq!(group.member_node_ids, vec!["worker_1", "worker_3"]);
    assert_eq!(group.omitted_exclusive_ns, 50_000_000);
    assert_eq!(view.original_total_exclusive_ns, 120_000_000);
    assert_eq!(view.retained_plus_collapsed_exclusive_ns, 120_000_000);

    // Invalid threshold > 10_000 bps -> Validation error.
    assert!(matches!(
        prune_for_display(&fanout, &path, 10_001),
        Err(ContractError::Validation(_))
    ));
}
