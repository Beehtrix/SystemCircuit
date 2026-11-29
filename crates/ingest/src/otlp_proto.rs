//! OpenTelemetry OTLP v1 binary protobuf wire-format structures (`ExportTraceServiceRequest`).
//!
//! Implements the standard OTLP v1 protobuf field layout using [`prost::Message`] and converts
//! decoded messages into the internal OTLP representation shared with the OTLP/JSON path.

use prost::Message;
use systemcircuit_contracts::ContractError;

use crate::otlp::{
    AnyValue as InternalAnyValue, ExportTraceServiceRequest as InternalExportTraceServiceRequest,
    InstrumentationScope as InternalInstrumentationScope, KeyValue as InternalKeyValue,
    OtlpLink as InternalOtlpLink, OtlpResource as InternalOtlpResource,
    OtlpSpan as InternalOtlpSpan, OtlpStatus as InternalOtlpStatus, RawIntValue, RawNanoTimestamp,
    RawSpanKind, RawStatusCode, ResourceSpans as InternalResourceSpans,
    ScopeSpans as InternalScopeSpans,
};

/// OTLP v1 `opentelemetry.proto.collector.trace.v1.ExportTraceServiceRequest`.
#[derive(Clone, PartialEq, Message)]
pub struct ExportTraceServiceRequest {
    /// Array of `ResourceSpans`.
    #[prost(message, repeated, tag = "1")]
    pub resource_spans: Vec<ResourceSpans>,
}

/// OTLP v1 `opentelemetry.proto.trace.v1.ResourceSpans`.
#[derive(Clone, PartialEq, Message)]
pub struct ResourceSpans {
    /// Resource describing the entity that produced these spans.
    #[prost(message, optional, tag = "1")]
    pub resource: Option<Resource>,
    /// Spans grouped by instrumentation scope.
    #[prost(message, repeated, tag = "2")]
    pub scope_spans: Vec<ScopeSpans>,
    /// Optional schema URL for this resource.
    #[prost(string, tag = "3")]
    pub schema_url: String,
}

/// OTLP v1 `opentelemetry.proto.resource.v1.Resource`.
#[derive(Clone, PartialEq, Message)]
pub struct Resource {
    /// Resource-level attributes.
    #[prost(message, repeated, tag = "1")]
    pub attributes: Vec<KeyValue>,
    /// Number of dropped attributes at the producer.
    #[prost(uint32, tag = "2")]
    pub dropped_attributes_count: u32,
}

/// OTLP v1 `opentelemetry.proto.trace.v1.ScopeSpans`.
#[derive(Clone, PartialEq, Message)]
pub struct ScopeSpans {
    /// Instrumentation scope metadata.
    #[prost(message, optional, tag = "1")]
    pub scope: Option<InstrumentationScope>,
    /// Spans produced under this scope.
    #[prost(message, repeated, tag = "2")]
    pub spans: Vec<Span>,
    /// Optional schema URL for this scope.
    #[prost(string, tag = "3")]
    pub schema_url: String,
}

/// OTLP v1 `opentelemetry.proto.common.v1.InstrumentationScope`.
#[derive(Clone, PartialEq, Message)]
pub struct InstrumentationScope {
    /// Instrumentation library name.
    #[prost(string, tag = "1")]
    pub name: String,
    /// Instrumentation library version.
    #[prost(string, tag = "2")]
    pub version: String,
    /// Scope-level attributes.
    #[prost(message, repeated, tag = "3")]
    pub attributes: Vec<KeyValue>,
    /// Number of dropped attributes at the producer.
    #[prost(uint32, tag = "4")]
    pub dropped_attributes_count: u32,
}

