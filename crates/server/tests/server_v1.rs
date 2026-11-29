//! Integration tests for the SystemCircuit localhost-only HTTP v1 API server.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use prost::Message;
use systemcircuit_analysis::{attribute_trace, critical_path};
use systemcircuit_contracts::{
    ComparisonReport, ContractError, EvidenceClass, ExperimentLimits, ExperimentManifest,
    GraphSnapshot, NodeDurationOverride, SimulationRequest, SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_ingest::otlp_proto::{
    AnyValue as ProtoAnyValue, ExportTraceServiceRequest as ProtoExportTraceServiceRequest,
    InstrumentationScope as ProtoInstrumentationScope, KeyValue as ProtoKeyValue,
    Resource as ProtoResource, ResourceSpans as ProtoResourceSpans, ScopeSpans as ProtoScopeSpans,
    Span as ProtoSpan, Status as ProtoStatus,
};
use systemcircuit_server::{
    build_router, validate_bind_addr, ApiErrorBody, ComparisonApiRequest, EvidenceResponse,
    ExperimentExecuteResponse, ExperimentPlanResponse, GraphDetailResponse, HealthResponse,
    ImportAcceptedResponse, ImportJob, ImportJobStatus, ListRunsResponse, OtlpTraceResponse,
    ServerConfig, SimulationApiRequest, HEADER_IDEMPOTENCY_KEY, HEADER_RUN_ID,
};
use systemcircuit_simulation::WARNING_SIMULATION_PATH_SWITCHED;
use systemcircuit_store::{LocalRunStore, RunManifest};
use tower::ServiceExt;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-server-test-{}-{}-{seq}",
            label,
            std::process::id()
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_worked_example_snapshot(run_id: &str) -> GraphSnapshot {
    let fixture = workspace_root().join("fixtures/synthetic/worked_example.json");
    let raw = fs::read(&fixture).expect("read worked_example.json");
    let mut snapshot: GraphSnapshot =
        serde_json::from_slice(&raw).expect("parse worked_example.json");
    run_id.clone_into(&mut snapshot.run_id);
    snapshot
}

fn seed_run(store: &LocalRunStore, snapshot: &GraphSnapshot) {
    store
        .init_run(
            &snapshot.run_id,
            &snapshot.source_revision,
            &snapshot.workload_id,
        )
        .expect("init run");
    let path_result = critical_path(snapshot, None).expect("critical path");
    let attribution = attribute_trace(snapshot, &path_result).expect("attribution");

    let tid = &snapshot.trace_id;
    store
        .write_json_artifact(&snapshot.run_id, &format!("graphs/{tid}.json"), snapshot)
        .expect("write graph");
    store
        .write_json_artifact(
            &snapshot.run_id,
            &format!("analysis/{tid}.path.json"),
            &path_result,
        )
        .expect("write path");
    store
        .write_json_artifact(
            &snapshot.run_id,
            &format!("analysis/{tid}.attribution.json"),
            &attribution,
        )
        .expect("write attribution");
}

async fn read_json_body<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("deserialize JSON response body")
}

#[test]
fn localhost_bind_guard_rejects_non_loopback_by_default() {
    let default_cfg = ServerConfig::default();
    assert_eq!(
        default_cfg.bind_addr,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8090)
    );
    assert!(!default_cfg.allow_non_loopback);
    assert!(validate_bind_addr(&default_cfg).is_ok());

    let ipv6_loopback = ServerConfig {
        bind_addr: SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 8090),
        ..ServerConfig::default()
    };
    assert!(validate_bind_addr(&ipv6_loopback).is_ok());

    let wildcard_default = ServerConfig {
        bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8090),
        allow_non_loopback: false,
        ..ServerConfig::default()
    };
    let err = validate_bind_addr(&wildcard_default).expect_err("0.0.0.0 must be rejected");
    assert!(
        matches!(err, ContractError::PermissionDenied(_)),
        "expected PermissionDenied, got {err:?}"
    );

    let wildcard_opt_in = ServerConfig {
        bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8090),
        allow_non_loopback: true,
        ..ServerConfig::default()
    };
    assert!(validate_bind_addr(&wildcard_opt_in).is_ok());
}

