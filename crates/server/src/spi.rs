//! Pluggable Event Bus, CloudEvents v1.0, Multi-Tenant Auth, Rate-Limiter, and Job Queue SPIs.
//!
//! Provides cloud-agnostic configuration and trait abstractions for Kafka, Azure Event Hubs,
//! Azure Event Grid, AWS SQS, Google Cloud Pub/Sub, and NATS JetStream, along with CNCF
//! CloudEvents v1.0 validation, multi-tenant authentication, deterministic per-tenant token-bucket
//! rate limiting, and pluggable async job queues — with zero external cloud SDK dependencies.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{sha256_hex, ContractError};
use systemcircuit_store::validate_safe_id;

use crate::ImportJob;

/// Default Kafka consumer group ID when omitted from a `kafka://` URI.
const DEFAULT_KAFKA_GROUP_ID: &str = "systemcircuit";

/// Default Azure Event Hubs consumer group when omitted from an `eventhubs://` URI.
const DEFAULT_EVENTHUBS_CONSUMER_GROUP: &str = "$Default";

/// Default CNCF CloudEvents specification version.
pub const CLOUDEVENTS_SPEC_VERSION_1_0: &str = "1.0";

/// Default AWS region for `sqs://` URIs when not specified or inferred from hostname.
const DEFAULT_AWS_REGION: &str = "us-east-1";

/// Registered storage backend schemes surfaced by plugin discovery (`GET /v1/plugins`, `sc plugins`).
/// Storage URI schemes accepted by `--store` (S3-compatible stores use `s3://...?endpoint=`).
pub const REGISTERED_STORAGE_BACKENDS: &[&str] = &["file", "s3", "azblob", "gcs"];

/// Registered event broker schemes surfaced by plugin discovery (`GET /v1/plugins`, `sc plugins`).
pub const REGISTERED_EVENT_BROKERS: &[&str] = &[
    "memory",
    "kafka",
    "eventhubs",
    "eventgrid",
    "sqs",
    "pubsub",
    "nats",
];

/// Cloud-agnostic configuration for a pluggable event broker backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventBrokerConfig {
    /// Ephemeral in-memory event bus for local development and deterministic tests.
    InMemory,
    /// Apache Kafka (or Kafka-compatible) broker cluster.
    Kafka {
        /// Bootstrap broker addresses (`host:port`).
        brokers: Vec<String>,
        /// Target topic name.
        topic: String,
        /// Consumer group identifier.
        group_id: String,
    },
    /// Microsoft Azure Event Hubs.
    AzureEventHubs {
        /// Event Hubs namespace (e.g. `my-ns.servicebus.windows.net`).
        namespace: String,
        /// Event Hub entity name.
        event_hub: String,
        /// Consumer group name (defaults to `$Default`).
        consumer_group: String,
    },
    /// Microsoft Azure Event Grid (CloudEvents v1.0 HTTP push/pull).
    AzureEventGrid {
        /// HTTPS topic endpoint URL.
        topic_endpoint: String,
        /// CloudEvents specification version (defaults to `"1.0"`).
        cloudevents_version: String,
    },
    /// Amazon Web Services SQS queue.
    AwsSqs {
        /// Full HTTPS SQS queue URL.
        queue_url: String,
        /// AWS region (e.g. `us-east-1`).
        region: String,
    },
    /// Google Cloud Pub/Sub.
    GcpPubSub {
        /// GCP project identifier.
        project: String,
        /// Pub/Sub topic identifier.
        topic: String,
        /// Pub/Sub subscription identifier.
        subscription: String,
    },
    /// NATS JetStream.
    NatsJetStream {
        /// NATS server URL (`nats://host[:port]`).
        url: String,
        /// JetStream stream name.
        stream: String,
    },
}

