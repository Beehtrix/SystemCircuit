//! Pluggable Event Bus publishers and ingest worker consumer (`CloudEvents v1.0`).
//!
//! Provides the [`EventPublisher`] SPI, an in-memory implementation ([`InMemoryEventPublisher`])
//! for local development and deterministic tests, feature-gated pure-Rust cloud broker publishers
//! (`nats`, `kafka`, `eventhubs`, `eventgrid`, `sqs`, `pubsub`), a bounded non-blocking
//! [`QueuedEventPublisher`] used by the HTTP server, and the [`run_worker`] pull-based ingest
//! consumer (`sc worker`).
//!
//! All async cloud broker publishers execute on a dedicated Tokio runtime bridged via a bounded
//! `std::sync::mpsc::sync_channel(1)` (with non-blocking `shutdown_background()` on drop) so
//! synchronous [`EventPublisher::publish`] calls never panic when invoked from within Axum
//! handlers or Tokio tests. Every broker operation is bounded by [`EVENT_BUS_OPERATION_TIMEOUT`].
//!
//! ## Worker delivery semantics
//!
//! `sc worker` consumes from `--from` and publishes lifecycle events to a separate `--events`
//! destination (it refuses to start if both point at the same topic, queue, or subject).
//! SystemCircuit lifecycle CloudEvents (`io.systemcircuit.run.imported`, ...) found on the ingest
//! source are acknowledged and skipped, never ingested. Messages are acknowledged only after the
//! run is durably stored, or when the payload is permanently invalid (an `import.failed` event is
//! published). Storage failures are left unacknowledged so the broker redelivers them; run IDs are
//! derived from the payload digest, so redeliveries are detected as duplicates.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

use crate::spi::{CloudEventV1, EventBrokerConfig, CLOUDEVENTS_SPEC_VERSION_1_0};
use crate::{current_utc_rfc3339, open_server_store_from_uri, ServerRunStore};
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
use crate::{worker_ingest, WorkerIngestOutcome};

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

/// CloudEvents `type` for telemetry submitted for ingestion (`sc worker` and
/// `POST /v1/events/cloudevents`). Any non-lifecycle type is also accepted.
pub const EVENT_TYPE_TRACE_INGEST: &str = "io.systemcircuit.trace.ingest";

/// Upper bound on any single broker operation (connect, publish, produce, fetch metadata).
pub const EVENT_BUS_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);

/// Default capacity of the server's non-blocking lifecycle event queue.
pub const DEFAULT_EVENT_QUEUE_CAPACITY: usize = 1024;

const LIFECYCLE_EVENT_TYPES: [&str; 4] = [
    EVENT_TYPE_RUN_IMPORTED,
    EVENT_TYPE_COMPARISON_COMPLETED,
    EVENT_TYPE_SIMULATION_COMPLETED,
    EVENT_TYPE_IMPORT_FAILED,
];

/// Returns `true` if `event_type` is one of SystemCircuit's own lifecycle notifications, which
/// must never be ingested as telemetry (doing so creates a feedback loop).
pub fn is_lifecycle_event_type(event_type: &str) -> bool {
    LIFECYCLE_EVENT_TYPES.contains(&event_type)
}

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

/// Builds a CloudEvents v1.0 envelope of type [`EVENT_TYPE_TRACE_INGEST`] carrying a telemetry
/// payload (`data`) for `sc worker` or `POST /v1/events/cloudevents`.
pub fn build_ingest_event(
    id: impl Into<String>,
    source: &str,
    run_id: Option<&str>,
    format: Option<&str>,
    data: serde_json::Value,
) -> CloudEventV1 {
    CloudEventV1 {
        specversion: CLOUDEVENTS_SPEC_VERSION_1_0.to_owned(),
        id: id.into(),
        source: source.to_owned(),
        event_type: EVENT_TYPE_TRACE_INGEST.to_owned(),
        datacontenttype: Some("application/json".to_owned()),
        subject: None,
        time: Some(current_utc_rfc3339()),
        data,
        systemcircuitformat: format.map(str::to_owned),
        systemcircuitrunid: run_id.map(str::to_owned),
        systemcircuittenantid: None,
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

/// Non-blocking [`EventPublisher`] wrapper used by the HTTP server.
///
/// [`EventPublisher::publish`] validates the event and enqueues it on a bounded queue drained by
/// a dedicated background thread, so a slow or unreachable broker never delays HTTP responses or
/// ties up request threads. When the queue is full, events are dropped (and counted) rather than
/// applying backpressure to API callers; lifecycle events are best-effort notifications.
#[derive(Debug)]
pub struct QueuedEventPublisher {
    backend_name: &'static str,
    sender: std::sync::mpsc::SyncSender<CloudEventV1>,
    dropped: Arc<AtomicU64>,
}

impl QueuedEventPublisher {
    /// Spawns the background dispatcher thread draining into `inner`.
    pub fn spawn(inner: Arc<dyn EventPublisher>, capacity: usize) -> Result<Self, ContractError> {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<CloudEventV1>(capacity.max(1));
        let backend_name = inner.backend_name();
        std::thread::Builder::new()
            .name("sc-event-dispatch".to_owned())
            .spawn(move || {
                for event in receiver {
                    if let Err(err) = inner.publish(&event) {
                        eprintln!(
                            "systemcircuit: failed to publish {} event '{}' to {}: {err}",
                            event.event_type,
                            event.id,
                            inner.backend_name()
                        );
                    }
                }
            })
            .map_err(|err| {
                ContractError::Validation(format!("failed to start event dispatcher thread: {err}"))
            })?;
        Ok(Self {
            backend_name,
            sender,
            dropped: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Number of events dropped because the queue was full.
    pub fn dropped_events(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl EventPublisher for QueuedEventPublisher {
    fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        match self.sender.try_send(event.clone()) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Full(dropped)) => {
                let total = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if total == 1 || total.is_multiple_of(100) {
                    eprintln!(
                        "systemcircuit: event queue for {} is full; dropped event '{}' ({total} dropped so far)",
                        self.backend_name, dropped.id
                    );
                }
                Ok(())
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Err(ContractError::Validation(
                "event dispatcher thread has stopped".to_owned(),
            )),
        }
    }
}

/// Wraps a broker publisher in a [`QueuedEventPublisher`] for use by the HTTP server.
///
/// The in-memory publisher is returned unchanged (it never blocks, and tests read it back
/// synchronously).
pub fn queue_publisher_for_server(
    publisher: Arc<dyn EventPublisher>,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    if publisher.backend_name() == "memory" {
        return Ok(publisher);
    }
    Ok(Arc::new(QueuedEventPublisher::spawn(
        publisher,
        DEFAULT_EVENT_QUEUE_CAPACITY,
    )?))
}

/// Reads a non-empty, trimmed environment variable.
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventgrid",
    feature = "sqs",
    feature = "pubsub"
))]
fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(any(feature = "nats", feature = "kafka"))]
fn env_truthy(name: &str) -> bool {
    env_nonempty(name).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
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

    /// Runs `future` on the dedicated runtime and blocks for its result, bounded by
    /// [`EVENT_BUS_OPERATION_TIMEOUT`].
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
            let outcome = match tokio::time::timeout(EVENT_BUS_OPERATION_TIMEOUT, future).await {
                Ok(outcome) => outcome,
                Err(_) => Err(ContractError::Validation(format!(
                    "event bus operation timed out after {}s",
                    EVENT_BUS_OPERATION_TIMEOUT.as_secs()
                ))),
            };
            let _ = tx.send(outcome);
        });
        rx.recv().map_err(|err| {
            ContractError::Validation(format!(
                "event bus runtime task terminated unexpectedly: {err}"
            ))
        })?
    }
}

/// Bounds an async broker operation by [`EVENT_BUS_OPERATION_TIMEOUT`].
#[cfg(any(feature = "nats", feature = "kafka", feature = "sqs"))]
async fn with_timeout<F, T>(label: &str, future: F) -> Result<T, ContractError>
where
    F: Future<Output = Result<T, ContractError>>,
{
    tokio::time::timeout(EVENT_BUS_OPERATION_TIMEOUT, future)
        .await
        .map_err(|_| {
            ContractError::Validation(format!(
                "{label} timed out after {}s",
                EVENT_BUS_OPERATION_TIMEOUT.as_secs()
            ))
        })?
}

