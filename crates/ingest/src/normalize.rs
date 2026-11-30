//! Deterministic OTLP/JSON normalization, validation, redaction, and deduplication.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    checked_duration_ns, sanitize_attributes, sha256_hex, ContractError, GraphWarning, NodeStatus,
};

use crate::gzip::maybe_gunzip;
use crate::otlp::{ExportTraceServiceRequest, InstrumentationScope, KeyValue, OtlpLink, OtlpSpan};
use crate::otlp_proto::decode_protobuf;
use crate::policy::{IngestLimits, IngestPolicy};

/// Warning code emitted when duplicate `(trace_id, span_id)` entries are deduplicated.
pub const WARNING_DUPLICATE_SPAN_ID: &str = "DUPLICATE_SPAN_ID";

/// Maximum accepted length for a telemetry trace or span identifier.
const MAX_ID_LEN: usize = 128;

/// Normalized OTLP span link with sanitized attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedLink {
    /// Linked trace identifier.
    pub trace_id: String,
    /// Linked span identifier.
    pub span_id: String,
    /// Sanitized allowlisted attributes on the link.
    pub attributes: BTreeMap<String, String>,
}

/// Normalized, sanitized, and validated span ready for execution graph construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedSpan {
    /// Trace identifier this span belongs to.
    pub trace_id: String,
    /// Unique span identifier within the trace.
    pub span_id: String,
    /// Optional parent span identifier (`None` for root spans).
    pub parent_span_id: Option<String>,
    /// Raw span operation name.
    pub name: String,
    /// Optional canonical operation identifier from `systemcircuit.operation.id`.
    pub canonical_operation_id: Option<String>,
    /// Logical service name from resource `service.name`.
    pub service: String,
    /// Normalized lowercase span kind (`"internal"`, `"server"`, `"client"`, `"producer"`, `"consumer"`, `"unspecified"`).
    pub kind: String,
    /// Optional instrumentation scope identifier (`name` or `name@version`).
    pub instrumentation_scope: Option<String>,
    /// Inclusive start timestamp in UTC nanoseconds.
    pub start_utc_ns: i64,
    /// Inclusive end timestamp in UTC nanoseconds.
    pub end_utc_ns: i64,
    /// Non-negative wall duration in nanoseconds (`end_utc_ns - start_utc_ns`).
    pub duration_ns: u64,
    /// Optional host identifier from `host.name` or `host.id`.
    pub host: Option<String>,
    /// Execution status derived from OTLP `status.code`.
    pub status: NodeStatus,
    /// Sanitized allowlisted attributes in deterministic key order.
    pub attributes: BTreeMap<String, String>,
    /// Deterministically sorted span links with sanitized attributes.
    pub links: Vec<NormalizedLink>,
    /// Number of duplicate occurrences collapsed into this canonical span.
    pub duplicate_count: usize,
}

/// Normalized, deduplicated, and deterministically sorted trace container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedTrace {
    /// Trace identifier.
    pub trace_id: String,
    /// Deduplicated spans sorted deterministically by `(start_utc_ns, span_id)`.
    pub spans: Vec<NormalizedSpan>,
    /// Non-fatal ingestion warnings for this trace.
    pub warnings: Vec<GraphWarning>,
    /// Sorted list of span IDs that had at least one duplicate collapsed.
    pub duplicate_span_ids: Vec<String>,
    /// Total count of span and link attributes stripped by allowlist/redaction policy.
    pub dropped_attribute_count: usize,
}

/// Normalized OTLP ingestion run containing all validated traces and integrity metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedRun {
    /// Run identifier from [`IngestPolicy`].
    pub run_id: String,
    /// Source revision identifier from [`IngestPolicy`].
    pub source_revision: String,
    /// Workload identifier from [`IngestPolicy`].
    pub workload_id: String,
    /// SHA-256 hex digest of the raw input OTLP bundle bytes.
    pub input_sha256: String,
    /// Deterministically sorted traces (by `trace_id`).
    pub traces: Vec<NormalizedTrace>,
    /// Total raw spans seen in the bundle before deduplication.
    pub total_spans_seen: usize,
    /// Total canonical spans kept after deduplication.
    pub total_spans_kept: usize,
    /// Total duplicate span occurrences removed across all traces.
    pub total_duplicates_removed: usize,
    /// Aggregated non-fatal warnings across all traces.
    pub warnings: Vec<GraphWarning>,
}

