//! Error types for SystemCircuit contracts.

use thiserror::Error;

/// Error returned by SystemCircuit contract validation and core interfaces.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// Requested operation is not yet implemented or unsupported in the current model.
    #[error("unsupported operation: {0}")]
    Unsupported(String),
    /// Validation error on input data or graph invariants.
    #[error("validation error: {0}")]
    Validation(String),
    /// Integer arithmetic overflow or underflow.
    #[error("arithmetic overflow: {0}")]
    ArithmeticOverflow(String),
    /// Security or resource limit exceeded.
    #[error("limit exceeded: {0}")]
    LimitExceeded(String),
    /// Canonical JSON serialization or deserialization failure.
    #[error("serialization error: {0}")]
    Serialization(String),
    /// Action denied by security or governance policy.
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    /// A stored artifact no longer matches the SHA-256 digest recorded in its run manifest.
    #[error("integrity check failed: {0}")]
    Integrity(String),
}
