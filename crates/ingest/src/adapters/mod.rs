//! Pluggable telemetry adapter SPI (`TelemetryAdapter`), builtin vendor adapters, and `AdapterRegistry`.
//!
//! All vendor adapters normalize untrusted telemetry exports (raw or gzip-compressed) through
//! [`prepare_adapter_payload`] and [`finalize_adapter_spans`], enforcing the exact same
//! [`IngestLimits`], [`sanitize_attributes`] PII redaction, checked integer nanosecond arithmetic,
//! SHA-256 input hashing, and deterministic `DUPLICATE_SPAN_ID` deduplication as OTLP ingestion.

pub mod chronicle;
pub mod datadog;
pub mod elastic;
pub mod grafana;
pub mod kusto;
pub mod newrelic;
pub mod splunk;
mod time_parse;

use std::borrow::Cow;
use std::collections::BTreeMap;

use systemcircuit_contracts::{
    checked_duration_ns, sanitize_attributes, sha256_hex, ContractError, GraphWarning, NodeStatus,
};

use crate::gzip::maybe_gunzip;
use crate::normalize::{
    check_raw_payload_limit, finalize_trace, normalize_auto, normalize_optional_parent_id,
    sort_warnings, validate_required_id, NormalizedLink, NormalizedRun, NormalizedSpan,
    SpanCandidate, TraceBucket,
};
use crate::policy::{IngestLimits, IngestPolicy};

pub use self::chronicle::{ChronicleAdapter, WARNING_CHRONICLE_SECURITY_EVENT};
pub use self::datadog::DatadogAdapter;
pub use self::elastic::ElasticAdapter;
pub use self::grafana::GrafanaAdapter;
pub use self::kusto::KustoAdapter;
pub use self::newrelic::NewRelicAdapter;
pub use self::splunk::SplunkAdapter;

/// Pluggable SPI for normalizing a vendor or custom telemetry payload into a [`NormalizedRun`].
pub trait TelemetryAdapter: Send + Sync {
    /// Stable lowercase format identifier (e.g. `"datadog"`, `"elastic"`, `"chronicle"`).
    fn format_id(&self) -> &'static str;

    /// Human-readable display name for UI/CLI presentation.
    fn display_name(&self) -> &'static str;

    /// Validates, decompresses, redacts, and normalizes untrusted telemetry bytes under `policy`.
    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError>;
}

/// Builtin adapter wrapping OpenTelemetry OTLP (JSON or Protobuf, raw or gzip).
#[derive(Debug, Default, Clone, Copy)]
pub struct OtlpAdapter;

impl TelemetryAdapter for OtlpAdapter {
    fn format_id(&self) -> &'static str {
        "otlp"
    }

    fn display_name(&self) -> &'static str {
        "OpenTelemetry OTLP (JSON / Protobuf)"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        normalize_auto(bytes, None, policy)
    }
}

/// Registry of builtin and user-registered [`TelemetryAdapter`] implementations.
pub struct AdapterRegistry {
    adapters: BTreeMap<&'static str, Box<dyn TelemetryAdapter>>,
}

impl std::fmt::Debug for AdapterRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdapterRegistry")
            .field("formats", &self.list_formats())
            .finish()
    }
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::default_builtin()
    }
}

impl AdapterRegistry {
    /// Creates an empty adapter registry with no formats registered.
    #[must_use]
    pub fn new() -> Self {
        Self {
            adapters: BTreeMap::new(),
        }
    }