/// Builds a `reqwest` client with connect/request timeouts and no redirect following.
#[cfg(any(feature = "eventgrid", feature = "pubsub"))]
fn build_http_client(label: &str, timeout: Duration) -> Result<reqwest::Client, ContractError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to initialize HTTP client for {label}: {err}"
            ))
        })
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
        EventBrokerConfig::Kafka { brokers, topic, .. } => open_kafka_publisher(brokers, topic),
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
// NATS JetStream (`nats` feature)
// ---------------------------------------------------------------------------

/// JetStream stream name derived from a subject (`.` is not allowed in stream names).
#[cfg(feature = "nats")]
fn nats_stream_name(subject: &str) -> String {
    subject
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Connects to NATS using optional credentials from the environment:
/// `SYSTEMCIRCUIT_NATS_TOKEN`, or `SYSTEMCIRCUIT_NATS_USER` + `SYSTEMCIRCUIT_NATS_PASSWORD`,
/// and `SYSTEMCIRCUIT_NATS_TLS=1` to require TLS.
#[cfg(feature = "nats")]
async fn nats_connect(url: &str) -> Result<async_nats::Client, ContractError> {
    let options = if let Some(token) = env_nonempty("SYSTEMCIRCUIT_NATS_TOKEN") {
        async_nats::ConnectOptions::with_token(token)
    } else if let (Some(user), Some(password)) = (
        env_nonempty("SYSTEMCIRCUIT_NATS_USER"),
        env_nonempty("SYSTEMCIRCUIT_NATS_PASSWORD"),
    ) {
        async_nats::ConnectOptions::with_user_and_password(user, password)
    } else {
        async_nats::ConnectOptions::new()
    };
    options
        .connection_timeout(Duration::from_secs(10))
        .require_tls(env_truthy("SYSTEMCIRCUIT_NATS_TLS"))
        .connect(url)
        .await
        .map_err(|err| {
            ContractError::Validation(format!("failed to connect to NATS '{url}': {err}"))
        })
}

/// Returns the JetStream stream capturing `subject`, creating it if needed.
#[cfg(feature = "nats")]
async fn nats_ensure_stream(
    js: &async_nats::jetstream::Context,
    subject: &str,
) -> Result<async_nats::jetstream::stream::Stream, ContractError> {
    let name = nats_stream_name(subject);
    js.get_or_create_stream(async_nats::jetstream::stream::Config {
        name: name.clone(),
        subjects: vec![subject.to_owned()],
        ..Default::default()
    })
    .await
    .map_err(|err| {
        ContractError::Validation(format!(
            "failed to get or create JetStream stream '{name}' for subject '{subject}': {err}"
        ))
    })
}

#[cfg(feature = "nats")]
#[derive(Debug)]
struct NatsEventPublisher {
    url: String,
    subject: String,
    runtime: EventBusRuntime,
    context: Arc<tokio::sync::OnceCell<async_nats::jetstream::Context>>,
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
        let subject = self.subject.clone();
        let context = Arc::clone(&self.context);

        self.runtime.execute(async move {
            let js = context
                .get_or_try_init(|| async {
                    let client = nats_connect(&url).await?;
                    let js = async_nats::jetstream::new(client);
                    nats_ensure_stream(&js, &subject).await?;
                    Ok::<_, ContractError>(js)
                })
                .await?;
            let ack = js
                .publish(subject.clone(), payload.into())
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to publish CloudEvent to JetStream subject '{subject}': {err}"
                    ))
                })?;
            ack.await.map_err(|err| {
                ContractError::Validation(format!(
                    "JetStream did not acknowledge CloudEvent on subject '{subject}': {err}"
                ))
            })?;
            Ok(())
        })
    }
}

#[cfg(feature = "nats")]
fn open_nats_publisher(url: &str, subject: &str) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Ok(Arc::new(NatsEventPublisher {
        url: url.to_owned(),
        subject: subject.to_owned(),
        runtime: EventBusRuntime::new()?,
        context: Arc::new(tokio::sync::OnceCell::new()),
    }))
}

#[cfg(not(feature = "nats"))]
fn open_nats_publisher(
    _url: &str,
    _subject: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "NATS JetStream event bus support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// ---------------------------------------------------------------------------
// Kafka & Azure Event Hubs (`kafka` / `eventhubs` features)
// ---------------------------------------------------------------------------

/// TLS / SASL settings for a Kafka-protocol connection.
#[cfg(feature = "kafka")]
#[derive(Debug, Clone, Default)]
struct KafkaSecurity {
    tls: bool,
    sasl_plain: Option<(String, String)>,
}

/// Resolved Kafka-protocol connection target.
#[cfg(feature = "kafka")]
#[derive(Debug, Clone)]
struct KafkaTarget {
    brokers: Vec<String>,
    security: KafkaSecurity,
    backend_name: &'static str,
}

/// Generic `kafka://` security from `SYSTEMCIRCUIT_KAFKA_TLS=1` and
/// `SYSTEMCIRCUIT_KAFKA_SASL_USERNAME` / `SYSTEMCIRCUIT_KAFKA_SASL_PASSWORD` (SASL/PLAIN).
#[cfg(feature = "kafka")]
fn kafka_target(brokers: &[String]) -> KafkaTarget {
    let sasl_plain = match (
        env_nonempty("SYSTEMCIRCUIT_KAFKA_SASL_USERNAME"),
        env_nonempty("SYSTEMCIRCUIT_KAFKA_SASL_PASSWORD"),
    ) {
        (Some(user), Some(password)) => Some((user, password)),
        _ => None,
    };
    KafkaTarget {
        brokers: brokers.to_vec(),
        security: KafkaSecurity {
            tls: env_truthy("SYSTEMCIRCUIT_KAFKA_TLS"),
            sasl_plain,
        },
        backend_name: "kafka",
    }
}

/// Azure Event Hubs Kafka endpoint (`<namespace>.servicebus.windows.net:9093`) over TLS with
/// SASL/PLAIN using `$ConnectionString` and `SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING`.
///
/// `SYSTEMCIRCUIT_EVENTHUBS_BROKER` overrides the endpoint (e.g. the local Event Hubs emulator);
/// TLS is then only enabled with `SYSTEMCIRCUIT_EVENTHUBS_TLS=1`.
#[cfg(feature = "eventhubs")]
fn eventhubs_target(namespace: &str) -> Result<KafkaTarget, ContractError> {
    let connection_string = env_nonempty("SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING");
    let sasl_plain = connection_string.map(|cs| ("$ConnectionString".to_owned(), cs));

    if let Some(override_broker) = env_nonempty("SYSTEMCIRCUIT_EVENTHUBS_BROKER") {
        return Ok(KafkaTarget {
            brokers: vec![override_broker],
            security: KafkaSecurity {
                tls: env_truthy("SYSTEMCIRCUIT_EVENTHUBS_TLS"),
                sasl_plain,
            },
            backend_name: "eventhubs",
        });
    }

    if sasl_plain.is_none() {
        return Err(ContractError::Validation(
            "Azure Event Hubs requires SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING (namespace or event hub connection string) for SASL/PLAIN authentication"
                .to_owned(),
        ));
    }
    let broker = if namespace.contains(':') {
        namespace.to_owned()
    } else if namespace.contains('.') {
        format!("{namespace}:9093")
    } else {
        format!("{namespace}.servicebus.windows.net:9093")
    };
    Ok(KafkaTarget {
        brokers: vec![broker],
        security: KafkaSecurity {
            tls: true,
            sasl_plain,
        },
        backend_name: "eventhubs",
    })
}

/// rustls client config for Kafka TLS trusting the OS root store, with the `ring` provider
/// pinned explicitly (several crypto providers are linked when all cloud features are enabled).
#[cfg(feature = "kafka")]
fn kafka_tls_config() -> Result<Arc<rustls::ClientConfig>, ContractError> {
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for err in &native.errors {
        eprintln!("systemcircuit: skipping unreadable OS root certificate: {err}");
    }
    let (_added, _ignored) = roots.add_parsable_certificates(native.certs);
    if roots.is_empty() {
        return Err(ContractError::Validation(
            "no OS root certificates available for Kafka TLS (install ca-certificates)".to_owned(),
        ));
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| ContractError::Validation(format!("invalid Kafka TLS configuration: {err}")))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(config))
}

