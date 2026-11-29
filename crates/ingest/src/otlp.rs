//! OpenTelemetry OTLP/JSON wire-format structures (`ExportTraceServiceRequest`).

use serde::Deserialize;
use systemcircuit_contracts::{ContractError, NodeStatus};

/// Top-level OTLP/JSON `ExportTraceServiceRequest` payload.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportTraceServiceRequest {
    #[serde(default)]
    pub(crate) resource_spans: Vec<ResourceSpans>,
}

/// OTLP `ResourceSpans` grouping spans emitted by a single resource.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceSpans {
    #[serde(default)]
    pub(crate) resource: Option<OtlpResource>,
    #[serde(default)]
    pub(crate) scope_spans: Vec<ScopeSpans>,
}

/// OTLP `Resource` containing resource-level attributes.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtlpResource {
    #[serde(default)]
    pub(crate) attributes: Vec<KeyValue>,
}

/// OTLP `ScopeSpans` grouping spans emitted by a single instrumentation scope.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScopeSpans {
    #[serde(default)]
    pub(crate) scope: Option<InstrumentationScope>,
    #[serde(default)]
    pub(crate) spans: Vec<OtlpSpan>,
}

/// OTLP `InstrumentationScope` metadata.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstrumentationScope {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
}

/// OTLP `Span` wire representation.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtlpSpan {
    #[serde(default)]
    pub(crate) trace_id: String,
    #[serde(default)]
    pub(crate) span_id: String,
    #[serde(default)]
    pub(crate) parent_span_id: Option<String>,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: Option<RawSpanKind>,
    #[serde(default)]
    pub(crate) start_time_unix_nano: Option<RawNanoTimestamp>,
    #[serde(default)]
    pub(crate) end_time_unix_nano: Option<RawNanoTimestamp>,
    #[serde(default)]
    pub(crate) attributes: Vec<KeyValue>,
    #[serde(default)]
    pub(crate) links: Vec<OtlpLink>,
    #[serde(default)]
    pub(crate) status: Option<OtlpStatus>,
}

/// OTLP `Span.Link` wire representation.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtlpLink {
    #[serde(default)]
    pub(crate) trace_id: String,
    #[serde(default)]
    pub(crate) span_id: String,
    #[serde(default)]
    pub(crate) attributes: Vec<KeyValue>,
}

/// OTLP `Status` wire representation.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtlpStatus {
    #[serde(default)]
    pub(crate) code: Option<RawStatusCode>,
}

/// OTLP `KeyValue` attribute pair.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyValue {
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) value: Option<AnyValue>,
}

/// OTLP `AnyValue` supporting scalar string, integer, double, and boolean representations.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct AnyValue {
    #[serde(rename = "stringValue", default)]
    pub(crate) string: Option<String>,
    #[serde(rename = "intValue", default)]
    pub(crate) int: Option<RawIntValue>,
    #[serde(rename = "doubleValue", default)]
    pub(crate) double: Option<f64>,
    #[serde(rename = "boolValue", default)]
    pub(crate) boolean: Option<bool>,
}

impl AnyValue {
    /// Converts a supported scalar `AnyValue` into its canonical string representation.
    pub(crate) fn as_string(&self) -> Result<Option<String>, ContractError> {
        if let Some(s) = &self.string {
            return Ok(Some(s.clone()));
        }
        if let Some(i) = &self.int {
            return Ok(Some(i.to_canonical_string()?));
        }
        if let Some(d) = self.double {
            if !d.is_finite() {
                return Err(ContractError::Validation(
                    "non-finite doubleValue in OTLP attribute".to_owned(),
                ));
            }
            return Ok(Some(d.to_string()));
        }
        if let Some(b) = self.boolean {
            return Ok(Some(b.to_string()));
        }
        Ok(None)
    }
}

/// OTLP `intValue` may be encoded as a JSON integer or decimal string (proto3 int64 JSON mapping).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum RawIntValue {
    Signed(i64),
    Unsigned(u64),
    Text(String),
}

