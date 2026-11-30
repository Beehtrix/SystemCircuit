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
    build_router, validate_bind_addr, ApiErrorBody, BearerApiKeyAuth, CloudEventAcceptedResponse,
    CloudEventV1, ComparisonApiRequest, EventBrokerConfig, EvidenceResponse,
    ExperimentExecuteResponse, ExperimentPlanResponse, GraphDetailResponse, HealthResponse,
    ImportAcceptedResponse, ImportJob, ImportJobStatus, InMemoryJobQueue, JobQueue,
    ListRunsResponse, LoopbackNoAuth, OtlpTraceResponse, PluginsResponse, ServerConfig,
    SimulationApiRequest, TenantAuthProvider, TenantContext, TokenBucketRateLimiter,
    HEADER_IDEMPOTENCY_KEY, HEADER_RUN_ID,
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

    // The graph endpoint re-verifies hashes on read too (not only /v1/evidence).
    let graph_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/v1/runs/evidence-run-01/graphs/{}",
                    snapshot.trace_id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(graph_resp.status(), StatusCode::CONFLICT);
    let err: ApiErrorBody = read_json_body(graph_resp).await;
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

#[test]
fn event_broker_config_parses_all_cloud_uris_and_rejects_invalid() {
    assert_eq!(
        EventBrokerConfig::from_uri("memory://").expect("memory://"),
        EventBrokerConfig::InMemory
    );

    assert_eq!(
        EventBrokerConfig::from_uri(
            "kafka://b1.internal:9092,b2.internal:9092/traces-in?group_id=sc-workers"
        )
        .expect("kafka://"),
        EventBrokerConfig::Kafka {
            brokers: vec!["b1.internal:9092".to_owned(), "b2.internal:9092".to_owned()],
            topic: "traces-in".to_owned(),
            group_id: "sc-workers".to_owned(),
        }
    );

    assert_eq!(
        EventBrokerConfig::from_uri(
            "eventhubs://contoso-eh.servicebus.windows.net/telemetry-hub?consumer_group=sc-cg"
        )
        .expect("eventhubs://"),
        EventBrokerConfig::AzureEventHubs {
            namespace: "contoso-eh.servicebus.windows.net".to_owned(),
            event_hub: "telemetry-hub".to_owned(),
            consumer_group: "sc-cg".to_owned(),
        }
    );

    assert_eq!(
        EventBrokerConfig::from_uri(
            "eventgrid://sc-topic.eastus-1.eventgrid.azure.net/api/events?cloudevents_version=1.0"
        )
        .expect("eventgrid://"),
        EventBrokerConfig::AzureEventGrid {
            topic_endpoint: "https://sc-topic.eastus-1.eventgrid.azure.net/api/events".to_owned(),
            cloudevents_version: "1.0".to_owned(),
        }
    );

    assert_eq!(
        EventBrokerConfig::from_uri("sqs://us-west-2/123456789012/sc-ingest-queue")
            .expect("sqs://"),
        EventBrokerConfig::AwsSqs {
            queue_url: "https://sqs.us-west-2.amazonaws.com/123456789012/sc-ingest-queue"
                .to_owned(),
            region: "us-west-2".to_owned(),
        }
    );

    assert_eq!(
        EventBrokerConfig::from_uri("pubsub://my-gcp-proj/traces-topic/traces-sub")
            .expect("pubsub://"),
        EventBrokerConfig::GcpPubSub {
            project: "my-gcp-proj".to_owned(),
            topic: "traces-topic".to_owned(),
            subscription: "traces-sub".to_owned(),
        }
    );

    assert_eq!(
        EventBrokerConfig::from_uri("nats://nats.internal:4222/TRACES_STREAM").expect("nats://"),
        EventBrokerConfig::NatsJetStream {
            url: "nats://nats.internal:4222".to_owned(),
            stream: "TRACES_STREAM".to_owned(),
        }
    );

    for invalid in [
        "",
        "no-scheme",
        "unknown://host/topic",
        "memory://extra",
        "kafka://broker:9092",
        "kafka://broker:9092/../escape",
        "kafka://broker:0/topic",
        "eventhubs://ns-only",
        "eventgrid://topic.azure.net/api?cloudevents_version=0.3",
        "sqs://us-east-1",
        "pubsub://project-only",
        "nats://nats.internal:4222/a/b",
        "kafka://broker:9092/topic\0nul",
        "kafka://broker:9092/topic#frag",
        "kafka://broker:9092/topic\\win",
    ] {
        assert!(
            EventBrokerConfig::from_uri(invalid).is_err(),
            "expected invalid broker URI '{invalid}' to be rejected"
        );
    }
}

