//! Pluggable Event Bus publishers and ingest worker consumer (`CloudEvents v1.0`).
//!
//! Provides the [`EventPublisher`] SPI, an in-memory implementation ([`InMemoryEventPublisher`])
//! for local development and deterministic tests, feature-gated pure-Rust cloud broker publishers
//! (`nats`, `kafka`, `eventhubs`, `eventgrid`, `sqs`, `pubsub`), and the [`run_worker`] pull-based
//! ingest consumer (`sc worker`).
//!
//! All async cloud broker publishers execute on a dedicated Tokio runtime bridged via a bounded
//! `std::sync::mpsc::sync_channel(1)` (with non-blocking `shutdown_background()` on drop) so
//! synchronous [`EventPublisher::publish`] calls never panic when invoked from within Axum
//! handlers or Tokio tests.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
use systemcircuit_contracts::sha256_hex;
use systemcircuit_contracts::{ContractError, SCHEMA_VERSION_V1};
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
use systemcircuit_ingest::IngestPolicy;
use systemcircuit_store::validate_safe_id;

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
use crate::ingest_and_store_with_format;
use crate::spi::{CloudEventV1, EventBrokerConfig, CLOUDEVENTS_SPEC_VERSION_1_0};
use crate::{current_utc_rfc3339, open_server_store_from_uri, ServerRunStore};

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
use std::future::Future;

/// CloudEvents `source` URI identifying events emitted by the SystemCircuit server and worker.
pub const EVENT_SOURCE: &str = "urn:systemcircuit:server";

/// CloudEvents `type` emitted when a trace run is successfully imported and persisted.
pub const EVENT_TYPE_RUN_IMPORTED: &str = "io.systemcircuit.run.imported";

/// CloudEvents `type` emitted when a baseline-vs-candidate run comparison completes.
pub const EVENT_TYPE_COMPARISON_COMPLETED: &str = "io.systemcircuit.comparison.completed";

/// CloudEvents `type` emitted when a fixed-DAG counterfactual simulation completes.
pub const EVENT_TYPE_SIMULATION_COMPLETED: &str = "io.systemcircuit.simulation.completed";

/// CloudEvents `type` emitted when an asynchronous or worker trace import fails.
pub const EVENT_TYPE_IMPORT_FAILED: &str = "io.systemcircuit.import.failed";

/// Builds a validated CNCF CloudEvents v1.0 lifecycle envelope emitted by SystemCircuit.
pub fn build_lifecycle_event(
    id: impl Into<String>,
    event_type: &str,
    tenant_id: &str,
    run_id: Option<&str>,
    subject: Option<String>,
    data: serde_json::Value,
) -> CloudEventV1 {
    CloudEventV1 {
        specversion: CLOUDEVENTS_SPEC_VERSION_1_0.to_owned(),
        id: id.into(),
        source: EVENT_SOURCE.to_owned(),
        event_type: event_type.to_owned(),
        datacontenttype: Some("application/json".to_owned()),
        subject,
        time: Some(current_utc_rfc3339()),
        data,
        systemcircuitformat: None,
        systemcircuitrunid: run_id.map(str::to_owned),
        systemcircuittenantid: Some(tenant_id.to_owned()),
    }
}

/// Pluggable CloudEvents v1.0 publisher SPI.
pub trait EventPublisher: Send + Sync {
    /// Stable static identifier for this event bus backend (e.g. `"memory"`, `"nats"`, `"kafka"`).
    fn backend_name(&self) -> &'static str;

    /// Validates and publishes a CNCF CloudEvents v1.0 envelope to the configured broker.
    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError>;
}

/// Thread-safe in-memory [`EventPublisher`] used for the default `memory://` broker and tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryEventPublisher {
    events: Arc<Mutex<Vec<CloudEventV1>>>,
}

impl InMemoryEventPublisher {
    /// Creates an empty [`InMemoryEventPublisher`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a snapshot of all published [`CloudEventV1`] envelopes in emission order.
    pub fn published_events(&self) -> Vec<CloudEventV1> {
        let guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone()
    }
}

impl EventPublisher for InMemoryEventPublisher {
    fn backend_name(&self) -> &'static str {
        "memory"
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(event.clone());
        Ok(())
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
#[derive(Debug)]
struct EventRuntimeInner {
    runtime: Option<tokio::runtime::Runtime>,
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
impl Drop for EventRuntimeInner {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                rt.shutdown_background();
            } else {
                drop(rt);
            }
        }
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
#[derive(Debug, Clone)]
struct EventBusRuntime {
    inner: Arc<EventRuntimeInner>,
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
impl EventBusRuntime {
    fn new() -> Result<Self, ContractError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("sc-event-bus")
            .build()
            .map_err(|err| {
                ContractError::Validation(format!(
                    "failed to initialize event bus Tokio runtime: {err}"
                ))
            })?;
        Ok(Self {
            inner: Arc::new(EventRuntimeInner {
                runtime: Some(runtime),
            }),
        })
    }

