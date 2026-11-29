//! Cross-language canonical mapping, regression comparison, outcome stratification, and
//! JSON Schema validation tests (M3 / B12).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use systemcircuit_analysis::{
    compare, compare_runs, parse_operation_mappings, ALGORITHM_VERSION,
    WARNING_CANDIDATE_ERROR_RATE_INCREASED, WARNING_COMPARISON_CLOCK_SKEW,
    WARNING_COMPARISON_INCOMPLETE_DATA, WARNING_OPERATION_REMOVED,
    WARNING_OUTCOME_STRATIFICATION_ERRORS, WARNING_UNMATCHED_BASELINE_OPERATION,
    WARNING_UNMATCHED_CANDIDATE_OPERATION,
};
use systemcircuit_contracts::{
    canonical_json_bytes, ClockQuality, ComparisonNodeStatus, ComparisonReport, CompletenessStatus,
    ConfidenceClass, EdgeType, EvidenceClass, GraphEdge, GraphNode, GraphSnapshot, NodeStatus,
    OperationMapping, SCHEMA_VERSION_V1,
};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::{normalize_with_policy, IngestPolicy};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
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

fn assert_valid_comparison_schema(report: &ComparisonReport) {
    let schema_path = workspace_root().join("schemas/comparison-report.v1.schema.json");
    let schema_json: serde_json::Value =
        serde_json::from_slice(&fs::read(schema_path).expect("read comparison schema"))
            .expect("parse comparison schema");
    let validator = jsonschema::validator_for(&schema_json).expect("compile comparison schema");

    let instance = serde_json::to_value(report).expect("serialize ComparisonReport to Value");
    let errors: Vec<String> = validator
        .iter_errors(&instance)
        .map(|err| err.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "ComparisonReport failed comparison-report.v1.schema.json validation:\n{}",
        errors.join("\n")
    );
}

#[allow(clippy::too_many_arguments)]
fn make_node(
    id: &str,
    canonical_op: Option<&str>,
    start_ns: i64,
    end_ns: i64,
    exclusive_ns: u64,
    status: NodeStatus,
) -> GraphNode {
    GraphNode {
        id: id.to_owned(),
        canonical_operation_id: canonical_op.map(str::to_owned),
        service: "synthetic-order".to_owned(),
        kind: "internal".to_owned(),
        span_id: id.to_owned(),
        start_utc_ns: start_ns,
        end_utc_ns: end_ns,
        duration_ns: u64::try_from(end_ns - start_ns).expect("non-negative duration"),
        exclusive_duration_ns: Some(exclusive_ns),
        host: Some("node-1".to_owned()),
        attributes: BTreeMap::new(),
        status,
        provenance: EvidenceClass::Observed,
    }
}

