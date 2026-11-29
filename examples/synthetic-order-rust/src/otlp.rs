//! Standard OTLP/JSON (`ExportTraceServiceRequest`) span capture layer for `tracing`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::Subscriber;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Standard OTLP/JSON `ExportTraceServiceRequest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpExportTraceServiceRequest {
    /// Resource-grouped span batches.
    pub resource_spans: Vec<OtlpResourceSpans>,
}

/// Standard OTLP/JSON `ResourceSpans`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpResourceSpans {
    /// Resource metadata describing the emitting service and SDK.
    pub resource: OtlpResource,
    /// Instrumentation-scope-grouped span batches.
    pub scope_spans: Vec<OtlpScopeSpans>,
}

/// Standard OTLP/JSON `Resource`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpResource {
    /// Resource attributes (e.g., `service.name`, `telemetry.sdk.language`).
    pub attributes: Vec<OtlpKeyValue>,
}

/// Standard OTLP/JSON `ScopeSpans`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpScopeSpans {
    /// Instrumentation scope descriptor.
    pub scope: OtlpInstrumentationScope,
    /// Captured spans in this scope.
    pub spans: Vec<OtlpSpan>,
}

/// Standard OTLP/JSON `InstrumentationScope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpInstrumentationScope {
    /// Scope name.
    pub name: String,
    /// Scope version.
    pub version: String,
}

/// Standard OTLP/JSON `Span`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpSpan {
    /// 16-byte lowercase hex trace identifier (32 hex chars).
    pub trace_id: String,
    /// 8-byte lowercase hex span identifier (16 hex chars).
    pub span_id: String,
    /// 8-byte lowercase hex parent span identifier, or empty string for root spans.
    pub parent_span_id: String,
    /// Span operation name.
    pub name: String,
    /// OTLP `SpanKind` integer (1=INTERNAL, 2=SERVER, 3=CLIENT, 4=PRODUCER, 5=CONSUMER).
    pub kind: i32,
    /// Start timestamp as UTC nanoseconds since Unix epoch (decimal string).
    pub start_time_unix_nano: String,
    /// End timestamp as UTC nanoseconds since Unix epoch (decimal string).
    pub end_time_unix_nano: String,
    /// Span attributes.
    pub attributes: Vec<OtlpKeyValue>,
    /// Span status.
    pub status: OtlpStatus,
}

/// Standard OTLP/JSON `KeyValue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpKeyValue {
    /// Attribute key.
    pub key: String,
    /// Typed attribute value.
    pub value: OtlpAnyValue,
}

impl OtlpKeyValue {
    /// Creates a string attribute.
    pub fn string(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: OtlpAnyValue {
                string_value: Some(value.into()),
                int_value: None,
                bool_value: None,
                double_value: None,
            },
        }
    }

    /// Creates an integer attribute (serialized as decimal string per OTLP/JSON spec).
    pub fn int(key: impl Into<String>, value: i64) -> Self {
        Self {
            key: key.into(),
            value: OtlpAnyValue {
                string_value: None,
                int_value: Some(value.to_string()),
                bool_value: None,
                double_value: None,
            },
        }
    }

    /// Creates a boolean attribute.
    pub fn bool(key: impl Into<String>, value: bool) -> Self {
        Self {
            key: key.into(),
            value: OtlpAnyValue {
                string_value: None,
                int_value: None,
                bool_value: Some(value),
                double_value: None,
            },
        }
    }

    /// Creates a floating-point attribute.
    pub fn double(key: impl Into<String>, value: f64) -> Self {
        Self {
            key: key.into(),
            value: OtlpAnyValue {
                string_value: None,
                int_value: None,
                bool_value: None,
                double_value: Some(value),
            },
        }
    }
}

/// Standard OTLP/JSON `AnyValue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpAnyValue {
    /// String value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string_value: Option<String>,
    /// 64-bit integer value serialized as decimal string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub int_value: Option<String>,
    /// Boolean value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bool_value: Option<bool>,
    /// Floating-point value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub double_value: Option<f64>,
}

/// Standard OTLP/JSON `Status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtlpStatus {
    /// OTLP `StatusCode` integer (0=UNSET, 1=OK, 2=ERROR).
    pub code: i32,
    /// Optional status message when error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A `tracing_subscriber::Layer` that captures real `tracing` spans into standard OTLP/JSON.