    /// Creates a registry pre-populated with OTLP and all 7 builtin vendor adapters:
    /// `chronicle`, `datadog`, `elastic`, `grafana`, `kusto`, `newrelic`, `otlp`, `splunk`.
    #[must_use]
    pub fn default_builtin() -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(OtlpAdapter));
        registry.register(Box::new(DatadogAdapter));
        registry.register(Box::new(ElasticAdapter));
        registry.register(Box::new(GrafanaAdapter));
        registry.register(Box::new(NewRelicAdapter));
        registry.register(Box::new(KustoAdapter));
        registry.register(Box::new(SplunkAdapter));
        registry.register(Box::new(ChronicleAdapter));
        registry
    }

    /// Registers (or replaces) a telemetry adapter keyed by its [`TelemetryAdapter::format_id`].
    pub fn register(&mut self, adapter: Box<dyn TelemetryAdapter>) {
        self.adapters.insert(adapter.format_id(), adapter);
    }

    /// Looks up a registered adapter by `format_id`.
    #[must_use]
    pub fn get(&self, format_id: &str) -> Option<&dyn TelemetryAdapter> {
        self.adapters.get(format_id).map(Box::as_ref)
    }

    /// Returns all registered format identifiers in deterministic sorted order.
    #[must_use]
    pub fn list_formats(&self) -> Vec<&'static str> {
        self.adapters.keys().copied().collect()
    }

    /// Normalizes `bytes` using the named `format_id` (or `"auto"` for automatic format sniffing).
    pub fn normalize_with_format(
        &self,
        format_id: &str,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let normalized_id = format_id.trim();
        if normalized_id.eq_ignore_ascii_case("auto") {
            return self.normalize_auto_detect(bytes, policy);
        }

        let adapter = self.adapters.get(normalized_id).ok_or_else(|| {
            ContractError::Validation(format!(
                "unsupported telemetry format '{format_id}'; available formats: {}",
                self.list_formats().join(", ")
            ))
        })?;
        adapter.normalize(bytes, policy)
    }

    fn normalize_auto_detect(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        check_raw_payload_limit(bytes, policy)?;
        let decompressed = maybe_gunzip(
            bytes,
            policy.limits.max_payload_bytes,
            policy.limits.max_decompress_ratio,
        )?;

        let first_non_ws = decompressed
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .copied();

        let detected = match first_non_ws {
            Some(b'{' | b'[') => {
                let value: serde_json::Value =
                    serde_json::from_slice(&decompressed).map_err(|err| {
                        ContractError::Serialization(format!(
                            "invalid JSON telemetry payload during auto-detection: {err}"
                        ))
                    })?;
                detect_json_format(&value)?
            }
            _ => "otlp",
        };

        let adapter = self.adapters.get(detected).ok_or_else(|| {
            ContractError::Validation(format!(
                "auto-detected format '{detected}' is not registered in AdapterRegistry"
            ))
        })?;
        adapter.normalize(bytes, policy)
    }
}

/// Sniffs a parsed JSON value to identify which builtin telemetry format it matches.
fn detect_json_format(value: &serde_json::Value) -> Result<&'static str, ContractError> {
    if let Some(obj) = value.as_object() {
        if obj.contains_key("resourceSpans") {
            return Ok("otlp");
        }
        if obj.get("hits").and_then(|h| h.get("hits")).is_some() {
            return Ok("elastic");
        }
        if obj.contains_key("rows") {
            return Ok("kusto");
        }
        if obj.contains_key("results") {
            return Ok("splunk");
        }
        if obj.contains_key("events") {
            return Ok("chronicle");
        }
        if let Some(spans) = obj.get("spans").and_then(serde_json::Value::as_array) {
            return Ok(detect_span_array_format(spans));
        }
    } else if let Some(arr) = value.as_array() {
        return Ok(detect_span_array_format(arr));
    }

    Err(ContractError::Validation(
        "unable to auto-detect telemetry format from JSON payload".to_owned(),
    ))
}

fn detect_span_array_format(items: &[serde_json::Value]) -> &'static str {
    let Some(first) = items.first().and_then(serde_json::Value::as_object) else {
        return "datadog";
    };

    if first.contains_key("operation_Id") || first.contains_key("cloud_RoleName") {
        "kusto"
    } else if first.contains_key("trace.id")
        || first.contains_key("duration.ms")
        || first.contains_key("service.name")
    {
        "newrelic"
    } else if first.contains_key("_time") || first.contains_key("operation") {
        "splunk"
    } else {
        "datadog"
    }
}

/// Unvalidated span link produced by an adapter prior to [`finalize_adapter_spans`].
#[derive(Debug, Clone)]
pub struct RawAdapterLink {
    /// Linked trace identifier.
    pub trace_id: String,
    /// Linked span identifier.
    pub span_id: String,
    /// Raw attributes (validated and sanitized by [`finalize_adapter_spans`]).
    pub attributes: BTreeMap<String, String>,
}

/// Unvalidated span produced by a vendor or custom adapter prior to [`finalize_adapter_spans`].
#[derive(Debug, Clone)]
pub struct RawAdapterSpan {
    /// Trace identifier.
    pub trace_id: String,
    /// Span identifier.
    pub span_id: String,
    /// Optional parent span identifier (`None`, `""`, or all-zero treated as root).
    pub parent_span_id: Option<String>,
    /// Span operation name.
    pub name: String,
    /// Logical service name (empty defaults to `"unknown-service"`).
    pub service: String,
    /// Lowercase span kind (empty defaults to `"unspecified"`).
    pub kind: String,
    /// Optional instrumentation scope identifier.
    pub instrumentation_scope: Option<String>,
    /// Start timestamp in UTC nanoseconds.
    pub start_utc_ns: i64,
    /// End timestamp in UTC nanoseconds.
    pub end_utc_ns: i64,
    /// Optional host identifier (falls back to `host.name` / `host.id` attribute).
    pub host: Option<String>,
    /// Execution status.
    pub status: NodeStatus,
    /// Raw attributes (enforced against limits and sanitized by [`finalize_adapter_spans`]).
    pub attributes: BTreeMap<String, String>,
    /// Raw span links (validated and sanitized by [`finalize_adapter_spans`]).
    pub links: Vec<RawAdapterLink>,
}

