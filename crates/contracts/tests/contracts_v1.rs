//! Verification tests for SystemCircuit v1 contracts, JSON Schemas, security redaction,
//! deny-by-default experiment governance, and synthetic fixtures.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::json;
use systemcircuit_contracts::{
    canonical_json_bytes, checked_add_ns, checked_duration_ns, checked_sub_ns,
    format_schema_pretty, generate_v1_schemas, is_sensitive_key, sanitize_attributes, sha256_hex,
    ArtifactHash, ComparisonNodeStatus, ComparisonReport, CompletenessStatus, ConfidenceClass,
    ContractError, EvidenceClass, EvidenceRecord, ExperimentLimits, ExperimentManifest,
    GraphSnapshot, LatencyDistributionNs, OperationComparison, OperationMapping,
    DEFAULT_ATTRIBUTE_ALLOWLIST, SCHEMA_VERSION_V1,
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn checked_nanosecond_arithmetic_handles_valid_negative_and_overflow() {
    assert_eq!(checked_duration_ns(100, 100), Ok(0));
    assert_eq!(checked_duration_ns(1_000, 11_000), Ok(10_000));
    assert!(matches!(
        checked_duration_ns(500, 499),
        Err(ContractError::Validation(_))
    ));
    assert!(matches!(
        checked_duration_ns(i64::MIN, i64::MAX),
        Err(ContractError::ArithmeticOverflow(_))
    ));

    assert_eq!(checked_add_ns(10, 20), Ok(30));
    assert!(matches!(
        checked_add_ns(u64::MAX, 1),
        Err(ContractError::ArithmeticOverflow(_))
    ));

    assert_eq!(checked_sub_ns(30, 10), Ok(20));
    assert!(matches!(
        checked_sub_ns(10, 11),
        Err(ContractError::ArithmeticOverflow(_))
    ));
}

#[test]
fn deterministic_sha256_and_canonical_json_are_key_order_invariant() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    let obj_a = json!({"z": 1, "a": {"y": true, "b": "ok"}});
    let obj_b = json!({"a": {"b": "ok", "y": true}, "z": 1});

    let bytes_a = canonical_json_bytes(&obj_a).expect("canonical a");
    let bytes_b = canonical_json_bytes(&obj_b).expect("canonical b");
    assert_eq!(bytes_a, bytes_b);

    let hash_a = ArtifactHash::from_canonical_json(&obj_a).expect("hash a");
    let hash_b = ArtifactHash::from_canonical_json(&obj_b).expect("hash b");
    assert_eq!(hash_a, hash_b);
    assert_eq!(hash_a.validate(), Ok(()));

    let bad_hash = ArtifactHash {
        algorithm: "md5".to_owned(),
        value: "deadbeef".to_owned(),
    };
    assert!(matches!(
        bad_hash.validate(),
        Err(ContractError::Validation(_))
    ));
}