#[derive(Debug, Clone)]
pub struct OtlpJsonSpanLayer {
    service_name: String,
    scope_name: String,
    scope_version: String,
    output_file: Option<PathBuf>,
    spans: Arc<Mutex<Vec<OtlpSpan>>>,
}

impl OtlpJsonSpanLayer {
    /// Creates a new OTLP/JSON span capture layer for the given `service.name`.
    pub fn new(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
            scope_name: "synthetic_order_rust".to_owned(),
            scope_version: env!("CARGO_PKG_VERSION").to_owned(),
            output_file: None,
            spans: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Configures an output file path to flush captured OTLP/JSON whenever a root span completes.
    #[must_use]
    pub fn with_output_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.output_file = Some(path.into());
        self
    }

    /// Returns the number of completed spans captured so far.
    pub fn captured_span_count(&self) -> usize {
        self.spans.lock().map_or(0, |guard| guard.len())
    }

    /// Builds a standard OTLP `ExportTraceServiceRequest` from all captured spans.
    pub fn build_request(&self) -> OtlpExportTraceServiceRequest {
        let mut spans = self
            .spans
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();

        spans.sort_by(|a, b| {
            let a_start = a.start_time_unix_nano.parse::<u64>().unwrap_or(0);
            let b_start = b.start_time_unix_nano.parse::<u64>().unwrap_or(0);
            a_start
                .cmp(&b_start)
                .then_with(|| a.span_id.cmp(&b.span_id))
        });

        OtlpExportTraceServiceRequest {
            resource_spans: vec![OtlpResourceSpans {
                resource: OtlpResource {
                    attributes: vec![
                        OtlpKeyValue::string("service.name", self.service_name.clone()),
                        OtlpKeyValue::string("telemetry.sdk.language", "rust"),
                        OtlpKeyValue::string("telemetry.sdk.name", "tracing"),
                    ],
                },
                scope_spans: vec![OtlpScopeSpans {
                    scope: OtlpInstrumentationScope {
                        name: self.scope_name.clone(),
                        version: self.scope_version.clone(),
                    },
                    spans,
                }],
            }],
        }
    }

    /// Serializes all captured spans into pretty-printed standard OTLP/JSON.
    ///
    /// # Errors
    /// Returns a `serde_json::Error` if serialization fails.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.build_request())
    }

    /// Writes the captured OTLP/JSON trace bundle to `path`, creating parent directories if needed.
    ///
    /// # Errors
    /// Returns an `std::io::Error` if directory creation, serialization, or file writing fails.
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = self
            .to_json_pretty()
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        std::fs::write(path, json)
    }
}

#[derive(Debug)]
struct SpanRecord {
    trace_id: String,
    span_id: String,
    parent_span_id: String,
    name: String,
    target: String,
    kind: i32,
    status_code: i32,
    status_message: Option<String>,
    start_unix_nano: u64,
    start_instant: Instant,
    attributes: Vec<OtlpKeyValue>,
    has_operation_id: bool,
}

impl SpanRecord {
    fn upsert_attribute(&mut self, kv: OtlpKeyValue) {
        if kv.key == systemcircuit_sdk::ATTR_OPERATION_ID {
            self.has_operation_id = true;
        }
        if let Some(existing) = self.attributes.iter_mut().find(|a| a.key == kv.key) {
            existing.value = kv.value;
        } else {
            self.attributes.push(kv);
        }
    }
}

struct SpanFieldVisitor<'a> {
    record: &'a mut SpanRecord,
}