impl EventBrokerConfig {
    /// Parses a broker URI into a strictly validated [`EventBrokerConfig`].
    ///
    /// Supported schemes:
    /// - `memory://` -> [`EventBrokerConfig::InMemory`]
    /// - `kafka://<broker1>[,<broker2>...]/<topic>[?group_id=<group>]`
    /// - `eventhubs://<namespace>/<event_hub>[?consumer_group=<group>]`
    /// - `eventgrid://<host>[/<path>][?cloudevents_version=<ver>]`
    /// - `sqs://<region>/<account>/<queue>` or `sqs://<sqs-host>/<account>/<queue>[?region=<region>]`
    /// - `pubsub://<project>/<topic>[/<subscription>][?subscription=<sub_name>]`
    /// - `nats://<host>[:<port>]/<stream>`
    ///
    /// Strictly rejects empty segments, NUL bytes, backslashes, `#` fragments, whitespace in
    /// hosts/identifiers, and path-traversal segments (`.` or `..`).
    pub fn from_uri(uri: &str) -> Result<Self, ContractError> {
        let trimmed = uri.trim();
        if trimmed.is_empty() {
            return Err(ContractError::Validation(
                "event broker URI must not be empty".to_owned(),
            ));
        }
        if trimmed.contains('\0') {
            return Err(ContractError::Validation(
                "event broker URI must not contain NUL bytes".to_owned(),
            ));
        }
        if trimmed.contains('\\') {
            return Err(ContractError::Validation(format!(
                "event broker URI must not contain backslashes: {trimmed}"
            )));
        }
        if trimmed.contains('#') {
            return Err(ContractError::Validation(format!(
                "event broker URI must not contain '#' fragments: {trimmed}"
            )));
        }

        let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
            ContractError::Validation(format!(
                "event broker URI missing '://' scheme separator: {trimmed}"
            ))
        })?;

        match scheme {
            "memory" => parse_memory_uri(rest),
            "kafka" => parse_kafka_uri(rest),
            "eventhubs" => parse_eventhubs_uri(rest),
            "eventgrid" => parse_eventgrid_uri(rest),
            "sqs" => parse_sqs_uri(rest),
            "pubsub" => parse_pubsub_uri(rest),
            "nats" => parse_nats_uri(rest),
            other => Err(ContractError::Validation(format!(
                "unsupported event broker URI scheme '{other}' (supported: {})",
                REGISTERED_EVENT_BROKERS.join(", ")
            ))),
        }
    }
}

fn parse_memory_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    if !rest.is_empty() {
        return Err(ContractError::Validation(format!(
            "memory:// URI must not have a path or query component: memory://{rest}"
        )));
    }
    Ok(EventBrokerConfig::InMemory)
}

fn parse_kafka_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("kafka", rest)?;
    let (brokers_raw, topic) = path_part.split_once('/').ok_or_else(|| {
        ContractError::Validation(format!(
            "kafka:// URI must specify brokers and topic (kafka://<host:port>[,...]/<topic>): kafka://{rest}"
        ))
    })?;

    if topic.contains('/') {
        return Err(ContractError::Validation(format!(
            "kafka:// topic must not contain '/': kafka://{rest}"
        )));
    }
    validate_safe_id(topic).map_err(|err| {
        ContractError::Validation(format!("invalid kafka:// topic '{topic}': {err}"))
    })?;

    let mut brokers = Vec::new();
    for raw_broker in brokers_raw.split(',') {
        validate_host_port("kafka", raw_broker)?;
        brokers.push(raw_broker.to_owned());
    }
    if brokers.is_empty() {
        return Err(ContractError::Validation(
            "kafka:// URI must specify at least one broker".to_owned(),
        ));
    }

    let mut group_id = DEFAULT_KAFKA_GROUP_ID.to_owned();
    for (key, value) in parse_query_params("kafka", query_part)? {
        match key {
            "group_id" => {
                validate_safe_id(value).map_err(|err| {
                    ContractError::Validation(format!("invalid kafka:// group_id '{value}': {err}"))
                })?;
                value.clone_into(&mut group_id);
            }
            other => {
                return Err(ContractError::Validation(format!(
                    "unsupported query parameter '{other}' in kafka:// URI"
                )));
            }
        }
    }

    Ok(EventBrokerConfig::Kafka {
        brokers,
        topic: topic.to_owned(),
        group_id,
    })
}

fn parse_eventhubs_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("eventhubs", rest)?;
    let (namespace, event_hub) = path_part.split_once('/').ok_or_else(|| {
        ContractError::Validation(format!(
            "eventhubs:// URI must specify namespace and event_hub (eventhubs://<namespace>/<event_hub>): eventhubs://{rest}"
        ))
    })?;

    validate_safe_id(namespace).map_err(|err| {
        ContractError::Validation(format!(
            "invalid eventhubs:// namespace '{namespace}': {err}"
        ))
    })?;
    if event_hub.contains('/') {
        return Err(ContractError::Validation(format!(
            "eventhubs:// event_hub must not contain '/': eventhubs://{rest}"
        )));
    }
    validate_safe_id(event_hub).map_err(|err| {
        ContractError::Validation(format!(
            "invalid eventhubs:// event_hub '{event_hub}': {err}"
        ))
    })?;

    let mut consumer_group = DEFAULT_EVENTHUBS_CONSUMER_GROUP.to_owned();
    for (key, value) in parse_query_params("eventhubs", query_part)? {
        match key {
            "consumer_group" => {
                validate_eventhubs_consumer_group(value)?;
                value.clone_into(&mut consumer_group);
            }
            other => {
                return Err(ContractError::Validation(format!(
                    "unsupported query parameter '{other}' in eventhubs:// URI"
                )));
            }
        }
    }

    Ok(EventBrokerConfig::AzureEventHubs {
        namespace: namespace.to_owned(),
        event_hub: event_hub.to_owned(),
        consumer_group,
    })
}