#[test]
fn tenant_auth_rate_limiter_and_job_queue_spi() {
    // 1. LoopbackNoAuth
    let loopback = LoopbackNoAuth;
    assert_eq!(loopback.provider_name(), "loopback-no-auth");
    let local_ctx = loopback.authenticate(None).expect("loopback auth");
    assert_eq!(local_ctx.tenant_id, "local");

    // 2. BearerApiKeyAuth
    let mut auth = BearerApiKeyAuth::default();
    assert_eq!(auth.provider_name(), "bearer-api-key");
    let expected_ctx = TenantContext {
        tenant_id: "acme-prod".to_owned(),
        subject: "ci-bot".to_owned(),
        scopes: vec!["ingest:write".to_owned(), "graphs:read".to_owned()],
    };
    auth.insert("sc_live_secret_001", expected_ctx.clone());

    assert_eq!(
        auth.authenticate(Some("Bearer sc_live_secret_001"))
            .expect("valid bearer token"),
        expected_ctx
    );
    for bad_header in [
        None,
        Some(""),
        Some("Basic abc"),
        Some("Bearer "),
        Some("Bearer wrong"),
    ] {
        let err = auth
            .authenticate(bad_header)
            .expect_err("invalid auth header must be denied");
        assert!(
            matches!(err, ContractError::PermissionDenied(_)),
            "expected PermissionDenied for {bad_header:?}, got {err:?}"
        );
    }

    // 3. TokenBucketRateLimiter (deterministic injected timestamps)
    let limiter = TokenBucketRateLimiter::new(2, 1);
    assert_eq!(limiter.max_tokens(), 2);
    assert_eq!(limiter.refill_per_sec(), 1);
    assert!(limiter.check_and_consume("acme-prod", 100).is_ok());
    assert!(limiter.check_and_consume("acme-prod", 100).is_ok());
    let exceeded_err = limiter
        .check_and_consume("acme-prod", 100)
        .expect_err("3rd burst call must be denied");
    assert!(
        matches!(exceeded_err, ContractError::LimitExceeded(_)),
        "expected LimitExceeded, got {exceeded_err:?}"
    );
    // Other tenant is isolated
    assert!(limiter.check_and_consume("other-tenant", 100).is_ok());
    // Refills 1 token after 1 second
    assert!(limiter.check_and_consume("acme-prod", 101).is_ok());
    assert!(matches!(
        limiter.check_and_consume("acme-prod", 101),
        Err(ContractError::LimitExceeded(_))
    ));

    // 4. InMemoryJobQueue
    let queue = InMemoryJobQueue::new();
    assert_eq!(queue.backend_name(), "in-memory");
    let job = ImportJob {
        job_id: "job-000001".to_owned(),
        run_id: "run-01".to_owned(),
        status: ImportJobStatus::Queued,
        trace_ids: Vec::new(),
        error: None,
    };
    queue.record_job(job.clone()).expect("record job");
    assert_eq!(
        queue.get_job("job-000001").expect("get job"),
        Some(job.clone())
    );
    assert_eq!(queue.list_jobs().expect("list jobs"), vec![job]);
}