/// OTLP v1 `opentelemetry.proto.trace.v1.Span`.
#[derive(Clone, PartialEq, Message)]
pub struct Span {
    /// 16-byte trace identifier.
    #[prost(bytes = "vec", tag = "1")]
    pub trace_id: Vec<u8>,
    /// 8-byte span identifier.
    #[prost(bytes = "vec", tag = "2")]
    pub span_id: Vec<u8>,
    /// W3C trace state string.
    #[prost(string, tag = "3")]
    pub trace_state: String,
    /// Optional 8-byte parent span identifier (empty for root spans).
    #[prost(bytes = "vec", tag = "4")]
    pub parent_span_id: Vec<u8>,
    /// Span operation name.
    #[prost(string, tag = "5")]
    pub name: String,
    /// OTLP `SpanKind` enum value (`0..=5`).
    #[prost(int32, tag = "6")]
    pub kind: i32,
    /// Inclusive start timestamp in UTC nanoseconds since Unix epoch.
    #[prost(fixed64, tag = "7")]
    pub start_time_unix_nano: u64,
    /// Inclusive end timestamp in UTC nanoseconds since Unix epoch.
    #[prost(fixed64, tag = "8")]
    pub end_time_unix_nano: u64,
    /// Span attributes.
    #[prost(message, repeated, tag = "9")]
    pub attributes: Vec<KeyValue>,
    /// Number of dropped attributes at the producer.
    #[prost(uint32, tag = "10")]
    pub dropped_attributes_count: u32,
    /// Links to causally related spans.
    #[prost(message, repeated, tag = "13")]
    pub links: Vec<Link>,
    /// Optional span execution status.
    #[prost(message, optional, tag = "15")]
    pub status: Option<Status>,
}

/// OTLP v1 `opentelemetry.proto.trace.v1.Span.Link`.
#[derive(Clone, PartialEq, Message)]
pub struct Link {
    /// Linked 16-byte trace identifier.
    #[prost(bytes = "vec", tag = "1")]
    pub trace_id: Vec<u8>,
    /// Linked 8-byte span identifier.
    #[prost(bytes = "vec", tag = "2")]
    pub span_id: Vec<u8>,
    /// W3C trace state string.
    #[prost(string, tag = "3")]
    pub trace_state: String,
    /// Link attributes.
    #[prost(message, repeated, tag = "4")]
    pub attributes: Vec<KeyValue>,
}

/// OTLP v1 `opentelemetry.proto.trace.v1.Status`.
#[derive(Clone, PartialEq, Message)]
pub struct Status {
    /// Optional developer-facing status message.
    #[prost(string, tag = "2")]
    pub message: String,
    /// OTLP `StatusCode` enum value (`0..=2`).
    #[prost(int32, tag = "3")]
    pub code: i32,
}

/// OTLP v1 `opentelemetry.proto.common.v1.KeyValue`.
#[derive(Clone, PartialEq, Message)]
pub struct KeyValue {
    /// Attribute key.
    #[prost(string, tag = "1")]
    pub key: String,
    /// Attribute value.
    #[prost(message, optional, tag = "2")]
    pub value: Option<AnyValue>,
}

/// OTLP v1 `opentelemetry.proto.common.v1.AnyValue`.
#[derive(Clone, PartialEq, Message)]
pub struct AnyValue {
    /// Scalar attribute value variant.
    #[prost(oneof = "any_value::Value", tags = "1, 2, 3, 4")]
    pub value: Option<any_value::Value>,
}

/// Nested oneof module for [`AnyValue`].
pub mod any_value {
    /// Scalar value variants supported by OTLP `AnyValue`.
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Value {
        /// UTF-8 string value.
        #[prost(string, tag = "1")]
        StringValue(String),
        /// Boolean value.
        #[prost(bool, tag = "2")]
        BoolValue(bool),
        /// Signed 64-bit integer value.
        #[prost(int64, tag = "3")]
        IntValue(i64),
        /// IEEE 754 double-precision floating-point value.
        #[prost(double, tag = "4")]
        DoubleValue(f64),
    }
}

/// Decodes a binary OTLP protobuf `ExportTraceServiceRequest` into the internal representation.
pub(crate) fn decode_protobuf(
    bytes: &[u8],
) -> Result<InternalExportTraceServiceRequest, ContractError> {
    let proto_req = ExportTraceServiceRequest::decode(bytes).map_err(|err| {
        ContractError::Serialization(format!("invalid OTLP protobuf payload: {err}"))
    })?;
    convert_request(proto_req)
}