#[test]
fn security_attribute_sanitization_enforces_allowlist_and_blocks_sensitive_keys() {
    let mut raw = BTreeMap::new();
    raw.insert(
        "systemcircuit.operation.id".to_owned(),
        "order.inventory".to_owned(),
    );
    raw.insert("http.request.method".to_owned(), "POST".to_owned());
    raw.insert("unlisted.debug.tag".to_owned(), "drop-me".to_owned());
    raw.insert("authorization".to_owned(), "Bearer secret".to_owned());
    raw.insert(
        "http.request.header.Authorization".to_owned(),
        "Bearer secret2".to_owned(),
    );
    raw.insert("cookie".to_owned(), "sid=123".to_owned());
    raw.insert("db.password".to_owned(), "hunter2".to_owned());
    raw.insert("access_token".to_owned(), "tok_abc".to_owned());
    raw.insert("client_secret".to_owned(), "sec_xyz".to_owned());
    raw.insert(
        "db.connection_string".to_owned(),
        "postgres://u:p@h/db".to_owned(),
    );
    raw.insert("enduser.user_id".to_owned(), "u-42".to_owned());
    raw.insert(
        "http.request.body".to_owned(),
        "{\"card\":\"1234\"}".to_owned(),
    );
    raw.insert("message.payload".to_owned(), "raw-bytes".to_owned());

    // Even if sensitive keys are mistakenly passed in the allowlist, they MUST be stripped.
    let unsafe_allowlist = [
        "systemcircuit.operation.id",
        "http.request.method",
        "authorization",
        "cookie",
        "db.password",
        "access_token",
        "client_secret",
        "db.connection_string",
        "enduser.user_id",
        "http.request.body",
        "message.payload",
    ];
    let sanitized = sanitize_attributes(&raw, &unsafe_allowlist);

    assert_eq!(sanitized.len(), 2);
    assert_eq!(
        sanitized
            .get("systemcircuit.operation.id")
            .map(String::as_str),
        Some("order.inventory")
    );
    assert_eq!(
        sanitized.get("http.request.method").map(String::as_str),
        Some("POST")
    );
    assert!(!is_sensitive_key("systemcircuit.operation.id"));
    assert!(is_sensitive_key("HTTP.Header.Authorization"));
    assert!(DEFAULT_ATTRIBUTE_ALLOWLIST.contains(&"systemcircuit.operation.id"));
}

#[test]
fn experiment_manifest_is_deny_by_default() {
    // Missing `approved` and `allow_external_writes` default to false.
    let raw_manifest = json!({
        "schema_version": SCHEMA_VERSION_V1,
        "experiment_id": "exp-001",
        "target": "order-api-rust",
        "action": "ab_benchmark_compare",
        "limits": {
            "max_duration_secs": 300,
            "max_cpu_millicores": 2000,
            "max_memory_bytes": 1_073_741_824_u64,
            "max_error_rate_bps": 100
        },
        "expires_at_utc": "2026-12-31T00:00:00Z",
        "rollback_plan": "git checkout main && restart local sandbox",
        "owner": "perf-engineer",
        "environment": "local-sandbox",
        "hypothesis": "Pooled DB connections reduce order.db_query p95 by >= 15%",
        "provenance": "EXPERIMENTAL",
        "artifact_hashes": {}
    });

    let mut manifest: ExperimentManifest =
        serde_json::from_value(raw_manifest).expect("deserialize manifest");
    assert!(!manifest.approved);
    assert!(!manifest.limits.allow_external_writes);

    // Unapproved manifest is denied.
    assert!(matches!(
        manifest.validate_for_execution(&["local-sandbox"]),
        Err(ContractError::PermissionDenied(_))
    ));

    // Approved manifest targeting production is still denied.
    manifest.approved = true;
    manifest.environment = "production".to_owned();
    assert!(matches!(
        manifest.validate_for_execution(&["local-sandbox", "production"]),
        Err(ContractError::PermissionDenied(_))
    ));

    // Approved manifest in local-sandbox with external writes is denied.
    manifest.environment = "local-sandbox".to_owned();
    manifest.limits.allow_external_writes = true;
    assert!(matches!(
        manifest.validate_for_execution(&["local-sandbox"]),
        Err(ContractError::PermissionDenied(_))
    ));

    // Approved, read-only manifest in allowlisted local-sandbox passes.
    manifest.limits.allow_external_writes = false;
    assert_eq!(manifest.validate_for_execution(&["local-sandbox"]), Ok(()));
}

#[test]
fn checked_in_json_schemas_match_generated_v1_contracts() {
    let schemas_dir = workspace_root().join("schemas");
    let generated = generate_v1_schemas().expect("generate v1 schemas");
    assert_eq!(generated.len(), 4);

    for (filename, schema_value) in &generated {
        let expected = format_schema_pretty(schema_value).expect("format schema");
        let path = schemas_dir.join(filename);
        let actual = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()))
            .replace("\r\n", "\n");
        assert_eq!(
            actual, expected,
            "checked-in schema {filename} is out of sync with crates/contracts; re-run `cargo run -p systemcircuit-contracts --example generate_schemas`"
        );
    }
}