/// Validates raw payload byte size, computes SHA-256 of the raw input bytes, and performs bounded
/// streaming gzip decompression if the payload begins with gzip magic bytes.
pub fn prepare_adapter_payload<'a>(
    bytes: &'a [u8],
    policy: &IngestPolicy,
) -> Result<(String, Cow<'a, [u8]>), ContractError> {
    check_raw_payload_limit(bytes, policy)?;
    let input_sha256 = sha256_hex(bytes);
    let decompressed = maybe_gunzip(
        bytes,
        policy.limits.max_payload_bytes,
        policy.limits.max_decompress_ratio,
    )?;
    Ok((input_sha256, decompressed))
}

/// Finalizes raw adapter spans into a deterministic [`NormalizedRun`], enforcing the exact same
/// [`IngestLimits`], [`sanitize_attributes`] PII redaction, checked nanosecond arithmetic,
/// deterministic `DUPLICATE_SPAN_ID` deduplication, and SHA-256 integrity metadata as OTLP.
///
/// Any `extra_trace_warnings` (keyed by `trace_id`, e.g. `CHRONICLE_SECURITY_EVENT`) are merged
/// deterministically into both the corresponding [`crate::NormalizedTrace::warnings`] and
/// [`NormalizedRun::warnings`].
pub fn finalize_adapter_spans(
    raw_spans: Vec<RawAdapterSpan>,
    extra_trace_warnings: &BTreeMap<String, Vec<GraphWarning>>,
    input_sha256: String,
    policy: &IngestPolicy,
) -> Result<NormalizedRun, ContractError> {
    let allowlist = policy.allowlist_refs();
    let limits = &policy.limits;
    let mut trace_buckets: BTreeMap<String, TraceBucket> = BTreeMap::new();
    let mut total_spans_seen: usize = 0;

    for raw in raw_spans {
        total_spans_seen = total_spans_seen.checked_add(1).ok_or_else(|| {
            ContractError::ArithmeticOverflow("total_spans_seen overflow".to_owned())
        })?;
        if total_spans_seen > limits.max_total_spans {
            return Err(ContractError::LimitExceeded(format!(
                "total spans ({total_spans_seen}) exceeds max_total_spans ({})",
                limits.max_total_spans
            )));
        }

        let candidate = validate_and_sanitize_raw_span(raw, &allowlist, limits)?;
        let trace_id = candidate.span.trace_id.clone();

        if !trace_buckets.contains_key(&trace_id) && trace_buckets.len() >= limits.max_traces {
            return Err(ContractError::LimitExceeded(format!(
                "trace count exceeds max_traces ({})",
                limits.max_traces
            )));
        }

        let bucket = trace_buckets.entry(trace_id.clone()).or_default();
        if bucket.candidates.len() >= limits.max_spans_per_trace {
            return Err(ContractError::LimitExceeded(format!(
                "trace '{trace_id}' span count exceeds max_spans_per_trace ({})",
                limits.max_spans_per_trace
            )));
        }

        bucket.candidates.push(candidate);
    }

    let mut traces = Vec::with_capacity(trace_buckets.len());
    let mut total_spans_kept: usize = 0;
    let mut total_duplicates_removed: usize = 0;
    let mut run_warnings = Vec::new();

    for (trace_id, bucket) in trace_buckets {
        let (mut trace, duplicates_removed) = finalize_trace(trace_id.clone(), bucket);
        if let Some(extra) = extra_trace_warnings.get(&trace_id) {
            trace.warnings.extend(extra.iter().cloned());
            sort_warnings(&mut trace.warnings);
        }
        total_spans_kept += trace.spans.len();
        total_duplicates_removed += duplicates_removed;
        run_warnings.extend(trace.warnings.iter().cloned());
        traces.push(trace);
    }

    sort_warnings(&mut run_warnings);

    Ok(NormalizedRun {
        run_id: policy.run_id.clone(),
        source_revision: policy.source_revision.clone(),
        workload_id: policy.workload_id.clone(),
        input_sha256,
        traces,
        total_spans_seen,
        total_spans_kept,
        total_duplicates_removed,
        warnings: run_warnings,
    })
}

