//! Env-gated emulator integration tests for cloud event bus publishers and `sc worker` consumers.
//!
//! Each test early-returns cleanly when its environment flag is unset:
//! - `SC_IT_NATS=1` (NATS server with JetStream at `SC_IT_NATS_URL`, default `127.0.0.1:4222`)
//! - `SC_IT_KAFKA=1` (Redpanda/Kafka at `SC_IT_KAFKA_BROKER`, default `127.0.0.1:9092`; topics
//!   `SC_IT_KAFKA_TOPIC` (default `sc-it-traces`) and `SC_IT_KAFKA_EVENTS_TOPIC` (default
//!   `sc-it-events`) must exist)
//! - `SC_IT_SQS=1` (LocalStack SQS at `AWS_ENDPOINT_URL`; queues `SC_IT_SQS_URI` and
//!   `SC_IT_SQS_EVENTS_URI`)
//! - `SC_IT_PUBSUB=1` (Pub/Sub emulator at `PUBSUB_EMULATOR_HOST`; `SC_IT_PUBSUB_URI` and
//!   `SC_IT_PUBSUB_EVENTS_URI`, each `pubsub://<project>/<topic>/<subscription>`)
//! - `SC_IT_EVENTHUBS=1` (Event Hubs emulator via `SYSTEMCIRCUIT_EVENTHUBS_BROKER`;
//!   `SC_IT_EVENTHUBS_URI` and `SC_IT_EVENTHUBS_EVENTS_URI`)
//!
//! Every backend runs the same scenario (see [`run_scenario`]):
//! 1. an ingest event and a lifecycle event are published to the ingest source;
//! 2. the worker imports the first, skips the second, and publishes `run.imported` to a separate
//!    events destination;
//! 3. the same ingest event is redelivered: the worker acknowledges it as a duplicate and does
//!    not re-read the already-acknowledged messages (for Kafka this proves offsets persisted);
//! 4. a second worker reading the events destination finds only lifecycle events and skips them.

#![forbid(unsafe_code)]

use std::env;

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
mod scenario {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use systemcircuit_server::{
        build_ingest_event, build_lifecycle_event, open_event_publisher, run_worker, CloudEventV1,
        EventBrokerConfig, WorkerConfig, WorkerSummary, EVENT_TYPE_RUN_IMPORTED,
    };

    static IT_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    /// Large enough to drain whatever is already on a reused topic; the worker stops at the first
    /// empty poll when `max_messages` is set.
    pub const DRAIN: usize = 10_000;

    pub fn unique_suffix() -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{}-{nanos}", std::process::id())
    }

    pub fn temp_store_dir(label: &str) -> PathBuf {
        let seq = IT_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-events-it-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp store dir");
        dir
    }

    fn otlp_payload(trace_id: &str) -> serde_json::Value {
        serde_json::json!({
            "resourceSpans": [{
                "resource": { "attributes": [
                    { "key": "service.name", "value": { "stringValue": "it-service" } }
                ]},
                "scopeSpans": [{
                    "scope": { "name": "it" },
                    "spans": [{
                        "traceId": trace_id,
                        "spanId": "3333333333333333",
                        "name": "GET /health",
                        "kind": 2,
                        "startTimeUnixNano": "2000000000",
                        "endTimeUnixNano": "2010000000",
                        "status": { "code": 1 }
                    }]
                }]
            }]
        })
    }

    async fn publish(uri: &str, event: CloudEventV1) {
        let cfg = EventBrokerConfig::from_uri(uri).expect("parse broker URI");
        let publisher = open_event_publisher(&cfg).expect("open publisher");
        tokio::task::spawn_blocking(move || publisher.publish(&event))
            .await
            .expect("join publish task")
            .expect("publish event");
    }

    async fn worker(from: &str, events: &str, store: &str, max_messages: usize) -> WorkerSummary {
        run_worker(WorkerConfig {
            broker_uri: from.to_owned(),
            events_uri: events.to_owned(),
            store_uri: store.to_owned(),
            tenant_id: "local".to_owned(),
            format: "otlp".to_owned(),
            max_messages: Some(max_messages),
        })
        .await
        .expect("worker summary")
    }

    /// Runs the shared scenario. `exact` uses exact message counts (for brokers whose consumer
    /// never sees an "empty" poll, e.g. JetStream push of fresh subjects); otherwise the worker
    /// drains the source.
    pub async fn run_scenario(label: &str, ingest_uri: &str, events_uri: &str, exact: bool) {
        let run_id = format!("{label}-it-{}", unique_suffix());
        let ingest = build_ingest_event(
            format!("evt-{run_id}"),
            "urn:systemcircuit:it",
            Some(&run_id),
            Some("otlp"),
            otlp_payload("abcdef0123456789abcdef0123456789"),
        );
        let lifecycle = build_lifecycle_event(
            format!("evt-lifecycle-{run_id}"),
            EVENT_TYPE_RUN_IMPORTED,
            "local",
            Some("someone-elses-run"),
            None,
            serde_json::json!({ "run_id": "someone-elses-run" }),
        );

        publish(ingest_uri, ingest.clone()).await;
        publish(ingest_uri, lifecycle).await;

        let store_dir = temp_store_dir(label);
        let store = store_dir.to_str().expect("utf-8 path").to_owned();

        let first = worker(
            ingest_uri,
            events_uri,
            &store,
            if exact { 2 } else { DRAIN },
        )
        .await;
        assert!(
            first.runs_imported.contains(&run_id),
            "{label}: run must be imported: {first:?}"
        );
        assert!(
            first.messages_skipped >= 1,
            "{label}: lifecycle event must be skipped, not ingested: {first:?}"
        );
        assert_eq!(first.messages_retried, 0, "{label}: {first:?}");

        // Redelivery of the same ingest event is acknowledged as a duplicate, and already
        // acknowledged messages are not read again.
        publish(ingest_uri, ingest).await;
        let second = worker(
            ingest_uri,
            events_uri,
            &store,
            if exact { 1 } else { DRAIN },
        )
        .await;
        assert_eq!(second.messages_duplicate, 1, "{label}: {second:?}");
        assert_eq!(second.messages_processed, 0, "{label}: {second:?}");
        assert_eq!(
            second.messages_skipped, 0,
            "{label}: acknowledged messages must not be redelivered: {second:?}"
        );

        // The events destination received `run.imported`; a worker reading it skips everything.
        let events_store_dir = temp_store_dir(&format!("{label}-events"));
        let events_reader = worker(
            events_uri,
            "memory://",
            events_store_dir.to_str().expect("utf-8 path"),
            if exact { 1 } else { DRAIN },
        )
        .await;
        assert!(
            events_reader.messages_skipped >= 1,
            "{label}: lifecycle event must reach the events destination: {events_reader:?}"
        );
        assert_eq!(
            events_reader.messages_processed, 0,
            "{label}: {events_reader:?}"
        );

        let _ = fs::remove_dir_all(store_dir);
        let _ = fs::remove_dir_all(events_store_dir);
    }
}

