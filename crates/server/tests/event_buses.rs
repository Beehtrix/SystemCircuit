//! Unit and local mock-server tests for Phase 3 Event Bus publishers, lifecycle CloudEvents,
//! persistent `ImportJob` state, and the pull-based ingest worker.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use systemcircuit_contracts::{
    ContractError, NodeDurationOverride, SimulationRequest, SCHEMA_VERSION_V1,
};
#[cfg(feature = "eventgrid")]
use systemcircuit_server::{build_lifecycle_event, CloudEventV1};
use systemcircuit_server::{
    build_router, build_router_full, run_worker, ComparisonApiRequest, ImportAcceptedResponse,
    ImportJob, ImportJobStatus, InMemoryEventPublisher, LoopbackNoAuth, ServerRunStore,
    SimulationApiRequest, WorkerConfig, EVENT_SOURCE, EVENT_TYPE_COMPARISON_COMPLETED,
    EVENT_TYPE_IMPORT_FAILED, EVENT_TYPE_RUN_IMPORTED, EVENT_TYPE_SIMULATION_COMPLETED,
    HEADER_RUN_ID,
};
#[cfg(any(
    feature = "eventgrid",
    not(feature = "nats"),
    not(feature = "kafka"),
    not(feature = "eventhubs"),
    not(feature = "eventgrid"),
    not(feature = "sqs"),
    not(feature = "pubsub")
))]
use systemcircuit_server::{open_event_publisher, EventBrokerConfig};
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
            "systemcircuit-events-test-{}-{}-{seq}",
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

fn minimal_otlp_json_bytes() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "resourceSpans": [
            {
                "resource": {
                    "attributes": [
                        { "key": "service.name", "value": { "stringValue": "checkout-api" } }
                    ]
                },
                "scopeSpans": [
                    {
                        "scope": { "name": "test" },
                        "spans": [
                            {
                                "traceId": "0123456789abcdef0123456789abcdef",
                                "spanId": "1111111111111111",
                                "name": "POST /orders",
                                "kind": 2,
                                "startTimeUnixNano": "1000000000",
                                "endTimeUnixNano": "1050000000",
                                "status": { "code": 1 }
                            },
                            {
                                "traceId": "0123456789abcdef0123456789abcdef",
                                "spanId": "2222222222222222",
                                "parentSpanId": "1111111111111111",
                                "name": "db.insert_order",
                                "kind": 3,
                                "startTimeUnixNano": "1010000000",
                                "endTimeUnixNano": "1040000000",
                                "status": { "code": 1 }
                            }
                        ]
                    }
                ]
            }
        ]
    }))
    .expect("serialize OTLP JSON")
}