/// Internal candidate span paired with its dropped attribute count before deduplication.
pub(crate) struct SpanCandidate {
    pub(crate) span: NormalizedSpan,
    pub(crate) dropped_attributes: usize,
}

/// Accumulator for a single trace during ingestion.
#[derive(Default)]
pub(crate) struct TraceBucket {
    pub(crate) candidates: Vec<SpanCandidate>,
}

/// Normalizes an offline OTLP/JSON bundle (raw or gzip-compressed) using [`IngestPolicy::default()`].
pub fn normalize(bundle_bytes: &[u8]) -> Result<NormalizedRun, ContractError> {
    normalize_with_policy(bundle_bytes, &IngestPolicy::default())
}

/// Normalizes an offline OTLP/JSON bundle (raw or gzip-compressed) under an explicit [`IngestPolicy`].
///
/// Enforces payload size, gzip decompression-ratio cap, trace count, span count, attribute
/// count/length, and link count limits; validates IDs and checked non-negative span durations;
/// strips sensitive and non-allowlisted attributes via
/// [`systemcircuit_contracts::sanitize_attributes`]; and deterministically deduplicates exact
/// `(trace_id, span_id)` collisions.
pub fn normalize_with_policy(
    bundle_bytes: &[u8],
    policy: &IngestPolicy,
) -> Result<NormalizedRun, ContractError> {
    check_raw_payload_limit(bundle_bytes, policy)?;
    let input_sha256 = sha256_hex(bundle_bytes);
    let decompressed = maybe_gunzip(
        bundle_bytes,
        policy.limits.max_payload_bytes,
        policy.limits.max_decompress_ratio,
    )?;
    let request: ExportTraceServiceRequest = serde_json::from_slice(&decompressed)
        .map_err(|err| ContractError::Serialization(format!("invalid OTLP JSON payload: {err}")))?;
    normalize_request(request, input_sha256, policy)
}

/// Normalizes a binary OTLP protobuf `ExportTraceServiceRequest` (raw or gzip-compressed) under
/// an explicit [`IngestPolicy`].
pub fn normalize_protobuf(
    bytes: &[u8],
    policy: &IngestPolicy,
) -> Result<NormalizedRun, ContractError> {
    check_raw_payload_limit(bytes, policy)?;
    let input_sha256 = sha256_hex(bytes);
    let decompressed = maybe_gunzip(
        bytes,
        policy.limits.max_payload_bytes,
        policy.limits.max_decompress_ratio,
    )?;
    let request = decode_protobuf(&decompressed)?;
    normalize_request(request, input_sha256, policy)
}