    fn execute<F, T>(&self, future: F) -> Result<T, ContractError>
    where
        F: Future<Output = Result<T, ContractError>> + Send + 'static,
        T: Send + 'static,
    {
        let runtime = self.inner.runtime.as_ref().ok_or_else(|| {
            ContractError::Validation("event bus runtime has been shut down".to_owned())
        })?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            let outcome = future.await;
            let _ = tx.send(outcome);
        });
        rx.recv().map_err(|err| {
            ContractError::Validation(format!(
                "event bus runtime task terminated unexpectedly: {err}"
            ))
        })?
    }
}

/// Opens a concrete [`EventPublisher`] for the validated [`EventBrokerConfig`].
///
/// Returns [`ContractError::Unsupported`] naming the required Cargo feature when the selected
/// broker backend is not compiled into this binary.
pub fn open_event_publisher(
    config: &EventBrokerConfig,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    match config {
        EventBrokerConfig::InMemory => Ok(Arc::new(InMemoryEventPublisher::new())),
        EventBrokerConfig::NatsJetStream { url, stream } => open_nats_publisher(url, stream),
        EventBrokerConfig::Kafka { brokers, topic, .. } => {
            open_kafka_publisher(brokers, topic, "kafka")
        }
        EventBrokerConfig::AzureEventHubs {
            namespace,
            event_hub,
            ..
        } => open_eventhubs_publisher(namespace, event_hub),
        EventBrokerConfig::AzureEventGrid {
            topic_endpoint,
            cloudevents_version,
        } => open_eventgrid_publisher(topic_endpoint, cloudevents_version),
        EventBrokerConfig::AwsSqs { queue_url, region } => open_sqs_publisher(queue_url, region),
        EventBrokerConfig::GcpPubSub {
            project,
            topic,
            subscription,
        } => open_pubsub_publisher(project, topic, subscription),
    }
}

// ---------------------------------------------------------------------------
// NATS JetStream publisher (`nats` feature)
// ---------------------------------------------------------------------------

#[cfg(feature = "nats")]
#[derive(Debug)]
struct NatsEventPublisher {
    url: String,
    stream: String,
    runtime: EventBusRuntime,
}

#[cfg(feature = "nats")]
impl EventPublisher for NatsEventPublisher {
    fn backend_name(&self) -> &'static str {
        "nats"
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let payload = serde_json::to_vec(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let url = self.url.clone();
        let subject = self.stream.clone();

        self.runtime.execute(async move {
            let client = async_nats::connect(&url).await.map_err(|err| {
                ContractError::Validation(format!("failed to connect to NATS '{url}': {err}"))
            })?;
            client
                .publish(subject.clone(), payload.into())
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to publish CloudEvent to NATS subject '{subject}': {err}"
                    ))
                })?;
            client.flush().await.map_err(|err| {
                ContractError::Validation(format!("failed to flush NATS client '{url}': {err}"))
            })?;
            Ok(())
        })
    }
}

#[cfg(feature = "nats")]
fn open_nats_publisher(url: &str, stream: &str) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let runtime = EventBusRuntime::new()?;
    Ok(Arc::new(NatsEventPublisher {
        url: url.to_owned(),
        stream: stream.to_owned(),
        runtime,
    }))
}

#[cfg(not(feature = "nats"))]
fn open_nats_publisher(
    _url: &str,
    _stream: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "NATS JetStream event bus support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Kafka & Azure Event Hubs publisher (`kafka` / `eventhubs` features)
// ---------------------------------------------------------------------------

#[cfg(feature = "kafka")]
#[derive(Debug)]
struct KafkaEventPublisher {
    brokers: Vec<String>,
    topic: String,
    backend_name: &'static str,
    runtime: EventBusRuntime,
}

#[cfg(feature = "kafka")]
impl EventPublisher for KafkaEventPublisher {
    fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let payload = serde_json::to_vec(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let key = event.id.as_bytes().to_vec();
        let brokers = self.brokers.clone();
        let topic = self.topic.clone();

        self.runtime.execute(async move {
            let client = rskafka::client::ClientBuilder::new(brokers.clone())
                .build()
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to connect to Kafka brokers {brokers:?}: {err}"
                    ))
                })?;
            let partition_client = client
                .partition_client(
                    &topic,
                    0,
                    rskafka::client::partition::UnknownTopicHandling::Retry,
                )
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to open Kafka partition client for topic '{topic}': {err}"
                    ))
                })?;

            let record = rskafka::record::Record {
                key: Some(key),
                value: Some(payload),
                headers: std::collections::BTreeMap::new(),
                timestamp: rskafka::chrono::Utc::now(),
            };
            partition_client
                .produce(
                    vec![record],
                    rskafka::client::partition::Compression::NoCompression,
                )
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to produce CloudEvent to Kafka topic '{topic}': {err}"
                    ))
                })?;
            Ok(())
        })
    }
}

