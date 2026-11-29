//! Ingestion resource limits and attribute sanitization policy.

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::DEFAULT_ATTRIBUTE_ALLOWLIST;

/// Default maximum OTLP bundle size in bytes (10 MiB).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 10 * 1024 * 1024;
/// Default maximum number of distinct traces per bundle.
pub const DEFAULT_MAX_TRACES: usize = 1_000;
/// Default maximum number of spans allowed per trace.
pub const DEFAULT_MAX_SPANS_PER_TRACE: usize = 10_000;
/// Default maximum total spans allowed across an entire bundle.
pub const DEFAULT_MAX_TOTAL_SPANS: usize = 50_000;
/// Default maximum number of attributes allowed on a single span, link, or resource.
pub const DEFAULT_MAX_ATTRIBUTES_PER_SPAN: usize = 64;
/// Default maximum byte length of an attribute value.
pub const DEFAULT_MAX_ATTR_VALUE_LEN: usize = 1024;
/// Default maximum number of links allowed on a single span.
pub const DEFAULT_MAX_LINKS_PER_SPAN: usize = 64;
/// Default maximum decompression ratio allowed for gzip-compressed OTLP payloads.
pub const DEFAULT_MAX_DECOMPRESS_RATIO: usize = 20;

/// Additional allowlisted OTLP attributes beyond [`DEFAULT_ATTRIBUTE_ALLOWLIST`].
const EXTRA_INGEST_ALLOWLIST: &[&str] = &[
    "service.name",
    "telemetry.sdk.language",
    "http.request.method",
    "http.response.status_code",
    "systemcircuit.operation.id",
    "systemcircuit.scenario.id",
    "systemcircuit.experiment.arm",
    "systemcircuit.edge.kind",
    "systemcircuit.clock.quality",
    "systemcircuit.sampling.policy",
];

/// Hard resource and cardinality bounds enforced on untrusted OTLP input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestLimits {
    /// Maximum raw payload size in bytes.
    pub max_payload_bytes: usize,
    /// Maximum distinct traces permitted in a single bundle.
    pub max_traces: usize,
    /// Maximum spans (including duplicates) permitted per trace.
    pub max_spans_per_trace: usize,
    /// Maximum total spans permitted across the bundle.
    pub max_total_spans: usize,
    /// Maximum attributes permitted on a single span, resource, or link.
    pub max_attributes_per_span: usize,
    /// Maximum byte length permitted for any single attribute value.
    pub max_attr_value_len: usize,
    /// Maximum links permitted on a single span.
    pub max_links_per_span: usize,
    /// Maximum allowed decompression ratio (`decompressed_bytes / compressed_bytes`) for gzip payloads.
    pub max_decompress_ratio: usize,
}

impl Default for IngestLimits {
    fn default() -> Self {
        Self {
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            max_traces: DEFAULT_MAX_TRACES,
            max_spans_per_trace: DEFAULT_MAX_SPANS_PER_TRACE,
            max_total_spans: DEFAULT_MAX_TOTAL_SPANS,
            max_attributes_per_span: DEFAULT_MAX_ATTRIBUTES_PER_SPAN,
            max_attr_value_len: DEFAULT_MAX_ATTR_VALUE_LEN,
            max_links_per_span: DEFAULT_MAX_LINKS_PER_SPAN,
            max_decompress_ratio: DEFAULT_MAX_DECOMPRESS_RATIO,
        }
    }
}

/// Configuration controlling OTLP ingestion bounds, redaction allowlist, and run metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestPolicy {
    /// Hard size, cardinality, and attribute bounds.
    pub limits: IngestLimits,
    /// Allowlisted attribute keys retained after sensitive-key redaction.
    pub attribute_allowlist: Vec<String>,
    /// Run identifier attached to the resulting `NormalizedRun`.
    pub run_id: String,
    /// Source revision identifier (e.g. Git commit SHA) attached to the run.
    pub source_revision: String,
    /// Workload identifier attached to the run.
    pub workload_id: String,
}

impl Default for IngestPolicy {
    fn default() -> Self {
        let mut attribute_allowlist = Vec::new();
        for key in DEFAULT_ATTRIBUTE_ALLOWLIST
            .iter()
            .chain(EXTRA_INGEST_ALLOWLIST.iter())
        {
            let owned = (*key).to_owned();
            if !attribute_allowlist.contains(&owned) {
                attribute_allowlist.push(owned);
            }
        }

        Self {
            limits: IngestLimits::default(),
            attribute_allowlist,
            run_id: "default-run".to_owned(),
            source_revision: "unknown".to_owned(),
            workload_id: "unknown".to_owned(),
        }
    }
}

impl IngestPolicy {
    /// Returns the attribute allowlist as borrowed string slices for `sanitize_attributes`.
    pub(crate) fn allowlist_refs(&self) -> Vec<&str> {
        self.attribute_allowlist
            .iter()
            .map(String::as_str)
            .collect()
    }
}
