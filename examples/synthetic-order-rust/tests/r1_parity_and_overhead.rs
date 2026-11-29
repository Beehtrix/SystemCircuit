//! B11 (Behavioral Parity Runner) and B13 (R1 Instrumentation Overhead Benchmark) integration tests.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{json, Value};
use synthetic_order_rust::{build_router, OrderServiceConfig, OtlpJsonSpanLayer};
use systemcircuit_experiments::{
    bootstrap_ci_diff_mean_ns, compare_order_response, generate_interleaved_schedule, mean_ns,
    percentile_ns, Arm, ContractError, EvidenceClass, ParityReport, ParityVectorResult,
};
use tower::ServiceExt;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Registry;

#[derive(Debug, Deserialize)]
struct ContractFixture {
    vectors: Vec<GoldenVector>,
    broken_parity_expectation: BrokenParityExpectation,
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

#[derive(Debug, Deserialize)]
struct BrokenParityExpectation {
    expected_failing_vector_ids: Vec<String>,
}

fn contract_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("migration")
        .join("order-api-contract.v1.json")
}

fn load_contract_fixture() -> ContractFixture {
    let path = contract_fixture_path();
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
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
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
            send_json_request(&app, method, &vector.path, req_bytes.as_deref()).await;

        let mut diffs = Vec::new();
        let actual_status = status.as_u16();
        if actual_status != vector.expected_status {
            diffs.push(format!(
                "status: expected {}, got {actual_status}",
                vector.expected_status
            ));
        }

        let parsed_body: Result<Value, _> = serde_json::from_slice(&bytes);
        match parsed_body {
            Ok(actual_json) => {
                if let Some(expected_order) = &vector.expected_order {
                    diffs.extend(compare_order_response(expected_order, &actual_json, true));

                    if vector.verify_get_after_create && diffs.is_empty() {
                        if let Some(order_id) = actual_json.get("order_id").and_then(Value::as_str)
                        {
                            let get_path = format!("/orders/{order_id}");
                            let (get_status, get_bytes) =
                                send_json_request(&app, Method::GET, &get_path, None).await;
                            if get_status != StatusCode::OK {
                                diffs.push(format!(
                                    "GET {get_path}: expected 200, got {get_status}"
                                ));
                            } else if let Ok(fetched_json) =
                                serde_json::from_slice::<Value>(&get_bytes)
                            {
                                // GET after POST must preserve exact order_id as well.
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

#[tokio::test]
async fn b11_parity_runner_enforces_hard_gate_on_normal_and_broken_routers() {
    let fixture = load_contract_fixture();
    assert_eq!(fixture.vectors.len(), 12, "expected 12 golden vectors");

    // 1. Normal Rust router must pass all 12 vectors and clear the hard parity gate.
    let normal_report = run_parity_suite(
        "synthetic-order-rust",
        OrderServiceConfig::default(),
        &fixture,
    )
    .await;
    assert_eq!(normal_report.total_vectors, 12);
    assert_eq!(normal_report.passed_vectors, 12);
    assert_eq!(normal_report.failed_vectors, 0);
    assert!(normal_report.all_passed);
    assert_eq!(normal_report.evidence_class, EvidenceClass::Observed);
    assert!(
        normal_report.enforce_gate().is_ok(),
        "normal router must pass parity gate: {normal_report:?}"
    );

    // 2. Intentionally broken parity router must fail >= 2 vectors and trip the hard parity gate.
    let broken_report = run_parity_suite(
        "synthetic-order-rust-broken-parity",
        OrderServiceConfig {
            broken_parity: true,
            ..OrderServiceConfig::default()
        },
        &fixture,
    )
    .await;
    assert_eq!(broken_report.total_vectors, 12);
    assert!(!broken_report.all_passed);
    assert!(
        broken_report.failed_vectors >= 2,
        "broken parity router must fail at least 2 gold-tier vectors, got {}",
        broken_report.failed_vectors
    );
    assert_eq!(broken_report.evidence_class, EvidenceClass::Observed);

    let failing_ids: Vec<&str> = broken_report
        .results
        .iter()
        .filter(|r| !r.passed)
        .map(|r| r.vector_id.as_str())
        .collect();
    let expected_failing_ids: Vec<&str> = fixture
        .broken_parity_expectation
        .expected_failing_vector_ids
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(failing_ids, expected_failing_ids);

    let gate_err = broken_report
        .enforce_gate()
        .expect_err("broken parity router MUST fail ParityReport::enforce_gate()");
    assert!(matches!(gate_err, ContractError::Validation(_)));
}

struct RunMeasurement {
    mean_latency_ns: u64,
    p50_latency_ns: u64,
    p95_latency_ns: u64,
    matched_successes: usize,
    total_requests: usize,
    captured_spans: usize,
}

async fn execute_benchmark_run(
    arm: Arm,
    requests_per_run: usize,
    payload_bytes: &[u8],
) -> RunMeasurement {
    let app = build_router(OrderServiceConfig {
        broken_parity: false,
        inventory_delay_ms: 0,
        payment_delay_ms: 0,
        ..OrderServiceConfig::default()
    });

    let mut otlp_layer: Option<OtlpJsonSpanLayer> = None;
    let _guard = match arm {
        Arm::Baseline => {
            let guard = tracing::subscriber::set_default(NoSubscriber::default());
            tracing::callsite::rebuild_interest_cache();
            guard
        }
        Arm::Candidate => {
            let layer = OtlpJsonSpanLayer::new("synthetic-order");
            let subscriber = Registry::default().with(layer.clone());
            let guard = tracing::subscriber::set_default(subscriber);
            tracing::callsite::rebuild_interest_cache();
            otlp_layer = Some(layer);
            guard
        }
    };

    let mut success_latencies_ns = Vec::with_capacity(requests_per_run);
    let mut all_latencies_ns = Vec::with_capacity(requests_per_run);

    for _ in 0..requests_per_run {
        let start = Instant::now();
        let (status, _body) =
            send_json_request(&app, Method::POST, "/orders", Some(payload_bytes)).await;
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        all_latencies_ns.push(elapsed_ns);
        if status == StatusCode::CREATED {
            success_latencies_ns.push(elapsed_ns);
        }
    }

    let captured_spans = otlp_layer
        .as_ref()
        .map_or(0, OtlpJsonSpanLayer::captured_span_count);

    success_latencies_ns.sort_unstable();
    let mean_latency_ns = mean_ns(&success_latencies_ns);
    let p50_latency_ns = percentile_ns(&success_latencies_ns, 5_000);
    let p95_latency_ns = percentile_ns(&success_latencies_ns, 9_500);

    RunMeasurement {
        mean_latency_ns,
        p50_latency_ns,
        p95_latency_ns,
        matched_successes: success_latencies_ns.len(),
        total_requests: all_latencies_ns.len(),
        captured_spans,
    }
}

#[derive(Default)]
struct ArmAccumulator {
    run_means: Vec<u64>,
    run_p50s: Vec<u64>,
    run_p95s: Vec<u64>,
    matched_successes: usize,
    total_requests: usize,
}

impl ArmAccumulator {
    fn record(&mut self, run: &RunMeasurement) {
        self.run_means.push(run.mean_latency_ns);
        self.run_p50s.push(run.p50_latency_ns);
        self.run_p95s.push(run.p95_latency_ns);
        self.matched_successes += run.matched_successes;
        self.total_requests += run.total_requests;
    }
}

#[tokio::test]
async fn b13_r1_instrumentation_overhead_interleaved_ab_benchmark() {
    const REPEATS: usize = 7;
    const WARMUP_REQUESTS: usize = 40;
    const REQUESTS_PER_RUN: usize = 200;
    const BOOTSTRAP_RESAMPLES: usize = 2_000;
    const SCHEDULE_SEED: u64 = 0x5157_C13C_0000_0013;
    const BOOTSTRAP_SEED: u64 = 0xB007_5749_0000_0013;
    const EXPECTED_SPANS_PER_ORDER: usize = 6;

    let payload = json!({
        "customer_tier": "gold",
        "items": [
            { "sku": "WIDGET-001", "quantity": 2, "unit_price_cents": 5000 },
            { "sku": "GADGET-002", "quantity": 1, "unit_price_cents": 2000 }
        ]
    });
    let payload_bytes = serde_json::to_vec(&payload).expect("serialize benchmark payload");

    // Warm up both arms before timed interleaved repeats (cold-start excluded from warmed runs).
    let warmup_base = execute_benchmark_run(Arm::Baseline, WARMUP_REQUESTS, &payload_bytes).await;
    let warmup_cand = execute_benchmark_run(Arm::Candidate, WARMUP_REQUESTS, &payload_bytes).await;
    assert_eq!(warmup_base.matched_successes, WARMUP_REQUESTS);
    assert_eq!(warmup_cand.matched_successes, WARMUP_REQUESTS);
    assert_eq!(
        warmup_cand.captured_spans,
        WARMUP_REQUESTS * EXPECTED_SPANS_PER_ORDER
    );

    let schedule = generate_interleaved_schedule(REPEATS, SCHEDULE_SEED);
    assert_eq!(schedule.len(), REPEATS * 2);

    let mut baseline = ArmAccumulator::default();
    let mut candidate = ArmAccumulator::default();

    for &arm in &schedule {
        let run = execute_benchmark_run(arm, REQUESTS_PER_RUN, &payload_bytes).await;
        assert_eq!(run.total_requests, REQUESTS_PER_RUN);
        assert_eq!(run.matched_successes, REQUESTS_PER_RUN);

        match arm {
            Arm::Baseline => {
                assert_eq!(run.captured_spans, 0);
                baseline.record(&run);
            }
            Arm::Candidate => {
                assert_eq!(
                    run.captured_spans,
                    REQUESTS_PER_RUN * EXPECTED_SPANS_PER_ORDER,
                    "OtlpJsonSpanLayer must capture all 6 spans per order request"
                );
                candidate.record(&run);
            }
        }
    }

    assert_eq!(baseline.run_means.len(), REPEATS);
    assert_eq!(candidate.run_means.len(), REPEATS);

    let mean_ci = bootstrap_ci_diff_mean_ns(
        &baseline.run_means,
        &candidate.run_means,
        BOOTSTRAP_RESAMPLES,
        BOOTSTRAP_SEED,
    );
    let p95_ci = bootstrap_ci_diff_mean_ns(
        &baseline.run_p95s,
        &candidate.run_p95s,
        BOOTSTRAP_RESAMPLES,
        BOOTSTRAP_SEED + 1,
    );

    // Statistical pipeline invariants (do NOT fail on noisy VM / debug overhead > 5%; report honestly).
    assert_eq!(mean_ci.arm_a_runs, REPEATS);
    assert_eq!(mean_ci.arm_b_runs, REPEATS);
    assert_eq!(mean_ci.resamples, BOOTSTRAP_RESAMPLES);
    assert!(mean_ci.ci_low_ns <= mean_ci.ci_high_ns);
    assert!(p95_ci.ci_low_ns <= p95_ci.ci_high_ns);
    assert!(baseline.run_means.iter().all(|&v| v > 0));
    assert!(candidate.run_means.iter().all(|&v| v > 0));

    print_overhead_report(&OverheadSummary {
        repeats: REPEATS,
        warmup_requests: WARMUP_REQUESTS,
        requests_per_run: REQUESTS_PER_RUN,
        schedule_seed: SCHEDULE_SEED,
        disabled_successes: baseline.matched_successes,
        disabled_total: baseline.total_requests,
        enabled_successes: candidate.matched_successes,
        enabled_total: candidate.total_requests,
        baseline_mean_ns: mean_ns(&baseline.run_means),
        candidate_mean_ns: mean_ns(&candidate.run_means),
        baseline_p50_mean_ns: mean_ns(&baseline.run_p50s),
        candidate_p50_mean_ns: mean_ns(&candidate.run_p50s),
        baseline_p95_mean_ns: mean_ns(&baseline.run_p95s),
        candidate_p95_mean_ns: mean_ns(&candidate.run_p95s),
        mean_ci: &mean_ci,
        p95_ci: &p95_ci,
    });
}

struct OverheadSummary<'a> {
    repeats: usize,
    warmup_requests: usize,
    requests_per_run: usize,
    schedule_seed: u64,
    disabled_successes: usize,
    disabled_total: usize,
    enabled_successes: usize,
    enabled_total: usize,
    baseline_mean_ns: u64,
    candidate_mean_ns: u64,
    baseline_p50_mean_ns: u64,
    candidate_p50_mean_ns: u64,
    baseline_p95_mean_ns: u64,
    candidate_p95_mean_ns: u64,
    mean_ci: &'a systemcircuit_experiments::BootstrapInterval,
    p95_ci: &'a systemcircuit_experiments::BootstrapInterval,
}

fn print_overhead_report(s: &OverheadSummary<'_>) {
    let build_profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };

    println!("\n=== B13 R1 Instrumentation Overhead Benchmark [OBSERVED] ===");
    println!("evidence_class        : {:?}", EvidenceClass::Observed);
    println!("build_profile         : {build_profile}");
    println!(
        "protocol              : interleaved A/B, repeats={}/arm, warmup={}/arm, requests/run={}, simulated_delay_ms=0",
        s.repeats, s.warmup_requests, s.requests_per_run
    );
    println!("schedule_seed         : 0x{:016x}", s.schedule_seed);
    println!(
        "bootstrap_resamples   : {} (over independent run means)",
        s.mean_ci.resamples
    );
    println!(
        "matched_successes     : baseline={}/{}, candidate={}/{}",
        s.disabled_successes, s.disabled_total, s.enabled_successes, s.enabled_total
    );
    println!(
        "baseline_disabled     : mean={}ns, p50={}ns, p95={}ns",
        s.baseline_mean_ns, s.baseline_p50_mean_ns, s.baseline_p95_mean_ns
    );
    println!(
        "candidate_enabled     : mean={}ns, p50={}ns, p95={}ns",
        s.candidate_mean_ns, s.candidate_p50_mean_ns, s.candidate_p95_mean_ns
    );
    println!(
        "mean_overhead_diff    : {:+.1}ns ({:+.2}%), 95% CI [{:+.1}ns, {:+.1}ns] ([{:+.2}%, {:+.2}%])",
        s.mean_ci.observed_diff_ns,
        s.mean_ci.relative_diff_pct,
        s.mean_ci.ci_low_ns,
        s.mean_ci.ci_high_ns,
        s.mean_ci.relative_ci_low_pct,
        s.mean_ci.relative_ci_high_pct
    );
    println!(
        "p95_overhead_diff     : {:+.1}ns ({:+.2}%), 95% CI [{:+.1}ns, {:+.1}ns] ([{:+.2}%, {:+.2}%])",
        s.p95_ci.observed_diff_ns,
        s.p95_ci.relative_diff_pct,
        s.p95_ci.ci_low_ns,
        s.p95_ci.ci_high_ns,
        s.p95_ci.relative_ci_low_pct,
        s.p95_ci.relative_ci_high_pct
    );
    println!(
        "provisional_5pct_gate : {}",
        if s.mean_ci.relative_diff_pct <= 5.0 {
            "MET (observed mean overhead <= 5.0%)"
        } else {
            "EXCEEDED (reported honestly per METHODOLOGY.md; note 0ms-sleep synthetic hot path + in-memory OTLP capture)"
        }
    );
    println!("============================================================\n");
}