#[cfg(feature = "kafka")]
fn open_kafka_publisher(
    brokers: &[String],
    topic: &str,
    backend_name: &'static str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let runtime = EventBusRuntime::new()?;
    Ok(Arc::new(KafkaEventPublisher {
        brokers: brokers.to_vec(),
        topic: topic.to_owned(),
        backend_name,
        runtime,
    }))
}

#[cfg(not(feature = "kafka"))]
fn open_kafka_publisher(
    _brokers: &[String],
    _topic: &str,
    _backend_name: &'static str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "Kafka event bus support is disabled in this build; rebuild with `--features kafka` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "eventhubs")]
fn resolve_eventhubs_brokers(namespace: &str) -> Vec<String> {
    if let Ok(override_broker) = std::env::var("SYSTEMCIRCUIT_EVENTHUBS_BROKER") {
        let trimmed = override_broker.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_owned()];
        }
    }
    if namespace.contains(':') {
        vec![namespace.to_owned()]
    } else if namespace.contains('.') {
        vec![format!("{namespace}:9093")]
    } else {
        vec![format!("{namespace}.servicebus.windows.net:9093")]
    }
}

#[cfg(feature = "eventhubs")]
fn open_eventhubs_publisher(
    namespace: &str,
    event_hub: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let brokers = resolve_eventhubs_brokers(namespace);
    open_kafka_publisher(&brokers, event_hub, "eventhubs")
}

#[cfg(not(feature = "eventhubs"))]
fn open_eventhubs_publisher(
    _namespace: &str,
    _event_hub: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "Azure Event Hubs event bus support is disabled in this build; rebuild with `--features eventhubs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Azure Event Grid publisher (`eventgrid` feature)
// ---------------------------------------------------------------------------

#[cfg(feature = "eventgrid")]
#[derive(Debug)]
struct EventGridEventPublisher {
    topic_endpoint: String,
    sas_key: Option<String>,
    bearer_token: Option<String>,
    client: reqwest::Client,
    runtime: EventBusRuntime,
}

#[cfg(feature = "eventgrid")]
impl EventPublisher for EventGridEventPublisher {
    fn backend_name(&self) -> &'static str {
        "eventgrid"
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let body = serde_json::to_vec(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let client = self.client.clone();
        let endpoint = self.topic_endpoint.clone();
        let sas_key = self.sas_key.clone();
        let bearer_token = self.bearer_token.clone();

        self.runtime.execute(async move {
            let mut req = client
                .post(&endpoint)
                .header("content-type", "application/cloudevents+json")
                .body(body);
            if let Some(key) = sas_key {
                req = req.header("aeg-sas-key", key);
            } else if let Some(token) = bearer_token {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to POST CloudEvent to Azure Event Grid '{endpoint}': {err}"
                ))
            })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let err_body = resp.text().await.unwrap_or_default();
                return Err(ContractError::Validation(format!(
                    "Azure Event Grid returned HTTP {status} for '{endpoint}': {err_body}"
                )));
            }
            Ok(())
        })
    }
}

