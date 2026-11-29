//! OTLP trace ingestion and normalization (implemented in M1 / B06).

#![forbid(unsafe_code)]

use systemcircuit_contracts::ContractError;

/// Placeholder normalized run container for M0 interface compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedRun {
    pub run_id: String,
    pub trace_count: usize,
}

/// Normalize an offline OTLP bundle into a validated `NormalizedRun` (M1 implementation).
pub fn normalize(_bundle_bytes: &[u8]) -> Result<NormalizedRun, ContractError> {
    Err(ContractError::Unsupported(
        "OTLP normalization is scheduled for M1 (B06)".to_string(),
    ))
}
