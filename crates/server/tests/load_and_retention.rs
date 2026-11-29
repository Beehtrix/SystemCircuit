//! R4 concurrent load and deterministic retention integration tests for `systemcircuit-server`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use systemcircuit_analysis::{attribute_trace, critical_path};
use systemcircuit_contracts::{
    GraphSnapshot, NodeDurationOverride, SimulationRequest, SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_server::{
    build_router, HealthResponse, ListRunsResponse, SimulationApiRequest, HEADER_RUN_ID,
};
use systemcircuit_store::LocalRunStore;
use tower::ServiceExt;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-load-retention-{}-{}-{seq}",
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

async fn run_load_worker(
    app: axum::Router,
    otlp_payload: Vec<u8>,
    trace_id: String,
    worker_idx: usize,
) -> String {
    // 1. GET /v1/health
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health: HealthResponse = read_json_body(health_resp).await;
    assert_eq!(health.status, "ok");

    // 2. POST /v1/traces
    let trace_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/traces")
                .header("content-type", "application/json")
                .body(Body::from(otlp_payload))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(trace_resp.status(), StatusCode::OK);
    let created_run_id = trace_resp
        .headers()
        .get(HEADER_RUN_ID)
        .expect("x-systemcircuit-run-id header")
        .to_str()
        .unwrap()
        .to_owned();

    // 3. GET /v1/runs
    let runs_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/runs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(runs_resp.status(), StatusCode::OK);
    let runs: ListRunsResponse = read_json_body(runs_resp).await;
    assert!(
        runs.runs.contains(&created_run_id),
        "expected newly ingested run '{created_run_id}' in /v1/runs"
    );

    // 4. POST /v1/simulations
    let sim_request = SimulationApiRequest {
        run_id: "seed-sim-run".to_owned(),
        trace_id: trace_id.clone(),
        request: SimulationRequest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            request_id: format!("load-sim-{worker_idx:02}"),
            run_id: "seed-sim-run".to_owned(),
            trace_id,
            outcome_id: None,
            overrides: vec![NodeDurationOverride {
                node_id: "branch_a".to_owned(),
                target_duration_ns: 30_000_000,
            }],
        },
    };
    let sim_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/simulations")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&sim_request).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sim_resp.status(), StatusCode::OK);
    let simulation_output: SimulationResult = read_json_body(sim_resp).await;
    assert_eq!(simulation_output.simulated_critical_path_ns, 70_000_000);

    created_run_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r4_concurrent_load_across_traces_runs_simulations_and_health() {
    let tmp = TempTestDir::new("r4-load");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");

    let seed_snapshot = load_worked_example_snapshot("seed-sim-run");
    seed_run(&store, &seed_snapshot);

    let otlp_payload =
        fs::read(workspace_root().join("fixtures/migration/traces/rust-order-gold.otlp.json"))
            .expect("read rust-order-gold.otlp.json");

    let app = build_router(store.clone());
    let trace_id = seed_snapshot.trace_id.clone();

    let mut handles = Vec::with_capacity(20);
    for worker_idx in 0..20usize {
        handles.push(tokio::spawn(run_load_worker(
            app.clone(),
            otlp_payload.clone(),
            trace_id.clone(),
            worker_idx,
        )));
    }

    let mut created_runs = Vec::with_capacity(20);
    for handle in handles {
        let run_id = handle.await.expect("concurrent worker must not panic");
        created_runs.push(run_id);
    }

    assert_eq!(created_runs.len(), 20);
    for run_id in &created_runs {
        let manifest = store.read_manifest(run_id).expect("valid manifest");
        assert_eq!(manifest.run_id, *run_id);
        assert!(
            store
                .verify_run_integrity(run_id)
                .expect("zero corruption under concurrent load"),
            "run '{run_id}' failed integrity check"
        );
    }
}

#[test]
fn r4_retention_deletes_five_oldest_and_preserves_five_newest_verified() {
    let tmp = TempTestDir::new("r4-retention");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");

    for idx in 0..10u32 {
        let run_id = format!("retention-run-{idx:02}");
        let snapshot = load_worked_example_snapshot(&run_id);
        seed_run(&store, &snapshot);
    }

    assert_eq!(store.list_runs().expect("list 10 runs").len(), 10);

    let deleted = store.enforce_retention(5).expect("enforce retention(5)");
    assert_eq!(
        deleted,
        vec![
            "retention-run-00".to_owned(),
            "retention-run-01".to_owned(),
            "retention-run-02".to_owned(),
            "retention-run-03".to_owned(),
            "retention-run-04".to_owned(),
        ]
    );

    let remaining = store.list_runs().expect("list remaining runs");
    assert_eq!(
        remaining,
        vec![
            "retention-run-05".to_owned(),
            "retention-run-06".to_owned(),
            "retention-run-07".to_owned(),
            "retention-run-08".to_owned(),
            "retention-run-09".to_owned(),
        ]
    );

    for run_id in &remaining {
        assert!(
            store
                .verify_run_integrity(run_id)
                .expect("retained run must pass verify_run_integrity"),
            "retained run '{run_id}' failed integrity check"
        );
    }
}