#[cfg(feature = "eventgrid")]
fn open_eventgrid_publisher(
    topic_endpoint: &str,
    _cloudevents_version: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let runtime = EventBusRuntime::new()?;
    let client = reqwest::Client::builder().build().map_err(|err| {
        ContractError::Validation(format!(
            "failed to initialize HTTP client for Azure Event Grid: {err}"
        ))
    })?;
    let sas_key = std::env::var("SYSTEMCIRCUIT_EVENTGRID_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let bearer_token = std::env::var("SYSTEMCIRCUIT_EVENTGRID_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    Ok(Arc::new(EventGridEventPublisher {
        topic_endpoint: topic_endpoint.to_owned(),
        sas_key,
        bearer_token,
        client,
        runtime,
    }))
}

#[cfg(not(feature = "eventgrid"))]
fn open_eventgrid_publisher(
    _topic_endpoint: &str,
    _cloudevents_version: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "Azure Event Grid event bus support is disabled in this build; rebuild with `--features eventgrid` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// AWS SQS publisher (`sqs` feature)
// ---------------------------------------------------------------------------

#[cfg(feature = "sqs")]
#[derive(Debug)]
struct SqsEventPublisher {
    queue_url: String,
    region: String,
    runtime: EventBusRuntime,
}

#[cfg(feature = "sqs")]
async fn build_sqs_client(region: &str) -> aws_sdk_sqs::Client {
    let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new(region.to_owned()));
    if let Ok(endpoint) = std::env::var("AWS_ENDPOINT_URL") {
        let trimmed = endpoint.trim();
        if !trimmed.is_empty() {
            loader = loader.endpoint_url(trimmed.to_owned());
        }
    }
    let sdk_config = loader.load().await;
    aws_sdk_sqs::Client::new(&sdk_config)
}

#[cfg(feature = "sqs")]
impl EventPublisher for SqsEventPublisher {
    fn backend_name(&self) -> &'static str {
        "sqs"
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let body = serde_json::to_string(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let queue_url = self.queue_url.clone();
        let region = self.region.clone();

        self.runtime.execute(async move {
            let client = build_sqs_client(&region).await;
            client
                .send_message()
                .queue_url(&queue_url)
                .message_body(body)
                .send()
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to send CloudEvent to AWS SQS '{queue_url}': {err}"
                    ))
                })?;
            Ok(())
        })
    }
}

#[cfg(feature = "sqs")]
fn open_sqs_publisher(
    queue_url: &str,
    region: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let runtime = EventBusRuntime::new()?;
    Ok(Arc::new(SqsEventPublisher {
        queue_url: queue_url.to_owned(),
        region: region.to_owned(),
        runtime,
    }))
}

#[cfg(not(feature = "sqs"))]
fn open_sqs_publisher(
    _queue_url: &str,
    _region: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "AWS SQS event bus support is disabled in this build; rebuild with `--features sqs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// GCP Pub/Sub publisher (`pubsub` feature)
// ---------------------------------------------------------------------------

#[cfg(feature = "pubsub")]
#[derive(Debug)]
struct PubSubEventPublisher {
    project: String,
    topic: String,
    base_url: String,
    bearer_token: Option<String>,
    client: reqwest::Client,
    runtime: EventBusRuntime,
}

#[cfg(feature = "pubsub")]
fn resolve_pubsub_base_url() -> String {
    if let Ok(emulator) = std::env::var("PUBSUB_EMULATOR_HOST") {
        let trimmed = emulator.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return trimmed.to_owned();
            }
            return format!("http://{trimmed}");
        }
    }
    "https://pubsub.googleapis.com".to_owned()
}

#[cfg(feature = "pubsub")]
impl EventPublisher for PubSubEventPublisher {
    fn backend_name(&self) -> &'static str {
        "pubsub"
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        use base64::Engine as _;

        event.validate()?;
        let raw_json = serde_json::to_vec(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw_json);
        let url = format!(
            "{}/v1/projects/{}/topics/{}:publish",
            self.base_url, self.project, self.topic
        );
        let payload = serde_json::json!({
            "messages": [
                {
                    "data": encoded,
                    "attributes": {
                        "ce-id": event.id,
                        "ce-source": event.source,
                        "ce-type": event.event_type,
                        "ce-specversion": event.specversion
                    }
                }
            ]
        });
        let client = self.client.clone();
        let bearer_token = self.bearer_token.clone();

        self.runtime.execute(async move {
            let mut req = client.post(&url).json(&payload);
            if let Some(token) = bearer_token {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to publish CloudEvent to GCP Pub/Sub '{url}': {err}"
                ))
            })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let err_body = resp.text().await.unwrap_or_default();
                return Err(ContractError::Validation(format!(
                    "GCP Pub/Sub returned HTTP {status} for '{url}': {err_body}"
                )));
            }
            Ok(())
        })
    }
}

#[cfg(feature = "pubsub")]
fn open_pubsub_publisher(
    project: &str,
    topic: &str,
    _subscription: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let runtime = EventBusRuntime::new()?;
    let client = reqwest::Client::builder().build().map_err(|err| {
        ContractError::Validation(format!(
            "failed to initialize HTTP client for GCP Pub/Sub: {err}"
        ))
    })?;
    let bearer_token = std::env::var("GOOGLE_OAUTH_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    Ok(Arc::new(PubSubEventPublisher {
        project: project.to_owned(),
        topic: topic.to_owned(),
        base_url: resolve_pubsub_base_url(),
        bearer_token,
        client,
        runtime,
    }))
}