async fn poll_job_until_done(app: &axum::Router, job_id: &str) -> ImportJob {
    for _ in 0..50 {
        let poll = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/jobs/{job_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(poll.status(), StatusCode::OK);
        let job: ImportJob = read_json_body(poll).await;
        if job.status != ImportJobStatus::Queued {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job '{job_id}' did not complete in time");
}

#[tokio::test]
async fn imports_format_datadog_and_cloudevents_kusto_and_plugins_endpoints() {
    let tmp = TempTestDir::new("m8-endpoints");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store.clone());

    // 1. GET /v1/plugins
    let plugins_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/plugins")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plugins_resp.status(), StatusCode::OK);
    let plugins: PluginsResponse = read_json_body(plugins_resp).await;
    assert_eq!(plugins.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        plugins.telemetry_adapters,
        vec![
            "chronicle",
            "datadog",
            "elastic",
            "grafana",
            "kusto",
            "newrelic",
            "otlp",
            "splunk",
        ]
    );
    assert_eq!(
        plugins.storage_backends,
        vec!["file", "s3", "azblob", "gcs"]
    );
    assert_eq!(
        plugins.event_brokers,
        vec![
            "memory",
            "kafka",
            "eventhubs",
            "eventgrid",
            "sqs",
            "pubsub",
            "nats",
        ]
    );

    // 2. POST /v1/imports?format=datadog
    let dd_bytes = fs::read(workspace_root().join("fixtures/synthetic/vendors/datadog.json"))
        .expect("read dd");
    let dd_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports?format=datadog")
                .header("content-type", "application/json")
                .header(HEADER_RUN_ID, "dd-http-run-01")
                .body(Body::from(dd_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dd_resp.status(), StatusCode::ACCEPTED);
    let dd_accepted: ImportAcceptedResponse = read_json_body(dd_resp).await;
    assert_eq!(dd_accepted.run_id, "dd-http-run-01");
    let dd_job = poll_job_until_done(&app, &dd_accepted.job_id).await;
    assert_eq!(
        dd_job.status,
        ImportJobStatus::Succeeded,
        "datadog import failed: {:?}",
        dd_job.error
    );
    assert_eq!(
        dd_job.trace_ids,
        vec!["dd77b34da6a3ce929d0e0e4736000001".to_owned()]
    );
    assert!(store
        .verify_run_integrity("dd-http-run-01")
        .expect("verify dd run"));

    // Unsupported format -> 400 Bad Request
    let bad_fmt = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/imports?format=nonexistent")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_fmt.status(), StatusCode::BAD_REQUEST);
    let err: ApiErrorBody = read_json_body(bad_fmt).await;
    assert_eq!(err.code, "UNSUPPORTED_FORMAT");
}

#[tokio::test]
async fn cloudevents_v1_endpoint_ingests_kusto_and_validates_envelope() {
    let tmp = TempTestDir::new("m8-cloudevents");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store.clone());

    // POST /v1/events/cloudevents with Kusto vendor fixture payload
    let kusto_json: serde_json::Value = serde_json::from_slice(
        &fs::read(workspace_root().join("fixtures/synthetic/vendors/kusto.json"))
            .expect("read kusto"),
    )
    .expect("parse kusto json");
    let ce = CloudEventV1 {
        specversion: "1.0".to_owned(),
        id: "evt-kusto-001".to_owned(),
        source: "/subscriptions/sub-1/resourceGroups/rg-obs/providers/Microsoft.Insights/components/ship"
            .to_owned(),
        event_type: "io.systemcircuit.telemetry.batch.v1".to_owned(),
        datacontenttype: Some("application/json".to_owned()),
        subject: Some("shipping-orchestrator".to_owned()),
        time: Some("2026-11-30T00:00:00Z".to_owned()),
        data: kusto_json,
        systemcircuitformat: Some("kusto".to_owned()),
        systemcircuitrunid: Some("ce-kusto-run-01".to_owned()),
        systemcircuittenantid: Some("local".to_owned()),
    };

    // An event naming a different tenant than the authenticated one is rejected, not re-homed.
    let mut foreign = ce.clone();
    foreign.id = "evt-kusto-foreign".to_owned();
    foreign.systemcircuittenantid = Some("contoso-prod".to_owned());
    let foreign_resp = post_json(&app, "/v1/events/cloudevents", &foreign).await;
    assert_eq!(foreign_resp.status(), StatusCode::FORBIDDEN);
    let foreign_err: ApiErrorBody = read_json_body(foreign_resp).await;
    assert_eq!(foreign_err.code, "TENANT_MISMATCH");

    let ce_resp = post_json(&app, "/v1/events/cloudevents", &ce).await;
    assert_eq!(ce_resp.status(), StatusCode::ACCEPTED);
    let ce_accepted: CloudEventAcceptedResponse = read_json_body(ce_resp).await;
    assert_eq!(ce_accepted.event_id, "evt-kusto-001");
    assert_eq!(ce_accepted.run_id, "ce-kusto-run-01");
    let ce_job = poll_job_until_done(&app, &ce_accepted.job_id).await;
    assert_eq!(
        ce_job.status,
        ImportJobStatus::Succeeded,
        "cloudevents kusto import failed: {:?}",
        ce_job.error
    );
    assert_eq!(
        ce_job.trace_ids,
        vec!["ku77b34da6a3ce929d0e0e4736000005".to_owned()]
    );
    assert!(store
        .verify_run_integrity("ce-kusto-run-01")
        .expect("verify kusto run"));

    // Invalid CloudEvents specversion -> 400 Bad Request
    let mut bad_ce = ce.clone();
    bad_ce.specversion = "0.3".to_owned();
    let bad_ce_resp = post_json(&app, "/v1/events/cloudevents", &bad_ce).await;
    assert_eq!(bad_ce_resp.status(), StatusCode::BAD_REQUEST);
    let err: ApiErrorBody = read_json_body(bad_ce_resp).await;
    assert_eq!(err.code, "VALIDATION_ERROR");
}
