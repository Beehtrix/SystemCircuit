//! Grafana Tempo OTLP/JSON adapter (`"grafana"`).
//!
//! Delegates cleanly to the existing bounded OTLP/JSON normalization pipeline (including raw size
//! enforcement, SHA-256 input hashing, bounded streaming gzip decompression, PII redaction, and
//! deterministic deduplication).

use systemcircuit_contracts::ContractError;

use crate::adapters::TelemetryAdapter;
use crate::normalize::{normalize_with_policy, NormalizedRun};
use crate::policy::IngestPolicy;

/// Builtin telemetry adapter for Grafana Tempo OTLP/JSON trace exports.
#[derive(Debug, Default, Clone, Copy)]
pub struct GrafanaAdapter;

impl TelemetryAdapter for GrafanaAdapter {
    fn format_id(&self) -> &'static str {
        "grafana"
    }

    fn display_name(&self) -> &'static str {
        "Grafana Tempo (OTLP/JSON)"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        normalize_with_policy(bytes, policy)
    }
}