#[tokio::test]
async fn health_and_runs_and_manifest_and_graph_endpoints() {
    let tmp = TempTestDir::new("read-endpoints");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let snapshot = load_worked_example_snapshot("worked-run-01");
    seed_run(&store, &snapshot);

    let app = build_router(store);

    // 1. GET /v1/health
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let health: HealthResponse = read_json_body(resp).await;
    assert_eq!(health.status, "ok");
    assert_eq!(health.schema_version, SCHEMA_VERSION_V1);

    // 2. GET /v1/runs
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let runs: ListRunsResponse = read_json_body(resp).await;
    assert_eq!(runs.runs, vec!["worked-run-01".to_owned()]);

    // 3. GET /v1/runs/{run_id}/manifest
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs/worked-run-01/manifest")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let manifest: RunManifest = read_json_body(resp).await;
    assert_eq!(manifest.run_id, "worked-run-01");
    assert_eq!(manifest.schema_version, SCHEMA_VERSION_V1);

    // 4. GET /v1/runs/{run_id}/graphs/{trace_id}
    let trace_id = &snapshot.trace_id;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/runs/worked-run-01/graphs/{trace_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let detail: GraphDetailResponse = read_json_body(resp).await;
    assert_eq!(detail.graph.trace_id, *trace_id);
    assert_eq!(detail.critical_path.critical_path_duration_ns, 100_000_000);
    assert!(
        !detail.attribution.operations.is_empty(),
        "expected non-empty attribution operations"
    );

    // 5. Missing trace -> 404 NOT_FOUND with typed error JSON
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs/worked-run-01/graphs/nonexistent-trace")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let err: ApiErrorBody = read_json_body(resp).await;
    assert_eq!(err.code, "TRACE_NOT_FOUND");
}

#[tokio::test]
async fn comparisons_and_simulations_endpoints() {
    let tmp = TempTestDir::new("compare-sim");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");

    let baseline = load_worked_example_snapshot("baseline-run");
    let mut candidate = load_worked_example_snapshot("candidate-run");
    // Make candidate branch_a 20ms faster (50ms instead of 70ms)
    candidate.nodes[1].duration_ns = 50_000_000;
    candidate.nodes[1].exclusive_duration_ns = Some(50_000_000);
    candidate.nodes[1].end_utc_ns = candidate.nodes[1].start_utc_ns + 50_000_000;

    seed_run(&store, &baseline);
    seed_run(&store, &candidate);

    let app = build_router(store);

    // 1. POST /v1/comparisons
    let cmp_req = ComparisonApiRequest {
        baseline_run_id: "baseline-run".to_owned(),
        candidate_run_id: "candidate-run".to_owned(),
        mapping: Vec::new(),
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/comparisons")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&cmp_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let report: ComparisonReport = read_json_body(resp).await;
    assert_eq!(report.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(report.baseline_run_id, "baseline-run");
    assert_eq!(report.candidate_run_id, "candidate-run");
    assert_eq!(report.provenance, EvidenceClass::Derived);

    // 2. POST /v1/simulations on worked_example.json: branch_a -> 30ms yields 70ms & path_switched
    let sim_req = SimulationApiRequest {
        run_id: "baseline-run".to_owned(),
        trace_id: baseline.trace_id.clone(),
        request: SimulationRequest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            request_id: "sim-http-01".to_owned(),
            run_id: "baseline-run".to_owned(),
            trace_id: baseline.trace_id.clone(),
            outcome_id: None,
            overrides: vec![NodeDurationOverride {
                node_id: "branch_a".to_owned(),
                target_duration_ns: 30_000_000,
            }],
        },
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/simulations")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&sim_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let simulation: SimulationResult = read_json_body(resp).await;
    assert_eq!(simulation.provenance, EvidenceClass::Simulated);
    assert_eq!(simulation.baseline_critical_path_ns, 100_000_000);
    assert_eq!(simulation.simulated_critical_path_ns, 70_000_000);
    assert_eq!(simulation.predicted_savings_ns, 30_000_000);
    assert!(simulation.path_switched);
    assert!(
        !simulation.assumptions.is_empty(),
        "expected explicit fixed-DAG modeling assumptions"
    );
    assert!(simulation
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_PATH_SWITCHED));
}

#[tokio::test]
async fn rejects_path_traversal_ids_with_400_bad_request() {
    let tmp = TempTestDir::new("traversal");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let snapshot = load_worked_example_snapshot("safe-run");
    seed_run(&store, &snapshot);

    let app = build_router(store);

    // Percent-encoded traversal in GET /v1/runs/{run_id}/graphs/{trace_id}
    for uri in [
        "/v1/runs/..%2Fescape/graphs/00000000000000000000000000000001",
        "/v1/runs/safe-run/graphs/..%2Fsecret",
        "/v1/runs/..%5Cescape/manifest",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 Bad Request for traversal URI '{uri}'"
        );
        let err: ApiErrorBody = read_json_body(resp).await;
        assert!(
            err.code == "INVALID_RUN_ID" || err.code == "INVALID_TRACE_ID",
            "unexpected error code for '{uri}': {}",
            err.code
        );
    }

    // Path traversal in POST /v1/simulations body
    let bad_sim = SimulationApiRequest {
        run_id: "../escape".to_owned(),
        trace_id: "00000000000000000000000000000001".to_owned(),
        request: SimulationRequest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            request_id: "sim-bad".to_owned(),
            run_id: "../escape".to_owned(),
            trace_id: "00000000000000000000000000000001".to_owned(),
            outcome_id: None,
            overrides: vec![NodeDurationOverride {
                node_id: "branch_a".to_owned(),
                target_duration_ns: 30_000_000,
            }],
        },
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/simulations")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&bad_sim).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let err: ApiErrorBody = read_json_body(resp).await;
    assert_eq!(err.code, "INVALID_RUN_ID");
}

fn sample_otlp_json_bytes() -> Vec<u8> {
    let fixture = workspace_root().join("fixtures/migration/traces/rust-order-gold.otlp.json");
    fs::read(&fixture).expect("read rust-order-gold.otlp.json")
}

fn sample_gzipped_otlp_protobuf_bytes() -> Vec<u8> {
    use systemcircuit_ingest::otlp_proto::any_value::Value as ProtoValue;

    let trace_id = vec![
        0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x00, 0xab,
        0xcd,
    ];
    let root_span_id = vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
    let child_span_id = vec![0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18];

    let req = ProtoExportTraceServiceRequest {
        resource_spans: vec![ProtoResourceSpans {
            resource: Some(ProtoResource {
                attributes: vec![ProtoKeyValue {
                    key: "service.name".to_owned(),
                    value: Some(ProtoAnyValue {
                        value: Some(ProtoValue::StringValue("proto-order-svc".to_owned())),
                    }),
                }],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ProtoScopeSpans {
                scope: Some(ProtoInstrumentationScope {
                    name: "systemcircuit-test".to_owned(),
                    version: "1.0.0".to_owned(),
                    attributes: Vec::new(),
                    dropped_attributes_count: 0,
                }),
                spans: vec![
                    ProtoSpan {
                        trace_id: trace_id.clone(),
                        span_id: root_span_id.clone(),
                        trace_state: String::new(),
                        parent_span_id: Vec::new(),
                        name: "order.create".to_owned(),
                        kind: 2,
                        start_time_unix_nano: 1_700_000_000_000_000_000,
                        end_time_unix_nano: 1_700_000_000_050_000_000,
                        attributes: Vec::new(),
                        dropped_attributes_count: 0,
                        links: Vec::new(),
                        status: Some(ProtoStatus {
                            message: String::new(),
                            code: 1,
                        }),
                    },
                    ProtoSpan {
                        trace_id,
                        span_id: child_span_id,
                        trace_state: String::new(),
                        parent_span_id: root_span_id,
                        name: "order.payment".to_owned(),
                        kind: 3,
                        start_time_unix_nano: 1_700_000_000_010_000_000,
                        end_time_unix_nano: 1_700_000_000_040_000_000,
                        attributes: Vec::new(),
                        dropped_attributes_count: 0,
                        links: Vec::new(),
                        status: Some(ProtoStatus {
                            message: String::new(),
                            code: 1,
                        }),
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };

    let encoded_proto = req.encode_to_vec();
    let mut gzip_writer = GzEncoder::new(Vec::new(), Compression::default());
    gzip_writer.write_all(&encoded_proto).expect("gzip write");
    gzip_writer.finish().expect("gzip finish")
}

fn sample_experiment_manifest(experiment_id: &str) -> ExperimentManifest {
    ExperimentManifest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: experiment_id.to_owned(),
        approved: true,
        target: "synthetic-order-rust".to_owned(),
        action: "ab_benchmark_compare".to_owned(),
        limits: ExperimentLimits {
            max_duration_secs: 300,
            max_cpu_millicores: Some(2000),
            max_memory_bytes: Some(256 * 1024 * 1024),
            max_error_rate_bps: 100,
            allow_external_writes: false,
        },
        expires_at_utc: "2026-12-31T23:59:59Z".to_owned(),
        rollback_plan: "Revert candidate revision and restore baseline".to_owned(),
        owner: "perf-eng@example.com".to_owned(),
        environment: "local".to_owned(),
        hypothesis: "Candidate reduces p95 latency by >= 5ms".to_owned(),
        provenance: EvidenceClass::Experimental,
        artifact_hashes: BTreeMap::new(),
    }
}

#[tokio::test]
async fn async_imports_with_idempotency_key_and_job_polling() {
    let tmp = TempTestDir::new("imports-jobs");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store);
    let payload = sample_otlp_json_bytes();

    // 1. POST /v1/imports with Idempotency-Key & X-SystemCircuit-Run-Id
    let resp1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports")
                .header("content-type", "application/json")
                .header(HEADER_IDEMPOTENCY_KEY, "idem-key-001")
                .header(HEADER_RUN_ID, "async-import-run-01")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp1.status(), StatusCode::ACCEPTED);
    let accepted1: ImportAcceptedResponse = read_json_body(resp1).await;
    assert_eq!(accepted1.run_id, "async-import-run-01");
    assert_ne!(accepted1.job_id, "");

    // 2. Duplicate POST /v1/imports with same Idempotency-Key returns same job_id without duplicating work
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports")
                .header("content-type", "application/json")
                .header(HEADER_IDEMPOTENCY_KEY, "idem-key-001")
                .header(HEADER_RUN_ID, "different-run-should-be-ignored")
                .body(Body::from(payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::ACCEPTED);
    let accepted2: ImportAcceptedResponse = read_json_body(resp2).await;
    assert_eq!(accepted2.job_id, accepted1.job_id);
    assert_eq!(accepted2.run_id, accepted1.run_id);

    // 3. Poll GET /v1/jobs/{job_id} until succeeded
    let mut final_job: Option<ImportJob> = None;
    for _ in 0..50 {
        let poll = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/jobs/{}", accepted1.job_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(poll.status(), StatusCode::OK);
        let job: ImportJob = read_json_body(poll).await;
        if job.status != ImportJobStatus::Queued {
            final_job = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let job = final_job.expect("import job should complete");
    assert_eq!(
        job.status,
        ImportJobStatus::Succeeded,
        "job failed: {:?}",
        job.error
    );
    assert_eq!(job.run_id, "async-import-run-01");
    assert_ne!(job.trace_ids, Vec::<String>::new());
    assert!(job.error.is_none());

    // 4. Unknown job -> 404 Not Found
    let missing = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/jobs/job-nonexistent")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let err: ApiErrorBody = read_json_body(missing).await;
    assert_eq!(err.code, "JOB_NOT_FOUND");
}

#[tokio::test]
async fn evidence_endpoint_verifies_integrity_and_detects_tampering() {
    let tmp = TempTestDir::new("evidence-tamper");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let snapshot = load_worked_example_snapshot("evidence-run-01");
    seed_run(&store, &snapshot);

    let app = build_router(store);

    // 1. Clean run -> 200 OK with integrity_verified = true
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/evidence/evidence-run-01")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let evidence: EvidenceResponse = read_json_body(ok_resp).await;
    assert_eq!(evidence.run_id, "evidence-run-01");
    assert!(evidence.integrity_verified);
    assert_eq!(evidence.manifest.run_id, "evidence-run-01");

    // 2. Missing run -> 404 Not Found
    let missing_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/evidence/no-such-run")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);

    // 3. Tamper with stored graph artifact -> 409 Conflict
    let graph_file = tmp
        .path()
        .join("evidence-run-01")
        .join("graphs")
        .join(format!("{}.json", snapshot.trace_id));
    fs::write(&graph_file, b"{\"tampered\":true}").expect("tamper graph file");

    let tampered_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/evidence/evidence-run-01")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tampered_resp.status(), StatusCode::CONFLICT);
    let err: ApiErrorBody = read_json_body(tampered_resp).await;
    assert_eq!(err.code, "INTEGRITY_FAILED");
}

async fn post_json<T: serde::Serialize>(
    app: &axum::Router,
    uri: &str,
    payload: &T,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn experiments_plans_and_execute_enforce_deny_by_default() {
    let tmp = TempTestDir::new("experiments-api");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store);

    let approved = sample_experiment_manifest("exp-http-01");
    let mut unapproved = approved.clone();
    unapproved.approved = false;

    let mut prod = approved.clone();
    prod.environment = "production".to_owned();

    let mut expired = approved.clone();
    expired.expires_at_utc = "2026-11-01T00:00:00Z".to_owned();

    let mut ext_writes = approved.clone();
    ext_writes.limits.allow_external_writes = true;

    let now = "2026-11-29T12:00:00Z";
    let plan_uri = format!("/v1/experiments/plans?now_utc={now}");
    let exec_uri = format!("/v1/experiments/exp-http-01/execute?now_utc={now}");

    // 1. POST /v1/experiments/plans on approved -> 200 OK, authorized = true
    let plan_ok = post_json(&app, &plan_uri, &approved).await;
    assert_eq!(plan_ok.status(), StatusCode::OK);
    let plan_body: ExperimentPlanResponse = read_json_body(plan_ok).await;
    assert!(plan_body.authorized);
    assert!(plan_body.denial_reason.is_none());
    assert_eq!(plan_body.experiment_id, "exp-http-01");
    assert_eq!(plan_body.environment, "local");
    assert_eq!(plan_body.manifest_hash.len(), 64);

    // 2. POST /v1/experiments/plans on unapproved -> 200 OK, authorized = false
    let plan_denied = post_json(&app, &plan_uri, &unapproved).await;
    assert_eq!(plan_denied.status(), StatusCode::OK);
    let denied_body: ExperimentPlanResponse = read_json_body(plan_denied).await;
    assert!(!denied_body.authorized);
    assert!(denied_body.denial_reason.is_some());

    // 3. POST /v1/experiments/{id}/execute on approved -> 200 OK
    let exec_ok = post_json(&app, &exec_uri, &approved).await;
    assert_eq!(exec_ok.status(), StatusCode::OK);
    let exec_body: ExperimentExecuteResponse = read_json_body(exec_ok).await;
    assert_eq!(exec_body.experiment_id, "exp-http-01");
    assert_eq!(exec_body.status, "authorized_dry_run");
    assert_eq!(exec_body.evidence_class, EvidenceClass::Experimental);

    // 4. POST /v1/experiments/{id}/execute with mismatched path ID -> 400 Bad Request
    let mismatch = post_json(
        &app,
        &format!("/v1/experiments/wrong-id/execute?now_utc={now}"),
        &approved,
    )
    .await;
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    let err: ApiErrorBody = read_json_body(mismatch).await;
    assert_eq!(err.code, "EXPERIMENT_ID_MISMATCH");

    // 5. POST /v1/experiments/{id}/execute on unapproved/prod/expired/external-writes -> 403 Forbidden
    for (label, manifest) in [
        ("unapproved", &unapproved),
        ("production", &prod),
        ("expired", &expired),
        ("external_writes", &ext_writes),
    ] {
        let resp = post_json(&app, &exec_uri, manifest).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 Forbidden for {label} manifest"
        );
        let err: ApiErrorBody = read_json_body(resp).await;
        assert_eq!(err.code, "PERMISSION_DENIED");
    }
}

#[tokio::test]
async fn live_otlp_traces_receiver_accepts_json_and_gzipped_protobuf_and_caps_gzip_bombs() {
    let tmp = TempTestDir::new("otlp-receiver");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store.clone());

    // 1. OTLP/JSON via POST /v1/traces
    let json_payload = sample_otlp_json_bytes();
    let json_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/traces")
                .header("content-type", "application/json")
                .body(Body::from(json_payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(json_resp.status(), StatusCode::OK);
    let json_run_id = json_resp
        .headers()
        .get(HEADER_RUN_ID)
        .expect("x-systemcircuit-run-id header")
        .to_str()
        .unwrap()
        .to_owned();
    let otlp_body: OtlpTraceResponse = read_json_body(json_resp).await;
    assert_eq!(otlp_body, OtlpTraceResponse::default());
    assert!(store
        .verify_run_integrity(&json_run_id)
        .expect("verify JSON run"));

    // 2. Gzipped OTLP/Protobuf via POST /v1/traces
    let gz_proto_payload = sample_gzipped_otlp_protobuf_bytes();
    let proto_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/traces")
                .header("content-type", "application/x-protobuf")
                .header("content-encoding", "gzip")
                .body(Body::from(gz_proto_payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proto_resp.status(), StatusCode::OK);
    let proto_run_id = proto_resp
        .headers()
        .get(HEADER_RUN_ID)
        .expect("x-systemcircuit-run-id header")
        .to_str()
        .unwrap()
        .to_owned();
    let proto_body: OtlpTraceResponse = read_json_body(proto_resp).await;
    assert_eq!(proto_body, OtlpTraceResponse::default());
    assert!(store
        .verify_run_integrity(&proto_run_id)
        .expect("verify proto run"));

    // Verify stored graph from protobuf run is queryable via GET /v1/runs/{run_id}/graphs/{trace_id}
    let graph_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/v1/runs/{proto_run_id}/graphs/aabbccdd11223344556677889900abcd"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(graph_resp.status(), StatusCode::OK);
    let detail: GraphDetailResponse = read_json_body(graph_resp).await;
    assert_eq!(detail.graph.nodes.len(), 2);

    // 3. High-ratio gzip bomb -> 413 Payload Too Large (LIMIT_EXCEEDED)
    let mut bomb_encoder = GzEncoder::new(Vec::new(), Compression::best());
    bomb_encoder
        .write_all(&vec![b'0'; 512 * 1024])
        .expect("write zeros");
    let bomb_bytes = bomb_encoder.finish().expect("finish bomb");
    let bomb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/traces")
                .header("content-type", "application/json")
                .header("content-encoding", "gzip")
                .body(Body::from(bomb_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bomb_resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let err: ApiErrorBody = read_json_body(bomb_resp).await;
    assert_eq!(err.code, "LIMIT_EXCEEDED");
}