fn validate_eventhubs_consumer_group(group: &str) -> Result<(), ContractError> {
    if group == DEFAULT_EVENTHUBS_CONSUMER_GROUP {
        return Ok(());
    }
    validate_safe_id(group).map_err(|err| {
        ContractError::Validation(format!(
            "invalid eventhubs:// consumer_group '{group}': {err}"
        ))
    })
}

fn parse_eventgrid_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("eventgrid", rest)?;
    let trimmed_path = path_part.trim_end_matches('/');
    if trimmed_path.is_empty() {
        return Err(ContractError::Validation(
            "eventgrid:// URI must specify a non-empty topic endpoint host".to_owned(),
        ));
    }

    let (host, subpath) = match trimmed_path.split_once('/') {
        Some((h, p)) => (h, Some(p)),
        None => (trimmed_path, None),
    };
    validate_host_port("eventgrid", host)?;

    if let Some(path) = subpath {
        for segment in path.split('/') {
            validate_safe_id(segment).map_err(|err| {
                ContractError::Validation(format!(
                    "invalid path segment '{segment}' in eventgrid:// URI: {err}"
                ))
            })?;
        }
    }

    let mut cloudevents_version = CLOUDEVENTS_SPEC_VERSION_1_0.to_owned();
    for (key, value) in parse_query_params("eventgrid", query_part)? {
        match key {
            "cloudevents_version" => {
                if value != CLOUDEVENTS_SPEC_VERSION_1_0 {
                    return Err(ContractError::Validation(format!(
                        "unsupported eventgrid:// cloudevents_version '{value}' (expected '{CLOUDEVENTS_SPEC_VERSION_1_0}')"
                    )));
                }
                value.clone_into(&mut cloudevents_version);
            }
            other => {
                return Err(ContractError::Validation(format!(
                    "unsupported query parameter '{other}' in eventgrid:// URI"
                )));
            }
        }
    }

    Ok(EventBrokerConfig::AzureEventGrid {
        topic_endpoint: format!("https://{trimmed_path}"),
        cloudevents_version,
    })
}

fn parse_sqs_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("sqs", rest)?;
    let trimmed_path = path_part.trim_end_matches('/');
    let segments: Vec<&str> = trimmed_path.split('/').collect();
    if segments.len() < 2 {
        return Err(ContractError::Validation(format!(
            "sqs:// URI must specify region/host and queue path (sqs://<region>/<account>/<queue>): sqs://{rest}"
        )));
    }

    let first = segments[0];
    let rest_segments = &segments[1..];
    for seg in rest_segments {
        validate_safe_id(seg).map_err(|err| {
            ContractError::Validation(format!("invalid path segment '{seg}' in sqs:// URI: {err}"))
        })?;
    }

    let (queue_url, mut region) = if first.contains('.') {
        validate_host_port("sqs", first)?;
        let inferred_region = infer_aws_region_from_sqs_host(first)
            .unwrap_or(DEFAULT_AWS_REGION)
            .to_owned();
        (format!("https://{trimmed_path}"), inferred_region)
    } else {
        validate_safe_id(first).map_err(|err| {
            ContractError::Validation(format!("invalid sqs:// region '{first}': {err}"))
        })?;
        let joined_rest = rest_segments.join("/");
        (
            format!("https://sqs.{first}.amazonaws.com/{joined_rest}"),
            first.to_owned(),
        )
    };

    for (key, value) in parse_query_params("sqs", query_part)? {
        match key {
            "region" => {
                validate_safe_id(value).map_err(|err| {
                    ContractError::Validation(format!("invalid sqs:// region '{value}': {err}"))
                })?;
                value.clone_into(&mut region);
            }
            other => {
                return Err(ContractError::Validation(format!(
                    "unsupported query parameter '{other}' in sqs:// URI"
                )));
            }
        }
    }

    Ok(EventBrokerConfig::AwsSqs { queue_url, region })
}

fn infer_aws_region_from_sqs_host(host: &str) -> Option<&str> {
    let host_only = host.split(':').next()?;
    let after_sqs = host_only.strip_prefix("sqs.")?;
    let region = after_sqs.split('.').next()?;
    if region.is_empty() {
        None
    } else {
        Some(region)
    }
}

