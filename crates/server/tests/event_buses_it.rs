//! Env-gated emulator integration tests for cloud event bus publishers and `sc worker` consumers.
//!
//! Each test early-returns cleanly when its environment flag is unset:
//! - `SC_IT_NATS=1` (NATS server at `SC_IT_NATS_URL`, default `127.0.0.1:4222`)
//! - `SC_IT_KAFKA=1` (Redpanda/Kafka at `SC_IT_KAFKA_BROKER`, default `127.0.0.1:9092`)
//! - `SC_IT_SQS=1` (LocalStack SQS at `AWS_ENDPOINT_URL` + `SC_IT_SQS_URI`)
//! - `SC_IT_PUBSUB=1` (GCP Pub/Sub emulator at `PUBSUB_EMULATOR_HOST` + `SC_IT_PUBSUB_URI`)
//! - `SC_IT_EVENTHUBS=1` (Event Hubs emulator via `SYSTEMCIRCUIT_EVENTHUBS_BROKER` + `SC_IT_EVENTHUBS_URI`)

#![forbid(unsafe_code)]

use std::env;
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
use std::fs;
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
use std::path::PathBuf;
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
use systemcircuit_server::{
    build_lifecycle_event, open_event_publisher, run_worker, EventBrokerConfig, WorkerConfig,
    EVENT_TYPE_RUN_IMPORTED,
};

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
static IT_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn env_flag_enabled(name: &str) -> bool {
    env::var(name).is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
fn temp_store_dir(label: &str) -> PathBuf {
    let seq = IT_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!(
        "systemcircuit-events-it-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp store dir");
    dir
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "sqs",
    feature = "pubsub",
    feature = "eventhubs"
))]
fn sample_cloudevent_with_otlp(run_id: &str) -> systemcircuit_server::CloudEventV1 {
    build_lifecycle_event(
        format!("evt-it-{run_id}"),
        EVENT_TYPE_RUN_IMPORTED,
        "local",
        Some(run_id),
        Some(format!("runs/{run_id}")),
        serde_json::json!({
            "resourceSpans": [
                {
                    "resource": {
                        "attributes": [
                            { "key": "service.name", "value": { "stringValue": "it-service" } }
                        ]
                    },
                    "scopeSpans": [
                        {
                            "scope": { "name": "it" },
                            "spans": [
                                {
                                    "traceId": "abcdef0123456789abcdef0123456789",
                                    "spanId": "3333333333333333",
                                    "name": "GET /health",
                                    "kind": 2,
                                    "startTimeUnixNano": "2000000000",
                                    "endTimeUnixNano": "2010000000",
                                    "status": { "code": 1 }
                                }
                            ]
                        }
                    ]
                }
            ]
        }),
    )
}

#[tokio::test]
async fn it_nats_publish_and_worker_consume() {
    if !env_flag_enabled("SC_IT_NATS") {
        return;
    }
    #[cfg(not(feature = "nats"))]
    {
        panic!("SC_IT_NATS=1 requires `--features nats`");
    }
    #[cfg(feature = "nats")]
    {
        let host = env::var("SC_IT_NATS_URL").unwrap_or_else(|_| "127.0.0.1:4222".to_owned());
        let broker_uri = format!("nats://{host}/sc_it_traces");
        let cfg = EventBrokerConfig::from_uri(&broker_uri).expect("parse nats URI");
        let store_dir = temp_store_dir("nats");
        let store_uri = store_dir.to_str().unwrap().to_owned();

        let worker_handle = tokio::spawn(run_worker(WorkerConfig {
            broker_uri: broker_uri.clone(),
            store_uri,
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(1),
        }));

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let publisher = open_event_publisher(&cfg).expect("open nats publisher");
        let event = sample_cloudevent_with_otlp("nats-it-run-1");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .unwrap()
            .expect("publish to NATS");

        let summary = worker_handle
            .await
            .expect("join worker")
            .expect("nats worker summary");
        assert_eq!(summary.messages_processed, 1);
        assert_eq!(summary.runs_imported, vec!["nats-it-run-1"]);
        let _ = fs::remove_dir_all(store_dir);
    }
}