async fn poll_job_until_terminal(router: &axum::Router, job_id: &str) -> ImportJob {
    for _ in 0..100 {
        let req = Request::builder()
            .method("GET")
            .uri(format!("/v1/jobs/{job_id}"))
            .body(Body::empty())
            .expect("build get job request");
        let resp = router.clone().oneshot(req).await.expect("get job response");
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("read body")
            .to_bytes();
        let job: ImportJob = serde_json::from_slice(&bytes).expect("parse ImportJob");
        if job.status != ImportJobStatus::Queued {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("job '{job_id}' did not reach terminal state in time");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn in_memory_publisher_emits_all_four_lifecycle_cloudevents() {
    let tmp = TempTestDir::new("lifecycle-events");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open local store");
    let publisher = Arc::new(InMemoryEventPublisher::new());
    let router = build_router_full(
        ServerRunStore::Local(store),
        Arc::new(LoopbackNoAuth),
        None,
        publisher.clone(),
    );

    // 1. POST /v1/traces -> emits io.systemcircuit.run.imported
    let otlp_bytes = minimal_otlp_json_bytes();
    let req = Request::builder()
        .method("POST")
        .uri("/v1/traces")
        .header("content-type", "application/json")
        .header(HEADER_RUN_ID, "run-base")
        .body(Body::from(otlp_bytes.clone()))
        .expect("build otlp request");
    let resp = router.clone().oneshot(req).await.expect("otlp resp");
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. POST /v1/imports (valid) -> emits io.systemcircuit.run.imported
    let req = Request::builder()
        .method("POST")
        .uri("/v1/imports?format=otlp")
        .header(HEADER_RUN_ID, "run-cand")
        .body(Body::from(otlp_bytes))
        .expect("build import request");
    let resp = router.clone().oneshot(req).await.expect("import resp");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let accepted: ImportAcceptedResponse = serde_json::from_slice(&body).unwrap();
    let completed = poll_job_until_terminal(&router, &accepted.job_id).await;
    assert_eq!(completed.status, ImportJobStatus::Succeeded);

    // 3. POST /v1/imports (invalid payload) -> emits io.systemcircuit.import.failed
    let req = Request::builder()
        .method("POST")
        .uri("/v1/imports?format=otlp")
        .header(HEADER_RUN_ID, "run-bad")
        .body(Body::from(b"not valid otlp payload".to_vec()))
        .expect("build bad import request");
    let resp = router.clone().oneshot(req).await.expect("bad import resp");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let bad_accepted: ImportAcceptedResponse = serde_json::from_slice(&body).unwrap();
    let failed = poll_job_until_terminal(&router, &bad_accepted.job_id).await;
    assert_eq!(failed.status, ImportJobStatus::Failed);

    // 4. POST /v1/comparisons -> emits io.systemcircuit.comparison.completed
    let cmp_req = ComparisonApiRequest {
        baseline_run_id: "run-base".to_owned(),
        candidate_run_id: "run-cand".to_owned(),
        mapping: Vec::new(),
    };
    let req = Request::builder()
        .method("POST")
        .uri("/v1/comparisons")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&cmp_req).unwrap()))
        .expect("build comparison request");
    let resp = router.clone().oneshot(req).await.expect("comparison resp");
    assert_eq!(resp.status(), StatusCode::OK);

    // 5. POST /v1/simulations -> emits io.systemcircuit.simulation.completed
    let trace_id = completed.trace_ids[0].clone();
    let sim_req = SimulationApiRequest {
        run_id: "run-cand".to_owned(),
        trace_id: trace_id.clone(),
        request: SimulationRequest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            request_id: "sim-req-001".to_owned(),
            run_id: "run-cand".to_owned(),
            trace_id: trace_id.clone(),
            outcome_id: None,
            overrides: vec![NodeDurationOverride {
                node_id: "2222222222222222".to_owned(),
                target_duration_ns: 5_000_000,
            }],
        },
    };
    let req = Request::builder()
        .method("POST")
        .uri("/v1/simulations")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&sim_req).unwrap()))
        .expect("build simulation request");
    let resp = router.clone().oneshot(req).await.expect("simulation resp");
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify all 4 lifecycle event types were emitted with valid CloudEvents v1.0 envelopes.
    let events = publisher.published_events();
    assert!(
        events.len() >= 5,
        "expected at least 5 lifecycle events, got {}",
        events.len()
    );
    for event in &events {
        event
            .validate()
            .expect("every emitted event must be a valid CloudEventV1");
        assert_eq!(event.source, EVENT_SOURCE);
        assert_eq!(event.systemcircuittenantid.as_deref(), Some("local"));
    }

    let types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert!(
        types.contains(&EVENT_TYPE_RUN_IMPORTED),
        "missing run.imported in {types:?}"
    );
    assert!(
        types.contains(&EVENT_TYPE_IMPORT_FAILED),
        "missing import.failed in {types:?}"
    );
    assert!(
        types.contains(&EVENT_TYPE_COMPARISON_COMPLETED),
        "missing comparison.completed in {types:?}"
    );
    assert!(
        types.contains(&EVENT_TYPE_SIMULATION_COMPLETED),
        "missing simulation.completed in {types:?}"
    );
}

