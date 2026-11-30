//! New Relic distributed trace JSON adapter (`"newrelic"`).
//!
//! Parses New Relic span payloads in either wrapped object form
//! `{"spans":[{"trace.id","id","parent.id","timestamp","duration.ms","name","service.name","attributes":{}}]}`
//! or top-level array form `[...]` (raw or gzip-compressed).

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

use crate::adapters::time_parse::{
    checked_end_ns, json_object_to_attributes, parse_ms_value_to_ns, parse_rfc3339_ns, NS_PER_MS,
};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for New Relic distributed trace JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct NewRelicAdapter;

impl TelemetryAdapter for NewRelicAdapter {
    fn format_id(&self) -> &'static str {
        "newrelic"
    }

    fn display_name(&self) -> &'static str {
        "New Relic Distributed Tracing"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: NewRelicPayload = serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid New Relic JSON payload: {err}"))
        })?;

        let spans_in = match payload {
            NewRelicPayload::Array(spans) | NewRelicPayload::Wrapped { spans } => spans,
        };

        let mut raw_spans = Vec::with_capacity(spans_in.len());
        for span in spans_in {
            let start_utc_ns = parse_newrelic_timestamp(span.timestamp.as_ref())?;
            let duration_ns = match &span.duration_ms {
                Some(val) => parse_ms_value_to_ns(val, "duration.ms")?,
                None => {
                    return Err(ContractError::Validation(format!(
                        "New Relic span '{}' is missing 'duration.ms'",
                        span.id
                    )));
                }
            };
            let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

            let attributes = match &span.attributes {
                Some(serde_json::Value::Object(map)) => {
                    json_object_to_attributes(map, &policy.limits, "newrelic.attributes")?
                }
                Some(serde_json::Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    return Err(ContractError::Validation(
                        "New Relic 'attributes' field must be a JSON object".to_owned(),
                    ));
                }
            };

            let service = span
                .service_name
                .filter(|s| !s.is_empty())
                .or_else(|| attributes.get("service.name").cloned())
                .unwrap_or_default();

            let kind = attributes
                .get("span.kind")
                .map_or_else(|| "unspecified".to_owned(), |k| k.to_ascii_lowercase());

            let status = if attributes
                .get("error")
                .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
                || attributes
                    .get("otel.status_code")
                    .is_some_and(|v| v.eq_ignore_ascii_case("error"))
            {
                NodeStatus::Error
            } else {
                NodeStatus::Ok
            };

            raw_spans.push(RawAdapterSpan {
                trace_id: span.trace_id,
                span_id: span.id,
                parent_span_id: span.parent_id,
                name: span.name,
                service,
                kind,
                instrumentation_scope: Some("adapter.newrelic".to_owned()),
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

fn parse_newrelic_timestamp(value: Option<&serde_json::Value>) -> Result<i64, ContractError> {
    let val = value.ok_or_else(|| {
        ContractError::Validation("New Relic span is missing 'timestamp'".to_owned())
    })?;
    match val {
        serde_json::Value::Number(n) => {
            if let Some(ms) = n.as_i64() {
                ms.checked_mul(NS_PER_MS).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!(
                        "New Relic timestamp ({ms} ms) overflows i64 ns"
                    ))
                })
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u)
                    .ok()
                    .and_then(|ms| ms.checked_mul(NS_PER_MS))
                    .ok_or_else(|| {
                        ContractError::ArithmeticOverflow(format!(
                            "New Relic timestamp ({u} ms) overflows i64 ns"
                        ))
                    })
            } else {
                Err(ContractError::Validation(
                    "New Relic 'timestamp' must be an integer millisecond epoch or RFC 3339 string"
                        .to_owned(),
                ))
            }
        }
        serde_json::Value::String(s) => parse_rfc3339_ns(s, "timestamp"),
        _ => Err(ContractError::Validation(
            "invalid New Relic 'timestamp' type".to_owned(),
        )),
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum NewRelicPayload {
    Array(Vec<NewRelicSpan>),
    Wrapped { spans: Vec<NewRelicSpan> },
}

#[derive(Debug, Deserialize)]
struct NewRelicSpan {
    #[serde(rename = "trace.id", default)]
    trace_id: String,
    #[serde(default)]
    id: String,
    #[serde(rename = "parent.id", default)]
    parent_id: Option<String>,
    #[serde(default)]
    timestamp: Option<serde_json::Value>,
    #[serde(rename = "duration.ms", default)]
    duration_ms: Option<serde_json::Value>,
    #[serde(default)]
    name: String,
    #[serde(rename = "service.name", default)]
    service_name: Option<String>,
    #[serde(default)]
    attributes: Option<serde_json::Value>,
}