#[cfg(feature = "kafka")]
async fn build_kafka_client(
    target: &KafkaTarget,
) -> Result<rskafka::client::Client, ContractError> {
    let mut builder = rskafka::client::ClientBuilder::new(target.brokers.clone())
        .client_id("systemcircuit")
        .backoff_config(rskafka::BackoffConfig {
            init_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(2),
            base: 3.0,
            deadline: Some(EVENT_BUS_OPERATION_TIMEOUT),
        });
    if target.security.tls {
        builder = builder.tls_config(kafka_tls_config()?);
    }
    if let Some((ref username, ref password)) = target.security.sasl_plain {
        builder = builder.sasl_config(rskafka::client::SaslConfig::Plain(
            rskafka::client::Credentials::new(username.clone(), password.clone()),
        ));
    }
    let brokers = target.brokers.clone();
    with_timeout("Kafka connect", async move {
        builder.build().await.map_err(|err| {
            ContractError::Validation(format!(
                "failed to connect to Kafka brokers {brokers:?}: {err}"
            ))
        })
    })
    .await
}

/// Returns the partition IDs of `topic`, failing clearly if the topic does not exist.
#[cfg(feature = "kafka")]
async fn kafka_topic_partitions(
    client: &rskafka::client::Client,
    topic: &str,
) -> Result<Vec<i32>, ContractError> {
    let topics = with_timeout("Kafka metadata", async {
        client
            .list_topics()
            .await
            .map_err(|err| ContractError::Validation(format!("failed to list Kafka topics: {err}")))
    })
    .await?;
    let partitions: Vec<i32> = topics
        .into_iter()
        .find(|t| t.name == topic)
        .map(|t| t.partitions.into_iter().collect())
        .unwrap_or_default();
    if partitions.is_empty() {
        return Err(ContractError::Validation(format!(
            "Kafka topic '{topic}' does not exist (or has no partitions); create it before starting SystemCircuit"
        )));
    }
    Ok(partitions)
}

#[cfg(feature = "kafka")]
async fn kafka_partition_client(
    client: &rskafka::client::Client,
    topic: &str,
    partition: i32,
) -> Result<rskafka::client::partition::PartitionClient, ContractError> {
    with_timeout("Kafka partition client", async {
        client
            .partition_client(
                topic.to_owned(),
                partition,
                rskafka::client::partition::UnknownTopicHandling::Error,
            )
            .await
            .map_err(|err| {
                ContractError::Validation(format!(
                    "failed to open Kafka partition client for '{topic}'[{partition}]: {err}"
                ))
            })
    })
    .await
}

#[cfg(feature = "kafka")]
type KafkaPartitions = Vec<Arc<rskafka::client::partition::PartitionClient>>;

#[cfg(feature = "kafka")]
#[derive(Debug)]
struct KafkaEventPublisher {
    target: KafkaTarget,
    topic: String,
    runtime: EventBusRuntime,
    partitions: Arc<tokio::sync::OnceCell<KafkaPartitions>>,
}

