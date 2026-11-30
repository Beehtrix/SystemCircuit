//! OpenTelemetry OTLP (JSON and protobuf, raw or gzip-compressed) trace ingestion,
//! validation, redaction, and deduplication.
//!
//! All telemetry and metadata are treated as untrusted input: strict resource limits are enforced
//! before and during parsing (including bounded streaming gzip decompression with a compression-ratio
//! cap), sensitive and non-allowlisted attributes are stripped via
//! [`systemcircuit_contracts::sanitize_attributes`], timestamps use checked integer nanoseconds,
//! and outputs are deterministically sorted and deduplicated.

#![forbid(unsafe_code)]

pub mod adapters;
mod gzip;
pub mod normalize;
mod otlp;
pub mod otlp_proto;
pub mod policy;

pub use crate::adapters::{
    finalize_adapter_spans, prepare_adapter_payload, AdapterRegistry, ChronicleAdapter,
    DatadogAdapter, ElasticAdapter, GrafanaAdapter, KustoAdapter, NewRelicAdapter, OtlpAdapter,
    RawAdapterLink, RawAdapterSpan, SplunkAdapter, TelemetryAdapter,
    WARNING_CHRONICLE_SECURITY_EVENT,
};
pub use crate::normalize::{
    normalize, normalize_auto, normalize_protobuf, normalize_with_policy, NormalizedLink,
    NormalizedRun, NormalizedSpan, NormalizedTrace, WARNING_DUPLICATE_SPAN_ID,
};
pub use crate::policy::{
    IngestLimits, IngestPolicy, DEFAULT_MAX_ATTRIBUTES_PER_SPAN, DEFAULT_MAX_ATTR_VALUE_LEN,
    DEFAULT_MAX_DECOMPRESS_RATIO, DEFAULT_MAX_LINKS_PER_SPAN, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_MAX_SPANS_PER_TRACE, DEFAULT_MAX_TOTAL_SPANS, DEFAULT_MAX_TRACES,
};
