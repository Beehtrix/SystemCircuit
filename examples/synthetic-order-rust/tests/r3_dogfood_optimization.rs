//! Milestone M6 — Release R3 Synthetic Migration Dogfood & Real Measured Rust Optimization
//! Experiment (B18/B19 per `MIGRATION-DOGFOOD.md`).
//!
//! Executes the complete Stage A–E evidence workflow:
//! - Stage A/B: 12-vector behavioral parity gate on both baseline (`sequential_checks = true`)
//!   and candidate (`sequential_checks = false`).
//! - Stage C/D: Real OTLP/JSON trace capture, ingestion (`systemcircuit-ingest`), temporal DAG
//!   construction (`systemcircuit-graph`), critical-path analysis, and cross-version comparison
//!   (`systemcircuit-analysis`).
//! - Stage E: Policy-gated randomized interleaved A/B experiment (`systemcircuit-experiments`)
//!   with 5 independent repeats per arm, 95% bootstrap CI over independent run means, VIP
//!   multi-item holdout validation, and SHA-256 content-addressed evidence bundle generation
//!   (`systemcircuit-store`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use synthetic_order_rust::{
    build_router, OrderServiceConfig, OtlpJsonSpanLayer, HEADER_SCENARIO_ID,
};
use systemcircuit_analysis::{compare, critical_path};
use systemcircuit_contracts::{
    EvidenceClass, ExperimentLimits, ExperimentManifest, OperationMapping, SCHEMA_VERSION_V1,
};
use systemcircuit_experiments::{
    bootstrap_ci_diff_mean_ns, compare_order_response, generate_interleaved_schedule, mean_ns,
    percentile_ns, run_interleaved_experiment, write_experiment_bundle, Arm, ArmRunMeasurement,
    BootstrapInterval, EnvironmentPolicy, ExperimentDecision, ParityReport, ParityVectorResult,
    DEFAULT_BOOTSTRAP_RESAMPLES,
};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::normalize;
use systemcircuit_store::LocalRunStore;
use tower::ServiceExt;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Registry;

const INVENTORY_DELAY_MS: u64 = 12;
const PAYMENT_DELAY_MS: u64 = 8;
const REPEATS_PER_ARM: usize = 5;
const REQUESTS_PER_REPEAT: usize = 5;
const MIN_PRACTICAL_IMPROVEMENT_NS: u64 = 3_000_000;
const MIN_PRACTICAL_IMPROVEMENT_NS_F64: f64 = 3_000_000.0;
const EXPERIMENT_SEED: u64 = 0x5157_E3C1_0006_0001;
const HOLDOUT_SEED: u64 = 0x5157_E3C1_0006_0002;
const EXPERIMENT_NOW_UTC: &str = "2026-11-29T16:48:00Z";
const EXPERIMENT_EXPIRES_UTC: &str = "2026-12-31T23:59:59Z";
const RUN_ID: &str = "m6-synthetic-order-opt";

#[allow(clippy::cast_precision_loss)]
fn ns_to_ms(ns: u64) -> f64 {
    ns as f64 / 1_000_000.0
}

#[derive(Debug, Deserialize)]
struct ContractFixture {
    vectors: Vec<GoldenVector>,
}