#[test]
fn comparison_report_validates_against_schema() {
    let generated = generate_v1_schemas().expect("generate v1 schemas");
    let comparison = ComparisonReport {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        report_id: "cmp-001".to_owned(),
        scenario_id: "order-create".to_owned(),
        workload_id: "wk-001".to_owned(),
        baseline_run_id: "run-csharp-001".to_owned(),
        candidate_run_id: "run-rust-001".to_owned(),
        baseline_revision: "rev-csharp".to_owned(),
        candidate_revision: "rev-rust".to_owned(),
        completeness: CompletenessStatus::Complete,
        provenance: EvidenceClass::Derived,
        mappings: vec![OperationMapping {
            canonical_operation_id: "order.inventory".to_owned(),
            baseline_span_names: vec!["Inventory.Check".to_owned()],
            candidate_span_names: vec!["inventory.check".to_owned()],
            mapping_notes: None,
        }],
        operation_comparisons: vec![OperationComparison {
            canonical_operation_id: "order.inventory".to_owned(),
            baseline_exclusive_ns: Some(LatencyDistributionNs {
                sample_count: 50,
                min_ns: 60_000_000,
                p50_ns: 70_000_000,
                p95_ns: 85_000_000,
                p99_ns: 95_000_000,
                max_ns: 100_000_000,
            }),
            candidate_exclusive_ns: Some(LatencyDistributionNs {
                sample_count: 50,
                min_ns: 25_000_000,
                p50_ns: 30_000_000,
                p95_ns: 38_000_000,
                p99_ns: 42_000_000,
                max_ns: 45_000_000,
            }),
            baseline_critical_path_ns: Some(70_000_000),
            candidate_critical_path_ns: Some(30_000_000),
            delta_p50_ns: Some(-40_000_000),
            delta_p95_ns: Some(-47_000_000),
            status: ComparisonNodeStatus::Matched,
            confidence: ConfidenceClass::High,
        }],
        unmatched_baseline_operations: vec![],
        unmatched_candidate_operations: vec![],
        matched_success_baseline: None,
        matched_success_candidate: None,
        all_outcomes_baseline: None,
        all_outcomes_candidate: None,
        warnings: vec![],
        evidence_refs: vec!["ev-001".to_owned()],
        artifact_hashes: BTreeMap::new(),
    };
    let cmp_validator = jsonschema::validator_for(&generated["comparison-report.v1.schema.json"])
        .expect("compile comparison schema");
    let cmp_json = serde_json::to_value(&comparison).expect("comparison json");
    assert!(
        cmp_validator.is_valid(&cmp_json),
        "comparison report failed schema validation"
    );
}