#[cfg(not(feature = "pubsub"))]
fn open_pubsub_publisher(
    _project: &str,
    _topic: &str,
    _subscription: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "GCP Pub/Sub event bus support is disabled in this build; rebuild with `--features pubsub` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Pull-based Ingest Worker (`sc worker`)
// ---------------------------------------------------------------------------

/// Configuration for the pull-based ingest worker (`sc worker`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerConfig {
    /// Source event broker URI (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `sqs://`, `pubsub://`).
    pub broker_uri: String,
    /// Destination run store directory path or storage URI (`file://`, `s3://`, `azblob://`, `gcs://`).
    pub store_uri: String,
    /// Target tenant identifier (`[A-Za-z0-9._-]+`, defaults to `"local"`).
    pub tenant_id: String,
    /// Telemetry adapter format (`"auto"` or explicit adapter name).
    pub format: String,
    /// Optional cap on the number of messages to consume before exiting cleanly (`None` = run until closed).
    pub max_messages: Option<usize>,
}

/// Deterministic summary emitted when [`run_worker`] completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSummary {
    /// Contract schema version (currently `"1.0.0"`).
    pub schema_version: String,
    /// Event broker backend identifier.
    pub broker: String,
    /// Target tenant identifier.
    pub tenant_id: String,
    /// Total number of messages successfully ingested.
    pub messages_processed: usize,
    /// Run identifiers persisted by this worker invocation.
    pub runs_imported: Vec<String>,
    /// Total number of messages that failed validation or ingestion.
    pub messages_failed: usize,
}