fn parse_pubsub_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("pubsub", rest)?;
    let trimmed_path = path_part.trim_end_matches('/');
    let segments: Vec<&str> = trimmed_path.split('/').collect();
    if !(2..=3).contains(&segments.len()) {
        return Err(ContractError::Validation(format!(
            "pubsub:// URI must specify project and topic (pubsub://<project>/<topic>[/<subscription>]): pubsub://{rest}"
        )));
    }

    let project = segments[0];
    let topic = segments[1];
    validate_safe_id(project).map_err(|err| {
        ContractError::Validation(format!("invalid pubsub:// project '{project}': {err}"))
    })?;
    validate_safe_id(topic).map_err(|err| {
        ContractError::Validation(format!("invalid pubsub:// topic '{topic}': {err}"))
    })?;

    let mut subscription = if segments.len() == 3 {
        let sub = segments[2];
        validate_safe_id(sub).map_err(|err| {
            ContractError::Validation(format!("invalid pubsub:// subscription '{sub}': {err}"))
        })?;
        sub.to_owned()
    } else {
        format!("{topic}-sub")
    };

    for (key, value) in parse_query_params("pubsub", query_part)? {
        match key {
            "subscription" => {
                validate_safe_id(value).map_err(|err| {
                    ContractError::Validation(format!(
                        "invalid pubsub:// subscription '{value}': {err}"
                    ))
                })?;
                value.clone_into(&mut subscription);
            }
            other => {
                return Err(ContractError::Validation(format!(
                    "unsupported query parameter '{other}' in pubsub:// URI"
                )));
            }
        }
    }

    Ok(EventBrokerConfig::GcpPubSub {
        project: project.to_owned(),
        topic: topic.to_owned(),
        subscription,
    })
}

fn parse_nats_uri(rest: &str) -> Result<EventBrokerConfig, ContractError> {
    let (path_part, query_part) = split_path_and_query("nats", rest)?;
    if query_part.is_some() {
        return Err(ContractError::Validation(
            "nats:// URI does not accept query parameters".to_owned(),
        ));
    }

    let (host_port, stream) = path_part.split_once('/').ok_or_else(|| {
        ContractError::Validation(format!(
            "nats:// URI must specify host and stream (nats://<host>[:<port>]/<stream>): nats://{rest}"
        ))
    })?;
    validate_host_port("nats", host_port)?;
    if stream.contains('/') {
        return Err(ContractError::Validation(format!(
            "nats:// stream must not contain '/': nats://{rest}"
        )));
    }
    validate_safe_id(stream).map_err(|err| {
        ContractError::Validation(format!("invalid nats:// stream '{stream}': {err}"))
    })?;

    Ok(EventBrokerConfig::NatsJetStream {
        url: format!("nats://{host_port}"),
        stream: stream.to_owned(),
    })
}

fn split_path_and_query<'a>(
    scheme: &str,
    rest: &'a str,
) -> Result<(&'a str, Option<&'a str>), ContractError> {
    if rest.is_empty() {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI must not be empty"
        )));
    }
    Ok(match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    })
}

fn parse_query_params<'a>(
    scheme: &str,
    query_part: Option<&'a str>,
) -> Result<Vec<(&'a str, &'a str)>, ContractError> {
    let Some(query) = query_part else {
        return Ok(Vec::new());
    };
    let mut params = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            ContractError::Validation(format!(
                "malformed query parameter '{pair}' in {scheme}:// URI"
            ))
        })?;
        if value.trim().is_empty() {
            return Err(ContractError::Validation(format!(
                "empty value for query parameter '{key}' in {scheme}:// URI"
            )));
        }
        params.push((key, value));
    }
    Ok(params)
}

fn validate_host_port(scheme: &str, host_port: &str) -> Result<(), ContractError> {
    if host_port.is_empty() {
        return Err(ContractError::Validation(format!(
            "{scheme}:// host must not be empty"
        )));
    }
    if host_port.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(ContractError::Validation(format!(
            "{scheme}:// host must not contain whitespace: '{host_port}'"
        )));
    }

    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    validate_safe_id(host).map_err(|err| {
        ContractError::Validation(format!("invalid {scheme}:// host '{host}': {err}"))
    })?;

    if let Some(port_str) = port {
        let parsed: u16 = port_str.parse().map_err(|_| {
            ContractError::Validation(format!(
                "invalid {scheme}:// port '{port_str}' in '{host_port}'"
            ))
        })?;
        if parsed == 0 {
            return Err(ContractError::Validation(format!(
                "{scheme}:// port must be non-zero in '{host_port}'"
            )));
        }
    }

    Ok(())
}