#[cfg(feature = "kafka")]
impl EventPublisher for KafkaEventPublisher {
    fn backend_name(&self) -> &'static str {
        self.target.backend_name
    }

    fn publish(&self, event: &CloudEventV1) -> Result<(), ContractError> {
        event.validate()?;
        let payload = serde_json::to_vec(event).map_err(|err| {
            ContractError::Serialization(format!("failed to serialize CloudEvent JSON: {err}"))
        })?;
        let key = event.id.as_bytes().to_vec();
        let target = self.target.clone();
        let topic = self.topic.clone();
        let cache = Arc::clone(&self.partitions);

        self.runtime.execute(async move {
            let partitions = cache
                .get_or_try_init(|| async {
                    let client = build_kafka_client(&target).await?;
                    let ids = kafka_topic_partitions(&client, &topic).await?;
                    let mut clients = Vec::with_capacity(ids.len());
                    for id in ids {
                        clients.push(Arc::new(kafka_partition_client(&client, &topic, id).await?));
                    }
                    Ok::<_, ContractError>(clients)
                })
                .await?;

            // Spread events across partitions by a stable hash of the event id.
            let digest = sha256_bytes_prefix(&key);
            let index = usize::try_from(digest % partitions.len() as u64).unwrap_or(0);
            let partition_client = Arc::clone(&partitions[index]);

            let record = rskafka::record::Record {
                key: Some(key),
                value: Some(payload),
                headers: std::collections::BTreeMap::new(),
                // `chrono`'s `clock` feature is not guaranteed under every feature combination.
                timestamp:
                    rskafka::chrono::DateTime::<rskafka::chrono::Utc>::from_timestamp_millis(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
                    )
                    .unwrap_or_default(),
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

/// First 8 bytes of SHA-256(`bytes`) as a `u64`, used for stable partition selection.
#[cfg(feature = "kafka")]
fn sha256_bytes_prefix(bytes: &[u8]) -> u64 {
    let hex = sha256_hex(bytes);
    u64::from_str_radix(&hex[..16], 16).unwrap_or(0)
}

#[cfg(feature = "kafka")]
fn open_kafka_target_publisher(
    target: KafkaTarget,
    topic: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Ok(Arc::new(KafkaEventPublisher {
        target,
        topic: topic.to_owned(),
        runtime: EventBusRuntime::new()?,
        partitions: Arc::new(tokio::sync::OnceCell::new()),
    }))
}

#[cfg(feature = "kafka")]
fn open_kafka_publisher(
    brokers: &[String],
    topic: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    open_kafka_target_publisher(kafka_target(brokers), topic)
}

#[cfg(not(feature = "kafka"))]
fn open_kafka_publisher(
    _brokers: &[String],
    _topic: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    Err(ContractError::Unsupported(
        "Kafka event bus support is disabled in this build; rebuild with `--features kafka` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(feature = "eventhubs")]
fn open_eventhubs_publisher(
    namespace: &str,
    event_hub: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    open_kafka_target_publisher(eventhubs_target(namespace)?, event_hub)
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
                return Err(ContractError::Validation(format!(
                    "Azure Event Grid returned HTTP {status} for '{endpoint}'"
                )));
            }
            Ok(())
        })
    }
}

/// Event Grid authenticates with the topic access key (`SYSTEMCIRCUIT_EVENTGRID_KEY`, sent as
/// `aeg-sas-key`), or a pre-acquired Entra ID token (`SYSTEMCIRCUIT_EVENTGRID_TOKEN`). Tokens
/// expire (typically after ~1 hour) and are not refreshed; prefer the access key for long-running
/// processes.
#[cfg(feature = "eventgrid")]
fn open_eventgrid_publisher(
    topic_endpoint: &str,
    _cloudevents_version: &str,
) -> Result<Arc<dyn EventPublisher>, ContractError> {
    let sas_key = env_nonempty("SYSTEMCIRCUIT_EVENTGRID_KEY");
    let bearer_token = env_nonempty("SYSTEMCIRCUIT_EVENTGRID_TOKEN");
    if sas_key.is_none() && bearer_token.is_none() {
        eprintln!(
            "systemcircuit: neither SYSTEMCIRCUIT_EVENTGRID_KEY nor SYSTEMCIRCUIT_EVENTGRID_TOKEN is set; Event Grid publishes will be unauthenticated"
        );
    }
    Ok(Arc::new(EventGridEventPublisher {
        topic_endpoint: topic_endpoint.to_owned(),
        sas_key,
        bearer_token,
        client: build_http_client("Azure Event Grid", Duration::from_secs(10))?,
        runtime: EventBusRuntime::new()?,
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
async fn build_sqs_client(region: &str) -> aws_sdk_sqs::Client {
    let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new(region.to_owned()));
    if let Some(endpoint) = env_nonempty("AWS_ENDPOINT_URL") {
        loader = loader.endpoint_url(endpoint);
    }
    let sdk_config = loader.load().await;
    aws_sdk_sqs::Client::new(&sdk_config)
}

#[cfg(feature = "sqs")]
#[derive(Debug)]
struct SqsEventPublisher {
    queue_url: String,
    region: String,
    runtime: EventBusRuntime,
    client: Arc<tokio::sync::OnceCell<aws_sdk_sqs::Client>>,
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
        let cache = Arc::clone(&self.client);

        self.runtime.execute(async move {
            let client = cache.get_or_init(|| build_sqs_client(&region)).await;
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
    Ok(Arc::new(SqsEventPublisher {
        queue_url: queue_url.to_owned(),
        region: region.to_owned(),
        runtime: EventBusRuntime::new()?,
        client: Arc::new(tokio::sync::OnceCell::new()),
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
fn resolve_pubsub_base_url() -> String {
    if let Some(emulator) = env_nonempty("PUBSUB_EMULATOR_HOST") {
        let trimmed = emulator.trim_end_matches('/');
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return trimmed.to_owned();
        }
        return format!("http://{trimmed}");
    }
    "https://pubsub.googleapis.com".to_owned()
}

/// GCP access-token source for Pub/Sub REST calls.
///
/// - `PUBSUB_EMULATOR_HOST` set: no credentials (emulator).
/// - `GOOGLE_OAUTH_ACCESS_TOKEN` set: that static token (expires after ~1 hour; not refreshed).
/// - Otherwise: the GCE/GKE metadata server (`GCE_METADATA_HOST`, default
///   `metadata.google.internal`), which covers Compute Engine service accounts and GKE Workload
///   Identity. Tokens are cached and refreshed 60 seconds before expiry.
#[cfg(feature = "pubsub")]
#[derive(Debug)]
enum GcpTokenSource {
    Anonymous,
    Static(String),
    Metadata {
        host: String,
        cache: tokio::sync::Mutex<Option<(String, std::time::Instant)>>,
    },
}

#[cfg(feature = "pubsub")]
#[derive(Debug, Deserialize)]
struct GcpMetadataToken {
    access_token: String,
    expires_in: u64,
}

#[cfg(feature = "pubsub")]
impl GcpTokenSource {
    fn from_env() -> Self {
        if env_nonempty("PUBSUB_EMULATOR_HOST").is_some() {
            Self::Anonymous
        } else if let Some(token) = env_nonempty("GOOGLE_OAUTH_ACCESS_TOKEN") {
            Self::Static(token)
        } else {
            Self::Metadata {
                host: env_nonempty("GCE_METADATA_HOST")
                    .unwrap_or_else(|| "metadata.google.internal".to_owned()),
                cache: tokio::sync::Mutex::new(None),
            }
        }
    }

    async fn token(&self, client: &reqwest::Client) -> Result<Option<String>, ContractError> {
        match self {
            Self::Anonymous => Ok(None),
            Self::Static(token) => Ok(Some(token.clone())),
            Self::Metadata { host, cache } => {
                let mut guard = cache.lock().await;
                if let Some((ref token, expires_at)) = *guard {
                    if std::time::Instant::now() + Duration::from_secs(60) < expires_at {
                        return Ok(Some(token.clone()));
                    }
                }
                let url = format!(
                    "http://{host}/computeMetadata/v1/instance/service-accounts/default/token"
                );
                let resp = client
                    .get(&url)
                    .header("Metadata-Flavor", "Google")
                    .send()
                    .await
                    .map_err(|err| {
                        ContractError::Validation(format!(
                            "failed to obtain GCP access token from the metadata server ({host}); set GOOGLE_OAUTH_ACCESS_TOKEN outside GCP: {err}"
                        ))
                    })?;
                if !resp.status().is_success() {
                    return Err(ContractError::Validation(format!(
                        "GCP metadata server returned HTTP {} for the access token request",
                        resp.status()
                    )));
                }
                let token: GcpMetadataToken = resp.json().await.map_err(|err| {
                    ContractError::Serialization(format!(
                        "failed to decode GCP metadata access token: {err}"
                    ))
                })?;
                let expires_at =
                    std::time::Instant::now() + Duration::from_secs(token.expires_in.max(1));
                *guard = Some((token.access_token.clone(), expires_at));
                Ok(Some(token.access_token))
            }
        }
    }
}

#[cfg(feature = "pubsub")]
#[derive(Debug)]
struct PubSubEventPublisher {
    project: String,
    topic: String,
    base_url: String,
    auth: Arc<GcpTokenSource>,
    client: reqwest::Client,
    runtime: EventBusRuntime,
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
        let auth = Arc::clone(&self.auth);

        self.runtime.execute(async move {
            let mut req = client.post(&url).json(&payload);
            if let Some(token) = auth.token(&client).await? {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to publish CloudEvent to GCP Pub/Sub '{url}': {err}"
                ))
            })?;
            if !resp.status().is_success() {
                let status = resp.status();
                return Err(ContractError::Validation(format!(
                    "GCP Pub/Sub returned HTTP {status} for '{url}'"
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
    Ok(Arc::new(PubSubEventPublisher {
        project: project.to_owned(),
        topic: topic.to_owned(),
        base_url: resolve_pubsub_base_url(),
        auth: Arc::new(GcpTokenSource::from_env()),
        client: build_http_client("GCP Pub/Sub", Duration::from_secs(10))?,
        runtime: EventBusRuntime::new()?,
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

fn default_worker_events_uri() -> String {
    "memory://".to_owned()
}

/// Configuration for the pull-based ingest worker (`sc worker`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerConfig {
    /// Source event broker URI (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `sqs://`, `pubsub://`).
    pub broker_uri: String,
    /// Destination for lifecycle CloudEvents (`run.imported`, `import.failed`). Must not be the
    /// same topic/queue/subject as `broker_uri`. Defaults to `memory://` (not published).
    #[serde(default = "default_worker_events_uri")]
    pub events_uri: String,
    /// Destination run store directory path or storage URI (`file://`, `s3://`, `azblob://`, `gcs://`).
    pub store_uri: String,
    /// Target tenant identifier (`[A-Za-z0-9._-]+`, defaults to `"local"`). Messages that name a
    /// different tenant (`systemcircuittenantid`) are rejected.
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
    /// Messages that were permanently invalid (acknowledged; `import.failed` published).
    pub messages_failed: usize,
    /// SystemCircuit lifecycle events found on the ingest source (acknowledged and skipped).
    #[serde(default)]
    pub messages_skipped: usize,
    /// Redeliveries of messages whose run already exists (acknowledged).
    #[serde(default)]
    pub messages_duplicate: usize,
    /// Transient storage failures left unacknowledged for broker redelivery.
    #[serde(default)]
    pub messages_retried: usize,
}

impl WorkerSummary {
    fn new(broker: &str, tenant_id: &str) -> Self {
        Self {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            broker: broker.to_owned(),
            tenant_id: tenant_id.to_owned(),
            messages_processed: 0,
            runs_imported: Vec::new(),
            messages_failed: 0,
            messages_skipped: 0,
            messages_duplicate: 0,
            messages_retried: 0,
        }
    }

    /// Messages fully handled (acknowledged) so far; counts toward `max_messages`.
    #[cfg(any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    ))]
    fn handled(&self) -> usize {
        self.messages_processed
            + self.messages_failed
            + self.messages_skipped
            + self.messages_duplicate
    }
}

/// Returns `true` when two broker configs address the same topic / queue / subject, i.e. a worker
/// publishing lifecycle events to `b` would consume them again from `a`.
fn same_event_destination(a: &EventBrokerConfig, b: &EventBrokerConfig) -> bool {
    match (a, b) {
        (
            EventBrokerConfig::Kafka {
                brokers: b1,
                topic: t1,
                ..
            },
            EventBrokerConfig::Kafka {
                brokers: b2,
                topic: t2,
                ..
            },
        ) => t1 == t2 && b1.iter().any(|broker| b2.contains(broker)),
        (
            EventBrokerConfig::AzureEventHubs {
                namespace: n1,
                event_hub: h1,
                ..
            },
            EventBrokerConfig::AzureEventHubs {
                namespace: n2,
                event_hub: h2,
                ..
            },
        ) => n1 == n2 && h1 == h2,
        (
            EventBrokerConfig::AwsSqs { queue_url: q1, .. },
            EventBrokerConfig::AwsSqs { queue_url: q2, .. },
        ) => q1 == q2,
        (
            EventBrokerConfig::GcpPubSub {
                project: p1,
                topic: t1,
                ..
            },
            EventBrokerConfig::GcpPubSub {
                project: p2,
                topic: t2,
                ..
            },
        ) => p1 == p2 && t1 == t2,
        (
            EventBrokerConfig::NatsJetStream {
                url: u1,
                stream: s1,
            },
            EventBrokerConfig::NatsJetStream {
                url: u2,
                stream: s2,
            },
        ) => u1 == u2 && s1 == s2,
        _ => false,
    }
}

/// Runs the pull-based telemetry ingest consumer against the configured event broker.
///
/// Consumes raw telemetry bundles or CloudEvents v1.0 envelopes, routes every payload through the
/// same bounded `AdapterRegistry` / [`systemcircuit_ingest::IngestPolicy`], graph, critical-path,
/// and attribution pipeline as the HTTP server, and emits `io.systemcircuit.run.imported` or
/// `io.systemcircuit.import.failed` lifecycle CloudEvents to `events_uri`. See the module docs
/// for acknowledgement semantics.
pub async fn run_worker(config: WorkerConfig) -> Result<WorkerSummary, ContractError> {
    validate_safe_id(&config.tenant_id)?;
    let broker = EventBrokerConfig::from_uri(&config.broker_uri)?;

    if matches!(broker, EventBrokerConfig::AzureEventGrid { .. }) {
        return Err(ContractError::Unsupported(
            "Azure Event Grid is push-only and cannot be consumed by `sc worker`; configure an Event Grid subscription to push CloudEvents v1.0 to `POST /v1/events/cloudevents`"
                .to_owned(),
        ));
    }

    let events_broker = EventBrokerConfig::from_uri(&config.events_uri)?;
    if same_event_destination(&broker, &events_broker) {
        return Err(ContractError::Validation(format!(
            "--events '{}' points at the same topic/queue/subject as --from '{}'; the worker would consume its own lifecycle events. Use a separate destination for --events",
            config.events_uri, config.broker_uri
        )));
    }

    let store = open_server_store_from_uri(&config.store_uri)?;
    let publisher = open_event_publisher(&events_broker)?;

    run_worker_with(broker, config, store, publisher).await
}

#[cfg(not(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
)))]
#[allow(clippy::unused_async)]
async fn run_worker_with(
    broker: EventBrokerConfig,
    config: WorkerConfig,
    _store: ServerRunStore,
    _publisher: Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    match broker {
        EventBrokerConfig::InMemory => Ok(WorkerSummary::new("memory", &config.tenant_id)),
        other => Err(ContractError::Unsupported(format!(
            "`sc worker` broker {} is disabled in this build; rebuild with `--features event-buses` (or the specific broker feature)",
            broker_label(&other)
        ))),
    }
}

#[cfg(not(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
)))]
fn broker_label(broker: &EventBrokerConfig) -> &'static str {
    match broker {
        EventBrokerConfig::InMemory => "memory",
        EventBrokerConfig::NatsJetStream { .. } => "nats (feature `nats`)",
        EventBrokerConfig::Kafka { .. } => "kafka (feature `kafka`)",
        EventBrokerConfig::AzureEventHubs { .. } => "eventhubs (feature `eventhubs`)",
        EventBrokerConfig::AzureEventGrid { .. } => "eventgrid",
        EventBrokerConfig::AwsSqs { .. } => "sqs (feature `sqs`)",
        EventBrokerConfig::GcpPubSub { .. } => "pubsub (feature `pubsub`)",
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
async fn run_worker_with(
    broker: EventBrokerConfig,
    config: WorkerConfig,
    store: ServerRunStore,
    publisher: Arc<dyn EventPublisher>,
) -> Result<WorkerSummary, ContractError> {
    let ctx = WorkerCtx {
        config: &config,
        store: &store,
        publisher: &publisher,
        policy: IngestPolicy::default(),
    };
    match broker {
        EventBrokerConfig::InMemory => Ok(WorkerSummary::new("memory", &config.tenant_id)),
        EventBrokerConfig::AzureEventGrid { .. } => Err(ContractError::Unsupported(
            "Azure Event Grid is push-only".to_owned(),
        )),
        EventBrokerConfig::NatsJetStream { url, stream } => consume_nats(&url, &stream, &ctx).await,
        EventBrokerConfig::Kafka {
            brokers,
            topic,
            group_id,
        } => consume_kafka_brokers(&brokers, &topic, &group_id, &ctx).await,
        EventBrokerConfig::AzureEventHubs {
            namespace,
            event_hub,
            consumer_group,
        } => consume_eventhubs(&namespace, &event_hub, &consumer_group, &ctx).await,
        EventBrokerConfig::AwsSqs { queue_url, region } => {
            consume_sqs(&queue_url, &region, &ctx).await
        }
        EventBrokerConfig::GcpPubSub {
            project,
            subscription,
            ..
        } => consume_pubsub(&project, &subscription, &ctx).await,
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
struct WorkerCtx<'a> {
    config: &'a WorkerConfig,
    store: &'a ServerRunStore,
    publisher: &'a Arc<dyn EventPublisher>,
    policy: IngestPolicy,
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
impl WorkerCtx<'_> {
    fn reached_max(&self, summary: &WorkerSummary) -> bool {
        self.config
            .max_messages
            .is_some_and(|max| summary.handled() >= max)
    }
}

/// What to do with a broker message after processing.
#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disposition {
    /// Handled (imported, duplicate, skipped, or permanently invalid): acknowledge / commit.
    Ack,
    /// Transient failure: do not acknowledge; redeliver later.
    Retry,
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
enum Extracted {
    Payload {
        bytes: Vec<u8>,
        format: String,
        run_id: String,
    },
    Skip,
    Reject(ContractError),
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
fn extract_worker_payload(raw_message: &[u8], config: &WorkerConfig) -> Extracted {
    let (bytes, format, explicit_run_id) = match serde_json::from_slice::<CloudEventV1>(raw_message)
    {
        Ok(ce) if ce.validate().is_ok() => {
            if is_lifecycle_event_type(&ce.event_type) {
                return Extracted::Skip;
            }
            if let Some(ref tenant) = ce.systemcircuittenantid {
                if tenant != &config.tenant_id {
                    return Extracted::Reject(ContractError::PermissionDenied(format!(
                            "message targets tenant '{tenant}' but this worker only imports into tenant '{}'",
                            config.tenant_id
                        )));
                }
            }
            let bytes = match ce.extract_payload_bytes() {
                Ok(bytes) => bytes,
                Err(err) => return Extracted::Reject(err),
            };
            let format = ce
                .systemcircuitformat
                .clone()
                .unwrap_or_else(|| config.format.clone());
            (bytes, format, ce.systemcircuitrunid)
        }
        _ => (raw_message.to_vec(), config.format.clone(), None),
    };

    let run_id = match explicit_run_id {
        Some(run_id) => {
            if let Err(err) = validate_safe_id(&run_id) {
                return Extracted::Reject(err);
            }
            run_id
        }
        // Content-derived so a redelivered message maps to the same run (duplicate detection).
        None => format!("worker-{}", &sha256_hex(&bytes)[..24]),
    };
    Extracted::Payload {
        bytes,
        format,
        run_id,
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
async fn publish_worker_event(publisher: &Arc<dyn EventPublisher>, event: CloudEventV1) {
    let publisher = Arc::clone(publisher);
    let result = tokio::task::spawn_blocking(move || {
        let outcome = publisher.publish(&event);
        (event.id, outcome)
    })
    .await;
    match result {
        Ok((_, Ok(()))) => {}
        Ok((id, Err(err))) => {
            eprintln!("systemcircuit worker: failed to publish lifecycle event '{id}': {err}");
        }
        Err(err) => eprintln!("systemcircuit worker: lifecycle publish task failed: {err}"),
    }
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
async fn record_worker_failure(
    ctx: &WorkerCtx<'_>,
    run_id: &str,
    error_message: &str,
    summary: &mut WorkerSummary,
) {
    summary.messages_failed += 1;
    eprintln!("systemcircuit worker: rejected message for run '{run_id}': {error_message}");
    let event = build_lifecycle_event(
        format!("evt-worker-failed-{run_id}"),
        EVENT_TYPE_IMPORT_FAILED,
        &ctx.config.tenant_id,
        Some(run_id),
        Some(format!("runs/{run_id}")),
        serde_json::json!({
            "run_id": run_id,
            "tenant_id": ctx.config.tenant_id,
            "error": error_message,
        }),
    );
    publish_worker_event(ctx.publisher, event).await;
}

#[cfg(any(
    feature = "nats",
    feature = "kafka",
    feature = "eventhubs",
    feature = "sqs",
    feature = "pubsub"
))]
async fn process_worker_payload(
    ctx: &WorkerCtx<'_>,
    raw_message: &[u8],
    summary: &mut WorkerSummary,
) -> Disposition {
    let (payload_bytes, format, run_id) = match extract_worker_payload(raw_message, ctx.config) {
        Extracted::Payload {
            bytes,
            format,
            run_id,
        } => (bytes, format, run_id),
        Extracted::Skip => {
            summary.messages_skipped += 1;
            return Disposition::Ack;
        }
        Extracted::Reject(err) => {
            let digest = sha256_hex(raw_message);
            record_worker_failure(
                ctx,
                &format!("worker-invalid-{}", &digest[..24]),
                &err.to_string(),
                summary,
            )
            .await;
            return Disposition::Ack;
        }
    };

    if payload_bytes.len() > ctx.policy.limits.max_payload_bytes {
        let msg = format!(
            "payload size {} bytes exceeds max_payload_bytes ({})",
            payload_bytes.len(),
            ctx.policy.limits.max_payload_bytes
        );
        record_worker_failure(ctx, &run_id, &msg, summary).await;
        return Disposition::Ack;
    }

    let store = ctx.store.clone();
    let tenant = ctx.config.tenant_id.clone();
    let policy = ctx.policy.clone();
    let run_for_task = run_id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        worker_ingest(
            &store,
            &tenant,
            &policy,
            &payload_bytes,
            &format,
            &run_for_task,
        )
    })
    .await;

    match outcome {
        Ok(WorkerIngestOutcome::Imported(trace_ids)) => {
            summary.messages_processed += 1;
            summary.runs_imported.push(run_id.clone());
            let event = build_lifecycle_event(
                format!("evt-worker-imported-{run_id}"),
                EVENT_TYPE_RUN_IMPORTED,
                &ctx.config.tenant_id,
                Some(&run_id),
                Some(format!("runs/{run_id}")),
                serde_json::json!({
                    "run_id": run_id,
                    "tenant_id": ctx.config.tenant_id,
                    "trace_ids": trace_ids,
                }),
            );
            publish_worker_event(ctx.publisher, event).await;
            Disposition::Ack
        }
        Ok(WorkerIngestOutcome::Duplicate) => {
            summary.messages_duplicate += 1;
            Disposition::Ack
        }
        Ok(WorkerIngestOutcome::Permanent(err)) => {
            record_worker_failure(ctx, &run_id, &err.to_string(), summary).await;
            Disposition::Ack
        }
        Ok(WorkerIngestOutcome::Transient(err)) => {
            summary.messages_retried += 1;
            eprintln!(
                "systemcircuit worker: transient failure importing run '{run_id}', leaving message for redelivery: {err}"
            );
            Disposition::Retry
        }
        Err(join_err) => {
            // A panic inside ingestion is a property of the payload; treat it as poison so it
            // cannot block the queue forever.
            record_worker_failure(
                ctx,
                &run_id,
                &format!("worker ingest task panicked: {join_err}"),
                summary,
            )
            .await;
            Disposition::Ack
        }
    }
}

/// Exponential backoff for transient failures: 1s, 2s, 4s, ... capped at 60s.
#[cfg(any(feature = "kafka", feature = "eventhubs"))]
fn retry_backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.min(6)).min(Duration::from_secs(60))
}

// --- NATS JetStream consumer -------------------------------------------------

#[cfg(feature = "nats")]
async fn consume_nats(
    url: &str,
    subject: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    use futures_util::StreamExt;

    let client = nats_connect(url).await?;
    let js = async_nats::jetstream::new(client);
    let stream = with_timeout("JetStream stream setup", nats_ensure_stream(&js, subject)).await?;
    let durable = format!("systemcircuit-worker-{}", nats_stream_name(subject));
    let consumer: async_nats::jetstream::consumer::PullConsumer = stream
        .get_or_create_consumer(
            &durable,
            async_nats::jetstream::consumer::pull::Config {
                durable_name: Some(durable.clone()),
                ack_policy: async_nats::jetstream::consumer::AckPolicy::Explicit,
                ack_wait: Duration::from_secs(120),
                ..Default::default()
            },
        )
        .await
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to create JetStream durable consumer '{durable}': {err}"
            ))
        })?;
    let mut messages = consumer.messages().await.map_err(|err| {
        ContractError::Validation(format!("failed to open JetStream message stream: {err}"))
    })?;

    let mut summary = WorkerSummary::new("nats", &ctx.config.tenant_id);
    while !ctx.reached_max(&summary) {
        let Some(next) = messages.next().await else {
            break;
        };
        let msg = next.map_err(|err| {
            ContractError::Validation(format!("JetStream message stream error: {err}"))
        })?;
        let ack_result = match process_worker_payload(ctx, &msg.payload, &mut summary).await {
            Disposition::Ack => msg.ack().await,
            Disposition::Retry => {
                msg.ack_with(async_nats::jetstream::AckKind::Nak(Some(
                    Duration::from_secs(10),
                )))
                .await
            }
        };
        if let Err(err) = ack_result {
            eprintln!("systemcircuit worker: failed to acknowledge JetStream message: {err}");
        }
    }
    Ok(summary)
}

#[cfg(all(
    not(feature = "nats"),
    any(
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    )
))]
#[allow(clippy::unused_async)]
async fn consume_nats(
    _url: &str,
    _subject: &str,
    _ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "NATS JetStream worker support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// --- Kafka / Event Hubs consumer ------------------------------------------------

/// Persisted per-partition offset (the next offset to read).
#[cfg(feature = "kafka")]
#[derive(Debug, Serialize, Deserialize)]
struct StoredOffset {
    next_offset: i64,
}

#[cfg(feature = "kafka")]
fn kafka_offset_key(backend: &str, group: &str, topic: &str, partition: i32) -> String {
    let safe = |value: &str| -> String {
        value
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
            .trim_start_matches('.')
            .to_owned()
    };
    format!(
        "{backend}-offsets/{}/{}/p{partition}",
        safe(group),
        safe(topic)
    )
}

#[cfg(feature = "kafka")]
async fn load_kafka_offset(
    store: &ServerRunStore,
    key: &str,
) -> Result<Option<i64>, ContractError> {
    let store = store.clone();
    let key = key.to_owned();
    let bytes = tokio::task::spawn_blocking(move || store.get_worker_state(&key))
        .await
        .map_err(|err| ContractError::Validation(format!("offset load task failed: {err}")))??;
    match bytes {
        Some(bytes) => {
            let stored: StoredOffset = serde_json::from_slice(&bytes).map_err(|err| {
                ContractError::Serialization(format!("invalid stored Kafka offset: {err}"))
            })?;
            Ok(Some(stored.next_offset))
        }
        None => Ok(None),
    }
}

#[cfg(feature = "kafka")]
async fn save_kafka_offset(
    store: &ServerRunStore,
    key: &str,
    next_offset: i64,
) -> Result<(), ContractError> {
    let store = store.clone();
    let key = key.to_owned();
    let bytes = serde_json::to_vec(&StoredOffset { next_offset }).map_err(|err| {
        ContractError::Serialization(format!("failed to encode Kafka offset: {err}"))
    })?;
    tokio::task::spawn_blocking(move || store.put_worker_state(&key, &bytes))
        .await
        .map_err(|err| ContractError::Validation(format!("offset save task failed: {err}")))?
}

#[cfg(feature = "kafka")]
struct PartitionCursor {
    partition: i32,
    client: rskafka::client::partition::PartitionClient,
    next_offset: i64,
    offset_key: String,
    retry_attempt: u32,
    retry_until: Option<tokio::time::Instant>,
}

#[cfg(feature = "kafka")]
async fn open_partition_cursors(
    client: &rskafka::client::Client,
    target: &KafkaTarget,
    topic: &str,
    group: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<Vec<PartitionCursor>, ContractError> {
    let partition_ids = kafka_topic_partitions(client, topic).await?;

    let mut cursors = Vec::with_capacity(partition_ids.len());
    for partition in partition_ids {
        let pc = kafka_partition_client(client, topic, partition).await?;
        let offset_key = kafka_offset_key(target.backend_name, group, topic, partition);
        let next_offset = match load_kafka_offset(ctx.store, &offset_key).await? {
            Some(offset) => offset,
            None => {
                with_timeout("Kafka earliest offset", async {
                    pc.get_offset(rskafka::client::partition::OffsetAt::Earliest)
                        .await
                        .map_err(|err| {
                            ContractError::Validation(format!(
                                "failed to read earliest offset for '{topic}'[{partition}]: {err}"
                            ))
                        })
                })
                .await?
            }
        };
        cursors.push(PartitionCursor {
            partition,
            client: pc,
            next_offset,
            offset_key,
            retry_attempt: 0,
            retry_until: None,
        });
    }
    Ok(cursors)
}

/// Fetches the next batch for `cursor`. Returns `Ok(None)` after resetting an out-of-range
/// offset (the caller simply moves on and fetches again next round).
#[cfg(feature = "kafka")]
async fn fetch_cursor_records(
    cursor: &mut PartitionCursor,
    topic: &str,
    max_fetch_bytes: i32,
) -> Result<Option<Vec<rskafka::record::RecordAndOffset>>, ContractError> {
    let fetch = tokio::time::timeout(
        EVENT_BUS_OPERATION_TIMEOUT,
        cursor
            .client
            .fetch_records(cursor.next_offset, 1..max_fetch_bytes, 500),
    )
    .await;
    match fetch {
        Err(_) => Err(ContractError::Validation(format!(
            "Kafka fetch for '{topic}'[{}] timed out",
            cursor.partition
        ))),
        Ok(Err(rskafka::client::error::Error::ServerError {
            protocol_error: rskafka::client::error::ProtocolError::OffsetOutOfRange,
            ..
        })) => {
            // Retention removed the committed offset; resume from the earliest record.
            let earliest = cursor
                .client
                .get_offset(rskafka::client::partition::OffsetAt::Earliest)
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to reset offset for '{topic}'[{}]: {err}",
                        cursor.partition
                    ))
                })?;
            eprintln!(
                "systemcircuit worker: offset {} for '{topic}'[{}] is out of range; resetting to {earliest}",
                cursor.next_offset, cursor.partition
            );
            cursor.next_offset = earliest;
            Ok(None)
        }
        Ok(Err(err)) => Err(ContractError::Validation(format!(
            "failed to fetch records from Kafka topic '{topic}'[{}]: {err}",
            cursor.partition
        ))),
        Ok(Ok((mut records, _high_watermark))) => {
            records.sort_by_key(|r| r.offset);
            Ok(Some(records))
        }
    }
}