/// Runs the pull-based telemetry ingest consumer against the configured event broker.
///
/// Consumes raw telemetry bundles or CloudEvents v1.0 envelopes, routes every payload through the
/// exact same bounded `AdapterRegistry` / [`IngestPolicy`], `build_run_graphs`, `critical_path`,
/// `attribute_trace`, and [`ServerRunStore`] persistence pipeline as the HTTP server, and emits
/// `io.systemcircuit.run.imported` or `io.systemcircuit.import.failed` lifecycle CloudEvents.
pub async fn run_worker(config: WorkerConfig) -> Result<WorkerSummary, ContractError> {
    validate_safe_id(&config.tenant_id)?;
    let broker = EventBrokerConfig::from_uri(&config.broker_uri)?;

    if matches!(broker, EventBrokerConfig::AzureEventGrid { .. }) {
        return Err(ContractError::Unsupported(
            "Azure Event Grid is push-only and cannot be consumed by `sc worker`; configure an Event Grid subscription to push CloudEvents v1.0 to `POST /v1/events/cloudevents`"
                .to_owned(),
        ));
    }

    let store = open_server_store_from_uri(&config.store_uri)?;
    let publisher = open_event_publisher(&broker)?;

    match broker {
        EventBrokerConfig::InMemory => Ok(WorkerSummary {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            broker: "memory".to_owned(),
            tenant_id: config.tenant_id,
            messages_processed: 0,
            runs_imported: Vec::new(),
            messages_failed: 0,
        }),
        EventBrokerConfig::AzureEventGrid { .. } => unreachable!(),
        EventBrokerConfig::NatsJetStream { url, stream } => {
            consume_nats(&url, &stream, &config, &store, &publisher).await
        }
        EventBrokerConfig::Kafka { brokers, topic, .. } => {
            consume_kafka(&brokers, &topic, "kafka", &config, &store, &publisher).await
        }
        EventBrokerConfig::AzureEventHubs {
            namespace,
            event_hub,
            ..
        } => consume_eventhubs(&namespace, &event_hub, &config, &store, &publisher).await,
        EventBrokerConfig::AwsSqs { queue_url, region } => {
            consume_sqs(&queue_url, &region, &config, &store, &publisher).await
        }
        EventBrokerConfig::GcpPubSub {
            project,
            subscription,
            ..
        } => consume_pubsub(&project, &subscription, &config, &store, &publisher).await,
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
fn extract_worker_payload(
    raw_message: &[u8],
    seq: u64,
    config: &WorkerConfig,
) -> Result<(Vec<u8>, String, String, String), ContractError> {
    if let Ok(ce) = serde_json::from_slice::<CloudEventV1>(raw_message) {
        if ce.validate().is_ok() {
            let bytes = ce.extract_payload_bytes()?;
            let fmt = ce
                .systemcircuitformat
                .unwrap_or_else(|| config.format.clone());
            let tenant = ce
                .systemcircuittenantid
                .unwrap_or_else(|| config.tenant_id.clone());
            let digest = sha256_hex(&bytes);
            let rid = ce
                .systemcircuitrunid
                .unwrap_or_else(|| format!("worker-{seq:06}-{}", &digest[..12]));
            return Ok((bytes, fmt, tenant, rid));
        }
    }
    let digest = sha256_hex(raw_message);
    Ok((
        raw_message.to_vec(),
        config.format.clone(),
        config.tenant_id.clone(),
        format!("worker-{seq:06}-{}", &digest[..12]),
    ))
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
async fn process_worker_payload(
    raw_message: &[u8],
    seq: u64,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
    summary: &mut WorkerSummary,
) {
    let policy = IngestPolicy::default();
    let (payload_bytes, effective_format, effective_tenant, run_id) =
        match extract_worker_payload(raw_message, seq, config) {
            Ok(extracted) => extracted,
            Err(err) => {
                record_worker_failure(
                    publisher,
                    &config.tenant_id,
                    &format!("worker-invalid-{seq:06}"),
                    &err.to_string(),
                    seq,
                    summary,
                );
                return;
            }
        };

    if payload_bytes.len() > policy.limits.max_payload_bytes {
        let msg = format!(
            "payload size {} bytes exceeds max_payload_bytes ({})",
            payload_bytes.len(),
            policy.limits.max_payload_bytes
        );
        record_worker_failure(publisher, &effective_tenant, &run_id, &msg, seq, summary);
        return;
    }

    let store_clone = store.clone();
    let tenant_for_task = effective_tenant.clone();
    let format_for_task = effective_format.clone();
    let run_id_for_task = run_id.clone();

    let result = tokio::task::spawn_blocking(move || {
        ingest_and_store_with_format(
            &store_clone,
            &tenant_for_task,
            &policy,
            &payload_bytes,
            &format_for_task,
            &run_id_for_task,
        )
    })
    .await;

    match result {
        Ok(Ok(trace_ids)) => {
            summary.messages_processed += 1;
            summary.runs_imported.push(run_id.clone());
            let event = build_lifecycle_event(
                format!("evt-worker-imported-{seq:06}"),
                EVENT_TYPE_RUN_IMPORTED,
                &effective_tenant,
                Some(&run_id),
                Some(format!("runs/{run_id}")),
                serde_json::json!({
                    "run_id": run_id,
                    "tenant_id": effective_tenant,
                    "trace_ids": trace_ids,
                }),
            );
            let _ = publisher.publish(&event);
        }
        Ok(Err(err)) => {
            record_worker_failure(
                publisher,
                &effective_tenant,
                &run_id,
                &err.to_string(),
                seq,
                summary,
            );
        }
        Err(join_err) => {
            record_worker_failure(
                publisher,
                &effective_tenant,
                &run_id,
                &format!("worker ingest task panicked: {join_err}"),
                seq,
                summary,
            );
        }
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
fn record_worker_failure(
    publisher: &Arc<dyn EventPublisher>,
    tenant_id: &str,
    run_id: &str,
    error_message: &str,
    seq: u64,
    summary: &mut WorkerSummary,
) {
    summary.messages_failed += 1;
    let event = build_lifecycle_event(
        format!("evt-worker-failed-{seq:06}"),
        EVENT_TYPE_IMPORT_FAILED,
        tenant_id,
        Some(run_id),
        Some(format!("runs/{run_id}")),
        serde_json::json!({
            "run_id": run_id,
            "tenant_id": tenant_id,
            "error": error_message,
        }),
    );
    let _ = publisher.publish(&event);
}

#[cfg(feature = "nats")]
async fn consume_nats(
    url: &str,
    stream: &str,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    use futures_util::StreamExt;

    let client = async_nats::connect(url).await.map_err(|err| {
        ContractError::Validation(format!("failed to connect to NATS '{url}': {err}"))
    })?;
    let mut subscriber = client.subscribe(stream.to_owned()).await.map_err(|err| {
        ContractError::Validation(format!(
            "failed to subscribe to NATS subject '{stream}': {err}"
        ))
    })?;

    let mut summary = WorkerSummary {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        broker: "nats".to_owned(),
        tenant_id: config.tenant_id.clone(),
        messages_processed: 0,
        runs_imported: Vec::new(),
        messages_failed: 0,
    };

    let mut seq = 0u64;
    while let Some(msg) = subscriber.next().await {
        seq += 1;
        process_worker_payload(&msg.payload, seq, config, store, publisher, &mut summary).await;
        if let Some(max) = config.max_messages {
            if summary.messages_processed + summary.messages_failed >= max {
                break;
            }
        }
    }

    Ok(summary)
}

#[cfg(not(feature = "nats"))]
#[allow(clippy::unused_async)]
async fn consume_nats(
    _url: &str,
    _stream: &str,
    _config: &WorkerConfig,
    _store: &ServerRunStore,
    _publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "NATS JetStream worker support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "kafka")]
async fn consume_kafka(
    brokers: &[String],
    topic: &str,
    backend_name: &str,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    let client = rskafka::client::ClientBuilder::new(brokers.to_vec())
        .build()
        .await
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to connect to Kafka brokers {brokers:?}: {err}"
            ))
        })?;
    let partition_client = client
        .partition_client(
            topic,
            0,
            rskafka::client::partition::UnknownTopicHandling::Retry,
        )
        .await
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to open Kafka partition client for topic '{topic}': {err}"
            ))
        })?;

    let mut summary = WorkerSummary {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        broker: backend_name.to_owned(),
        tenant_id: config.tenant_id.clone(),
        messages_processed: 0,
        runs_imported: Vec::new(),
        messages_failed: 0,
    };

    let mut offset = 0i64;
    let mut seq = 0u64;
    loop {
        if let Some(max) = config.max_messages {
            if summary.messages_processed + summary.messages_failed >= max {
                break;
            }
        }
        let (records, _high_watermark) = partition_client
            .fetch_records(offset, 1..1_048_576, 1_000)
            .await
            .map_err(|err| {
                ContractError::Validation(format!(
                    "failed to fetch records from Kafka topic '{topic}': {err}"
                ))
            })?;
        if records.is_empty() {
            if config.max_messages.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            continue;
        }
        for record_and_offset in records {
            offset = record_and_offset.offset + 1;
            if let Some(payload) = record_and_offset.record.value {
                seq += 1;
                process_worker_payload(&payload, seq, config, store, publisher, &mut summary).await;
                if let Some(max) = config.max_messages {
                    if summary.messages_processed + summary.messages_failed >= max {
                        break;
                    }
                }
            }
        }
    }

    Ok(summary)
}

