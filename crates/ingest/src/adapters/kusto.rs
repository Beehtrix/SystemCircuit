//! Azure Kusto / Application Insights KQL JSON export adapter (`"kusto"`).
//!
//! Parses KQL query export payloads in either wrapped object form
//! `{"rows":[{"operation_Id","id","operation_ParentId","timestamp","duration","name","cloud_RoleName","success","customDimensions":{}}]}`
//! or top-level array form `[...]` (raw or gzip-compressed).

use std::collections::BTreeMap;

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

use crate::adapters::time_parse::{
    checked_end_ns, is_root_parent, json_object_to_attributes, parse_kusto_duration_ns,
    parse_rfc3339_ns,
};
use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, RawAdapterSpan, TelemetryAdapter,
};
use crate::normalize::NormalizedRun;
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for Azure Kusto / Application Insights KQL JSON exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct KustoAdapter;

impl TelemetryAdapter for KustoAdapter {
    fn format_id(&self) -> &'static str {
        "kusto"
    }

    fn display_name(&self) -> &'static str {
        "Azure Kusto / Application Insights"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let payload: KustoPayload = serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid Kusto JSON payload: {err}"))
        })?;

        let rows = match payload {
            KustoPayload::Array(rows) | KustoPayload::Wrapped { rows } => rows,
        };

        let mut raw_spans = Vec::with_capacity(rows.len());
        for row in rows {
            let ts = row.timestamp.ok_or_else(|| {
                ContractError::Validation(format!("Kusto row '{}' is missing 'timestamp'", row.id))
            })?;
            let start_utc_ns = parse_rfc3339_ns(&ts, "timestamp")?;

            let duration_ns = match &row.duration {
                Some(val) => parse_kusto_duration_ns(val, "duration")?,
                None => {
                    return Err(ContractError::Validation(format!(
                        "Kusto row '{}' is missing 'duration'",
                        row.id
                    )));
                }
            };
            let end_utc_ns = checked_end_ns(start_utc_ns, duration_ns)?;

            let attributes = match &row.custom_dimensions {
                Some(serde_json::Value::Object(map)) => {
                    json_object_to_attributes(map, &policy.limits, "kusto.customDimensions")?
                }
                Some(serde_json::Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    return Err(ContractError::Validation(
                        "Kusto 'customDimensions' field must be a JSON object".to_owned(),
                    ));
                }
            };

            let status = match row.success {
                Some(KustoSuccessFlag::Bool(true)) => NodeStatus::Ok,
                Some(KustoSuccessFlag::Bool(false)) => NodeStatus::Error,
                Some(KustoSuccessFlag::Text(ref s)) if s.eq_ignore_ascii_case("true") => {
                    NodeStatus::Ok
                }
                Some(KustoSuccessFlag::Text(ref s)) if s.eq_ignore_ascii_case("false") => {
                    NodeStatus::Error
                }
                _ => NodeStatus::Unset,
            };

            let kind = if is_root_parent(row.operation_parent_id.as_deref()) {
                "server".to_owned()
            } else {
                "client".to_owned()
            };

            raw_spans.push(RawAdapterSpan {
                trace_id: row.operation_id,
                span_id: row.id,
                parent_span_id: row.operation_parent_id,
                name: row.name,
                service: row.cloud_role_name.unwrap_or_default(),
                kind,
                instrumentation_scope: Some("adapter.kusto".to_owned()),
                start_utc_ns,
                end_utc_ns,
                host: row.cloud_role_instance,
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
enum KustoPayload {
    Array(Vec<KustoRow>),
    Wrapped { rows: Vec<KustoRow> },
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum KustoSuccessFlag {
    Bool(bool),
    Text(String),
}

#[derive(Debug, Deserialize)]
struct KustoRow {
    #[serde(rename = "operation_Id", default)]
    operation_id: String,
    #[serde(default)]
    id: String,
    #[serde(rename = "operation_ParentId", default)]
    operation_parent_id: Option<String>,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    duration: Option<serde_json::Value>,
    #[serde(default)]
    name: String,
    #[serde(rename = "cloud_RoleName", default)]
    cloud_role_name: Option<String>,
    #[serde(rename = "cloud_RoleInstance", default)]
    cloud_role_instance: Option<String>,
    #[serde(default)]
    success: Option<KustoSuccessFlag>,
    #[serde(rename = "customDimensions", default)]
    custom_dimensions: Option<serde_json::Value>,
}