/// Consumes every partition of `topic`, committing offsets to the run store under
/// `<backend>-offsets/<group>/<topic>/p<partition>` after each handled message.
///
/// rskafka has no consumer-group coordination, so offsets are tracked per `group` by
/// SystemCircuit itself: run exactly one worker replica per group (multiple replicas sharing a
/// group would each read every partition). A message whose import fails transiently blocks its
/// partition and is retried with exponential backoff (1s..60s); other partitions keep flowing.
#[cfg(feature = "kafka")]
async fn consume_kafka_target(
    target: &KafkaTarget,
    topic: &str,
    group: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    let client = build_kafka_client(target).await?;
    let mut cursors = open_partition_cursors(&client, target, topic, group, ctx).await?;

    let max_fetch_bytes = i32::try_from(
        ctx.policy
            .limits
            .max_payload_bytes
            .saturating_add(64 * 1024),
    )
    .unwrap_or(i32::MAX);
    let mut summary = WorkerSummary::new(target.backend_name, &ctx.config.tenant_id);

    'outer: loop {
        if ctx.reached_max(&summary) {
            break;
        }
        let mut fetched_any = false;
        for cursor in &mut cursors {
            if cursor
                .retry_until
                .is_some_and(|until| tokio::time::Instant::now() < until)
            {
                continue;
            }
            let Some(records) = fetch_cursor_records(cursor, topic, max_fetch_bytes).await? else {
                continue;
            };

            let committed = cursor.next_offset;
            for record in records {
                if record.offset < cursor.next_offset {
                    continue;
                }
                fetched_any = true;
                let disposition = match record.record.value {
                    Some(ref payload) => process_worker_payload(ctx, payload, &mut summary).await,
                    None => Disposition::Ack,
                };
                if disposition == Disposition::Retry {
                    cursor.retry_attempt = cursor.retry_attempt.saturating_add(1);
                    cursor.retry_until =
                        Some(tokio::time::Instant::now() + retry_backoff(cursor.retry_attempt));
                    break;
                }
                cursor.retry_attempt = 0;
                cursor.retry_until = None;
                cursor.next_offset = record.offset + 1;
                if ctx.reached_max(&summary) {
                    break;
                }
            }
            if cursor.next_offset != committed {
                save_kafka_offset(ctx.store, &cursor.offset_key, cursor.next_offset).await?;
            }
            if ctx.reached_max(&summary) {
                break 'outer;
            }
        }

        if !fetched_any {
            if ctx.config.max_messages.is_some() && cursors.iter().all(|c| c.retry_until.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    Ok(summary)
}

#[cfg(feature = "kafka")]
async fn consume_kafka_brokers(
    brokers: &[String],
    topic: &str,
    group: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    consume_kafka_target(&kafka_target(brokers), topic, group, ctx).await
}

#[cfg(all(
    not(feature = "kafka"),
    any(feature = "nats", feature = "sqs", feature = "pubsub")
))]
#[allow(clippy::unused_async)]
async fn consume_kafka_brokers(
    _brokers: &[String],
    _topic: &str,
    _group: &str,
    _ctx: &WorkerCtx<'_>,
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
    consumer_group: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    consume_kafka_target(
        &eventhubs_target(namespace)?,
        event_hub,
        consumer_group,
        ctx,
    )
    .await
}

