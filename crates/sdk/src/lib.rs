//! Optional Rust canonical operation ID and outcome annotation helpers built on `tracing`.

#![forbid(unsafe_code)]

/// Canonical OpenTelemetry / `tracing` attribute key for business operation identity.
pub const ATTR_OPERATION_ID: &str = "systemcircuit.operation.id";
/// Canonical attribute key for scenario identifier.
pub const ATTR_SCENARIO_ID: &str = "systemcircuit.scenario.id";
/// Canonical attribute key for experiment arm.
pub const ATTR_EXPERIMENT_ARM: &str = "systemcircuit.experiment.arm";