fn make_snapshot(
    run_id: &str,
    trace_id: &str,
    rev: &str,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
) -> GraphSnapshot {
    GraphSnapshot {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: run_id.to_owned(),
        trace_id: trace_id.to_owned(),
        source_revision: rev.to_owned(),
        instrumentation_version: "test/1.0".to_owned(),
        workload_id: "order-bench".to_owned(),
        clock_quality: ClockQuality::MonotonicLocal,
        completeness: CompletenessStatus::Complete,
        sampling_policy: "always_on".to_owned(),
        nodes,
        edges,
        warnings: Vec::new(),
        artifact_hashes: BTreeMap::new(),
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn real_csharp_vs_rust_gold_otlp_comparison_aligns_1_to_1_and_1_to_n_and_validates_schema() {
    let csharp = load_otlp_snapshot(
        "fixtures/migration/traces/csharp-order-gold.otlp.json",
        "csharp-gold",
        "csharp-sha-001",
        "order-gold-workload",
    );
    let rust = load_otlp_snapshot(
        "fixtures/migration/traces/rust-order-gold.otlp.json",
        "rust-gold",
        "rust-sha-001",
        "order-gold-workload",
    );

    let mapping_bytes =
        fs::read(workspace_root().join("fixtures/migration/operation-mapping.v1.json"))
            .expect("read operation-mapping.v1.json");
    let mappings = parse_operation_mappings(&mapping_bytes).expect("parse operation mappings");
    assert_eq!(
        mappings.len(),
        6,
        "expected 6 mappings in operation-mapping.v1.json"
    );

    let report = compare(&csharp, &rust, &mappings).expect("compare C# vs Rust gold traces");
    assert_valid_comparison_schema(&report);

    assert_eq!(report.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(report.baseline_run_id, "csharp-gold");
    assert_eq!(report.candidate_run_id, "rust-gold");
    assert_eq!(report.baseline_revision, "csharp-sha-001");
    assert_eq!(report.candidate_revision, "rust-sha-001");
    assert_eq!(report.scenario_id, "order-create-gold");
    assert_eq!(report.workload_id, "order-gold-workload");
    assert_eq!(report.provenance, EvidenceClass::Derived);
    assert_eq!(report.completeness, CompletenessStatus::Complete);
    assert_eq!(report.unmatched_baseline_operations, Vec::<String>::new());
    assert_eq!(report.unmatched_candidate_operations, Vec::<String>::new());
    assert!(
        report
            .evidence_refs
            .contains(&format!("algorithm:{ALGORITHM_VERSION}")),
        "evidence_refs must stamp algorithm version"
    );
    assert!(report.artifact_hashes.contains_key("mappings_sha256"));

    // All 5 observed operations must be matched in deterministic sorted order.
    let op_ids: Vec<&str> = report
        .operation_comparisons
        .iter()
        .map(|op| op.canonical_operation_id.as_str())
        .collect();
    assert_eq!(
        op_ids,
        vec![
            "order.create",
            "order.inventory",
            "order.payment",
            "order.persist",
            "order.validate",
        ]
    );

    for op in &report.operation_comparisons {
        assert_eq!(
            op.status,
            ComparisonNodeStatus::Matched,
            "expected {} to be Matched",
            op.canonical_operation_id
        );
        assert!(op.baseline_exclusive_ns.is_some());
        assert!(op.candidate_exclusive_ns.is_some());
        assert!(op.delta_p50_ns.is_some());
        assert!(op.delta_p95_ns.is_some());
    }

    // Verify 1:N order.payment alignment dynamically against the loaded snapshots:
    // C# has 1 Payment.Authorize span; Rust decomposes it into 2 spans
    // (payment.authorize + payment.limit_check) whose exclusive durations sum without
    // double-counting to the outer span's duration.
    let csharp_payment_nodes: Vec<_> = csharp
        .nodes
        .iter()
        .filter(|n| n.canonical_operation_id.as_deref() == Some("order.payment"))
        .collect();
    let rust_payment_nodes: Vec<_> = rust
        .nodes
        .iter()
        .filter(|n| n.canonical_operation_id.as_deref() == Some("order.payment"))
        .collect();
    assert_eq!(
        csharp_payment_nodes.len(),
        1,
        "C# should have 1 order.payment span"
    );
    assert_eq!(
        rust_payment_nodes.len(),
        2,
        "Rust should have 2 order.payment spans (1:N)"
    );

    let expected_csharp_payment_ns: u64 = csharp_payment_nodes
        .iter()
        .map(|n| n.exclusive_duration_ns.unwrap_or(n.duration_ns))
        .sum();
    let expected_rust_payment_ns: u64 = rust_payment_nodes
        .iter()
        .map(|n| n.exclusive_duration_ns.unwrap_or(n.duration_ns))
        .sum();
    let expected_delta = i64::try_from(
        i128::from(expected_rust_payment_ns) - i128::from(expected_csharp_payment_ns),
    )
    .expect("delta fits i64");

    let payment = report
        .operation_comparisons
        .iter()
        .find(|op| op.canonical_operation_id == "order.payment")
        .expect("order.payment comparison");
    assert_eq!(
        payment.baseline_exclusive_ns.as_ref().unwrap().p50_ns,
        expected_csharp_payment_ns
    );
    assert_eq!(
        payment.candidate_exclusive_ns.as_ref().unwrap().p50_ns,
        expected_rust_payment_ns
    );
    assert_eq!(payment.delta_p50_ns, Some(expected_delta));
    assert!(matches!(
        payment.confidence,
        ConfidenceClass::High | ConfidenceClass::Medium
    ));

    // Determinism check: identical inputs produce byte-identical canonical JSON.
    let report_again = compare(&csharp, &rust, &mappings).expect("second compare");
    assert_eq!(
        canonical_json_bytes(&report).expect("json 1"),
        canonical_json_bytes(&report_again).expect("json 2")
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn renamed_n_to_1_removed_and_unmatched_operations_are_preserved_explicitly() {
    let baseline = make_snapshot(
        "base-run",
        "trace-b1",
        "rev-b",
        vec![
            // Renamed 1:1 via node.id (canonical_operation_id = None)
            make_node("Legacy.Auth", None, 0, 10_000, 10_000, NodeStatus::Ok),
            // N:1 in baseline (two spans -> one canonical op)
            make_node("Legacy.TaxA", None, 10_000, 14_000, 4_000, NodeStatus::Ok),
            make_node("Legacy.TaxB", None, 14_000, 20_000, 6_000, NodeStatus::Ok),
            // Explicitly removed in mapping (candidate_span_names empty)
            make_node(
                "Legacy.SoapAudit",
                None,
                20_000,
                25_000,
                5_000,
                NodeStatus::Ok,
            ),
            // Unmapped baseline-only node
            make_node("Legacy.Orphan", None, 25_000, 30_000, 5_000, NodeStatus::Ok),
        ],
        vec![
            GraphEdge {
                source: "Legacy.Auth".to_owned(),
                target: "Legacy.TaxA".to_owned(),
                edge_type: EdgeType::FollowsFrom,
                evidence_ref: None,
                confidence: ConfidenceClass::Exact,
            },
            GraphEdge {
                source: "Legacy.TaxA".to_owned(),
                target: "Legacy.TaxB".to_owned(),
                edge_type: EdgeType::FollowsFrom,
                evidence_ref: None,
                confidence: ConfidenceClass::Exact,
            },
        ],
    );

    let candidate = make_snapshot(
        "cand-run",
        "trace-c1",
        "rev-c",
        vec![
            make_node("auth.v2", None, 0, 7_000, 7_000, NodeStatus::Ok),
            make_node("tax.compute", None, 7_000, 15_000, 8_000, NodeStatus::Ok),
            // Brand new unmapped candidate-only node
            make_node("fraud.score", None, 15_000, 19_000, 4_000, NodeStatus::Ok),
        ],
        vec![GraphEdge {
            source: "auth.v2".to_owned(),
            target: "tax.compute".to_owned(),
            edge_type: EdgeType::FollowsFrom,
            evidence_ref: None,
            confidence: ConfidenceClass::Exact,
        }],
    );

    let mappings = vec![
        OperationMapping {
            canonical_operation_id: "order.auth".to_owned(),
            baseline_span_names: vec!["Legacy.Auth".to_owned()],
            candidate_span_names: vec!["auth.v2".to_owned()],
            mapping_notes: Some("renamed in v2".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.tax".to_owned(),
            baseline_span_names: vec!["Legacy.TaxA".to_owned(), "Legacy.TaxB".to_owned()],
            candidate_span_names: vec!["tax.compute".to_owned()],
            mapping_notes: Some("N:1 consolidation".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.soap_audit".to_owned(),
            baseline_span_names: vec!["Legacy.SoapAudit".to_owned()],
            candidate_span_names: vec![],
            mapping_notes: Some("removed in Rust port".to_owned()),
        },
    ];

    let report = compare(&baseline, &candidate, &mappings).expect("compare with structural diffs");
    assert_valid_comparison_schema(&report);

    let by_op: BTreeMap<&str, _> = report
        .operation_comparisons
        .iter()
        .map(|op| (op.canonical_operation_id.as_str(), op))
        .collect();

    // Renamed 1:1 matched and faster by 3_000 ns
    let auth = by_op["order.auth"];
    assert_eq!(auth.status, ComparisonNodeStatus::Matched);
    assert_eq!(auth.delta_p50_ns, Some(-3_000));

    // N:1 consolidated: 4_000 + 6_000 = 10_000 baseline vs 8_000 candidate -> -2_000 ns
    let tax = by_op["order.tax"];
    assert_eq!(tax.status, ComparisonNodeStatus::Matched);
    assert_eq!(tax.baseline_exclusive_ns.as_ref().unwrap().p50_ns, 10_000);
    assert_eq!(tax.candidate_exclusive_ns.as_ref().unwrap().p50_ns, 8_000);
    assert_eq!(tax.delta_p50_ns, Some(-2_000));

    // Removed & unmatched baseline nodes preserved explicitly
    assert_eq!(
        by_op["order.soap_audit"].status,
        ComparisonNodeStatus::BaselineOnly
    );
    assert_eq!(
        by_op["Legacy.Orphan"].status,
        ComparisonNodeStatus::BaselineOnly
    );
    assert_eq!(
        report.unmatched_baseline_operations,
        vec!["Legacy.Orphan".to_owned(), "order.soap_audit".to_owned()]
    );

    // Unmatched candidate node preserved explicitly
    assert_eq!(
        by_op["fraud.score"].status,
        ComparisonNodeStatus::CandidateOnly
    );
    assert_eq!(
        report.unmatched_candidate_operations,
        vec!["fraud.score".to_owned()]
    );

    // Explicit warnings emitted for removed, unmatched baseline, and unmatched candidate
    let codes: Vec<&str> = report.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&WARNING_OPERATION_REMOVED));
    assert!(codes.contains(&WARNING_UNMATCHED_BASELINE_OPERATION));
    assert!(codes.contains(&WARNING_UNMATCHED_CANDIDATE_OPERATION));
}

#[test]
#[allow(clippy::too_many_lines)]
fn compare_runs_stratifies_faster_failures_and_never_sums_span_p95s() {
    // 4 baseline successful traces with anti-correlated op_a and op_b durations:
    // Trace 1: op_a = 10ms, op_b = 90ms -> total = 100ms
    // Trace 2: op_a = 20ms, op_b = 80ms -> total = 100ms
    // Trace 3: op_a = 80ms, op_b = 20ms -> total = 100ms
    // Trace 4: op_a = 90ms, op_b = 10ms -> total = 100ms
    // Notice: p95(op_a) = 90ms, p95(op_b) = 90ms, sum = 180ms,
    // while true end-to-end p95 = 100ms (NEVER 180ms!).
    let base_pairs = [
        ("b1", 10_000_000_i64, 90_000_000_i64),
        ("b2", 20_000_000, 80_000_000),
        ("b3", 80_000_000, 20_000_000),
        ("b4", 90_000_000, 10_000_000),
    ];
    let baseline: Vec<GraphSnapshot> = base_pairs
        .iter()
        .map(|(tid, a, b)| {
            make_snapshot(
                "base-run",
                tid,
                "rev-1",
                vec![
                    make_node(
                        "a",
                        Some("op.a"),
                        0,
                        *a,
                        u64::try_from(*a).unwrap(),
                        NodeStatus::Ok,
                    ),
                    make_node(
                        "b",
                        Some("op.b"),
                        *a,
                        a + b,
                        u64::try_from(*b).unwrap(),
                        NodeStatus::Ok,
                    ),
                ],
                vec![GraphEdge {
                    source: "a".to_owned(),
                    target: "b".to_owned(),
                    edge_type: EdgeType::FollowsFrom,
                    evidence_ref: None,
                    confidence: ConfidenceClass::Exact,
                }],
            )
        })
        .collect();

    // Candidate has 2 slower successes (120ms each) + 2 fast failures (5ms each).
    // Naive all-outcomes p50 looks faster (5ms), but matched_success is 120ms (+20ms regression)!
    let candidate = vec![
        make_snapshot(
            "cand-run",
            "c1",
            "rev-2",
            vec![
                make_node("a", Some("op.a"), 0, 60_000_000, 60_000_000, NodeStatus::Ok),
                make_node(
                    "b",
                    Some("op.b"),
                    60_000_000,
                    120_000_000,
                    60_000_000,
                    NodeStatus::Ok,
                ),
            ],
            vec![GraphEdge {
                source: "a".to_owned(),
                target: "b".to_owned(),
                edge_type: EdgeType::FollowsFrom,
                evidence_ref: None,
                confidence: ConfidenceClass::Exact,
            }],
        ),
        make_snapshot(
            "cand-run",
            "c2",
            "rev-2",
            vec![
                make_node("a", Some("op.a"), 0, 60_000_000, 60_000_000, NodeStatus::Ok),
                make_node(
                    "b",
                    Some("op.b"),
                    60_000_000,
                    120_000_000,
                    60_000_000,
                    NodeStatus::Ok,
                ),
            ],
            vec![GraphEdge {
                source: "a".to_owned(),
                target: "b".to_owned(),
                edge_type: EdgeType::FollowsFrom,
                evidence_ref: None,
                confidence: ConfidenceClass::Exact,
            }],
        ),
        make_snapshot(
            "cand-run",
            "c3",
            "rev-2",
            vec![make_node(
                "a",
                Some("op.a"),
                0,
                5_000_000,
                5_000_000,
                NodeStatus::Error,
            )],
            vec![],
        ),
        make_snapshot(
            "cand-run",
            "c4",
            "rev-2",
            vec![make_node(
                "a",
                Some("op.a"),
                0,
                5_000_000,
                5_000_000,
                NodeStatus::Error,
            )],
            vec![],
        ),
    ];

    let report = compare_runs(&baseline, &candidate, &[]).expect("compare_runs");
    assert_valid_comparison_schema(&report);

    // End-to-end baseline p95 is 100ms, NOT sum(p95(op.a) + p95(op.b)) = 180ms.
    let base_succ = report.matched_success_baseline.as_ref().unwrap();
    assert_eq!(base_succ.sample_count, 4);
    assert_eq!(base_succ.p95_ns, 100_000_000);

    // Candidate matched successes show the true 120ms latency (sample_count = 2),
    // while all_outcomes shows sample_count = 4 and min_ns = 5ms.
    let cand_succ = report.matched_success_candidate.as_ref().unwrap();
    assert_eq!(cand_succ.sample_count, 2);
    assert_eq!(cand_succ.p50_ns, 120_000_000);

    let cand_all = report.all_outcomes_candidate.as_ref().unwrap();
    assert_eq!(cand_all.sample_count, 4);
    assert_eq!(cand_all.min_ns, 5_000_000);
    assert_eq!(cand_all.p50_ns, 5_000_000);

    // Explicit error stratification and error-rate increase warnings must be present.
    let codes: Vec<&str> = report.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&WARNING_OUTCOME_STRATIFICATION_ERRORS));
    assert!(codes.contains(&WARNING_CANDIDATE_ERROR_RATE_INCREASED));
}

#[test]
fn incomplete_and_clock_skewed_snapshots_emit_caveats_and_low_confidence() {
    let mut baseline = make_snapshot(
        "base-skew",
        "t1",
        "rev-1",
        vec![make_node(
            "op",
            Some("order.create"),
            0,
            10_000,
            10_000,
            NodeStatus::Ok,
        )],
        vec![],
    );
    baseline.completeness = CompletenessStatus::PartialMissingSpans;

    let mut candidate = make_snapshot(
        "cand-skew",
        "t2",
        "rev-2",
        vec![make_node(
            "op",
            Some("order.create"),
            0,
            9_000,
            9_000,
            NodeStatus::Ok,
        )],
        vec![],
    );
    candidate.clock_quality = ClockQuality::UnsynchronizedSkewSuspected;

    let report = compare(&baseline, &candidate, &[]).expect("compare degraded snapshots");
    assert_valid_comparison_schema(&report);
    assert_eq!(report.completeness, CompletenessStatus::PartialMissingSpans);
    assert_eq!(
        report.operation_comparisons[0].confidence,
        ConfidenceClass::Low
    );

    let codes: Vec<&str> = report.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&WARNING_COMPARISON_INCOMPLETE_DATA));
    assert!(codes.contains(&WARNING_COMPARISON_CLOCK_SKEW));
}