#[cfg(all(
    not(feature = "eventhubs"),
    any(
        feature = "nats",
        feature = "kafka",
        feature = "sqs",
        feature = "pubsub"
    )
))]
#[allow(clippy::unused_async)]
async fn consume_eventhubs(
    _namespace: &str,
    _event_hub: &str,
    _consumer_group: &str,
    _ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "Azure Event Hubs worker support is disabled in this build; rebuild with `--features eventhubs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// --- AWS SQS consumer ----------------------------------------------------------

/// SQS consumer. Messages are deleted only once handled; transient failures are left in the queue
/// and become visible again after the queue's visibility timeout (configure a redrive policy /
/// dead-letter queue on the queue to cap retries).
#[cfg(feature = "sqs")]
async fn consume_sqs(
    queue_url: &str,
    region: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    let client = build_sqs_client(region).await;
    let mut summary = WorkerSummary::new("sqs", &ctx.config.tenant_id);

    while !ctx.reached_max(&summary) {
        let resp = with_timeout("SQS receive", async {
            client
                .receive_message()
                .queue_url(queue_url)
                .max_number_of_messages(10)
                .wait_time_seconds(5)
                .send()
                .await
                .map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to receive messages from AWS SQS '{queue_url}': {err}"
                    ))
                })
        })
        .await?;
        let messages = resp.messages.unwrap_or_default();
        if messages.is_empty() {
            if ctx.config.max_messages.is_some() {
                break;
            }
            continue;
        }
        for msg in messages {
            let disposition = match msg.body {
                Some(ref body) => process_worker_payload(ctx, body.as_bytes(), &mut summary).await,
                None => Disposition::Ack,
            };
            if disposition == Disposition::Ack {
                if let Some(receipt_handle) = msg.receipt_handle {
                    if let Err(err) = client
                        .delete_message()
                        .queue_url(queue_url)
                        .receipt_handle(receipt_handle)
                        .send()
                        .await
                    {
                        eprintln!(
                            "systemcircuit worker: failed to delete handled SQS message (it may be redelivered and detected as a duplicate): {err}"
                        );
                    }
                }
            }
            if ctx.reached_max(&summary) {
                break;
            }
        }
    }

    Ok(summary)
}