#[cfg(not(feature = "kafka"))]
#[allow(clippy::unused_async)]
async fn consume_kafka(
    _brokers: &[String],
    _topic: &str,
    _backend_name: &str,
    _config: &WorkerConfig,
    _store: &ServerRunStore,
    _publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "Kafka worker support is disabled in this build; rebuild with `--features kafka` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "eventhubs")]
async fn consume_eventhubs(
    namespace: &str,
    event_hub: &str,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    let brokers = resolve_eventhubs_brokers(namespace);
    consume_kafka(&brokers, event_hub, "eventhubs", config, store, publisher).await
}

#[cfg(not(feature = "eventhubs"))]
#[allow(clippy::unused_async)]
async fn consume_eventhubs(
    _namespace: &str,
    _event_hub: &str,
    _config: &WorkerConfig,
    _store: &ServerRunStore,
    _publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "Azure Event Hubs worker support is disabled in this build; rebuild with `--features eventhubs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "sqs")]
async fn consume_sqs(
    queue_url: &str,
    region: &str,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    let client = build_sqs_client(region).await;
    let mut summary = WorkerSummary {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        broker: "sqs".to_owned(),
        tenant_id: config.tenant_id.clone(),
        messages_processed: 0,
        runs_imported: Vec::new(),
        messages_failed: 0,
    };

    let mut seq = 0u64;
    loop {
        if let Some(max) = config.max_messages {
            if summary.messages_processed + summary.messages_failed >= max {
                break;
            }
        }
        let resp = client
            .receive_message()
            .queue_url(queue_url)
            .max_number_of_messages(10)
            .wait_time_seconds(1)
            .send()
            .await
            .map_err(|err| {
                ContractError::Validation(format!(
                    "failed to receive messages from AWS SQS '{queue_url}': {err}"
                ))
            })?;
        let messages = resp.messages.unwrap_or_default();
        if messages.is_empty() {
            if config.max_messages.is_some() {
                break;
            }
            continue;
        }
        for msg in messages {
            if let Some(body) = msg.body {
                seq += 1;
                process_worker_payload(
                    body.as_bytes(),
                    seq,
                    config,
                    store,
                    publisher,
                    &mut summary,
                )
                .await;
            }
            if let Some(receipt_handle) = msg.receipt_handle {
                let _ = client
                    .delete_message()
                    .queue_url(queue_url)
                    .receipt_handle(receipt_handle)
                    .send()
                    .await;
            }
            if let Some(max) = config.max_messages {
                if summary.messages_processed + summary.messages_failed >= max {
                    break;
                }
            }
        }
    }

    Ok(summary)
}

#[cfg(not(feature = "sqs"))]
#[allow(clippy::unused_async)]
async fn consume_sqs(
    _queue_url: &str,
    _region: &str,
    _config: &WorkerConfig,
    _store: &ServerRunStore,
    _publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "AWS SQS worker support is disabled in this build; rebuild with `--features sqs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "pubsub")]
#[derive(Debug, Deserialize)]
struct PubSubPullResponse {
    #[serde(default, rename = "receivedMessages")]
    received_messages: Vec<PubSubReceivedMessage>,
}

#[cfg(feature = "pubsub")]
#[derive(Debug, Deserialize)]
struct PubSubReceivedMessage {
    #[serde(rename = "ackId")]
    ack_id: String,
    message: PubSubMessage,
}

#[cfg(feature = "pubsub")]
#[derive(Debug, Deserialize)]
struct PubSubMessage {
    #[serde(default)]
    data: Option<String>,
}

#[cfg(feature = "pubsub")]
async fn consume_pubsub(
    project: &str,
    subscription: &str,
    config: &WorkerConfig,
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    use base64::Engine as _;

    let client = reqwest::Client::builder().build().map_err(|err| {
        ContractError::Validation(format!(
            "failed to initialize HTTP client for GCP Pub/Sub: {err}"
        ))
    })?;
    let base_url = resolve_pubsub_base_url();
    let bearer_token = std::env::var("GOOGLE_OAUTH_ACCESS_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let pull_url = format!("{base_url}/v1/projects/{project}/subscriptions/{subscription}:pull");
    let ack_url =
        format!("{base_url}/v1/projects/{project}/subscriptions/{subscription}:acknowledge");

    let mut summary = WorkerSummary {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        broker: "pubsub".to_owned(),
        tenant_id: config.tenant_id.clone(),
        messages_processed: 0,
        runs_imported: Vec::new(),
        messages_failed: 0,
    };

    let mut seq = 0u64;
    loop {
        let remaining = match config.max_messages {
            Some(max) => {
                let done = summary.messages_processed + summary.messages_failed;
                if done >= max {
                    break;
                }
                (max - done).min(10)
            }
            None => 10,
        };

        let mut req = client
            .post(&pull_url)
            .json(&serde_json::json!({ "maxMessages": remaining }));
        if let Some(ref token) = bearer_token {
            req = req.bearer_auth(token);
        }
        let resp = req.send().await.map_err(|err| {
            ContractError::Validation(format!(
                "failed to pull messages from GCP Pub/Sub '{pull_url}': {err}"
            ))
        })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(ContractError::Validation(format!(
                "GCP Pub/Sub pull returned HTTP {status} for '{pull_url}': {err_body}"
            )));
        }
        let pulled: PubSubPullResponse = resp.json().await.map_err(|err| {
            ContractError::Serialization(format!(
                "failed to decode GCP Pub/Sub pull response: {err}"
            ))
        })?;
        if pulled.received_messages.is_empty() {
            if config.max_messages.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            continue;
        }

        let mut ack_ids = Vec::with_capacity(pulled.received_messages.len());
        for received in pulled.received_messages {
            ack_ids.push(received.ack_id);
            if let Some(encoded) = received.message.data {
                if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded) {
                    seq += 1;
                    process_worker_payload(&decoded, seq, config, store, publisher, &mut summary)
                        .await;
                } else {
                    seq += 1;
                    record_worker_failure(
                        publisher,
                        &config.tenant_id,
                        &format!("worker-b64-{seq:06}"),
                        "failed to base64-decode GCP Pub/Sub message data",
                        seq,
                        &mut summary,
                    );
                }
            }
        }

        if !ack_ids.is_empty() {
            let mut ack_req = client
                .post(&ack_url)
                .json(&serde_json::json!({ "ackIds": ack_ids }));
            if let Some(ref token) = bearer_token {
                ack_req = ack_req.bearer_auth(token);
            }
            let _ = ack_req.send().await;
        }
    }

    Ok(summary)
}

#[cfg(not(feature = "pubsub"))]
#[allow(clippy::unused_async)]
async fn consume_pubsub(
    _project: &str,
    _subscription: &str,
    _config: &WorkerConfig,
    _store: &ServerRunStore,
    _publisher: &Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "GCP Pub/Sub worker support is disabled in this build; rebuild with `--features pubsub` (or `--features event-buses`)"
            .to_owned(),
    ))
}
