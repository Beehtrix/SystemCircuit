//! Independent M1 End-to-End QA Integration Tests (B06 + B07 + B08).
//!
//! Independently verifies the full OTLP/JSON -> `systemcircuit_ingest::normalize` ->
//! `systemcircuit_graph::build_run_graphs` -> `schemas/graph-snapshot.v1.schema.json` pipeline
//! across:
//! 1. C# migration gold trace (`fixtures/migration/traces/csharp-order-gold.otlp.json`)
//! 2. Rust migration gold trace (`fixtures/migration/traces/rust-order-gold.otlp.json`)
//! 3. Deterministic canonical serialization across repeated ingest + build runs
//! 4. All 5 synthetic OTLP fixtures under `fixtures/synthetic/otlp/`

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use systemcircuit_contracts::{
    canonical_json_bytes, is_sensitive_key, CompletenessStatus, EdgeType, GraphSnapshot,
    SCHEMA_VERSION_V1,
};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::{normalize, WARNING_DUPLICATE_SPAN_ID};

const EXPECTED_CANONICAL_OPS: [&str; 5] = [
    "order.create",
    "order.validate",
    "order.inventory",
    "order.payment",
    "order.persist",
];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn read_fixture_bytes(relative_path: &str) -> Vec<u8> {
    let path = workspace_root().join(relative_path);
    fs::read(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

fn compile_graph_snapshot_schema() -> jsonschema::Validator {
    let schema_path = workspace_root()
        .join("schemas")
        .join("graph-snapshot.v1.schema.json");
    let raw = fs::read_to_string(&schema_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", schema_path.display()));
    let schema_json: Value = serde_json::from_str(&raw).expect("valid JSON schema");
    jsonschema::validator_for(&schema_json).expect("schema compiles")
}

fn assert_valid_against_schema(
    validator: &jsonschema::Validator,
    snapshot: &GraphSnapshot,
    label: &str,
) {
    let value = serde_json::to_value(snapshot).expect("snapshot serializes to JSON Value");
    let errors: Vec<String> = validator
        .iter_errors(&value)
        .map(|err| format!("{} at {}", err, err.instance_path))
        .collect();
    assert!(
        errors.is_empty(),
        "{label} failed graph-snapshot.v1.schema.json validation:\n{}",
        errors.join("\n")
    );
}

fn assert_common_node_invariants(snapshot: &GraphSnapshot, label: &str) {
    assert_eq!(snapshot.schema_version, SCHEMA_VERSION_V1);
    for node in &snapshot.nodes {
        let exclusive = node
            .exclusive_duration_ns
            .unwrap_or_else(|| panic!("{label}: node '{}' missing exclusive_duration_ns", node.id));
        assert!(
            exclusive <= node.duration_ns,
            "{label}: node '{}' has exclusive_duration_ns ({exclusive}) > duration_ns ({})",
            node.id,
            node.duration_ns
        );
        for key in node.attributes.keys() {
            assert!(
                !is_sensitive_key(key),
                "{label}: node '{}' leaked sensitive attribute key '{key}'",
                node.id
            );
        }
    }
}

#[test]
fn m1_e2e_csharp_order_gold_trace() {
    let validator = compile_graph_snapshot_schema();
    let bytes = read_fixture_bytes("fixtures/migration/traces/csharp-order-gold.otlp.json");

    let run = normalize(&bytes).expect("csharp-order-gold.otlp.json should normalize");
    assert_eq!(run.traces.len(), 1);
    assert_eq!(run.total_spans_seen, 5);
    assert_eq!(run.total_spans_kept, 5);
    assert_eq!(run.total_duplicates_removed, 0);

    let policy = GraphPolicy::from_run(&run);
    let graphs = build_run_graphs(&run, &policy).expect("graph build should succeed");
    assert_eq!(graphs.len(), 1);

    let built = &graphs[0];
    let snapshot = &built.snapshot;

    assert!(built.is_dag, "C# gold execution graph must be a valid DAG");
    assert_eq!(
        snapshot.completeness,
        CompletenessStatus::Complete,
        "C# gold graph should be Complete; warnings: {:?}",
        snapshot.warnings
    );
    assert_eq!(snapshot.nodes.len(), 5, "C# gold graph must have 5 nodes");
    assert_eq!(
        snapshot.edges.len(),
        4,
        "C# gold graph should have 4 ParentOf edges from root to 4 children"
    );

    let mut observed_ops = BTreeSet::new();
    for node in &snapshot.nodes {
        assert_eq!(
            node.service, "synthetic-order",
            "B08 services share logical service.name 'synthetic-order'"
        );
        assert_eq!(
            node.attributes
                .get("telemetry.sdk.language")
                .map(String::as_str),
            Some("csharp"),
            "C# gold trace must carry telemetry.sdk.language = csharp"
        );
        if let Some(op_id) = &node.canonical_operation_id {
            observed_ops.insert(op_id.as_str());
        }
    }

    let expected_ops: BTreeSet<&str> = EXPECTED_CANONICAL_OPS.into_iter().collect();
    assert_eq!(
        observed_ops, expected_ops,
        "C# gold trace must contain all 5 canonical operation IDs"
    );

    assert_common_node_invariants(snapshot, "csharp-order-gold");
    assert_valid_against_schema(&validator, snapshot, "csharp-order-gold");
}

#[test]
fn m1_e2e_rust_order_gold_trace() {
    let validator = compile_graph_snapshot_schema();
    let bytes = read_fixture_bytes("fixtures/migration/traces/rust-order-gold.otlp.json");

    let run = normalize(&bytes).expect("rust-order-gold.otlp.json should normalize");
    assert_eq!(run.traces.len(), 1);
    assert_eq!(run.total_spans_seen, 6);
    assert_eq!(run.total_spans_kept, 6);
    assert_eq!(run.total_duplicates_removed, 0);

    let policy = GraphPolicy::from_run(&run);
    let graphs = build_run_graphs(&run, &policy).expect("graph build should succeed");
    assert_eq!(graphs.len(), 1);

    let built = &graphs[0];
    let snapshot = &built.snapshot;

    assert!(
        built.is_dag,
        "Rust gold execution graph must be a valid DAG"
    );
    assert_eq!(
        snapshot.completeness,
        CompletenessStatus::Complete,
        "Rust gold graph should be Complete; warnings: {:?}",
        snapshot.warnings
    );
    assert_eq!(
        snapshot.nodes.len(),
        6,
        "Rust gold graph must have 6 nodes (including 1:N order.payment)"
    );
    assert_eq!(
        snapshot.edges.len(),
        5,
        "Rust gold graph should have 5 ParentOf edges across the 6 spans"
    );

    let mut op_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut payment_node_ids = BTreeSet::new();
    for node in &snapshot.nodes {
        assert_eq!(
            node.service, "synthetic-order",
            "B08 services share logical service.name 'synthetic-order'"
        );
        assert_eq!(
            node.attributes
                .get("telemetry.sdk.language")
                .map(String::as_str),
            Some("rust"),
            "Rust gold trace must carry telemetry.sdk.language = rust"
        );
        if let Some(op_id) = &node.canonical_operation_id {
            *op_counts.entry(op_id.as_str()).or_default() += 1;
            if op_id == "order.payment" {
                payment_node_ids.insert(node.id.as_str());
            }
        }
    }

    let expected_ops: BTreeSet<&str> = EXPECTED_CANONICAL_OPS.into_iter().collect();
    let observed_ops: BTreeSet<&str> = op_counts.keys().copied().collect();
    assert_eq!(
        observed_ops, expected_ops,
        "Rust gold trace must contain all 5 canonical operation IDs"
    );
    assert_eq!(
        op_counts.get("order.payment").copied(),
        Some(2),
        "Rust gold trace must demonstrate 1:N mapping on order.payment (payment.authorize + payment.limit_check)"
    );

    // Verify ParentOf edge connects payment.authorize -> payment.limit_check within order.payment.
    let payment_internal_edges = snapshot
        .edges
        .iter()
        .filter(|e| {
            e.edge_type == EdgeType::ParentOf
                && payment_node_ids.contains(e.source.as_str())
                && payment_node_ids.contains(e.target.as_str())
        })
        .count();
    assert_eq!(
        payment_internal_edges, 1,
        "Rust gold trace must have 1 ParentOf edge linking payment.authorize to payment.limit_check"
    );

    assert_common_node_invariants(snapshot, "rust-order-gold");
    assert_valid_against_schema(&validator, snapshot, "rust-order-gold");
}

#[test]
fn m1_e2e_deterministic_canonical_serialization_for_csharp_and_rust() {
    for rel_path in [
        "fixtures/migration/traces/csharp-order-gold.otlp.json",
        "fixtures/migration/traces/rust-order-gold.otlp.json",
    ] {
        let bytes = read_fixture_bytes(rel_path);

        let run_a = normalize(&bytes).expect("first normalize");
        let graphs_a =
            build_run_graphs(&run_a, &GraphPolicy::from_run(&run_a)).expect("first build");

        let run_b = normalize(&bytes).expect("second normalize");
        let graphs_b =
            build_run_graphs(&run_b, &GraphPolicy::from_run(&run_b)).expect("second build");

        assert_eq!(graphs_a.len(), 1);
        assert_eq!(graphs_b.len(), 1);

        let json_a =
            canonical_json_bytes(&graphs_a[0].snapshot).expect("canonical JSON bytes first");
        let json_b =
            canonical_json_bytes(&graphs_b[0].snapshot).expect("canonical JSON bytes second");

        assert_eq!(
            json_a, json_b,
            "canonical_json_bytes must be byte-for-byte identical across repeated ingest+build for {rel_path}"
        );
        assert_eq!(
            graphs_a[0].snapshot.artifact_hashes, graphs_b[0].snapshot.artifact_hashes,
            "artifact_hashes must be identical across repeated runs for {rel_path}"
        );
    }
}

#[test]
fn m1_e2e_synthetic_otlp_valid_order_trace_strips_secrets_and_validates() {
    let validator = compile_graph_snapshot_schema();
    let bytes = read_fixture_bytes("fixtures/synthetic/otlp/valid_order_trace.otlp.json");

    let run = normalize(&bytes).expect("valid_order_trace.otlp.json should normalize");
    assert_eq!(run.traces.len(), 1);
    assert_eq!(run.total_spans_seen, 3);
    assert_eq!(run.total_spans_kept, 3);

    let graphs = build_run_graphs(&run, &GraphPolicy::from_run(&run)).expect("graph build");
    assert_eq!(graphs.len(), 1);

    let built = &graphs[0];
    let snapshot = &built.snapshot;

    assert!(built.is_dag, "valid_order_trace must produce a valid DAG");
    assert_eq!(snapshot.completeness, CompletenessStatus::Complete);
    assert_eq!(snapshot.nodes.len(), 3);

    // Ensure sensitive and non-allowlisted attributes are completely stripped.
    let forbidden_keys = [
        "authorization",
        "http.request.header.cookie",
        "user_id",
        "request.body",
        "db.connection_string",
        "api.secret",
        "auth_token",
        "custom.unlisted.flag",
    ];
    for node in &snapshot.nodes {
        for forbidden in forbidden_keys {
            assert!(
                !node.attributes.contains_key(forbidden),
                "node '{}' must not retain stripped attribute '{forbidden}'",
                node.id
            );
        }
    }

    // Ensure the raw secret values do not appear anywhere in the serialized snapshot.
    let serialized =
        String::from_utf8(canonical_json_bytes(snapshot).expect("canonical JSON")).expect("utf8");
    for secret in [
        "Bearer super-secret-token-123",
        "session=xyz",
        "synthetic-user-42",
        "postgres://user:pass@localhost/orders",
        "should-never-appear",
        "leak-me-not",
    ] {
        assert!(
            !serialized.contains(secret),
            "serialized GraphSnapshot must not contain redacted secret '{secret}'"
        );
    }

    assert_common_node_invariants(snapshot, "valid_order_trace");
    assert_valid_against_schema(&validator, snapshot, "valid_order_trace");
}

#[test]
fn m1_e2e_synthetic_otlp_duplicate_spans_propagates_warning() {
    let validator = compile_graph_snapshot_schema();
    let bytes = read_fixture_bytes("fixtures/synthetic/otlp/duplicate_spans.otlp.json");

    let run = normalize(&bytes).expect("duplicate_spans.otlp.json should normalize");
    assert_eq!(run.traces.len(), 1);
    assert_eq!(run.total_spans_seen, 4);
    assert_eq!(run.total_spans_kept, 2);
    assert_eq!(run.total_duplicates_removed, 2);

    let graphs = build_run_graphs(&run, &GraphPolicy::from_run(&run)).expect("graph build");
    assert_eq!(graphs.len(), 1);

    let built = &graphs[0];
    let snapshot = &built.snapshot;

    assert!(built.is_dag, "deduplicated graph must be a valid DAG");
    assert_eq!(snapshot.nodes.len(), 2);
    assert!(
        built.has_warning_code(WARNING_DUPLICATE_SPAN_ID),
        "DUPLICATE_SPAN_ID warning must propagate into GraphSnapshot.warnings; got: {:?}",
        snapshot.warnings
    );

    assert_common_node_invariants(snapshot, "duplicate_spans");
    assert_valid_against_schema(&validator, snapshot, "duplicate_spans");
}

#[test]
fn m1_e2e_synthetic_otlp_invalid_fixtures_are_rejected() {
    for rel_path in [
        "fixtures/synthetic/otlp/invalid_malformed.otlp.json",
        "fixtures/synthetic/otlp/invalid_missing_ids.otlp.json",
        "fixtures/synthetic/otlp/invalid_negative_duration.otlp.json",
    ] {
        let bytes = read_fixture_bytes(rel_path);
        let result = normalize(&bytes);
        assert!(
            result.is_err(),
            "invalid OTLP fixture {rel_path} must be rejected with Err(_), got Ok({result:?})"
        );
    }
}