/// Normalizes an OTLP trace bundle by auto-detecting gzip compression and wire format
/// (`application/json` vs `application/x-protobuf`).
///
/// When `content_type` is `Some(...)`, the media type is inspected (case-insensitive, ignoring
/// parameters such as `; charset=utf-8`). When `content_type` is `None` or unrecognized, the
/// decompressed payload is sniffed: leading JSON object syntax (`{`) selects OTLP/JSON, otherwise
/// binary OTLP protobuf decoding is used.
pub fn normalize_auto(
    bytes: &[u8],
    content_type: Option<&str>,
    policy: &IngestPolicy,
) -> Result<NormalizedRun, ContractError> {
    check_raw_payload_limit(bytes, policy)?;
    let input_sha256 = sha256_hex(bytes);
    let decompressed = maybe_gunzip(
        bytes,
        policy.limits.max_payload_bytes,
        policy.limits.max_decompress_ratio,
    )?;

    let request = match detect_wire_format(content_type, &decompressed) {
        WireFormat::Json => serde_json::from_slice(&decompressed).map_err(|err| {
            ContractError::Serialization(format!("invalid OTLP JSON payload: {err}"))
        })?,
        WireFormat::Protobuf => decode_protobuf(&decompressed)?,
    };

    normalize_request(request, input_sha256, policy)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WireFormat {
    Json,
    Protobuf,
}

fn detect_wire_format(content_type: Option<&str>, decompressed: &[u8]) -> WireFormat {
    if let Some(ct) = content_type {
        let media_type = ct.split(';').next().unwrap_or(ct).trim();
        if media_type.eq_ignore_ascii_case("application/x-protobuf")
            || media_type.eq_ignore_ascii_case("application/protobuf")
            || media_type.to_ascii_lowercase().contains("protobuf")
        {
            return WireFormat::Protobuf;
        }
        if media_type.eq_ignore_ascii_case("application/json")
            || media_type.to_ascii_lowercase().contains("json")
        {
            return WireFormat::Json;
        }
    }

    if decompressed
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .copied()
        == Some(b'{')
    {
        WireFormat::Json
    } else {
        WireFormat::Protobuf
    }
}

pub(crate) fn check_raw_payload_limit(
    bytes: &[u8],
    policy: &IngestPolicy,
) -> Result<(), ContractError> {
    if bytes.len() > policy.limits.max_payload_bytes {
        return Err(ContractError::LimitExceeded(format!(
            "OTLP payload size {} bytes exceeds max_payload_bytes ({})",
            bytes.len(),
            policy.limits.max_payload_bytes
        )));
    }
    Ok(())
}

fn normalize_request(
    request: ExportTraceServiceRequest,
    input_sha256: String,
    policy: &IngestPolicy,
) -> Result<NormalizedRun, ContractError> {
    let allowlist = policy.allowlist_refs();
    let mut trace_buckets: BTreeMap<String, TraceBucket> = BTreeMap::new();
    let mut total_spans_seen: usize = 0;

    for resource_spans in request.resource_spans {
        let raw_resource_attrs = match resource_spans.resource {
            Some(resource) => extract_attributes(&resource.attributes, &policy.limits, "resource")?,
            None => BTreeMap::new(),
        };

        let service = raw_resource_attrs
            .get("service.name")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| "unknown-service".to_owned());

        let resource_host = raw_resource_attrs
            .get("host.name")
            .or_else(|| raw_resource_attrs.get("host.id"))
            .filter(|v| !v.is_empty())
            .cloned();

        let sanitized_resource_attrs = sanitize_attributes(&raw_resource_attrs, &allowlist);

        for scope_spans in resource_spans.scope_spans {
            let instrumentation_scope = scope_spans
                .scope
                .as_ref()
                .and_then(format_instrumentation_scope);

            for raw_span in scope_spans.spans {
                total_spans_seen = total_spans_seen.checked_add(1).ok_or_else(|| {
                    ContractError::ArithmeticOverflow("total_spans_seen overflow".to_owned())
                })?;

                if total_spans_seen > policy.limits.max_total_spans {
                    return Err(ContractError::LimitExceeded(format!(
                        "total spans ({total_spans_seen}) exceeds max_total_spans ({})",
                        policy.limits.max_total_spans
                    )));
                }

                let candidate = normalize_span(
                    raw_span,
                    &service,
                    resource_host.as_deref(),
                    instrumentation_scope.as_deref(),
                    &sanitized_resource_attrs,
                    &allowlist,
                    &policy.limits,
                )?;

                let trace_id = candidate.span.trace_id.clone();
                if !trace_buckets.contains_key(&trace_id)
                    && trace_buckets.len() >= policy.limits.max_traces
                {
                    return Err(ContractError::LimitExceeded(format!(
                        "trace count exceeds max_traces ({})",
                        policy.limits.max_traces
                    )));
                }

                let bucket = trace_buckets.entry(trace_id.clone()).or_default();
                if bucket.candidates.len() >= policy.limits.max_spans_per_trace {
                    return Err(ContractError::LimitExceeded(format!(
                        "trace '{trace_id}' span count exceeds max_spans_per_trace ({})",
                        policy.limits.max_spans_per_trace
                    )));
                }

                bucket.candidates.push(candidate);
            }
        }
    }

    let mut traces = Vec::with_capacity(trace_buckets.len());
    let mut total_spans_kept: usize = 0;
    let mut total_duplicates_removed: usize = 0;
    let mut run_warnings = Vec::new();

    for (trace_id, bucket) in trace_buckets {
        let (trace, duplicates_removed) = finalize_trace(trace_id, bucket);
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

/// Normalizes a single raw OTLP span into a [`SpanCandidate`].
fn normalize_span(
    raw_span: OtlpSpan,
    service: &str,
    resource_host: Option<&str>,
    instrumentation_scope: Option<&str>,
    sanitized_resource_attrs: &BTreeMap<String, String>,
    allowlist: &[&str],
    limits: &IngestLimits,
) -> Result<SpanCandidate, ContractError> {
    let trace_id = validate_required_id(&raw_span.trace_id, "traceId")?;
    let span_id = validate_required_id(&raw_span.span_id, "spanId")?;
    let parent_span_id = normalize_optional_parent_id(raw_span.parent_span_id.as_deref())?;

    let start_utc_ns = raw_span
        .start_time_unix_nano
        .ok_or_else(|| {
            ContractError::Validation(format!(
                "span '{span_id}' in trace '{trace_id}' is missing startTimeUnixNano"
            ))
        })?
        .to_i64("startTimeUnixNano")?;

    let end_utc_ns = raw_span
        .end_time_unix_nano
        .ok_or_else(|| {
            ContractError::Validation(format!(
                "span '{span_id}' in trace '{trace_id}' is missing endTimeUnixNano"
            ))
        })?
        .to_i64("endTimeUnixNano")?;

    let duration_ns = checked_duration_ns(start_utc_ns, end_utc_ns)?;

    let kind = match raw_span.kind {
        Some(raw_kind) => raw_kind.as_normalized()?.to_owned(),
        None => "unspecified".to_owned(),
    };

    let status = match raw_span.status.and_then(|s| s.code) {
        Some(code) => code.to_node_status()?,
        None => NodeStatus::Unset,
    };

    let raw_span_attrs = extract_attributes(&raw_span.attributes, limits, "span")?;
    let host = raw_span_attrs
        .get("host.name")
        .or_else(|| raw_span_attrs.get("host.id"))
        .filter(|v| !v.is_empty())
        .cloned()
        .or_else(|| resource_host.map(str::to_owned));

    let sanitized_span_attrs = sanitize_attributes(&raw_span_attrs, allowlist);
    let mut dropped_attributes = raw_span_attrs
        .len()
        .saturating_sub(sanitized_span_attrs.len());

    let mut attributes = sanitized_resource_attrs.clone();
    for (k, v) in sanitized_span_attrs {
        attributes.insert(k, v);
    }

    let canonical_operation_id = attributes
        .get("systemcircuit.operation.id")
        .filter(|v| !v.is_empty())
        .cloned();

    let (links, link_dropped) = normalize_links(raw_span.links, allowlist, limits)?;
    dropped_attributes = dropped_attributes.saturating_add(link_dropped);

    Ok(SpanCandidate {
        span: NormalizedSpan {
            trace_id,
            span_id,
            parent_span_id,
            name: raw_span.name,
            canonical_operation_id,
            service: service.to_owned(),
            kind,
            instrumentation_scope: instrumentation_scope.map(str::to_owned),
            start_utc_ns,
            end_utc_ns,
            duration_ns,
            host,
            status,
            attributes,
            links,
            duplicate_count: 0,
        },
        dropped_attributes,
    })
}

/// Validates and sanitizes span links, sorting them deterministically.
fn normalize_links(
    raw_links: Vec<OtlpLink>,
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
        let trace_id = validate_required_id(&raw_link.trace_id, "link.traceId")?;
        let span_id = validate_required_id(&raw_link.span_id, "link.spanId")?;
        let raw_attrs = extract_attributes(&raw_link.attributes, limits, "link")?;
        let sanitized = sanitize_attributes(&raw_attrs, allowlist);
        dropped_total =
            dropped_total.saturating_add(raw_attrs.len().saturating_sub(sanitized.len()));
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

/// Deduplicates, sorts, and builds warnings for a single trace bucket.
pub(crate) fn finalize_trace(
    trace_id: String,
    mut bucket: TraceBucket,
) -> (NormalizedTrace, usize) {
    // Sort candidates by a complete canonical key before deduplication so the kept
    // canonical occurrence is independent of input order.
    bucket
        .candidates
        .sort_by(|a, b| canonical_span_key(&a.span).cmp(&canonical_span_key(&b.span)));

    let mut spans: Vec<NormalizedSpan> = Vec::with_capacity(bucket.candidates.len());
    let mut duplicate_span_ids_set: BTreeSet<String> = BTreeSet::new();
    let mut dropped_attribute_count: usize = 0;
    let mut duplicates_removed: usize = 0;

    for candidate in bucket.candidates {
        if let Some(last) = spans.last_mut() {
            if last.span_id == candidate.span.span_id {
                last.duplicate_count += 1;
                duplicates_removed += 1;
                duplicate_span_ids_set.insert(last.span_id.clone());
                continue;
            }
        }
        dropped_attribute_count =
            dropped_attribute_count.saturating_add(candidate.dropped_attributes);
        spans.push(candidate.span);
    }

    let mut warnings = Vec::new();
    for span in &spans {
        if span.duplicate_count > 0 {
            warnings.push(GraphWarning {
                code: WARNING_DUPLICATE_SPAN_ID.to_owned(),
                message: format!(
                    "duplicate span_id '{}' occurred {} extra time(s) in trace '{}'; kept first canonical occurrence",
                    span.span_id, span.duplicate_count, trace_id
                ),
                node_ids: vec![span.span_id.clone()],
            });
        }
    }

    // Final deterministic trace ordering: (start_utc_ns, span_id).
    spans.sort_by(|a, b| (a.start_utc_ns, &a.span_id).cmp(&(b.start_utc_ns, &b.span_id)));
    sort_warnings(&mut warnings);

    let trace = NormalizedTrace {
        trace_id,
        spans,
        warnings,
        duplicate_span_ids: duplicate_span_ids_set.into_iter().collect(),
        dropped_attribute_count,
    };

    (trace, duplicates_removed)
}

/// Deterministic comparison key used to select the canonical occurrence when deduplicating spans.
fn canonical_span_key(
    span: &NormalizedSpan,
) -> (&str, i64, i64, &str, &str, &str, Option<&str>, NodeStatus) {
    (
        span.span_id.as_str(),
        span.start_utc_ns,
        span.end_utc_ns,
        span.name.as_str(),
        span.service.as_str(),
        span.kind.as_str(),
        span.parent_span_id.as_deref(),
        span.status,
    )
}

/// Extracts raw key-value attributes while enforcing attribute count and value length limits.
fn extract_attributes(
    raw_attrs: &[KeyValue],
    limits: &IngestLimits,
    context: &str,
) -> Result<BTreeMap<String, String>, ContractError> {
    if raw_attrs.len() > limits.max_attributes_per_span {
        return Err(ContractError::LimitExceeded(format!(
            "{context} attribute count ({}) exceeds max_attributes_per_span ({})",
            raw_attrs.len(),
            limits.max_attributes_per_span
        )));
    }

    let mut map = BTreeMap::new();
    for kv in raw_attrs {
        if kv.key.is_empty() {
            continue;
        }
        let Some(any_value) = &kv.value else {
            continue;
        };
        let Some(value) = any_value.as_string()? else {
            continue;
        };
        if value.len() > limits.max_attr_value_len {
            return Err(ContractError::LimitExceeded(format!(
                "{context} attribute '{}' value length ({} bytes) exceeds max_attr_value_len ({})",
                kv.key,
                value.len(),
                limits.max_attr_value_len
            )));
        }
        map.insert(kv.key.clone(), value);
    }

    Ok(map)
}

/// Validates a required OTLP trace or span identifier.
pub(crate) fn validate_required_id(raw: &str, field: &str) -> Result<String, ContractError> {
    if raw.is_empty() {
        return Err(ContractError::Validation(format!(
            "missing or empty {field}"
        )));
    }
    if raw.len() > MAX_ID_LEN {
        return Err(ContractError::Validation(format!(
            "{field} length ({}) exceeds maximum ({MAX_ID_LEN})",
            raw.len()
        )));
    }
    if raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(ContractError::Validation(format!(
            "{field} contains whitespace or control characters"
        )));
    }
    if raw.bytes().all(|b| b == b'0') {
        return Err(ContractError::Validation(format!(
            "{field} must not be all-zero"
        )));
    }
    Ok(raw.to_owned())
}

/// Normalizes an optional `parentSpanId`, treating empty or all-zero IDs as root (`None`).
pub(crate) fn normalize_optional_parent_id(
    raw: Option<&str>,
) -> Result<Option<String>, ContractError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    if value.is_empty() || value.bytes().all(|b| b == b'0') {
        return Ok(None);
    }
    validate_required_id(value, "parentSpanId").map(Some)
}

/// Formats an OTLP `InstrumentationScope` as `name` or `name@version`.
fn format_instrumentation_scope(scope: &InstrumentationScope) -> Option<String> {
    if scope.name.is_empty() {
        return None;
    }
    match scope.version.as_deref() {
        Some(version) if !version.is_empty() => Some(format!("{}@{version}", scope.name)),
        _ => Some(scope.name.clone()),
    }
}

/// Deterministically sorts warnings by `(code, node_ids, message)`.
pub(crate) fn sort_warnings(warnings: &mut [GraphWarning]) {
    warnings.sort_by(|a, b| {
        (&a.code, &a.node_ids, &a.message).cmp(&(&b.code, &b.node_ids, &b.message))
    });
}