#[derive(Debug, Deserialize)]
struct GoldenVector {
    id: String,
    method: String,
    path: String,
    request_body: Option<Value>,
    expected_status: u16,
    expected_order: Option<Value>,
    expected_error_contains: Option<String>,
    expected_error_exact: Option<String>,
    #[serde(default)]
    verify_get_after_create: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HoldoutSummary {
    scenario_id: String,
    repeats_per_arm: usize,
    requests_per_repeat: usize,
    parity_checks_total: usize,
    parity_checks_passed: usize,
    baseline_mean_of_means_ns: u64,
    candidate_mean_of_means_ns: u64,
    mean_diff_ns_ci: BootstrapInterval,
    evidence_class: EvidenceClass,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn load_contract_fixture() -> ContractFixture {
    let path = repo_root()
        .join("fixtures")
        .join("migration")
        .join("order-api-contract.v1.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()))
}

async fn send_json_request(
    app: &axum::Router,
    method: Method,
    path: &str,
    body_bytes: Option<&[u8]>,
    scenario_id: Option<&str>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(scenario) = scenario_id {
        builder = builder.header(HEADER_SCENARIO_ID, scenario);
    }
    let req_body = if let Some(bytes) = body_bytes {
        builder = builder.header("content-type", "application/json");
        Body::from(bytes.to_vec())
    } else {
        Body::empty()
    };

    let response = app
        .clone()
        .oneshot(builder.body(req_body).expect("build request"))
        .await
        .expect("router oneshot");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec();
    (status, bytes)
}

async fn run_parity_suite(
    target_name: &str,
    config: OrderServiceConfig,
    fixture: &ContractFixture,
) -> ParityReport {
    let app = build_router(config);
    let mut results = Vec::with_capacity(fixture.vectors.len());

    for vector in &fixture.vectors {
        let method: Method = vector.method.parse().expect("valid HTTP method");
        let req_bytes = vector
            .request_body
            .as_ref()
            .map(|v| serde_json::to_vec(v).expect("serialize request body"));
        let (status, bytes) =
            send_json_request(&app, method, &vector.path, req_bytes.as_deref(), None).await;

        let mut diffs = Vec::new();
        let actual_status = status.as_u16();
        if actual_status != vector.expected_status {
            diffs.push(format!(
                "status: expected {}, got {actual_status}",
                vector.expected_status
            ));
        }

        match serde_json::from_slice::<Value>(&bytes) {
            Ok(actual_json) => {
                if let Some(expected_order) = &vector.expected_order {
                    diffs.extend(compare_order_response(expected_order, &actual_json, true));

                    if vector.verify_get_after_create && diffs.is_empty() {
                        if let Some(order_id) = actual_json.get("order_id").and_then(Value::as_str)
                        {
                            let get_path = format!("/orders/{order_id}");
                            let (get_status, get_bytes) =
                                send_json_request(&app, Method::GET, &get_path, None, None).await;
                            if get_status != StatusCode::OK {
                                diffs.push(format!(
                                    "GET {get_path}: expected 200, got {get_status}"
                                ));
                            } else if let Ok(fetched_json) =
                                serde_json::from_slice::<Value>(&get_bytes)
                            {
                                diffs.extend(compare_order_response(
                                    &actual_json,
                                    &fetched_json,
                                    false,
                                ));
                            } else {
                                diffs.push(format!("GET {get_path}: invalid JSON body"));
                            }
                        }
                    }
                }

                if let Some(expected_sub) = &vector.expected_error_contains {
                    let expected_err = json!({ "error_contains": expected_sub });
                    diffs.extend(compare_order_response(&expected_err, &actual_json, true));
                }

                if let Some(expected_exact) = &vector.expected_error_exact {
                    let expected_err = json!({ "error": expected_exact });
                    diffs.extend(compare_order_response(&expected_err, &actual_json, true));
                }
            }
            Err(err) => {
                diffs.push(format!("invalid response JSON: {err}"));
            }
        }

        let passed = diffs.is_empty();
        results.push(ParityVectorResult {
            vector_id: vector.id.clone(),
            passed,
            expected_status: vector.expected_status,
            actual_status,
            diffs,
        });
    }

    ParityReport::from_results("order-api-contract.v1", target_name, results)
}

async fn capture_otlp_trace_json(
    service_name: &str,
    config: OrderServiceConfig,
    payload_bytes: &[u8],
    scenario_id: &str,
) -> Vec<u8> {
    let layer = OtlpJsonSpanLayer::new(service_name);
    let subscriber = Registry::default().with(layer.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::callsite::rebuild_interest_cache();

    let app = build_router(config);
    let (status, _body) = send_json_request(
        &app,
        Method::POST,
        "/orders",
        Some(payload_bytes),
        Some(scenario_id),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "trace capture POST /orders");

    let json = layer.to_json_pretty().expect("serialize OTLP JSON");
    json.into_bytes()
}

fn rust_operation_mappings() -> Vec<OperationMapping> {
    vec![
        OperationMapping {
            canonical_operation_id: "order.create".to_owned(),
            baseline_span_names: vec!["order.create".to_owned()],
            candidate_span_names: vec!["order.create".to_owned()],
            mapping_notes: Some("Root POST /orders handler".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.validate".to_owned(),
            baseline_span_names: vec!["order.validate".to_owned()],
            candidate_span_names: vec!["order.validate".to_owned()],
            mapping_notes: Some("Validation and discount pricing".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.inventory".to_owned(),
            baseline_span_names: vec!["inventory.check".to_owned()],
            candidate_span_names: vec!["inventory.check".to_owned()],
            mapping_notes: Some("Inventory check dependency".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.payment".to_owned(),
            baseline_span_names: vec![
                "payment.authorize".to_owned(),
                "payment.limit_check".to_owned(),
            ],
            candidate_span_names: vec![
                "payment.authorize".to_owned(),
                "payment.limit_check".to_owned(),
            ],
            mapping_notes: Some("Payment authorization and limit check".to_owned()),
        },
        OperationMapping {
            canonical_operation_id: "order.persist".to_owned(),
            baseline_span_names: vec!["order.persist".to_owned()],
            candidate_span_names: vec!["order.persist".to_owned()],
            mapping_notes: Some("In-memory order store persistence".to_owned()),
        },
    ]
}

fn measure_arm_repeat(
    rt: &tokio::runtime::Runtime,
    arm: Arm,
    repeat_index: usize,
    payload_bytes: &[u8],
    requests_per_repeat: usize,
) -> (ArmRunMeasurement, Vec<Value>) {
    let config = OrderServiceConfig {
        broken_parity: false,
        inventory_delay_ms: INVENTORY_DELAY_MS,
        payment_delay_ms: PAYMENT_DELAY_MS,
        sequential_checks: arm == Arm::Baseline,
    };

    rt.block_on(async {
        let _guard = tracing::subscriber::set_default(NoSubscriber::default());
        tracing::callsite::rebuild_interest_cache();

        let app = build_router(config);

        // One unmeasured warmup request per independent repeat.
        let (warm_status, _) =
            send_json_request(&app, Method::POST, "/orders", Some(payload_bytes), None).await;
        assert_eq!(warm_status, StatusCode::CREATED, "warmup request failed");

        let mut samples_ns = Vec::with_capacity(requests_per_repeat);
        let mut responses = Vec::with_capacity(requests_per_repeat);
        let mut failed_requests: u64 = 0;

        for _ in 0..requests_per_repeat {
            let start = Instant::now();
            let (status, bytes) =
                send_json_request(&app, Method::POST, "/orders", Some(payload_bytes), None).await;
            let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            samples_ns.push(elapsed_ns);

            if status == StatusCode::CREATED {
                let parsed: Value = serde_json::from_slice(&bytes).expect("valid order JSON");
                responses.push(parsed);
            } else {
                failed_requests += 1;
            }
        }

        let total_requests = u64::try_from(requests_per_repeat).unwrap_or(0);
        let error_rate_bps = (failed_requests * 10_000)
            .checked_div(total_requests)
            .map_or(0, |bps| u32::try_from(bps).unwrap_or(10_000));

        let measurement = ArmRunMeasurement {
            repeat_index,
            arm,
            mean_ns: mean_ns(&samples_ns),
            p50_ns: percentile_ns(&samples_ns, 50),
            p95_ns: percentile_ns(&samples_ns, 95),
            p99_ns: percentile_ns(&samples_ns, 99),
            total_requests,
            failed_requests,
            error_rate_bps,
        };
        (measurement, responses)
    })
}

struct BundleInputs<'a> {
    manifest: &'a ExperimentManifest,
    parity: &'a ParityReport,
    result: &'a systemcircuit_experiments::ExperimentResult,
    baseline_otlp_bytes: &'a [u8],
    candidate_otlp_bytes: &'a [u8],
    baseline_graph: &'a systemcircuit_contracts::GraphSnapshot,
    candidate_graph: &'a systemcircuit_contracts::GraphSnapshot,
    comparison: &'a systemcircuit_contracts::ComparisonReport,
    holdout: &'a HoldoutSummary,
    hypothesis_md: &'a str,
    decision_md: &'a str,
}

fn write_and_verify_full_bundle(
    store_root: &Path,
    run_id: &str,
    inputs: &BundleInputs<'_>,
) -> systemcircuit_store::RunManifest {
    let run_dir = store_root.join(run_id);
    if run_dir.exists() {
        std::fs::remove_dir_all(&run_dir)
            .unwrap_or_else(|err| panic!("failed to clean {}: {err}", run_dir.display()));
    }

    let store = LocalRunStore::create_or_open(store_root).expect("create_or_open run store");
    write_experiment_bundle(
        &store,
        run_id,
        inputs.manifest,
        inputs.parity,
        inputs.result,
        None,
        inputs.hypothesis_md,
        inputs.decision_md,
    )
    .expect("write_experiment_bundle");

    store
        .write_raw_artifact(
            run_id,
            "traces/baseline.otlp.json",
            inputs.baseline_otlp_bytes,
        )
        .expect("write baseline trace");
    store
        .write_raw_artifact(
            run_id,
            "traces/candidate.otlp.json",
            inputs.candidate_otlp_bytes,
        )
        .expect("write candidate trace");
    store
        .write_json_artifact(run_id, "graph_baseline.json", inputs.baseline_graph)
        .expect("write baseline graph");
    store
        .write_json_artifact(run_id, "graph_candidate.json", inputs.candidate_graph)
        .expect("write candidate graph");
    store
        .write_json_artifact(run_id, "comparison.json", inputs.comparison)
        .expect("write comparison");
    store
        .write_json_artifact(run_id, "holdout.json", inputs.holdout)
        .expect("write holdout");

    let verified = store
        .verify_run_integrity(run_id)
        .expect("verify_run_integrity");
    assert!(verified, "bundle integrity must verify");
    store.read_manifest(run_id).expect("read verified manifest")
}

#[test]
#[allow(clippy::too_many_lines)]
fn m6_r3_dogfood_end_to_end_optimization_experiment() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current-thread tokio runtime");

    let fixture = load_contract_fixture();
    assert_eq!(fixture.vectors.len(), 12, "expected 12 golden vectors");

    // =========================================================================
    // Stage A/B: Hard Behavioral Parity Gate on BOTH Baseline & Candidate
    // =========================================================================
    let baseline_parity = rt.block_on(run_parity_suite(
        "synthetic-order-rust-baseline-sequential",
        OrderServiceConfig {
            sequential_checks: true,
            ..OrderServiceConfig::default()
        },
        &fixture,
    ));
    assert_eq!(baseline_parity.total_vectors, 12);
    assert_eq!(baseline_parity.passed_vectors, 12);
    assert_eq!(baseline_parity.failed_vectors, 0);
    assert!(baseline_parity.all_passed);
    assert!(
        baseline_parity.enforce_gate().is_ok(),
        "baseline sequential router must pass 12/12 parity gate"
    );

    let candidate_parity = rt.block_on(run_parity_suite(
        "synthetic-order-rust-candidate-parallel",
        OrderServiceConfig {
            sequential_checks: false,
            ..OrderServiceConfig::default()
        },
        &fixture,
    ));
    assert_eq!(candidate_parity.total_vectors, 12);
    assert_eq!(candidate_parity.passed_vectors, 12);
    assert_eq!(candidate_parity.failed_vectors, 0);
    assert!(candidate_parity.all_passed);
    assert!(
        candidate_parity.enforce_gate().is_ok(),
        "candidate parallel router must pass 12/12 parity gate"
    );

    // =========================================================================
    // Stage C/D: Observed Graph Evidence (OTLP -> Ingest -> Graph -> Analysis)
    // =========================================================================
    let primary_payload = json!({
        "customer_tier": "gold",
        "items": [
            { "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 },
            { "sku": "GADGET-002", "quantity": 1, "unit_price_cents": 2500 }
        ]
    });
    let primary_payload_bytes = serde_json::to_vec(&primary_payload).expect("serialize payload");

    let baseline_otlp_bytes = rt.block_on(capture_otlp_trace_json(
        "synthetic-order-rust-baseline",
        OrderServiceConfig {
            broken_parity: false,
            inventory_delay_ms: INVENTORY_DELAY_MS,
            payment_delay_ms: PAYMENT_DELAY_MS,
            sequential_checks: true,
        },
        &primary_payload_bytes,
        "m6-primary-gold-order",
    ));
    let candidate_otlp_bytes = rt.block_on(capture_otlp_trace_json(
        "synthetic-order-rust-candidate",
        OrderServiceConfig {
            broken_parity: false,
            inventory_delay_ms: INVENTORY_DELAY_MS,
            payment_delay_ms: PAYMENT_DELAY_MS,
            sequential_checks: false,
        },
        &primary_payload_bytes,
        "m6-primary-gold-order",
    ));

    let baseline_norm = normalize(&baseline_otlp_bytes).expect("ingest baseline OTLP");
    let candidate_norm = normalize(&candidate_otlp_bytes).expect("ingest candidate OTLP");
    assert_eq!(baseline_norm.traces.len(), 1);
    assert_eq!(candidate_norm.traces.len(), 1);

    let baseline_policy = GraphPolicy {
        run_id: format!("{RUN_ID}-baseline"),
        source_revision: "synthetic-order-rust@sequential".to_owned(),
        instrumentation_version: env!("CARGO_PKG_VERSION").to_owned(),
        workload_id: "m6-primary-gold-order".to_owned(),
        sampling_policy: "always_on".to_owned(),
        ..GraphPolicy::from_run(&baseline_norm)
    };
    let candidate_policy = GraphPolicy {
        run_id: format!("{RUN_ID}-candidate"),
        source_revision: "synthetic-order-rust@parallel".to_owned(),
        instrumentation_version: env!("CARGO_PKG_VERSION").to_owned(),
        workload_id: "m6-primary-gold-order".to_owned(),
        sampling_policy: "always_on".to_owned(),
        ..GraphPolicy::from_run(&candidate_norm)
    };

    let baseline_graphs =
        build_run_graphs(&baseline_norm, &baseline_policy).expect("build baseline graph");
    let candidate_graphs =
        build_run_graphs(&candidate_norm, &candidate_policy).expect("build candidate graph");
    assert_eq!(baseline_graphs.len(), 1);
    assert_eq!(candidate_graphs.len(), 1);
    assert!(baseline_graphs[0].is_dag);
    assert!(candidate_graphs[0].is_dag);

    let baseline_snapshot = &baseline_graphs[0].snapshot;
    let candidate_snapshot = &candidate_graphs[0].snapshot;

    let baseline_cp = critical_path(baseline_snapshot, None).expect("baseline critical_path");
    let candidate_cp = critical_path(candidate_snapshot, None).expect("candidate critical_path");
    assert!(
        baseline_cp.observed_wall_duration_ns > candidate_cp.observed_wall_duration_ns,
        "expected observed baseline wall duration ({} ns) > candidate ({} ns)",
        baseline_cp.observed_wall_duration_ns,
        candidate_cp.observed_wall_duration_ns
    );

    let mappings = rust_operation_mappings();
    let comparison =
        compare(baseline_snapshot, candidate_snapshot, &mappings).expect("compare graphs");
    assert_eq!(
        comparison.unmatched_baseline_operations,
        Vec::<String>::new()
    );
    assert_eq!(
        comparison.unmatched_candidate_operations,
        Vec::<String>::new()
    );
    let base_dist = comparison
        .matched_success_baseline
        .as_ref()
        .expect("baseline matched success distribution");
    let cand_dist = comparison
        .matched_success_candidate
        .as_ref()
        .expect("candidate matched success distribution");
    assert_eq!(base_dist.sample_count, 1);
    assert_eq!(cand_dist.sample_count, 1);
    assert!(
        cand_dist.p50_ns < base_dist.p50_ns,
        "expected candidate p50 ({} ns) < baseline p50 ({} ns)",
        cand_dist.p50_ns,
        base_dist.p50_ns
    );

    // =========================================================================
    // Stage E: Policy-Gated Randomized Interleaved A/B Experiment
    // =========================================================================
    let manifest = ExperimentManifest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: "m6-synthetic-order-parallel-checks".to_owned(),
        approved: true,
        target: "examples/synthetic-order-rust".to_owned(),
        action: "ab_benchmark_compare".to_owned(),
        limits: ExperimentLimits {
            max_duration_secs: 300,
            max_cpu_millicores: None,
            max_memory_bytes: None,
            max_error_rate_bps: 0,
            allow_external_writes: false,
        },
        expires_at_utc: EXPERIMENT_EXPIRES_UTC.to_owned(),
        rollback_plan: "Set OrderServiceConfig.sequential_checks = true and re-verify 12/12 parity suite."
            .to_owned(),
        owner: "systemcircuit-experiment-engineer".to_owned(),
        environment: "local".to_owned(),
        hypothesis: format!(
            "HYPOTHESIS: Awaiting check_inventory ({INVENTORY_DELAY_MS}ms) and authorize_payment \
             ({PAYMENT_DELAY_MS}ms) concurrently via tokio::join! reduces POST /orders mean latency \
             by at least 3.0 ms with 0% parity regressions and 0% error-rate increase."
        ),
        provenance: EvidenceClass::Experimental,
        artifact_hashes: BTreeMap::new(),
    };

    let policy = EnvironmentPolicy::default();
    let experiment_result = run_interleaved_experiment(
        &manifest,
        &policy,
        EXPERIMENT_NOW_UTC,
        &candidate_parity,
        REPEATS_PER_ARM,
        EXPERIMENT_SEED,
        MIN_PRACTICAL_IMPROVEMENT_NS,
        |arm, repeat_idx| {
            let (measurement, _) = measure_arm_repeat(
                &rt,
                arm,
                repeat_idx,
                &primary_payload_bytes,
                REQUESTS_PER_REPEAT,
            );
            measurement
        },
    )
    .expect("run_interleaved_experiment");

    assert_eq!(experiment_result.decision, ExperimentDecision::Promote);
    assert!(!experiment_result.aborted);
    assert!(experiment_result.parity_passed);
    let mean_ci = experiment_result
        .mean_diff_ns_ci
        .as_ref()
        .expect("mean_diff_ns_ci must be present");
    assert!(
        mean_ci.ci_high_ns < -MIN_PRACTICAL_IMPROVEMENT_NS_F64,
        "expected 95% bootstrap CI upper bound ({:.0} ns) < -3,000,000 ns",
        mean_ci.ci_high_ns
    );

    let baseline_means: Vec<u64> = experiment_result
        .baseline_runs
        .iter()
        .map(|r| r.mean_ns)
        .collect();
    let candidate_means: Vec<u64> = experiment_result
        .candidate_runs
        .iter()
        .map(|r| r.mean_ns)
        .collect();
    let baseline_mean_of_means = mean_ns(&baseline_means);
    let candidate_mean_of_means = mean_ns(&candidate_means);

    // =========================================================================
    // Stage E (Holdout Workload): VIP Multi-Item Order Parity + Speedup Check
    // =========================================================================
    let holdout_payload = json!({
        "customer_tier": "vip",
        "items": [
            { "sku": "VIP-ALPHA", "quantity": 3, "unit_price_cents": 4200 },
            { "sku": "VIP-BETA", "quantity": 2, "unit_price_cents": 7900 },
            { "sku": "VIP-GAMMA", "quantity": 1, "unit_price_cents": 15000 }
        ]
    });
    let holdout_payload_bytes =
        serde_json::to_vec(&holdout_payload).expect("serialize holdout payload");

    let holdout_schedule = generate_interleaved_schedule(REPEATS_PER_ARM, HOLDOUT_SEED);
    let mut holdout_baseline_means = Vec::with_capacity(REPEATS_PER_ARM);
    let mut holdout_candidate_means = Vec::with_capacity(REPEATS_PER_ARM);
    let mut holdout_baseline_responses = Vec::new();
    let mut holdout_candidate_responses = Vec::new();
    let mut b_idx = 0;
    let mut c_idx = 0;

    for arm in holdout_schedule {
        match arm {
            Arm::Baseline => {
                let (m, resps) = measure_arm_repeat(
                    &rt,
                    Arm::Baseline,
                    b_idx,
                    &holdout_payload_bytes,
                    REQUESTS_PER_REPEAT,
                );
                b_idx += 1;
                assert_eq!(m.failed_requests, 0);
                holdout_baseline_means.push(m.mean_ns);
                holdout_baseline_responses.extend(resps);
            }
            Arm::Candidate => {
                let (m, resps) = measure_arm_repeat(
                    &rt,
                    Arm::Candidate,
                    c_idx,
                    &holdout_payload_bytes,
                    REQUESTS_PER_REPEAT,
                );
                c_idx += 1;
                assert_eq!(m.failed_requests, 0);
                holdout_candidate_means.push(m.mean_ns);
                holdout_candidate_responses.extend(resps);
            }
        }
    }

    assert_eq!(
        holdout_baseline_responses.len(),
        holdout_candidate_responses.len()
    );
    let mut holdout_parity_passed = 0;
    for (base_resp, cand_resp) in holdout_baseline_responses
        .iter()
        .zip(holdout_candidate_responses.iter())
    {
        let diffs = compare_order_response(base_resp, cand_resp, true);
        assert!(
            diffs.is_empty(),
            "holdout parity mismatch between baseline and candidate: {diffs:?}"
        );
        holdout_parity_passed += 1;
    }

    let holdout_ci = bootstrap_ci_diff_mean_ns(
        &holdout_baseline_means,
        &holdout_candidate_means,
        DEFAULT_BOOTSTRAP_RESAMPLES,
        HOLDOUT_SEED ^ 0xA5A5_5A5A_1234_5678,
    );
    assert!(
        holdout_ci.ci_high_ns < -MIN_PRACTICAL_IMPROVEMENT_NS_F64,
        "holdout 95% bootstrap CI upper bound ({:.0} ns) must be < -3,000,000 ns",
        holdout_ci.ci_high_ns
    );

    let holdout_summary = HoldoutSummary {
        scenario_id: "m6-holdout-vip-multi-item".to_owned(),
        repeats_per_arm: REPEATS_PER_ARM,
        requests_per_repeat: REQUESTS_PER_REPEAT,
        parity_checks_total: holdout_baseline_responses.len(),
        parity_checks_passed: holdout_parity_passed,
        baseline_mean_of_means_ns: mean_ns(&holdout_baseline_means),
        candidate_mean_of_means_ns: mean_ns(&holdout_candidate_means),
        mean_diff_ns_ci: holdout_ci.clone(),
        evidence_class: EvidenceClass::Experimental,
    };

    // =========================================================================
    // Evidence Bundle Generation & SHA-256 Integrity Verification
    // =========================================================================
    let hypothesis_md = format!(
        "# Hypothesis — {RUN_ID}\n\n\
         - **Evidence Class**: `HYPOTHESIS`\n\
         - **Target**: `examples/synthetic-order-rust` (`POST /orders`)\n\
         - **Change**: Replace sequential `.await` of `check_inventory` ({INVENTORY_DELAY_MS}ms) \
           and `authorize_payment` ({PAYMENT_DELAY_MS}ms) with concurrent `tokio::join!`.\n\
         - **Minimum Practical Effect**: >= 3.0 ms mean latency reduction (95% bootstrap CI upper bound < -3,000,000 ns).\n\
         - **Constraints**: 12/12 golden contract parity, 0% error rate, holdout VIP multi-item parity and speedup.\n"
    );

    let decision_md = format!(
        "# Decision — {RUN_ID}\n\n\
         - **Decision**: `PROMOTE` (`ExperimentDecision::Promote`)\n\
         - **Evidence Class**: `EXPERIMENTAL` (primary + holdout A/B), `OBSERVED` (parity + OTLP traces)\n\
         - **Parity Gate**: 12/12 baseline, 12/12 candidate, {}/{} holdout\n\
         - **Primary Workload (EXPERIMENTAL, {REPEATS_PER_ARM}x{REQUESTS_PER_REPEAT})**:\n\
           - Baseline mean of run means: {:.3} ms ({baseline_mean_of_means} ns)\n\
           - Candidate mean of run means: {:.3} ms ({candidate_mean_of_means} ns)\n\
           - Mean diff (candidate - baseline): {:.3} ms, 95% bootstrap CI [{:.3} ms, {:.3} ms]\n\
         - **Holdout Workload (EXPERIMENTAL, VIP 3-item, {REPEATS_PER_ARM}x{REQUESTS_PER_REPEAT})**:\n\
           - Baseline mean of run means: {:.3} ms ({} ns)\n\
           - Candidate mean of run means: {:.3} ms ({} ns)\n\
           - Mean diff (candidate - baseline): {:.3} ms, 95% bootstrap CI [{:.3} ms, {:.3} ms]\n\
         - **Observed Graph Evidence (OBSERVED)**:\n\
           - Baseline trace wall duration: {:.3} ms ({} ns)\n\
           - Candidate trace wall duration: {:.3} ms ({} ns)\n",
        holdout_summary.parity_checks_passed,
        holdout_summary.parity_checks_total,
        ns_to_ms(baseline_mean_of_means),
        ns_to_ms(candidate_mean_of_means),
        mean_ci.observed_diff_ns / 1_000_000.0,
        mean_ci.ci_low_ns / 1_000_000.0,
        mean_ci.ci_high_ns / 1_000_000.0,
        ns_to_ms(holdout_summary.baseline_mean_of_means_ns),
        holdout_summary.baseline_mean_of_means_ns,
        ns_to_ms(holdout_summary.candidate_mean_of_means_ns),
        holdout_summary.candidate_mean_of_means_ns,
        holdout_ci.observed_diff_ns / 1_000_000.0,
        holdout_ci.ci_low_ns / 1_000_000.0,
        holdout_ci.ci_high_ns / 1_000_000.0,
        ns_to_ms(baseline_cp.observed_wall_duration_ns),
        baseline_cp.observed_wall_duration_ns,
        ns_to_ms(candidate_cp.observed_wall_duration_ns),
        candidate_cp.observed_wall_duration_ns,
    );

    let bundle_inputs = BundleInputs {
        manifest: &manifest,
        parity: &candidate_parity,
        result: &experiment_result,
        baseline_otlp_bytes: &baseline_otlp_bytes,
        candidate_otlp_bytes: &candidate_otlp_bytes,
        baseline_graph: baseline_snapshot,
        candidate_graph: candidate_snapshot,
        comparison: &comparison,
        holdout: &holdout_summary,
        hypothesis_md: &hypothesis_md,
        decision_md: &decision_md,
    };

    // Always write and verify in a temporary store during normal `cargo test`.
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_root = std::env::temp_dir().join(format!(
        "systemcircuit-m6-dogfood-{}-{nonce}",
        std::process::id()
    ));
    let temp_manifest = write_and_verify_full_bundle(&temp_root, RUN_ID, &bundle_inputs);
    assert!(
        temp_manifest.artifacts.len() >= 11,
        "expected >= 11 hashed artifacts in bundle, got {}",
        temp_manifest.artifacts.len()
    );
    let _ = std::fs::remove_dir_all(&temp_root);

    // When SYSTEMCIRCUIT_WRITE_RUN_BUNDLE=1, also persist and verify under `<repo>/runs/m6-synthetic-order-opt/`.
    let mut persisted_bundle_path: Option<PathBuf> = None;
    if std::env::var("SYSTEMCIRCUIT_WRITE_RUN_BUNDLE").as_deref() == Ok("1") {
        let runs_root = repo_root().join("runs");
        let persisted_manifest = write_and_verify_full_bundle(&runs_root, RUN_ID, &bundle_inputs);
        persisted_bundle_path = Some(runs_root.join(RUN_ID));
        eprintln!(
            "[M6] Persisted SHA-256 verified bundle ({} artifacts) at: {}",
            persisted_manifest.artifacts.len(),
            runs_root.join(RUN_ID).display()
        );
    }

    eprintln!("=== M6 R3 Synthetic Migration Dogfood Results ===");
    eprintln!(
        "Stage A/B Parity (OBSERVED): baseline={}/12, candidate={}/12",
        baseline_parity.passed_vectors, candidate_parity.passed_vectors
    );
    eprintln!(
        "Stage C/D Graph (OBSERVED): baseline_wall={:.3}ms ({}ns), candidate_wall={:.3}ms ({}ns)",
        ns_to_ms(baseline_cp.observed_wall_duration_ns),
        baseline_cp.observed_wall_duration_ns,
        ns_to_ms(candidate_cp.observed_wall_duration_ns),
        candidate_cp.observed_wall_duration_ns,
    );
    eprintln!(
        "Stage E Primary A/B (EXPERIMENTAL, {}x{}): baseline_mean={:.3}ms ({}ns), candidate_mean={:.3}ms ({}ns), diff={:.3}ms, 95% CI=[{:.3}ms, {:.3}ms], decision={:?}",
        REPEATS_PER_ARM,
        REQUESTS_PER_REPEAT,
        ns_to_ms(baseline_mean_of_means),
        baseline_mean_of_means,
        ns_to_ms(candidate_mean_of_means),
        candidate_mean_of_means,
        mean_ci.observed_diff_ns / 1_000_000.0,
        mean_ci.ci_low_ns / 1_000_000.0,
        mean_ci.ci_high_ns / 1_000_000.0,
        experiment_result.decision,
    );
    eprintln!(
        "Stage E Holdout VIP (EXPERIMENTAL, {}x{}): parity={}/{}, baseline_mean={:.3}ms ({}ns), candidate_mean={:.3}ms ({}ns), diff={:.3}ms, 95% CI=[{:.3}ms, {:.3}ms]",
        REPEATS_PER_ARM,
        REQUESTS_PER_REPEAT,
        holdout_summary.parity_checks_passed,
        holdout_summary.parity_checks_total,
        ns_to_ms(holdout_summary.baseline_mean_of_means_ns),
        holdout_summary.baseline_mean_of_means_ns,
        ns_to_ms(holdout_summary.candidate_mean_of_means_ns),
        holdout_summary.candidate_mean_of_means_ns,
        holdout_ci.observed_diff_ns / 1_000_000.0,
        holdout_ci.ci_low_ns / 1_000_000.0,
        holdout_ci.ci_high_ns / 1_000_000.0,
    );
    if let Some(path) = persisted_bundle_path {
        eprintln!("Bundle path: {}", path.display());
    }
}
