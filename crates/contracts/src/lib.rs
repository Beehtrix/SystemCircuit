//! Versioned v1 contracts for SystemCircuit.
//!
//! Provides deterministic, serialization-safe, `unsafe`-free domain contracts for execution graph
//! snapshots, evidence records, workload specifications, cross-version comparisons, fixed-DAG
//! counterfactual simulations, and deny-by-default experiment manifests.

#![forbid(unsafe_code)]

pub mod comparison;
pub mod error;
pub mod evidence;
pub mod experiment;
pub mod graph;
pub mod hash;
pub mod security;
pub mod simulation;
pub mod time;

use std::collections::BTreeMap;

use schemars::schema_for;

pub use crate::comparison::{
    ComparisonNodeStatus, ComparisonReport, LatencyDistributionNs, OperationComparison,
    OperationMapping,
};
pub use crate::error::ContractError;
pub use crate::evidence::{EvidenceRecord, Outcome, OutcomeSpec, WorkloadSpec};
pub use crate::experiment::{ExperimentLimits, ExperimentManifest};
pub use crate::graph::{
    ClockQuality, CompletenessStatus, ConfidenceClass, EdgeType, EvidenceClass, GraphEdge,
    GraphNode, GraphSnapshot, GraphWarning, NodeStatus, Warning,
};
pub use crate::hash::{canonical_json_bytes, sha256_hex, ArtifactHash, HASH_ALGORITHM_SHA256};
pub use crate::security::{
    is_sensitive_key, sanitize_attributes, BLOCKED_SENSITIVE_KEYS, DEFAULT_ATTRIBUTE_ALLOWLIST,
};
pub use crate::simulation::{NodeDurationOverride, SimulationRequest, SimulationResult};
pub use crate::time::{checked_add_ns, checked_duration_ns, checked_sub_ns};

/// Version identifier for all v1 SystemCircuit contract payloads.
pub const SCHEMA_VERSION_V1: &str = "1.0.0";

/// Generates the deterministic v1 JSON Schemas keyed by their checked-in filename under `schemas/`.
pub fn generate_v1_schemas() -> Result<BTreeMap<&'static str, serde_json::Value>, ContractError> {
    let mut schemas = BTreeMap::new();
    let entries: [(&'static str, schemars::schema::RootSchema); 4] = [
        ("graph-snapshot.v1.schema.json", schema_for!(GraphSnapshot)),
        (
            "comparison-report.v1.schema.json",
            schema_for!(ComparisonReport),
        ),
        (
            "experiment-manifest.v1.schema.json",
            schema_for!(ExperimentManifest),
        ),
        (
            "evidence-record.v1.schema.json",
            schema_for!(EvidenceRecord),
        ),
    ];

    for (name, root_schema) in entries {
        let value = serde_json::to_value(root_schema).map_err(|err| {
            ContractError::Serialization(format!("failed serializing schema {name}: {err}"))
        })?;
        schemas.insert(name, value);
    }

    Ok(schemas)
}

/// Formats a JSON Schema value as pretty, deterministic JSON with a trailing newline.
pub fn format_schema_pretty(schema: &serde_json::Value) -> Result<String, ContractError> {
    let mut formatted = serde_json::to_string_pretty(schema).map_err(|err| {
        ContractError::Serialization(format!("failed formatting schema JSON: {err}"))
    })?;
    formatted.push('\n');
    Ok(formatted)
}