fn validate_and_sanitize_raw_span(
    raw: RawAdapterSpan,
    allowlist: &[&str],
    limits: &IngestLimits,
) -> Result<SpanCandidate, ContractError> {
    let trace_id = validate_required_id(&raw.trace_id, "trace_id")?;
    let span_id = validate_required_id(&raw.span_id, "span_id")?;
    let parent_span_id = normalize_optional_parent_id(raw.parent_span_id.as_deref())?;
    let duration_ns = checked_duration_ns(raw.start_utc_ns, raw.end_utc_ns)?;

    validate_raw_attr_bounds(&raw.attributes, limits, "span")?;

    let host = raw.host.filter(|h| !h.is_empty()).or_else(|| {
        raw.attributes
            .get("host.name")
            .or_else(|| raw.attributes.get("host.id"))
            .filter(|v| !v.is_empty())
            .cloned()
    });

    let sanitized_attrs = sanitize_attributes(&raw.attributes, allowlist);
    let mut dropped_attributes = raw.attributes.len().saturating_sub(sanitized_attrs.len());

    let canonical_operation_id = sanitized_attrs
        .get("systemcircuit.operation.id")
        .filter(|v| !v.is_empty())
        .cloned();

    let (links, link_dropped) = normalize_raw_links(raw.links, allowlist, limits)?;
    dropped_attributes = dropped_attributes.saturating_add(link_dropped);

    let service = if raw.service.trim().is_empty() {
        "unknown-service".to_owned()
    } else {
        raw.service
    };

    let kind = if raw.kind.trim().is_empty() {
        "unspecified".to_owned()
    } else {
        raw.kind.to_ascii_lowercase()
    };

    Ok(SpanCandidate {
        span: NormalizedSpan {
            trace_id,
            span_id,
            parent_span_id,
            name: raw.name,
            canonical_operation_id,
            service,
            kind,
            instrumentation_scope: raw.instrumentation_scope,
            start_utc_ns: raw.start_utc_ns,
            end_utc_ns: raw.end_utc_ns,
            duration_ns,
            host,
            status: raw.status,
            attributes: sanitized_attrs,
            links,
            duplicate_count: 0,
        },
        dropped_attributes,
    })
}

fn validate_raw_attr_bounds(
    attrs: &BTreeMap<String, String>,
    limits: &IngestLimits,
    context: &str,
) -> Result<(), ContractError> {
    if attrs.len() > limits.max_attributes_per_span {
        return Err(ContractError::LimitExceeded(format!(
            "{context} attribute count ({}) exceeds max_attributes_per_span ({})",
            attrs.len(),
            limits.max_attributes_per_span
        )));
    }
    for (key, value) in attrs {
        if value.len() > limits.max_attr_value_len {
            return Err(ContractError::LimitExceeded(format!(
                "{context} attribute '{key}' value length ({} bytes) exceeds max_attr_value_len ({})",
                value.len(),
                limits.max_attr_value_len
            )));
        }
    }
    Ok(())
}

fn normalize_raw_links(
    raw_links: Vec<RawAdapterLink>,
    allowlist: &[&str],
    limits: &IngestLimits,
) -> Result<(Vec<NormalizedLink>, usize), ContractError> {
    if raw_links.len() > limits.max_links_per_span {
        return Err(ContractError::LimitExceeded(format!(
            "span link count ({}) exceeds max_links_per_span ({})",
            raw_links.len(),
            limits.max_links_per_span
        )));
    }

    let mut links = Vec::with_capacity(raw_links.len());
    let mut dropped_total: usize = 0;

    for raw_link in raw_links {
        let trace_id = validate_required_id(&raw_link.trace_id, "link.trace_id")?;
        let span_id = validate_required_id(&raw_link.span_id, "link.span_id")?;
        validate_raw_attr_bounds(&raw_link.attributes, limits, "link")?;
        let sanitized = sanitize_attributes(&raw_link.attributes, allowlist);
        dropped_total =
            dropped_total.saturating_add(raw_link.attributes.len().saturating_sub(sanitized.len()));
        links.push(NormalizedLink {
            trace_id,
            span_id,
            attributes: sanitized,
        });
    }

    links.sort_by(|a, b| {
        (&a.trace_id, &a.span_id, &a.attributes).cmp(&(&b.trace_id, &b.span_id, &b.attributes))
    });

    Ok((links, dropped_total))
}
