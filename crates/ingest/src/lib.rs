//! OpenTelemetry OTLP/JSON trace ingestion, validation, redaction, and deduplication.
//!
//! All telemetry and metadata are treated as untrusted input: strict resource limits are enforced
//! before and during parsing, sensitive and non-allowlisted attributes are stripped via
//! [`systemcircuit_contracts::sanitize_attributes`], timestamps use checked integer nanoseconds,
//! and outputs are deterministically sorted and deduplicated.

#![forbid(unsafe_code)]

pub mod normalize;
mod otlp;
pub mod policy;

pub use crate::normalize::{
    normalize, normalize_with_policy, NormalizedLink, NormalizedRun, NormalizedSpan,
    NormalizedTrace, WARNING_DUPLICATE_SPAN_ID,
};
pub use crate::policy::{
    IngestLimits, IngestPolicy, DEFAULT_MAX_ATTRIBUTES_PER_SPAN, DEFAULT_MAX_ATTR_VALUE_LEN,
    DEFAULT_MAX_LINKS_PER_SPAN, DEFAULT_MAX_PAYLOAD_BYTES, DEFAULT_MAX_SPANS_PER_TRACE,
    DEFAULT_MAX_TOTAL_SPANS, DEFAULT_MAX_TRACES,
};