#[cfg(all(
    not(feature = "sqs"),
    any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "pubsub"
    )
))]
#[allow(clippy::unused_async)]
async fn consume_sqs(
    _queue_url: &str,
    _region: &str,
    _ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "AWS SQS worker support is disabled in this build; rebuild with `--features sqs` (or `--features event-buses`)"
            .to_owned(),
    ))
}

// --- GCP Pub/Sub consumer ------------------------------------------------------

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

/// POSTs to the Pub/Sub REST API. Returns `Ok(None)` when the request timed out (an idle
/// long-poll pull), so callers can simply poll again.
#[cfg(feature = "pubsub")]
async fn pubsub_post(
    client: &reqwest::Client,
    auth: &GcpTokenSource,
    url: &str,
    body: &serde_json::Value,
) -> Result<Option<reqwest::Response>, ContractError> {
    let mut req = client.post(url).json(body);
    if let Some(token) = auth.token(client).await? {
        req = req.bearer_auth(token);
    }
    match req.send().await {
        Ok(resp) => Ok(Some(resp)),
        Err(err) if err.is_timeout() => Ok(None),
        Err(err) => Err(ContractError::Validation(format!(
            "GCP Pub/Sub request to '{url}' failed: {err}"
        ))),
    }
}

/// Acknowledges handled Pub/Sub messages and nacks (deadline 0) those to be redelivered.
#[cfg(feature = "pubsub")]
async fn pubsub_settle(
    client: &reqwest::Client,
    auth: &GcpTokenSource,
    sub_path: &str,
    ack_ids: Vec<String>,
    nack_ids: Vec<String>,
) {
    let ack_url = format!("{sub_path}:acknowledge");
    let nack_url = format!("{sub_path}:modifyAckDeadline");
    if !ack_ids.is_empty() {
        match pubsub_post(client, auth, &ack_url, &serde_json::json!({ "ackIds": ack_ids }))
            .await
        {
            Ok(Some(resp)) if resp.status().is_success() => {}
            Ok(None) => eprintln!(
                "systemcircuit worker: Pub/Sub acknowledge timed out (messages may be redelivered and detected as duplicates)"
            ),
            Ok(Some(resp)) => eprintln!(
                "systemcircuit worker: Pub/Sub acknowledge returned HTTP {} (messages may be redelivered and detected as duplicates)",
                resp.status()
            ),
            Err(err) => eprintln!("systemcircuit worker: Pub/Sub acknowledge failed: {err}"),
        }
    }
    if !nack_ids.is_empty() {
        if let Err(err) = pubsub_post(
            client,
            auth,
            &nack_url,
            &serde_json::json!({ "ackIds": nack_ids, "ackDeadlineSeconds": 0 }),
        )
        .await
        {
            eprintln!("systemcircuit worker: Pub/Sub nack failed (messages will be redelivered after the ack deadline): {err}");
        }
    }
}