#[tokio::test]
async fn persisted_import_job_survives_server_restart() {
    let tmp = TempTestDir::new("job-restart");
    let store1 = LocalRunStore::create_or_open(tmp.path()).expect("open store1");
    let router1 = build_router(store1);

    let req = Request::builder()
        .method("POST")
        .uri("/v1/imports?format=otlp")
        .header(HEADER_RUN_ID, "run-persist")
        .body(Body::from(minimal_otlp_json_bytes()))
        .expect("build import request");
    let resp = router1.clone().oneshot(req).await.expect("import resp");
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let accepted: ImportAcceptedResponse = serde_json::from_slice(&body).unwrap();
    let completed = poll_job_until_terminal(&router1, &accepted.job_id).await;
    assert_eq!(completed.status, ImportJobStatus::Succeeded);

    // Simulate a server restart by constructing a brand-new router over the same LocalRunStore.
    drop(router1);
    let store2 = LocalRunStore::create_or_open(tmp.path()).expect("open store2");
    let router2 = build_router(store2);

    let req = Request::builder()
        .method("GET")
        .uri(format!("/v1/jobs/{}", accepted.job_id))
        .body(Body::empty())
        .expect("build get job after restart");
    let resp = router2.oneshot(req).await.expect("get job after restart");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let reloaded: ImportJob = serde_json::from_slice(&body).expect("parse reloaded ImportJob");
    assert_eq!(reloaded, completed);
}

#[tokio::test]
async fn worker_memory_and_eventgrid_push_only_behavior() {
    let tmp = TempTestDir::new("worker-behavior");
    let store_str = tmp.path().to_str().expect("utf-8 temp path").to_owned();

    // memory:// worker returns cleanly with 0 processed messages.
    let summary = run_worker(WorkerConfig {
        broker_uri: "memory://".to_owned(),
        events_uri: "memory://".to_owned(),
        store_uri: store_str.clone(),
        tenant_id: "local".to_owned(),
        format: "auto".to_owned(),
        max_messages: Some(5),
    })
    .await
    .expect("memory worker should succeed");
    assert_eq!(summary.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(summary.broker, "memory");
    assert_eq!(summary.messages_processed, 0);
    assert_eq!(summary.messages_failed, 0);
    assert_eq!(summary.runs_imported, Vec::<String>::new());

    // eventgrid:// worker must fail with clear push-only guidance.
    let err = run_worker(WorkerConfig {
        broker_uri: "eventgrid://my-topic.eastus-1.eventgrid.azure.net/api/events".to_owned(),
        events_uri: "memory://".to_owned(),
        store_uri: store_str,
        tenant_id: "local".to_owned(),
        format: "auto".to_owned(),
        max_messages: Some(1),
    })
    .await
    .expect_err("eventgrid worker must be rejected as push-only");
    match err {
        ContractError::Unsupported(msg) => {
            assert!(
                msg.contains("push-only") && msg.contains("/v1/events/cloudevents"),
                "expected push-only guidance, got: {msg}"
            );
        }
        other => panic!("expected ContractError::Unsupported, got: {other:?}"),
    }
}

#[test]
fn disabled_broker_features_return_clear_unsupported_errors() {
    #[cfg(not(feature = "nats"))]
    {
        let cfg = EventBrokerConfig::from_uri("nats://127.0.0.1:4222/traces").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("nats should be disabled");
        };
        assert!(err.to_string().contains("nats"), "got: {err}");
    }
    #[cfg(not(feature = "kafka"))]
    {
        let cfg = EventBrokerConfig::from_uri("kafka://127.0.0.1:9092/traces").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("kafka should be disabled");
        };
        assert!(err.to_string().contains("kafka"), "got: {err}");
    }
    #[cfg(not(feature = "eventhubs"))]
    {
        let cfg = EventBrokerConfig::from_uri("eventhubs://my-ns/traces").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("eventhubs should be disabled");
        };
        assert!(err.to_string().contains("eventhubs"), "got: {err}");
    }
    #[cfg(not(feature = "eventgrid"))]
    {
        let cfg = EventBrokerConfig::from_uri("eventgrid://my-topic.azure.net/api/events").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("eventgrid should be disabled");
        };
        assert!(err.to_string().contains("eventgrid"), "got: {err}");
    }
    #[cfg(not(feature = "sqs"))]
    {
        let cfg = EventBrokerConfig::from_uri("sqs://us-east-1/123456789012/traces").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("sqs should be disabled");
        };
        assert!(err.to_string().contains("sqs"), "got: {err}");
    }
    #[cfg(not(feature = "pubsub"))]
    {
        let cfg = EventBrokerConfig::from_uri("pubsub://my-project/traces").unwrap();
        let Err(err) = open_event_publisher(&cfg) else {
            panic!("pubsub should be disabled");
        };
        assert!(err.to_string().contains("pubsub"), "got: {err}");
    }
}

