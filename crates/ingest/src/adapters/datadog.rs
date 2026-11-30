//! Datadog APM trace JSON adapter (`"datadog"`).
//!
//! Parses Datadog trace payloads in either top-level array form
//! `[{"trace_id","span_id","parent_id","service","name","resource","start","duration","error","meta"}]`
//! or wrapped object form `{"spans":[...]}` (raw or gzip-compressed).

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

use crate::adapters::time_parse::{checked_end_ns, json_id_to_string, json_object_to_attributes};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::otlp::RawNanoTimestamp;
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for Datadog APM trace JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct DatadogAdapter;

impl TelemetryAdapter for DatadogAdapter {
    fn format_id(&self) -> &'static str {
        "datadog"
    }

    fn display_name(&self) -> &'static str {
        "Datadog APM"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: DatadogPayload = serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid Datadog JSON payload: {err}"))
        })?;

        let raw_spans_in = match payload {
            DatadogPayload::Array(spans) | DatadogPayload::Wrapped { spans } => spans,
        };

        let mut raw_spans = Vec::with_capacity(raw_spans_in.len());
        for span in raw_spans_in {
            let trace_id = span
                .trace_id
                .as_ref()
                .and_then(json_id_to_string)
                .unwrap_or_default();
            let span_id = span
                .span_id
                .as_ref()
                .and_then(json_id_to_string)
                .unwrap_or_default();
            let parent_span_id = span.parent_id.as_ref().and_then(json_id_to_string);

            let start_utc_ns = span
                .start
                .ok_or_else(|| {
                    ContractError::Validation(format!(
                        "Datadog span '{span_id}' is missing 'start' timestamp"
                    ))
                })?
                .to_i64("start")?;

            let duration_i64 = span
                .duration
                .ok_or_else(|| {
                    ContractError::Validation(format!(
                        "Datadog span '{span_id}' is missing 'duration'"
                    ))
                })?
                .to_i64("duration")?;
            if duration_i64 < 0 {
                return Err(ContractError::Validation(format!(
                    "Datadog span '{span_id}' has negative duration ({duration_i64})"
                )));
            }
            let duration_ns = u64::try_from(duration_i64).map_err(|_| {
                ContractError::ArithmeticOverflow("Datadog duration overflow".to_owned())
            })?;
            let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

            let attributes = match &span.meta {
                Some(serde_json::Value::Object(map)) => {
                    json_object_to_attributes(map, &policy.limits, "datadog.meta")?
                }
                Some(serde_json::Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    return Err(ContractError::Validation(
                        "Datadog 'meta' field must be a JSON object".to_owned(),
                    ));
                }
            };

            let status = match span.error {
                Some(DatadogErrorFlag::Int(0) | DatadogErrorFlag::Bool(false)) => NodeStatus::Ok,
                Some(DatadogErrorFlag::Int(_) | DatadogErrorFlag::Bool(true)) => NodeStatus::Error,
                None => NodeStatus::Unset,
            };

            let kind = match span.span_type.as_deref() {
                Some("web" | "server") => "server",
                Some("db" | "sql" | "http" | "cache" | "client") => "client",
                Some("queue" | "producer") => "producer",
                Some("consumer") => "consumer",
                Some(other) if !other.is_empty() => "internal",
                _ => "unspecified",
            }
            .to_owned();

            let name = if span.name.is_empty() {
                span.resource.unwrap_or_default()
            } else {
                span.name
            };

            raw_spans.push(RawAdapterSpan {
                trace_id,
                span_id,
                parent_span_id,
                name,
                service: span.service.unwrap_or_default(),
                kind,
                instrumentation_scope: Some("adapter.datadog".to_owned()),
                start_utc_ns,
                end_utc_ns,
                host: None,
                status,
                attributes,
                links: Vec::new(),
            });
        }

        finalize_adapter_spans(raw_spans, &BTreeMap::new(), input_sha256, policy)
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DatadogPayload {
    Array(Vec<DatadogSpan>),
    Wrapped { spans: Vec<DatadogSpan> },
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DatadogErrorFlag {
    Int(i64),
    Bool(bool),
}

#[derive(Debug, Deserialize)]
struct DatadogSpan {
    #[serde(default)]
    trace_id: Option<serde_json::Value>,
    #[serde(default)]
    span_id: Option<serde_json::Value>,
    #[serde(default)]
    parent_id: Option<serde_json::Value>,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    resource: Option<String>,
    #[serde(rename = "type", default)]
    span_type: Option<String>,
    #[serde(default)]
    start: Option<RawNanoTimestamp>,
    #[serde(default)]
    duration: Option<RawNanoTimestamp>,
    #[serde(default)]
    error: Option<DatadogErrorFlag>,
    #[serde(default)]
    meta: Option<serde_json::Value>,
}
