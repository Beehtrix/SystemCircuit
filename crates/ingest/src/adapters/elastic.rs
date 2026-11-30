//! Elastic APM / ELK Elasticsearch hits JSON adapter (`"elastic"`).
//!
//! Parses Elasticsearch search response payloads of the form:
//! `{"hits":{"hits":[{"_source":{"trace":{"id"},"span":{"id","name","type","duration":{"us"}},"transaction":{"id","name","duration":{"us"}},"parent":{"id"},"service":{"name"},"@timestamp","labels":{}}}]}}`.

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

use crate::adapters::time_parse::{
    checked_end_ns, json_object_to_attributes, parse_rfc3339_ns, us_f64_to_ns,
};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for Elastic APM / ELK Elasticsearch hits JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct ElasticAdapter;

impl TelemetryAdapter for ElasticAdapter {
    fn format_id(&self) -> &'static str {
        "elastic"
    }

    fn display_name(&self) -> &'static str {
        "Elastic APM / ELK"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: ElasticSearchResponse =
            serde_json::from_slice(&decompressed).map_err(|err| {
                ContractError::Serialization(format!("invalid Elastic APM JSON payload: {err}"))
            })?;

        let mut raw_spans = Vec::with_capacity(payload.hits.hits.len());
        for hit in payload.hits.hits {
            let src = hit.source;
            let trace_id = src.trace.and_then(|t| t.id).unwrap_or_default();
            let parent_span_id = src.parent.and_then(|p| p.id);
            let service = src.service.and_then(|s| s.name).unwrap_or_default();
            let host = src.host.and_then(|h| h.name);

            let ts_str = src.timestamp.ok_or_else(|| {
                ContractError::Validation(
                    "Elastic APM document is missing '@timestamp' field".to_owned(),
                )
            })?;
            let start_utc_ns = parse_rfc3339_ns(&ts_str, "@timestamp")?;

            let (span_id, name, kind, raw_micros, outcome) = if let Some(span) = src.span {
                let kind = map_elastic_kind(span.span_type.as_deref());
                let us = span.duration.and_then(|d| d.us).ok_or_else(|| {
                    ContractError::Validation("Elastic span missing duration.us".to_owned())
                })?;
                (
                    span.id.unwrap_or_default(),
                    span.name.unwrap_or_default(),
                    kind,
                    us,
                    span.outcome.or(src.outcome),
                )
            } else if let Some(tx) = src.transaction {
                let kind = tx
                    .tx_type
                    .as_deref()
                    .map_or_else(|| "server".to_owned(), |t| map_elastic_kind(Some(t)));
                let us = tx.duration.and_then(|d| d.us).ok_or_else(|| {
                    ContractError::Validation("Elastic transaction missing duration.us".to_owned())
                })?;
                (
                    tx.id.unwrap_or_default(),
                    tx.name.unwrap_or_default(),
                    kind,
                    us,
                    tx.outcome.or(src.outcome),
                )
            } else {
                return Err(ContractError::Validation(
                    "Elastic APM document must contain either 'span' or 'transaction'".to_owned(),
                ));
            };

            let duration_ns = parse_us_value(raw_micros, "duration.us")?;
            let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

            let attributes = match &src.labels {
                Some(serde_json::Value::Object(map)) => {
                    json_object_to_attributes(map, &policy.limits, "elastic.labels")?
                }
                Some(serde_json::Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    return Err(ContractError::Validation(
                        "Elastic 'labels' field must be a JSON object".to_owned(),
                    ));
                }
            };

            let status = match outcome.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("success" | "ok") => NodeStatus::Ok,
                Some("failure" | "error") => NodeStatus::Error,
                _ => NodeStatus::Unset,
            };

            raw_spans.push(RawAdapterSpan {
                trace_id,
                span_id,
                parent_span_id,
                name,
                service,
                kind,
                instrumentation_scope: Some("adapter.elastic".to_owned()),
                start_utc_ns,
                end_utc_ns,
                host,
                status,
                attributes,
                links: Vec::new(),
            });
        }

        finalize_adapter_spans(raw_spans, &BTreeMap::new(), input_sha256, policy)
    }
}

fn map_elastic_kind(raw: Option<&str>) -> String {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("request" | "server") => "server",
        Some("db" | "external" | "ext" | "http" | "cache" | "client") => "client",
        Some("messaging" | "producer") => "producer",
        Some("consumer") => "consumer",
        Some(other) if !other.is_empty() => "internal",
        _ => "unspecified",
    }
    .to_owned()
}

fn parse_us_value(value: serde_json::Value, field: &str) -> Result<u64, ContractError> {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.checked_mul(1_000).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!("{field} ({u} us) overflows u64"))
                })
            } else if let Some(i) = n.as_i64() {
                if i < 0 {
                    return Err(ContractError::Validation(format!("negative {field}: {i}")));
                }
                u64::try_from(i)
                    .ok()
                    .and_then(|u| u.checked_mul(1_000))
                    .ok_or_else(|| {
                        ContractError::ArithmeticOverflow(format!("{field} ({i} us) overflows u64"))
                    })
            } else if let Some(f) = n.as_f64() {
                us_f64_to_ns(f, field)
            } else {
                Err(ContractError::Validation(format!("invalid {field}")))
            }
        }
        _ => Err(ContractError::Validation(format!(
            "invalid {field} type; expected number"
        ))),
    }
}

#[derive(Debug, Deserialize)]
struct ElasticSearchResponse {
    hits: ElasticHitsEnvelope,
}

#[derive(Debug, Deserialize)]
struct ElasticHitsEnvelope {
    #[serde(default)]
    hits: Vec<ElasticHit>,
}

#[derive(Debug, Deserialize)]
struct ElasticHit {
    #[serde(rename = "_source")]
    source: ElasticSource,
}

#[derive(Debug, Deserialize)]
struct ElasticSource {
    #[serde(default)]
    trace: Option<ElasticIdObj>,
    #[serde(default)]
    parent: Option<ElasticIdObj>,
    #[serde(default)]
    service: Option<ElasticNameObj>,
    #[serde(default)]
    host: Option<ElasticNameObj>,
    #[serde(default)]
    span: Option<ElasticSpan>,
    #[serde(default)]
    transaction: Option<ElasticTransaction>,
    #[serde(rename = "@timestamp", default)]
    timestamp: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    labels: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ElasticIdObj {
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ElasticNameObj {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ElasticDuration {
    #[serde(default)]
    us: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ElasticSpan {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type", default)]
    span_type: Option<String>,
    #[serde(default)]
    duration: Option<ElasticDuration>,
    #[serde(default)]
    outcome: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ElasticTransaction {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type", default)]
    tx_type: Option<String>,
    #[serde(default)]
    duration: Option<ElasticDuration>,
    #[serde(default)]
    outcome: Option<String>,
}