/// Pub/Sub consumer. Handled messages are acknowledged; transient failures are nacked
/// (ack deadline 0) for redelivery (configure a dead-letter topic on the subscription to cap
/// retries).
#[cfg(feature = "pubsub")]
async fn consume_pubsub(
    project: &str,
    subscription: &str,
    ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    use base64::Engine as _;

    let client = build_http_client("GCP Pub/Sub", Duration::from_secs(60))?;
    let auth = GcpTokenSource::from_env();
    let base_url = resolve_pubsub_base_url();
    let sub_path = format!("{base_url}/v1/projects/{project}/subscriptions/{subscription}");
    let pull_url = format!("{sub_path}:pull");

    let mut summary = WorkerSummary::new("pubsub", &ctx.config.tenant_id);

    while !ctx.reached_max(&summary) {
        let remaining = ctx
            .config
            .max_messages
            .map_or(10, |max| (max - summary.handled()).clamp(1, 10));

        let resp = match pubsub_post(
            &client,
            &auth,
            &pull_url,
            &serde_json::json!({ "maxMessages": remaining }),
        )
        .await
        {
            Ok(Some(resp)) => resp,
            // Idle long-poll: same as an empty pull.
            Ok(None) if ctx.config.max_messages.is_some() => break,
            Ok(None) => continue,
            Err(err) => return Err(err),
        };
        if !resp.status().is_success() {
            return Err(ContractError::Validation(format!(
                "GCP Pub/Sub pull returned HTTP {} for '{pull_url}'",
                resp.status()
            )));
        }
        let pulled: PubSubPullResponse = resp.json().await.map_err(|err| {
            ContractError::Serialization(format!(
                "failed to decode GCP Pub/Sub pull response: {err}"
            ))
        })?;
        if pulled.received_messages.is_empty() {
            if ctx.config.max_messages.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }

        let mut ack_ids = Vec::new();
        let mut nack_ids = Vec::new();
        for received in pulled.received_messages {
            let decoded = received
                .message
                .data
                .as_deref()
                .map(|data| base64::engine::general_purpose::STANDARD.decode(data));
            let disposition = match decoded {
                Some(Ok(bytes)) => process_worker_payload(ctx, &bytes, &mut summary).await,
                Some(Err(_)) => {
                    record_worker_failure(
                        ctx,
                        "worker-invalid-base64",
                        "failed to base64-decode GCP Pub/Sub message data",
                        &mut summary,
                    )
                    .await;
                    Disposition::Ack
                }
                None => Disposition::Ack,
            };
            match disposition {
                Disposition::Ack => ack_ids.push(received.ack_id),
                Disposition::Retry => nack_ids.push(received.ack_id),
            }
        }

        pubsub_settle(&client, &auth, &sub_path, ack_ids, nack_ids).await;
    }

    Ok(summary)
}

#[cfg(all(
    not(feature = "pubsub"),
    any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs"
    )
))]
#[allow(clippy::unused_async)]
async fn consume_pubsub(
    _project: &str,
    _subscription: &str,
    _ctx: &WorkerCtx<'_>,
) -> Result<WorkerSummary, ContractError> {
    Err(ContractError::Unsupported(
        "GCP Pub/Sub worker support is disabled in this build; rebuild with `--features pubsub` (or `--features event-buses`)"
            .to_owned(),
    ))
}

#[cfg(all(
    test,
    any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    )
))]
mod worker_tests {
    use super::*;

    fn otlp(trace_id: &str) -> serde_json::Value {
        serde_json::json!({
            "resourceSpans": [{
                "resource": { "attributes": [
                    { "key": "service.name", "value": { "stringValue": "svc" } }
                ]},
                "scopeSpans": [{ "spans": [{
                    "traceId": trace_id,
                    "spanId": "1111111111111111",
                    "name": "GET /",
                    "kind": 2,
                    "startTimeUnixNano": "1000000000",
                    "endTimeUnixNano": "1050000000",
                    "status": { "code": 1 }
                }]}]
            }]
        })
    }

    fn config(tenant: &str) -> WorkerConfig {
        WorkerConfig {
            broker_uri: "memory://".to_owned(),
            events_uri: "memory://".to_owned(),
            store_uri: String::new(),
            tenant_id: tenant.to_owned(),
            format: "otlp".to_owned(),
            max_messages: None,
        }
    }

    #[test]
    fn lifecycle_events_are_skipped_not_ingested() {
        for event_type in LIFECYCLE_EVENT_TYPES {
            let event = build_lifecycle_event(
                "evt-1",
                event_type,
                "local",
                Some("run-1"),
                None,
                otlp("abcdef0123456789abcdef0123456789"),
            );
            let raw = serde_json::to_vec(&event).unwrap();
            assert!(
                matches!(
                    extract_worker_payload(&raw, &config("local")),
                    Extracted::Skip
                ),
                "{event_type} must be skipped"
            );
        }
    }

    #[test]
    fn message_cannot_choose_another_tenant() {
        let mut event = build_ingest_event(
            "evt-2",
            "urn:test",
            None,
            None,
            otlp("abcdef0123456789abcdef0123456789"),
        );
        event.systemcircuittenantid = Some("victim".to_owned());
        let raw = serde_json::to_vec(&event).unwrap();
        assert!(matches!(
            extract_worker_payload(&raw, &config("local")),
            Extracted::Reject(ContractError::PermissionDenied(_))
        ));

        // Naming the worker's own tenant is fine.
        event.systemcircuittenantid = Some("local".to_owned());
        let raw = serde_json::to_vec(&event).unwrap();
        assert!(matches!(
            extract_worker_payload(&raw, &config("local")),
            Extracted::Payload { .. }
        ));
    }

    #[test]
    fn run_id_is_derived_from_content_for_redelivery_detection() {
        let raw = serde_json::to_vec(&otlp("abcdef0123456789abcdef0123456789")).unwrap();
        let first = extract_worker_payload(&raw, &config("local"));
        let second = extract_worker_payload(&raw, &config("local"));
        match (first, second) {
            (Extracted::Payload { run_id: a, .. }, Extracted::Payload { run_id: b, .. }) => {
                assert_eq!(a, b);
                assert!(a.starts_with("worker-"));
            }
            _ => panic!("expected payloads"),
        }
    }

    #[test]
    fn worker_ingest_classifies_imported_duplicate_and_permanent() {
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-worker-ingest-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = open_server_store_from_uri(dir.to_str().unwrap()).unwrap();
        let policy = IngestPolicy::default();
        let raw = serde_json::to_vec(&otlp("abcdef0123456789abcdef0123456789")).unwrap();

        assert!(matches!(
            worker_ingest(&store, "local", &policy, &raw, "otlp", "run-a"),
            WorkerIngestOutcome::Imported(_)
        ));
        assert!(matches!(
            worker_ingest(&store, "local", &policy, &raw, "otlp", "run-a"),
            WorkerIngestOutcome::Duplicate
        ));
        assert!(matches!(
            worker_ingest(&store, "local", &policy, b"not telemetry", "otlp", "run-b"),
            WorkerIngestOutcome::Permanent(_)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