#[test]
fn evidence_and_experiment_validate_against_schemas() {
    let generated = generate_v1_schemas().expect("generate v1 schemas");

    let evidence = EvidenceRecord {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        evidence_id: "ev-001".to_owned(),
        evidence_class: EvidenceClass::Observed,
        claim: "Worked example root observed wall duration is 100ms".to_owned(),
        source_ref: "fixtures/synthetic/worked_example.json".to_owned(),
        source_hash: ArtifactHash::sha256(b"worked_example"),
        algorithm_version: "systemcircuit-contracts/0.1.0-alpha.0".to_owned(),
        confidence: ConfidenceClass::Exact,
        uncertainty_ns: Some(0),
        coverage_bps: Some(10_000),
        limitations: vec!["Synthetic fixture".to_owned()],
        created_at_utc_ns: 1_700_000_000_000_000_000,
        metadata: BTreeMap::new(),
    };
    let ev_validator = jsonschema::validator_for(&generated["evidence-record.v1.schema.json"])
        .expect("compile evidence schema");
    let ev_json = serde_json::to_value(&evidence).expect("evidence json");
    assert!(
        ev_validator.is_valid(&ev_json),
        "evidence record failed schema validation"
    );

    let experiment = ExperimentManifest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: "exp-001".to_owned(),
        approved: false,
        target: "order-api-rust".to_owned(),
        action: "ab_benchmark_compare".to_owned(),
        limits: ExperimentLimits {
            max_duration_secs: 120,
            max_cpu_millicores: Some(2000),
            max_memory_bytes: Some(536_870_912),
            max_error_rate_bps: 50,
            allow_external_writes: false,
        },
        expires_at_utc: "2026-12-31T00:00:00Z".to_owned(),
        rollback_plan: "Revert branch and restore baseline binary".to_owned(),
        owner: "perf-engineer".to_owned(),
        environment: "local-sandbox".to_owned(),
        hypothesis: "Reduce serialization allocations".to_owned(),
        provenance: EvidenceClass::Experimental,
        artifact_hashes: BTreeMap::new(),
    };
    let exp_validator = jsonschema::validator_for(&generated["experiment-manifest.v1.schema.json"])
        .expect("compile experiment schema");
    let exp_json = serde_json::to_value(&experiment).expect("experiment json");
    assert!(
        exp_validator.is_valid(&exp_json),
        "experiment manifest failed schema validation"
    );
}

#[test]
fn synthetic_fixtures_validate_against_graph_snapshot_v1_schema() {
    let root = workspace_root();
    let fixtures_dir = root.join("fixtures").join("synthetic");
    let schema_path = root.join("schemas").join("graph-snapshot.v1.schema.json");
    let schema_text = fs::read_to_string(&schema_path).expect("read graph snapshot schema");
    let schema_json: serde_json::Value =
        serde_json::from_str(&schema_text).expect("parse graph snapshot schema");
    let validator = jsonschema::validator_for(&schema_json).expect("compile graph snapshot schema");

    let valid_fixtures = [
        "worked_example.json",
        "sequential.json",
        "nested.json",
        "fanout_join.json",
        "async_nonblocking.json",
        "retries.json",
        "unknown_gap.json",
        "missing_parent.json",
        "clock_skew.json",
        "duplicate_spans.json",
        "cycle_rejected.json",
        "multiple_roots.json",
        "sampled_trace.json",
    ];

    for fixture in valid_fixtures {
        let path = fixtures_dir.join(fixture);
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed reading fixture {fixture}: {err}"));
        let json_val: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("invalid JSON in fixture {fixture}: {err}"));
        assert!(
            validator.is_valid(&json_val),
            "fixture {fixture} failed JSON Schema validation"
        );

        let snapshot: GraphSnapshot = serde_json::from_value(json_val).unwrap_or_else(|err| {
            panic!("failed deserializing {fixture} into GraphSnapshot: {err}")
        });
        assert_eq!(snapshot.schema_version, SCHEMA_VERSION_V1);

        for node in &snapshot.nodes {
            let computed =
                checked_duration_ns(node.start_utc_ns, node.end_utc_ns).unwrap_or_else(|err| {
                    panic!("invalid duration in {fixture} node {}: {err}", node.id)
                });
            assert_eq!(
                computed, node.duration_ns,
                "duration mismatch in {fixture} node {}",
                node.id
            );
        }
    }

    // Negative fixture: malformed_payload.json MUST fail schema validation and deserialization.
    let malformed_path = fixtures_dir.join("malformed_payload.json");
    let malformed_raw = fs::read_to_string(&malformed_path).expect("read malformed_payload.json");
    let malformed_json: serde_json::Value =
        serde_json::from_str(&malformed_raw).expect("parse malformed JSON object");
    assert!(
        !validator.is_valid(&malformed_json),
        "malformed_payload.json unexpectedly passed schema validation"
    );
    assert!(
        serde_json::from_value::<GraphSnapshot>(malformed_json).is_err(),
        "malformed_payload.json unexpectedly deserialized as GraphSnapshot"
    );
}