/// CNCF CloudEvents v1.0 JSON envelope accepted by `POST /v1/events/cloudevents`.
///
/// Compatible with Azure Event Grid, AWS EventBridge, GCP Eventarc, and Kafka Connect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudEventV1 {
    /// CloudEvents specification version (must be `"1.0"`).
    pub specversion: String,
    /// Producer-unique event identifier.
    pub id: String,
    /// URI-reference identifying the event producer context.
    pub source: String,
    /// Event type describing the occurrence (serialized as `"type"`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Optional content type of `data` (e.g. `"application/json"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datacontenttype: Option<String>,
    /// Optional subject of the event in the context of the event producer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Optional RFC 3339 timestamp of when the occurrence happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// Event payload (JSON object/array or stringified telemetry bundle).
    pub data: serde_json::Value,
    /// Optional SystemCircuit extension selecting the telemetry adapter format (default `"auto"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub systemcircuitformat: Option<String>,
    /// Optional SystemCircuit extension specifying a safe run identifier (`[A-Za-z0-9._-]+`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub systemcircuitrunid: Option<String>,
    /// Optional SystemCircuit extension specifying a safe tenant identifier (`[A-Za-z0-9._-]+`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub systemcircuittenantid: Option<String>,
}

impl CloudEventV1 {
    /// Enforces CNCF CloudEvents v1.0 required attributes and safe SystemCircuit extension IDs.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.specversion != CLOUDEVENTS_SPEC_VERSION_1_0 {
            return Err(ContractError::Validation(format!(
                "unsupported CloudEvents specversion '{}'; expected '{CLOUDEVENTS_SPEC_VERSION_1_0}'",
                self.specversion
            )));
        }
        validate_required_ce_field("id", &self.id)?;
        validate_required_ce_field("source", &self.source)?;
        validate_required_ce_field("type", &self.event_type)?;

        if let Some(ref fmt) = self.systemcircuitformat {
            if fmt.trim().is_empty() || fmt.contains('\0') {
                return Err(ContractError::Validation(
                    "CloudEvents extension 'systemcircuitformat' must be non-empty".to_owned(),
                ));
            }
        }
        if let Some(ref run_id) = self.systemcircuitrunid {
            validate_safe_id(run_id).map_err(|err| {
                ContractError::Validation(format!(
                    "invalid CloudEvents extension 'systemcircuitrunid': {err}"
                ))
            })?;
        }
        if let Some(ref tenant_id) = self.systemcircuittenantid {
            validate_safe_id(tenant_id).map_err(|err| {
                ContractError::Validation(format!(
                    "invalid CloudEvents extension 'systemcircuittenantid': {err}"
                ))
            })?;
        }
        Ok(())
    }

    /// Extracts raw telemetry payload bytes from `self.data` (JSON object/array or string).
    pub fn extract_payload_bytes(&self) -> Result<Vec<u8>, ContractError> {
        match &self.data {
            serde_json::Value::String(text) => {
                if text.trim().is_empty() {
                    return Err(ContractError::Validation(
                        "CloudEvent 'data' string must not be empty".to_owned(),
                    ));
                }
                Ok(text.as_bytes().to_vec())
            }
            serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                serde_json::to_vec(&self.data).map_err(|err| {
                    ContractError::Serialization(format!(
                        "failed to serialize CloudEvent 'data' JSON payload: {err}"
                    ))
                })
            }
            _ => Err(ContractError::Validation(
                "CloudEvent 'data' must be a JSON object, JSON array, or non-empty string"
                    .to_owned(),
            )),
        }
    }
}

fn validate_required_ce_field(name: &str, value: &str) -> Result<(), ContractError> {
    if value.trim().is_empty() {
        return Err(ContractError::Validation(format!(
            "CloudEvent required field '{name}' must not be empty"
        )));
    }
    if value.contains('\0') {
        return Err(ContractError::Validation(format!(
            "CloudEvent field '{name}' must not contain NUL bytes"
        )));
    }
    Ok(())
}

/// Authenticated multi-tenant identity context attached to an incoming request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantContext {
    /// Safe tenant identifier (`[A-Za-z0-9._-]+`).
    pub tenant_id: String,
    /// Authenticated principal subject (e.g. service account or user identifier).
    pub subject: String,
    /// Deterministically ordered authorization scopes granted to this principal.
    pub scopes: Vec<String>,
}

/// Pluggable multi-tenant authentication SPI.
pub trait TenantAuthProvider: Send + Sync {
    /// Stable static identifier for this auth provider (e.g. `"loopback-no-auth"`, `"bearer-api-key"`).
    fn provider_name(&self) -> &'static str;

    /// Authenticates an optional HTTP `Authorization` header into a [`TenantContext`].
    fn authenticate(
        &self,
        authorization_header: Option<&str>,
    ) -> Result<TenantContext, ContractError>;
}

/// Built-in auth provider for localhost-only loopback deployments that returns the default `"local"`
/// tenant without requiring credentials.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoopbackNoAuth;

