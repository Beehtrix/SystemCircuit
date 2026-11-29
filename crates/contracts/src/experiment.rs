//! Controlled experiment manifest contracts with deny-by-default governance.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ContractError, EvidenceClass};

/// Resource, duration, and safety bounds enforced on an experiment run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExperimentLimits {
    /// Maximum wall-clock execution time in seconds before automatic abort.
    pub max_duration_secs: u64,
    /// Optional CPU cap in millicores.
    pub max_cpu_millicores: Option<u32>,
    /// Optional memory cap in bytes.
    pub max_memory_bytes: Option<u64>,
    /// Maximum permitted error rate in basis points (`0..=10_000`) before automatic abort.
    pub max_error_rate_bps: u32,
    /// Whether external writes are permitted (defaults to `false`; read-only by default).
    #[serde(default)]
    pub allow_external_writes: bool,
}

/// Governance manifest for a controlled optimization or validation experiment.
///
/// SystemCircuit is read-only and denies experiment execution by default: `approved` defaults to
/// `false` and must be explicitly authorized alongside environment, limits, expiration, owner,
/// and rollback plan checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExperimentManifest {
    /// Contract schema version (e.g. `"1.0.0"`).
    pub schema_version: String,
    /// Unique experiment identifier.
    pub experiment_id: String,
    /// Explicit approval flag; defaults to `false` (denied by default).
    #[serde(default)]
    pub approved: bool,
    /// Target service, binary, or branch subject to the experiment.
    pub target: String,
    /// Concrete bounded action to execute (e.g. `"ab_benchmark_compare"`).
    pub action: String,
    /// Resource, time, and abort thresholds.
    pub limits: ExperimentLimits,
    /// UTC expiration timestamp in RFC 3339 format (e.g. `"2026-12-01T00:00:00Z"`).
    pub expires_at_utc: String,
    /// Documented rollback procedure executed on abort or regression.
    pub rollback_plan: String,
    /// Accountable owner approving and supervising the experiment.
    pub owner: String,
    /// Target environment (e.g. `"local-sandbox"`, `"staging-isolated"`). Production is denied by default.
    pub environment: String,
    /// Falsifiable hypothesis and expected effect size being tested.
    pub hypothesis: String,
    /// Epistemic provenance of the manifest/experiment.
    pub provenance: EvidenceClass,
    /// Map of input/output artifact names to SHA-256 hex digests in deterministic key order.
    pub artifact_hashes: BTreeMap<String, String>,
}

impl ExperimentManifest {
    /// Enforces deny-by-default governance rules before executing an experiment.
    pub fn validate_for_execution(
        &self,
        allowed_environments: &[&str],
    ) -> Result<(), ContractError> {
        if !self.approved {
            return Err(ContractError::PermissionDenied(
                "experiment manifest is not approved (approved=false)".to_owned(),
            ));
        }
        if self.environment.eq_ignore_ascii_case("production")
            || self.environment.eq_ignore_ascii_case("prod")
        {
            return Err(ContractError::PermissionDenied(
                "experiments targeting production are denied by default".to_owned(),
            ));
        }
        if !allowed_environments
            .iter()
            .any(|env| env.eq_ignore_ascii_case(&self.environment))
        {
            return Err(ContractError::PermissionDenied(format!(
                "environment '{}' is not in the authorized allowlist",
                self.environment
            )));
        }
        if self.limits.allow_external_writes {
            return Err(ContractError::PermissionDenied(
                "external writes are denied by default unless separately authorized".to_owned(),
            ));
        }
        if self.limits.max_duration_secs == 0 {
            return Err(ContractError::Validation(
                "limits.max_duration_secs must be greater than zero".to_owned(),
            ));
        }
        if self.owner.trim().is_empty() {
            return Err(ContractError::Validation(
                "experiment owner must be specified".to_owned(),
            ));
        }
        if self.rollback_plan.trim().is_empty() {
            return Err(ContractError::Validation(
                "experiment rollback_plan must be specified".to_owned(),
            ));
        }
        if self.expires_at_utc.trim().is_empty() {
            return Err(ContractError::Validation(
                "experiment expires_at_utc must be specified".to_owned(),
            ));
        }
        Ok(())
    }
}