impl Visit for SpanFieldVisitor<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        let name = field.name();
        match name {
            "otel.kind" => {
                self.record.kind = match value.to_ascii_lowercase().as_str() {
                    "server" => 2,
                    "client" => 3,
                    "producer" => 4,
                    "consumer" => 5,
                    "internal" => 1,
                    _ => 0,
                };
            }
            "otel.status_code" => {
                self.record.status_code = match value.to_ascii_uppercase().as_str() {
                    "OK" => 1,
                    "ERROR" => 2,
                    _ => 0,
                };
            }
            "otel.status_message" => {
                if !value.is_empty() {
                    self.record.status_message = Some(value.to_owned());
                }
            }
            _ => {
                self.record
                    .upsert_attribute(OtlpKeyValue::string(name, value));
            }
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record
            .upsert_attribute(OtlpKeyValue::int(field.name(), value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        let clamped = i64::try_from(value).unwrap_or(i64::MAX);
        self.record
            .upsert_attribute(OtlpKeyValue::int(field.name(), clamped));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record
            .upsert_attribute(OtlpKeyValue::bool(field.name(), value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.record
            .upsert_attribute(OtlpKeyValue::double(field.name(), value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        let trimmed = rendered.trim_matches('"');
        self.record_str(field, trimmed);
    }
}

impl<S> Layer<S> for OtlpJsonSpanLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };

        let start_unix_nano = current_unix_nano();
        let start_instant = Instant::now();

        let parent_ids = if attrs.is_contextual() {
            ctx.current_span()
                .id()
                .and_then(|parent_id| ctx.span(parent_id))
                .and_then(|parent| {
                    parent
                        .extensions()
                        .get::<SpanRecord>()
                        .map(|r| (r.trace_id.clone(), r.span_id.clone()))
                })
        } else if let Some(parent_id) = attrs.parent() {
            ctx.span(parent_id).and_then(|parent| {
                parent
                    .extensions()
                    .get::<SpanRecord>()
                    .map(|r| (r.trace_id.clone(), r.span_id.clone()))
            })
        } else {
            None
        };

        let (trace_id, parent_span_id) = match parent_ids {
            Some((parent_trace_id, parent_span_id)) => (parent_trace_id, parent_span_id),
            None => (generate_trace_id(start_unix_nano), String::new()),
        };

        let span_id = generate_span_id(start_unix_nano);
        let metadata = attrs.metadata();

        let mut record = SpanRecord {
            trace_id,
            span_id,
            parent_span_id,
            name: metadata.name().to_owned(),
            target: metadata.target().to_owned(),
            kind: 1,        // SPAN_KIND_INTERNAL by default
            status_code: 1, // SPAN_KIND_OK unless overridden with ERROR
            status_message: None,
            start_unix_nano,
            start_instant,
            attributes: Vec::new(),
            has_operation_id: false,
        };

        let mut visitor = SpanFieldVisitor {
            record: &mut record,
        };
        attrs.record(&mut visitor);

        span.extensions_mut().insert(record);
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut extensions = span.extensions_mut();
        if let Some(record) = extensions.get_mut::<SpanRecord>() {
            let mut visitor = SpanFieldVisitor { record };
            values.record(&mut visitor);
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else {
            return;
        };
        let Some(record) = span.extensions_mut().remove::<SpanRecord>() else {
            return;
        };

        if !record.has_operation_id && !record.target.starts_with("synthetic_order_rust") {
            return;
        }

        let elapsed_ns = u64::try_from(record.start_instant.elapsed().as_nanos()).unwrap_or(0);
        let end_unix_nano = record.start_unix_nano.saturating_add(elapsed_ns);

        let is_root = record.parent_span_id.is_empty();
        let otlp_span = OtlpSpan {
            trace_id: record.trace_id,
            span_id: record.span_id,
            parent_span_id: record.parent_span_id,
            name: record.name,
            kind: record.kind,
            start_time_unix_nano: record.start_unix_nano.to_string(),
            end_time_unix_nano: end_unix_nano.to_string(),
            attributes: record.attributes,
            status: OtlpStatus {
                code: record.status_code,
                message: record.status_message,
            },
        };

        if let Ok(mut guard) = self.spans.lock() {
            guard.push(otlp_span);
        }

        if is_root {
            if let Some(path) = &self.output_file {
                let _ = self.write_to_file(path);
            }
        }
    }
}

fn current_unix_nano() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    u64::try_from(nanos).unwrap_or(u64::MAX)
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn generate_span_id(seed_ns: u64) -> String {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut mixed = splitmix64(seed_ns ^ seq.wrapping_mul(0x517c_c1b7_2722_0a95));
    if mixed == 0 {
        mixed = 1;
    }
    format!("{mixed:016x}")
}

fn generate_trace_id(seed_ns: u64) -> String {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let hi = splitmix64(seed_ns.wrapping_add(seq));
    let mut lo = splitmix64(seed_ns ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    if hi == 0 && lo == 0 {
        lo = 1;
    }
    format!("{hi:016x}{lo:016x}")
}