impl RawIntValue {
    fn to_canonical_string(&self) -> Result<String, ContractError> {
        match self {
            Self::Signed(v) => Ok(v.to_string()),
            Self::Unsigned(v) => Ok(v.to_string()),
            Self::Text(s) => {
                let trimmed = s.trim();
                if trimmed.parse::<i64>().is_ok() || trimmed.parse::<u64>().is_ok() {
                    Ok(trimmed.to_owned())
                } else {
                    Err(ContractError::Validation(format!(
                        "invalid intValue '{s}' in OTLP attribute"
                    )))
                }
            }
        }
    }
}

/// OTLP Unix nanosecond timestamp encoded as a JSON integer or decimal string.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum RawNanoTimestamp {
    Signed(i64),
    Unsigned(u64),
    Text(String),
}

impl RawNanoTimestamp {
    /// Parses the raw timestamp into a signed `i64` UTC nanosecond value.
    pub(crate) fn to_i64(&self, field: &str) -> Result<i64, ContractError> {
        match self {
            Self::Signed(v) => Ok(*v),
            Self::Unsigned(v) => i64::try_from(*v).map_err(|_| {
                ContractError::ArithmeticOverflow(format!("{field} timestamp {v} exceeds i64::MAX"))
            }),
            Self::Text(s) => {
                let trimmed = s.trim();
                if let Ok(parsed) = trimmed.parse::<i64>() {
                    Ok(parsed)
                } else if trimmed.parse::<u64>().is_ok() {
                    Err(ContractError::ArithmeticOverflow(format!(
                        "{field} timestamp '{trimmed}' exceeds i64::MAX"
                    )))
                } else {
                    Err(ContractError::Validation(format!(
                        "invalid {field} timestamp '{s}'"
                    )))
                }
            }
        }
    }
}

/// OTLP `Span.SpanKind` encoded as integer (`0..=5`) or enum string (`SPAN_KIND_*`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum RawSpanKind {
    Code(u64),
    Name(String),
}

impl RawSpanKind {
    /// Converts OTLP span kind into a normalized lowercase kind string.
    pub(crate) fn as_normalized(&self) -> Result<&'static str, ContractError> {
        match self {
            Self::Code(0) => Ok("unspecified"),
            Self::Code(1) => Ok("internal"),
            Self::Code(2) => Ok("server"),
            Self::Code(3) => Ok("client"),
            Self::Code(4) => Ok("producer"),
            Self::Code(5) => Ok("consumer"),
            Self::Code(other) => Err(ContractError::Validation(format!(
                "invalid OTLP span kind code: {other}"
            ))),
            Self::Name(name) => match name.as_str() {
                "SPAN_KIND_UNSPECIFIED" => Ok("unspecified"),
                "SPAN_KIND_INTERNAL" => Ok("internal"),
                "SPAN_KIND_SERVER" => Ok("server"),
                "SPAN_KIND_CLIENT" => Ok("client"),
                "SPAN_KIND_PRODUCER" => Ok("producer"),
                "SPAN_KIND_CONSUMER" => Ok("consumer"),
                _ => Err(ContractError::Validation(format!(
                    "invalid OTLP span kind name: '{name}'"
                ))),
            },
        }
    }
}

/// OTLP `Status.StatusCode` encoded as integer (`0..=2`) or enum string (`STATUS_CODE_*`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum RawStatusCode {
    Code(u64),
    Name(String),
}

impl RawStatusCode {
    /// Converts OTLP status code into a contract [`NodeStatus`].
    pub(crate) fn to_node_status(&self) -> Result<NodeStatus, ContractError> {
        match self {
            Self::Code(0) => Ok(NodeStatus::Unset),
            Self::Code(1) => Ok(NodeStatus::Ok),
            Self::Code(2) => Ok(NodeStatus::Error),
            Self::Code(other) => Err(ContractError::Validation(format!(
                "invalid OTLP status code: {other}"
            ))),
            Self::Name(name) => match name.as_str() {
                "STATUS_CODE_UNSET" => Ok(NodeStatus::Unset),
                "STATUS_CODE_OK" => Ok(NodeStatus::Ok),
                "STATUS_CODE_ERROR" => Ok(NodeStatus::Error),
                _ => Err(ContractError::Validation(format!(
                    "invalid OTLP status code name: '{name}'"
                ))),
            },
        }
    }
}