impl TenantAuthProvider for LoopbackNoAuth {
    fn provider_name(&self) -> &'static str {
        "loopback-no-auth"
    }

    fn authenticate(
        &self,
        _authorization_header: Option<&str>,
    ) -> Result<TenantContext, ContractError> {
        Ok(TenantContext {
            tenant_id: "local".to_owned(),
            subject: "loopback".to_owned(),
            scopes: vec!["*".to_owned()],
        })
    }
}

/// Built-in static Bearer API key authentication provider backed by a deterministic `BTreeMap`.
#[derive(Debug, Default, Clone)]
pub struct BearerApiKeyAuth {
    tokens: BTreeMap<String, TenantContext>,
}

impl BearerApiKeyAuth {
    /// Constructs a new [`BearerApiKeyAuth`] from a map of `token -> TenantContext`.
    pub fn new(tokens: BTreeMap<String, TenantContext>) -> Self {
        Self { tokens }
    }

    /// Registers a single Bearer API key mapped to `context`.
    pub fn insert(&mut self, token: impl Into<String>, context: TenantContext) {
        self.tokens.insert(token.into(), context);
    }
}

impl TenantAuthProvider for BearerApiKeyAuth {
    fn provider_name(&self) -> &'static str {
        "bearer-api-key"
    }

    fn authenticate(
        &self,
        authorization_header: Option<&str>,
    ) -> Result<TenantContext, ContractError> {
        let token = extract_bearer_token(authorization_header)?;
        self.tokens.get(token).cloned().ok_or_else(|| {
            ContractError::PermissionDenied("invalid or unknown Bearer API key".to_owned())
        })
    }
}

fn extract_bearer_token(authorization_header: Option<&str>) -> Result<&str, ContractError> {
    let header = authorization_header.ok_or_else(|| {
        ContractError::PermissionDenied("missing Authorization header".to_owned())
    })?;
    let trimmed = header.trim();
    let token = trimmed.strip_prefix("Bearer ").ok_or_else(|| {
        ContractError::PermissionDenied(
            "Authorization header must use 'Bearer <token>' scheme".to_owned(),
        )
    })?;
    let token = token.trim();
    if token.is_empty() {
        return Err(ContractError::PermissionDenied(
            "Bearer token must not be empty".to_owned(),
        ));
    }
    Ok(token)
}

