//! Splunk Enterprise SPL JSON export adapter (`"splunk"`).
//!
//! Parses Splunk SPL export payloads in either wrapped object form
//! `{"results":[{"trace_id","span_id","parent_id","_time","duration_ms","service","operation","status","fields":{}}]}`
//! or top-level array form `[...]` (raw or gzip-compressed).

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

use crate::adapters::time_parse::{
    checked_end_ns, is_root_parent, json_object_to_attributes, parse_ms_value_to_ns,
    parse_rfc3339_ns, MAX_SAFE_I64_NS_F64, MIN_SAFE_I64_NS_F64, NS_PER_SEC,
};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for Splunk Enterprise SPL JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct SplunkAdapter;

impl TelemetryAdapter for SplunkAdapter {
    fn format_id(&self) -> &'static str {
        "splunk"
    }

    fn display_name(&self) -> &'static str {
        "Splunk Enterprise SPL"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: SplunkPayload = serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid Splunk JSON payload: {err}"))
        })?;

        let results = match payload {
            SplunkPayload::Array(results) | SplunkPayload::Wrapped { results } => results,
        };

        let mut raw_spans = Vec::with_capacity(results.len());
        for row in results {
            let start_utc_ns = parse_splunk_time(row.time.as_ref())?;
            let duration_ns = match &row.duration_ms {
                Some(val) => parse_ms_value_to_ns(val, "duration_ms")?,
                None => {
                    return Err(ContractError::Validation(format!(
                        "Splunk record '{}' is missing 'duration_ms'",
                        row.span_id
                    )));
                }
            };
            let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

            let attributes = match &row.fields {
                Some(serde_json::Value::Object(map)) => {
                    json_object_to_attributes(map, &policy.limits, "splunk.fields")?
                }
                Some(serde_json::Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    return Err(ContractError::Validation(
                        "Splunk 'fields' entry must be a JSON object".to_owned(),
                    ));
                }
            };

            let status = match row
                .status
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("ok" | "success" | "200") => NodeStatus::Ok,
                Some("error" | "fail" | "failed" | "500") => NodeStatus::Error,
                _ => NodeStatus::Unset,
            };

            let kind = attributes.get("span.kind").map_or_else(
                || {
                    if is_root_parent(row.parent_id.as_deref()) {
                        "server".to_owned()
                    } else {
                        "internal".to_owned()
                    }
                },
                |k| k.to_ascii_lowercase(),
            );

            raw_spans.push(RawAdapterSpan {
                trace_id: row.trace_id,
                span_id: row.span_id,
                parent_span_id: row.parent_id,
                name: row.operation,
                service: row.service.unwrap_or_default(),
                kind,
                instrumentation_scope: Some("adapter.splunk".to_owned()),
                start_utc_ns,
                end_utc_ns,
                host: row.host,
                status,
                attributes,
                links: Vec::new(),
            });
        }

        finalize_adapter_spans(raw_spans, &BTreeMap::new(), input_sha256, policy)
    }
}

fn parse_splunk_time(value: Option<&serde_json::Value>) -> Result<i64, ContractError> {
    let val = value
        .ok_or_else(|| ContractError::Validation("Splunk record is missing '_time'".to_owned()))?;
    match val {
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.contains('T') || trimmed.contains('-') {
                parse_rfc3339_ns(trimmed, "_time")
            } else if let Ok(secs) = trimmed.parse::<i64>() {
                secs.checked_mul(NS_PER_SEC).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!(
                        "Splunk _time ({secs}s) overflows i64 ns"
                    ))
                })
            } else if let Ok(secs_f) = trimmed.parse::<f64>() {
                epoch_secs_f64_to_ns(secs_f)
            } else {
                Err(ContractError::Validation(format!(
                    "invalid Splunk _time '{s}'"
                )))
            }
        }
        serde_json::Value::Number(n) => {
            if let Some(secs) = n.as_i64() {
                secs.checked_mul(NS_PER_SEC).ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!(
                        "Splunk _time ({secs}s) overflows i64 ns"
                    ))
                })
            } else if let Some(secs_f) = n.as_f64() {
                epoch_secs_f64_to_ns(secs_f)
            } else {
                Err(ContractError::Validation(
                    "invalid numeric Splunk _time".to_owned(),
                ))
            }
        }
        _ => Err(ContractError::Validation(
            "invalid Splunk '_time' type".to_owned(),
        )),
    }
}

fn epoch_secs_f64_to_ns(secs: f64) -> Result<i64, ContractError> {
    if !secs.is_finite() {
        return Err(ContractError::Validation(
            "non-finite Splunk _time".to_owned(),
        ));
    }
    let ns = (secs * 1_000_000_000.0).round();
    if !ns.is_finite() || !(MIN_SAFE_I64_NS_F64..=MAX_SAFE_I64_NS_F64).contains(&ns) {
        return Err(ContractError::ArithmeticOverflow(format!(
            "Splunk _time ({secs}s) overflows i64 ns"
        )));
    }
    #[allow(clippy::cast_possible_truncation)]
    Ok(ns as i64)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SplunkPayload {
    Array(Vec<SplunkResult>),
    Wrapped { results: Vec<SplunkResult> },
}

#[derive(Debug, Deserialize)]
struct SplunkResult {
    #[serde(default)]
    trace_id: String,
    #[serde(default)]
    span_id: String,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(rename = "_time", default)]
    time: Option<serde_json::Value>,
    #[serde(default)]
    duration_ms: Option<serde_json::Value>,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    operation: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    fields: Option<serde_json::Value>,
}