#[tokio::test]
async fn it_nats_jetstream_worker_scenario() {
    if !env_flag_enabled("SC_IT_NATS") {
        return;
    }
    #[cfg(not(feature = "nats"))]
    panic!("SC_IT_NATS=1 requires `--features nats`");
    #[cfg(feature = "nats")]
    {
        let host = env::var("SC_IT_NATS_URL").unwrap_or_else(|_| "127.0.0.1:4222".to_owned());
        // Fresh subjects per run (JetStream streams are created on demand).
        let suffix = scenario::unique_suffix().replace('-', "_");
        let ingest = format!("nats://{host}/sc_it_traces_{suffix}");
        let events = format!("nats://{host}/sc_it_events_{suffix}");
        scenario::run_scenario("nats", &ingest, &events, true).await;
    }
}

#[tokio::test]
async fn it_kafka_worker_scenario() {
    if !env_flag_enabled("SC_IT_KAFKA") {
        return;
    }
    #[cfg(not(feature = "kafka"))]
    panic!("SC_IT_KAFKA=1 requires `--features kafka`");
    #[cfg(feature = "kafka")]
    {
        let broker = env::var("SC_IT_KAFKA_BROKER").unwrap_or_else(|_| "127.0.0.1:9092".to_owned());
        let topic = env::var("SC_IT_KAFKA_TOPIC").unwrap_or_else(|_| "sc-it-traces".to_owned());
        let events_topic =
            env::var("SC_IT_KAFKA_EVENTS_TOPIC").unwrap_or_else(|_| "sc-it-events".to_owned());
        let ingest = format!("kafka://{broker}/{topic}");
        let events = format!("kafka://{broker}/{events_topic}");
        scenario::run_scenario("kafka", &ingest, &events, false).await;
    }
}

#[tokio::test]
async fn it_sqs_worker_scenario() {
    if !env_flag_enabled("SC_IT_SQS") {
        return;
    }
    #[cfg(not(feature = "sqs"))]
    panic!("SC_IT_SQS=1 requires `--features sqs`");
    #[cfg(feature = "sqs")]
    {
        let ingest = env::var("SC_IT_SQS_URI")
            .unwrap_or_else(|_| "sqs://us-east-1/000000000000/sc-it-traces".to_owned());
        let events = env::var("SC_IT_SQS_EVENTS_URI")
            .unwrap_or_else(|_| "sqs://us-east-1/000000000000/sc-it-events".to_owned());
        scenario::run_scenario("sqs", &ingest, &events, false).await;
    }
}

#[tokio::test]
async fn it_pubsub_worker_scenario() {
    if !env_flag_enabled("SC_IT_PUBSUB") {
        return;
    }
    #[cfg(not(feature = "pubsub"))]
    panic!("SC_IT_PUBSUB=1 requires `--features pubsub`");
    #[cfg(feature = "pubsub")]
    {
        let ingest = env::var("SC_IT_PUBSUB_URI")
            .unwrap_or_else(|_| "pubsub://sc-it-project/sc-it-traces/sc-it-sub".to_owned());
        let events = env::var("SC_IT_PUBSUB_EVENTS_URI")
            .unwrap_or_else(|_| "pubsub://sc-it-project/sc-it-events/sc-it-events-sub".to_owned());
        scenario::run_scenario("pubsub", &ingest, &events, false).await;
    }
}

#[tokio::test]
async fn it_eventhubs_worker_scenario() {
    if !env_flag_enabled("SC_IT_EVENTHUBS") {
        return;
    }
    #[cfg(not(feature = "eventhubs"))]
    panic!("SC_IT_EVENTHUBS=1 requires `--features eventhubs`");
    #[cfg(feature = "eventhubs")]
    {
        let ingest = env::var("SC_IT_EVENTHUBS_URI")
            .unwrap_or_else(|_| "eventhubs://sc-it-ns/sc-it-hub".to_owned());
        let events = env::var("SC_IT_EVENTHUBS_EVENTS_URI")
            .unwrap_or_else(|_| "eventhubs://sc-it-ns/sc-it-events".to_owned());
        scenario::run_scenario("eventhubs", &ingest, &events, false).await;
    }
}