/// Compares two byte slices in constant time with respect to their byte contents.
///
/// Uses bitwise XOR accumulation across every byte without early return on mismatch, and passes
/// the accumulator through [`std::hint::black_box`] to inhibit compiler short-circuiting.
/// Pure Rust with `#![forbid(unsafe_code)]`.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Maximum allowed size of an API keys JSON file (10 MiB).
const MAX_API_KEYS_FILE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct ApiKeyContextEntry {
    tenant_id: String,
    subject: String,
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ApiKeyListEntry {
    #[serde(alias = "hash", alias = "token_sha256")]
    sha256: String,
    tenant_id: String,
    subject: String,
    #[serde(default)]
    scopes: Vec<String>,
}

/// Validates that `hash` is a 64-character ASCII hexadecimal SHA-256 digest and normalizes it to
/// lowercase. Never echoes the input string in error messages to avoid leaking plaintext keys.
fn validate_sha256_hex(hash: &str) -> Result<String, ContractError> {
    let trimmed = hash.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ContractError::Validation(format!(
            "API key entry must be a 64-character hex SHA-256 digest (never store plaintext keys); got length {}",
            trimmed.len()
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_tenant_context(context: &TenantContext) -> Result<(), ContractError> {
    validate_safe_id(&context.tenant_id).map_err(|err| {
        ContractError::Validation(format!(
            "invalid tenant_id '{}' in API key entry: {err}",
            context.tenant_id
        ))
    })?;
    if context.subject.trim().is_empty() {
        return Err(ContractError::Validation(format!(
            "subject must not be empty for tenant '{}'",
            context.tenant_id
        )));
    }
    Ok(())
}

/// Bearer API key authentication provider storing ONLY lowercase SHA-256 hex hashes of API keys.
///
/// Plaintext API keys are never persisted or retained in memory. Incoming `Authorization: Bearer`
/// tokens are hashed with SHA-256 and compared against every stored digest in constant time
/// (scanning all entries without early return to avoid timing leaks).
#[derive(Default, Clone)]
pub struct HashedBearerApiKeyAuth {
    hashed_tokens: BTreeMap<String, TenantContext>,
}

impl fmt::Debug for HashedBearerApiKeyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HashedBearerApiKeyAuth")
            .field("key_count", &self.hashed_tokens.len())
            .finish()
    }
}

impl HashedBearerApiKeyAuth {
    /// Creates an empty [`HashedBearerApiKeyAuth`] registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Computes the lowercase SHA-256 hex digest of a plaintext API key.
    #[must_use]
    pub fn hash_api_key(plaintext_key: &str) -> String {
        sha256_hex(plaintext_key.as_bytes())
    }

    /// Constructs a [`HashedBearerApiKeyAuth`] from a map of `sha256_hex -> TenantContext`,
    /// validating every key is a 64-character hex SHA-256 digest and every `tenant_id` is safe.
    pub fn from_hashed_map(
        entries: BTreeMap<String, TenantContext>,
    ) -> Result<Self, ContractError> {
        let mut auth = Self::new();
        for (hash, context) in entries {
            auth.insert_hash(&hash, context)?;
        }
        Ok(auth)
    }

    /// Registers a single SHA-256 hashed API key mapped to `context`.
    ///
    /// Rejects non-64-hex digests (such as plaintext keys), unsafe `tenant_id`s, and empty
    /// subjects.
    pub fn insert_hash(
        &mut self,
        sha256_hex_hash: &str,
        context: TenantContext,
    ) -> Result<(), ContractError> {
        let normalized_hash = validate_sha256_hex(sha256_hex_hash)?;
        validate_tenant_context(&context)?;
        self.hashed_tokens.insert(normalized_hash, context);
        Ok(())
    }

    /// Returns the number of registered hashed API keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hashed_tokens.len()
    }

    /// Returns `true` if no API keys are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hashed_tokens.is_empty()
    }

    /// Loads hashed API keys from a JSON file on disk.
    ///
    /// Accepts either:
    /// - A JSON object map:
    ///   `{ "<sha256-hex>": { "tenant_id": "...", "subject": "...", "scopes": [...] } }`
    /// - A JSON object with a `"keys"` array:
    ///   `{ "keys": [ { "sha256": "<sha256-hex>", "tenant_id": "...", "subject": "...", "scopes": [...] } ] }`
    ///
    /// Strictly validates that every key is a 64-character hex SHA-256 digest (rejecting
    /// plaintext keys) and every `tenant_id` passes [`validate_safe_id`].
    pub fn from_json_file(path: &Path) -> Result<Self, ContractError> {
        let meta = fs::metadata(path).map_err(|err| {
            ContractError::Validation(format!(
                "failed to stat API keys file '{}': {err}",
                path.display()
            ))
        })?;
        if meta.len() > MAX_API_KEYS_FILE_BYTES {
            return Err(ContractError::LimitExceeded(format!(
                "API keys file '{}' size ({} bytes) exceeds maximum allowed ({MAX_API_KEYS_FILE_BYTES} bytes)",
                path.display(),
                meta.len()
            )));
        }
        let raw = fs::read(path).map_err(|err| {
            ContractError::Validation(format!(
                "failed to read API keys file '{}': {err}",
                path.display()
            ))
        })?;
        Self::from_json_bytes(&raw)
    }

    /// Parses hashed API keys from JSON bytes (same schema as [`Self::from_json_file`]).
    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, ContractError> {
        let value: serde_json::Value = serde_json::from_slice(raw).map_err(|err| {
            ContractError::Serialization(format!("failed to parse API keys JSON: {err}"))
        })?;
        let obj = value.as_object().ok_or_else(|| {
            ContractError::Validation(
                "API keys JSON root must be an object (hash map or { \"keys\": [...] })".to_owned(),
            )
        })?;

        let mut auth = Self::new();

        if obj.len() == 1 && obj.get("keys").is_some_and(serde_json::Value::is_array) {
            let entries: Vec<ApiKeyListEntry> = serde_json::from_value(obj["keys"].clone())
                .map_err(|err| {
                    ContractError::Serialization(format!(
                        "failed to parse API keys 'keys' array: {err}"
                    ))
                })?;
            for entry in entries {
                let context = TenantContext {
                    tenant_id: entry.tenant_id,
                    subject: entry.subject,
                    scopes: entry.scopes,
                };
                auth.insert_hash(&entry.sha256, context)?;
            }
            return Ok(auth);
        }

        for (hash, entry_val) in obj {
            let entry: ApiKeyContextEntry =
                serde_json::from_value(entry_val.clone()).map_err(|err| {
                    ContractError::Serialization(format!(
                        "failed to parse API key context entry: {err}"
                    ))
                })?;
            let context = TenantContext {
                tenant_id: entry.tenant_id,
                subject: entry.subject,
                scopes: entry.scopes,
            };
            auth.insert_hash(hash, context)?;
        }

        Ok(auth)
    }
}