fn convert_request(
    req: ExportTraceServiceRequest,
) -> Result<InternalExportTraceServiceRequest, ContractError> {
    let mut resource_spans = Vec::with_capacity(req.resource_spans.len());
    for rs in req.resource_spans {
        resource_spans.push(convert_resource_spans(rs)?);
    }
    Ok(InternalExportTraceServiceRequest { resource_spans })
}

fn convert_resource_spans(rs: ResourceSpans) -> Result<InternalResourceSpans, ContractError> {
    let resource = rs.resource.map(|r| InternalOtlpResource {
        attributes: r.attributes.into_iter().map(convert_key_value).collect(),
    });
    let mut scope_spans = Vec::with_capacity(rs.scope_spans.len());
    for ss in rs.scope_spans {
        scope_spans.push(convert_scope_spans(ss)?);
    }
    Ok(InternalResourceSpans {
        resource,
        scope_spans,
    })
}

fn convert_scope_spans(ss: ScopeSpans) -> Result<InternalScopeSpans, ContractError> {
    let scope = ss.scope.map(|s| InternalInstrumentationScope {
        name: s.name,
        version: if s.version.is_empty() {
            None
        } else {
            Some(s.version)
        },
    });
    let mut spans = Vec::with_capacity(ss.spans.len());
    for span in ss.spans {
        spans.push(convert_span(span)?);
    }
    Ok(InternalScopeSpans { scope, spans })
}

fn convert_span(span: Span) -> Result<InternalOtlpSpan, ContractError> {
    let kind_code = u64::try_from(span.kind).map_err(|_| {
        ContractError::Validation(format!("invalid OTLP span kind code: {}", span.kind))
    })?;

    let status = match span.status {
        Some(s) => {
            let status_code = u64::try_from(s.code).map_err(|_| {
                ContractError::Validation(format!("invalid OTLP status code: {}", s.code))
            })?;
            Some(InternalOtlpStatus {
                code: Some(RawStatusCode::Code(status_code)),
            })
        }
        None => None,
    };

    let parent_span_id = if span.parent_span_id.is_empty() {
        None
    } else {
        Some(hex::encode(&span.parent_span_id))
    };

    Ok(InternalOtlpSpan {
        trace_id: hex::encode(&span.trace_id),
        span_id: hex::encode(&span.span_id),
        parent_span_id,
        name: span.name,
        kind: Some(RawSpanKind::Code(kind_code)),
        start_time_unix_nano: Some(RawNanoTimestamp::Unsigned(span.start_time_unix_nano)),
        end_time_unix_nano: Some(RawNanoTimestamp::Unsigned(span.end_time_unix_nano)),
        attributes: span.attributes.into_iter().map(convert_key_value).collect(),
        links: span.links.into_iter().map(convert_link).collect(),
        status,
    })
}

fn convert_link(link: Link) -> InternalOtlpLink {
    InternalOtlpLink {
        trace_id: hex::encode(&link.trace_id),
        span_id: hex::encode(&link.span_id),
        attributes: link.attributes.into_iter().map(convert_key_value).collect(),
    }
}

fn convert_key_value(kv: KeyValue) -> InternalKeyValue {
    InternalKeyValue {
        key: kv.key,
        value: kv.value.map(convert_any_value),
    }
}

fn convert_any_value(val: AnyValue) -> InternalAnyValue {
    match val.value {
        Some(any_value::Value::StringValue(s)) => InternalAnyValue {
            string: Some(s),
            ..InternalAnyValue::default()
        },
        Some(any_value::Value::BoolValue(b)) => InternalAnyValue {
            boolean: Some(b),
            ..InternalAnyValue::default()
        },
        Some(any_value::Value::IntValue(i)) => InternalAnyValue {
            int: Some(RawIntValue::Signed(i)),
            ..InternalAnyValue::default()
        },
        Some(any_value::Value::DoubleValue(d)) => InternalAnyValue {
            double: Some(d),
            ..InternalAnyValue::default()
        },
        None => InternalAnyValue::default(),
    }
}
