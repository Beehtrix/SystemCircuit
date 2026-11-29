//! Integration tests for the SystemCircuit localhost-only HTTP v1 API server.

#![forbid(unsafe_code)]

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use systemcircuit_analysis::{attribute_trace, critical_path};
use systemcircuit_contracts::{
    ComparisonReport, ContractError, EvidenceClass, GraphSnapshot, NodeDurationOverride,
    SimulationRequest, SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_server::{
    build_router, validate_bind_addr, ApiErrorBody, ComparisonApiRequest, GraphDetailResponse,
    HealthResponse, ListRunsResponse, ServerConfig, SimulationApiRequest,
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