#[tokio::test]
async fn it_kafka_publish_and_worker_consume() {
    if !env_flag_enabled("SC_IT_KAFKA") {
        return;
    }
    #[cfg(not(feature = "kafka"))]
    {
        panic!("SC_IT_KAFKA=1 requires `--features kafka`");
    }
    #[cfg(feature = "kafka")]
    {
        let broker = env::var("SC_IT_KAFKA_BROKER").unwrap_or_else(|_| "127.0.0.1:9092".to_owned());
        let broker_uri = format!("kafka://{broker}/sc-it-traces");
        let cfg = EventBrokerConfig::from_uri(&broker_uri).expect("parse kafka URI");
        let publisher = open_event_publisher(&cfg).expect("open kafka publisher");
        let event = sample_cloudevent_with_otlp("kafka-it-run-1");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .unwrap()
            .expect("publish to Kafka");

        let store_dir = temp_store_dir("kafka");
        let summary = run_worker(WorkerConfig {
            broker_uri,
            store_uri: store_dir.to_str().unwrap().to_owned(),
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(1),
        })
        .await
        .expect("kafka worker summary");
        assert_eq!(summary.messages_processed, 1);
        let _ = fs::remove_dir_all(store_dir);
    }
}

#[tokio::test]
async fn it_sqs_publish_and_worker_consume() {
    if !env_flag_enabled("SC_IT_SQS") {
        return;
    }
    #[cfg(not(feature = "sqs"))]
    {
        panic!("SC_IT_SQS=1 requires `--features sqs`");
    }
    #[cfg(feature = "sqs")]
    {
        let broker_uri = env::var("SC_IT_SQS_URI")
            .unwrap_or_else(|_| "sqs://us-east-1/000000000000/sc-it-traces".to_owned());
        let cfg = EventBrokerConfig::from_uri(&broker_uri).expect("parse sqs URI");
        let publisher = open_event_publisher(&cfg).expect("open sqs publisher");
        let event = sample_cloudevent_with_otlp("sqs-it-run-1");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .unwrap()
            .expect("publish to SQS");

        let store_dir = temp_store_dir("sqs");
        let summary = run_worker(WorkerConfig {
            broker_uri,
            store_uri: store_dir.to_str().unwrap().to_owned(),
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(1),
        })
        .await
        .expect("sqs worker summary");
        assert_eq!(summary.messages_processed, 1);
        let _ = fs::remove_dir_all(store_dir);
    }
}

#[tokio::test]
async fn it_pubsub_publish_and_worker_consume() {
    if !env_flag_enabled("SC_IT_PUBSUB") {
        return;
    }
    #[cfg(not(feature = "pubsub"))]
    {
        panic!("SC_IT_PUBSUB=1 requires `--features pubsub`");
    }
    #[cfg(feature = "pubsub")]
    {
        let broker_uri = env::var("SC_IT_PUBSUB_URI")
            .unwrap_or_else(|_| "pubsub://sc-it-project/sc-it-traces/sc-it-sub".to_owned());
        let cfg = EventBrokerConfig::from_uri(&broker_uri).expect("parse pubsub URI");
        let publisher = open_event_publisher(&cfg).expect("open pubsub publisher");
        let event = sample_cloudevent_with_otlp("pubsub-it-run-1");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .unwrap()
            .expect("publish to Pub/Sub");

        let store_dir = temp_store_dir("pubsub");
        let summary = run_worker(WorkerConfig {
            broker_uri,
            store_uri: store_dir.to_str().unwrap().to_owned(),
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(1),
        })
        .await
        .expect("pubsub worker summary");
        assert_eq!(summary.messages_processed, 1);
        let _ = fs::remove_dir_all(store_dir);
    }
}

#[tokio::test]
async fn it_eventhubs_publish_and_worker_consume() {
    if !env_flag_enabled("SC_IT_EVENTHUBS") {
        return;
    }
    #[cfg(not(feature = "eventhubs"))]
    {
        panic!("SC_IT_EVENTHUBS=1 requires `--features eventhubs`");
    }
    #[cfg(feature = "eventhubs")]
    {
        let broker_uri = env::var("SC_IT_EVENTHUBS_URI")
            .unwrap_or_else(|_| "eventhubs://sc-it-ns/sc-it-hub".to_owned());
        let cfg = EventBrokerConfig::from_uri(&broker_uri).expect("parse eventhubs URI");
        let publisher = open_event_publisher(&cfg).expect("open eventhubs publisher");
        let event = sample_cloudevent_with_otlp("eventhubs-it-run-1");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .unwrap()
            .expect("publish to Event Hubs");

        let store_dir = temp_store_dir("eventhubs");
        let summary = run_worker(WorkerConfig {
            broker_uri,
            store_uri: store_dir.to_str().unwrap().to_owned(),
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(1),
        })
        .await
        .expect("eventhubs worker summary");
        assert_eq!(summary.messages_processed, 1);
        let _ = fs::remove_dir_all(store_dir);
    }
}
