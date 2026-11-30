//! Google Chronicle SecOps UDM JSON export adapter (`"chronicle"`).
//!
//! Parses Google Chronicle UDM payloads of the form:
//! `{"events":[{"metadata":{"eventTimestamp","productName","eventType","id"},"principal":{"application"},"additional":{"fields":{"trace_id","parent_span_id","duration_ms","operation_id"}},"securityResult":[{"action","summary"}]}]}`.
//!
//! Correlates UDM events into trace spans by `additional.fields.trace_id` and emits a
//! [`WARNING_CHRONICLE_SECURITY_EVENT`] (`"CHRONICLE_SECURITY_EVENT"`) [`GraphWarning`] whenever
//! a `securityResult` has action `"BLOCK"` or `"ALERT"`.

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, GraphWarning, NodeStatus};

use crate::adapters::time_parse::{
    checked_end_ns, is_root_parent, json_object_to_attributes, parse_ms_value_to_ns,
    parse_rfc3339_ns,
};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::policy::IngestPolicy;

/// Warning code emitted when a Google Chronicle UDM event carries a `BLOCK` or `ALERT` security result.
pub const WARNING_CHRONICLE_SECURITY_EVENT: &str = "CHRONICLE_SECURITY_EVENT";

/// Builtin telemetry adapter for Google Chronicle SecOps UDM JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChronicleAdapter;

impl TelemetryAdapter for ChronicleAdapter {
    fn format_id(&self) -> &'static str {
        "chronicle"
    }

    fn display_name(&self) -> &'static str {
        "Google Chronicle SecOps (UDM)"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: ChroniclePayload = serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid Chronicle UDM JSON payload: {err}"))
        })?;

        let mut raw_spans = Vec::with_capacity(payload.events.len());
        let mut extra_trace_warnings: BTreeMap<String, Vec<GraphWarning>> = BTreeMap::new();

        for event in payload.events {
            let span = normalize_chronicle_event(event, policy, &mut extra_trace_warnings)?;
            raw_spans.push(span);
        }

        finalize_adapter_spans(raw_spans, &extra_trace_warnings, input_sha256, policy)
    }
}

fn normalize_chronicle_event(
    event: ChronicleEvent,
    policy: &IngestPolicy,
    extra_trace_warnings: &mut BTreeMap<String, Vec<GraphWarning>>,
) -> Result<RawAdapterSpan, ContractError> {
    let meta = event.metadata.ok_or_else(|| {
        ContractError::Validation("Chronicle UDM event is missing 'metadata'".to_owned())
    })?;
    let span_id = meta.id.unwrap_or_default();
    let ts = meta.event_timestamp.ok_or_else(|| {
        ContractError::Validation(format!(
            "Chronicle UDM event '{span_id}' is missing 'metadata.eventTimestamp'"
        ))
    })?;
    let start_utc_ns = parse_rfc3339_ns(&ts, "metadata.eventTimestamp")?;

    let fields_obj = event.additional.and_then(|a| a.fields).unwrap_or_default();

    let trace_id = fields_obj
        .get("trace_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let parent_span_id = fields_obj
        .get("parent_span_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    let duration_ns = match fields_obj.get("duration_ms") {
        Some(val) if !val.is_null() => parse_ms_value_to_ns(val, "duration_ms")?,
        _ => 0,
    };
    let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

    let mut attributes =
        json_object_to_attributes(&fields_obj, &policy.limits, "chronicle.additional.fields")?;

    if let Some(op_id) = attributes.get("operation_id").cloned() {
        if !op_id.is_empty()
            && !attributes.contains_key("systemcircuit.operation.id")
            && attributes.len() < policy.limits.max_attributes_per_span
        {
            attributes.insert("systemcircuit.operation.id".to_owned(), op_id);
        }
    }

    let service = event
        .principal
        .as_ref()
        .and_then(|p| p.application.as_deref())
        .filter(|s| !s.is_empty())
        .or_else(|| meta.product_name.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("chronicle-secops")
        .to_owned();

    let host = event
        .principal
        .as_ref()
        .and_then(|p| p.hostname.as_deref())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let name = meta
        .event_type
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "chronicle.event".to_owned());

    let mut status = NodeStatus::Ok;
    for sec in &event.security_result {
        for action in sec.action_strings() {
            let upper = action.to_ascii_uppercase();
            if upper == "BLOCK" || upper == "ALERT" {
                if upper == "BLOCK" {
                    status = NodeStatus::Error;
                }
                let summary = sec
                    .summary
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("security policy triggered");
                extra_trace_warnings
                    .entry(trace_id.clone())
                    .or_default()
                    .push(GraphWarning {
                        code: WARNING_CHRONICLE_SECURITY_EVENT.to_owned(),
                        message: format!(
                            "Chronicle security event ({upper}) on span '{span_id}': {summary}"
                        ),
                        node_ids: vec![span_id.clone()],
                    });
            }
        }
    }

    let kind = if is_root_parent(parent_span_id.as_deref()) {
        "server".to_owned()
    } else {
        "internal".to_owned()
    };

    Ok(RawAdapterSpan {
        trace_id,
        span_id,
        parent_span_id,
        name,
        service,
        kind,
        instrumentation_scope: Some("adapter.chronicle".to_owned()),
        start_utc_ns,
        end_utc_ns,
        host,
        status,
        attributes,
        links: Vec::new(),
    })
}

#[derive(Debug, Deserialize)]
struct ChroniclePayload {
    #[serde(default)]
    events: Vec<ChronicleEvent>,
}

#[derive(Debug, Deserialize)]
struct ChronicleEvent {
    #[serde(default)]
    metadata: Option<ChronicleMetadata>,
    #[serde(default)]
    principal: Option<ChroniclePrincipal>,
    #[serde(default)]
    additional: Option<ChronicleAdditional>,
    #[serde(rename = "securityResult", default)]
    security_result: Vec<ChronicleSecurityResult>,
}

#[derive(Debug, Deserialize)]
struct ChronicleMetadata {
    #[serde(rename = "eventTimestamp", default)]
    event_timestamp: Option<String>,
    #[serde(rename = "productName", default)]
    product_name: Option<String>,
    #[serde(rename = "eventType", default)]
    event_type: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChroniclePrincipal {
    #[serde(default)]
    application: Option<String>,
    #[serde(default)]
    hostname: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChronicleAdditional {
    #[serde(default)]
    fields: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ChronicleAction {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Debug, Deserialize)]
struct ChronicleSecurityResult {
    #[serde(default)]
    action: Option<ChronicleAction>,
    #[serde(default)]
    summary: Option<String>,
}

impl ChronicleSecurityResult {
    fn action_strings(&self) -> Vec<&str> {
        match &self.action {
            Some(ChronicleAction::Single(s)) => vec![s.as_str()],
            Some(ChronicleAction::Multiple(list)) => list.iter().map(String::as_str).collect(),
            None => Vec::new(),
        }
    }
}