#[cfg(feature = "eventgrid")]
#[tokio::test]
async fn eventgrid_publisher_posts_cloudevent_with_sas_key_to_mock_http_server() {
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct CapturedRequest {
        content_type: Option<String>,
        sas_key: Option<String>,
        body: Option<CloudEventV1>,
    }

    let captured = Arc::new(Mutex::new(CapturedRequest::default()));
    let app = Router::new()
        .route(
            "/api/events",
            post(
                |State(cap): State<Arc<Mutex<CapturedRequest>>>,
                 headers: HeaderMap,
                 body: axum::body::Bytes| async move {
                    let mut guard = cap.lock().unwrap();
                    guard.content_type = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    guard.sas_key = headers
                        .get("aeg-sas-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    guard.body = serde_json::from_slice(&body).ok();
                    StatusCode::OK
                },
            ),
        )
        .with_state(Arc::clone(&captured));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local mock eventgrid server");
    let addr = listener.local_addr().expect("local addr");
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    std::env::set_var("SYSTEMCIRCUIT_EVENTGRID_KEY", "test-sas-key-12345");
    let config = EventBrokerConfig::AzureEventGrid {
        topic_endpoint: format!("http://{addr}/api/events"),
        cloudevents_version: "1.0".to_owned(),
    };
    let publisher = open_event_publisher(&config).expect("open eventgrid publisher");
    assert_eq!(publisher.backend_name(), "eventgrid");

    let event = build_lifecycle_event(
        "evt-grid-001",
        EVENT_TYPE_RUN_IMPORTED,
        "local",
        Some("run-grid-1"),
        Some("runs/run-grid-1".to_owned()),
        serde_json::json!({ "run_id": "run-grid-1", "trace_ids": ["t1"] }),
    );
    let event_for_publish = event.clone();
    tokio::task::spawn_blocking(move || publisher.publish(&event_for_publish))
        .await
        .expect("join publish task")
        .expect("publish to mock Event Grid server");

    let guard = captured.lock().unwrap();
    assert_eq!(
        guard.content_type.as_deref(),
        Some("application/cloudevents+json")
    );
    assert_eq!(guard.sas_key.as_deref(), Some("test-sas-key-12345"));
    assert_eq!(guard.body.as_ref(), Some(&event));

    server_handle.abort();
}

#[tokio::test]
async fn worker_refuses_events_destination_equal_to_ingest_source() {
    let tmp = TempTestDir::new("worker-same-dest");
    let store_str = tmp.path().to_str().expect("utf-8 temp path").to_owned();
    let cases = [
        (
            "kafka://127.0.0.1:9092/traces",
            "kafka://127.0.0.1:9092/traces?group_id=other",
        ),
        (
            "nats://127.0.0.1:4222/sc.traces",
            "nats://127.0.0.1:4222/sc.traces",
        ),
        (
            "sqs://us-east-1/000000000000/ingest",
            "sqs://us-east-1/000000000000/ingest",
        ),
    ];
    for (from, events) in cases {
        let err = run_worker(WorkerConfig {
            broker_uri: from.to_owned(),
            events_uri: events.to_owned(),
            store_uri: store_str.clone(),
            tenant_id: "local".to_owned(),
            format: "auto".to_owned(),
            max_messages: Some(1),
        })
        .await
        .expect_err("same ingest/events destination must be refused");
        assert!(
            err.to_string().contains("same topic/queue/subject"),
            "unexpected error for {from}: {err}"
        );
    }
}

#[tokio::test]
async fn http_cloudevents_endpoint_rejects_lifecycle_events() {
    let tmp = TempTestDir::new("ce-lifecycle-reject");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");
    let app = build_router(store);
    let event = systemcircuit_server::build_lifecycle_event(
        "evt-loop-1",
        EVENT_TYPE_RUN_IMPORTED,
        "local",
        Some("run-x"),
        None,
        serde_json::json!({ "run_id": "run-x" }),
    );
    let req = Request::builder()
        .method("POST")
        .uri("/v1/events/cloudevents")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&event).unwrap()))
        .expect("build request");
    let resp = app.oneshot(req).await.expect("route request");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("LIFECYCLE_EVENT_NOT_INGESTIBLE"), "{text}");
}