impl TenantAuthProvider for HashedBearerApiKeyAuth {
    fn provider_name(&self) -> &'static str {
        "hashed-bearer-api-key"
    }

    fn authenticate(
        &self,
        authorization_header: Option<&str>,
    ) -> Result<TenantContext, ContractError> {
        let token = extract_bearer_token(authorization_header)?;
        let candidate_hash = sha256_hex(token.as_bytes());
        let candidate_bytes = candidate_hash.as_bytes();

        // Scan every stored hash without early return to avoid timing side-channels.
        let mut matched: Option<&TenantContext> = None;
        for (stored_hash, ctx) in &self.hashed_tokens {
            if constant_time_eq(stored_hash.as_bytes(), candidate_bytes) {
                matched = Some(ctx);
            }
        }

        matched.cloned().ok_or_else(|| {
            ContractError::PermissionDenied("invalid or unknown Bearer API key".to_owned())
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct BucketState {
    tokens: u64,
    last_refill_secs: u64,
}

/// Thread-safe, deterministic per-tenant token-bucket rate limiter.
///
/// Accepts an explicit `now_secs` timestamp in [`Self::check_and_consume`] so callers and unit
/// tests can exercise burst exhaustion and refill behavior with 100% determinism.
#[derive(Debug)]
pub struct TokenBucketRateLimiter {
    max_tokens: u64,
    refill_per_sec: u64,
    buckets: Mutex<BTreeMap<String, BucketState>>,
}

impl TokenBucketRateLimiter {
    /// Creates a new per-tenant token-bucket rate limiter with capacity `max_tokens` and steady
    /// refill rate `refill_per_sec`.
    pub fn new(max_tokens: u64, refill_per_sec: u64) -> Self {
        Self {
            max_tokens,
            refill_per_sec,
            buckets: Mutex::new(BTreeMap::new()),
        }
    }

    /// Maximum burst capacity per tenant.
    pub fn max_tokens(&self) -> u64 {
        self.max_tokens
    }

    /// Refill rate in tokens per second per tenant.
    pub fn refill_per_sec(&self) -> u64 {
        self.refill_per_sec
    }

    /// Refills `tenant_id`'s bucket up to `now_secs` and attempts to consume 1 token.
    ///
    /// Returns `Err(ContractError::LimitExceeded(_))` if the tenant's bucket is exhausted.
    pub fn check_and_consume(&self, tenant_id: &str, now_secs: u64) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        let mut guard = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let state = guard
            .entry(tenant_id.to_owned())
            .or_insert_with(|| BucketState {
                tokens: self.max_tokens,
                last_refill_secs: now_secs,
            });

        if now_secs > state.last_refill_secs {
            let elapsed = now_secs - state.last_refill_secs;
            let refill = elapsed.saturating_mul(self.refill_per_sec);
            state.tokens = state.tokens.saturating_add(refill).min(self.max_tokens);
            state.last_refill_secs = now_secs;
        }

        if state.tokens == 0 {
            return Err(ContractError::LimitExceeded(format!(
                "rate limit exceeded for tenant '{tenant_id}' (max_tokens={}, refill_per_sec={})",
                self.max_tokens, self.refill_per_sec
            )));
        }

        state.tokens -= 1;
        Ok(())
    }
}

/// Pluggable asynchronous import job queue SPI.
pub trait JobQueue: Send + Sync {
    /// Stable static identifier for this job queue backend (e.g. `"in-memory"`).
    fn backend_name(&self) -> &'static str;

    /// Inserts or updates an [`ImportJob`] record in the queue.
    fn record_job(&self, job: ImportJob) -> Result<(), ContractError>;

    /// Looks up an [`ImportJob`] by `job_id`.
    fn get_job(&self, job_id: &str) -> Result<Option<ImportJob>, ContractError>;

    /// Lists all recorded [`ImportJob`] entries in deterministic `job_id` order.
    fn list_jobs(&self) -> Result<Vec<ImportJob>, ContractError>;
}

/// Thread-safe in-memory [`JobQueue`] reference implementation.
#[derive(Debug, Default)]
pub struct InMemoryJobQueue {
    jobs: Mutex<BTreeMap<String, ImportJob>>,
}

impl InMemoryJobQueue {
    /// Creates an empty in-memory job queue.
    pub fn new() -> Self {
        Self::default()
    }
}

impl JobQueue for InMemoryJobQueue {
    fn backend_name(&self) -> &'static str {
        "in-memory"
    }

    fn record_job(&self, job: ImportJob) -> Result<(), ContractError> {
        validate_safe_id(&job.job_id)?;
        validate_safe_id(&job.run_id)?;
        let mut guard = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(job.job_id.clone(), job);
        Ok(())
    }

    fn get_job(&self, job_id: &str) -> Result<Option<ImportJob>, ContractError> {
        validate_safe_id(job_id)?;
        let guard = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(guard.get(job_id).cloned())
    }

    fn list_jobs(&self) -> Result<Vec<ImportJob>, ContractError> {
        let guard = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(guard.values().cloned().collect())
    }
}
