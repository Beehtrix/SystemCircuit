//! Gated isolated experiment runner with deny-by-default policy enforcement, randomized
//! interleaved A/B scheduling, parity gating, and automatic abort/rollback (B16).

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ContractError, EvidenceClass, ExperimentManifest,
    SCHEMA_VERSION_V1,
};

use crate::parity::ParityReport;
use crate::stats::{
    bootstrap_ci_diff_mean_ns, generate_interleaved_schedule, Arm, BootstrapInterval,
};

/// Default number of bootstrap resamples used for experiment confidence intervals.
pub const DEFAULT_BOOTSTRAP_RESAMPLES: usize = 2_000;

/// Environment and safety policy enforced prior to executing any experiment manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentPolicy {
    /// Allowlist of permitted non-production execution environments.
    pub allowed_environments: Vec<String>,
    /// Hard upper bound on `manifest.limits.max_duration_secs`.
    pub max_allowed_duration_secs: u64,
    /// When `true`, behavioral parity must pass before any benchmark arm executes.
    pub require_parity_gate: bool,
    /// Minimum number of independent repeats per arm (`benchmarks/METHODOLOGY.md` mandates `>= 5`).
    pub min_repeats: usize,
}

impl Default for EnvironmentPolicy {
    fn default() -> Self {
        Self {
            allowed_environments: vec![
                "local".to_owned(),
                "ci".to_owned(),
                "staging-isolated".to_owned(),
            ],
            max_allowed_duration_secs: 3600,
            require_parity_gate: true,
            min_repeats: 5,
        }
    }
}

/// Per-repeat measurement captured for either the baseline or candidate arm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArmRunMeasurement {
    /// Zero-based repeat index within this arm.
    pub repeat_index: usize,
    /// Experimental arm executed in this repeat.
    pub arm: Arm,
    /// Arithmetic mean latency in nanoseconds for this independent repeat.
    pub mean_ns: u64,
    /// 50th percentile latency in nanoseconds.
    pub p50_ns: u64,
    /// 95th percentile latency in nanoseconds.
    pub p95_ns: u64,
    /// 99th percentile latency in nanoseconds.
    pub p99_ns: u64,
    /// Total requests executed in this repeat.
    pub total_requests: u64,
    /// Failed requests observed in this repeat.
    pub failed_requests: u64,
    /// Observed error rate in basis points (`0..=10_000`).
    pub error_rate_bps: u32,
}

/// Deterministic decision emitted by the gated experiment runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperimentDecision {
    /// Candidate achieved a statistically significant improvement exceeding the minimum practical
    /// threshold with 95% bootstrap CI wholly below `-min_practical_improvement_ns`.
    Promote,
    /// Experiment completed cleanly, but did not demonstrate a practical improvement (retaining
    /// negative or inconclusive results honestly).
    RejectNoPracticalImprovement,
    /// Behavioral parity gate failed; benchmarking was aborted before executing candidate arms.
    RollbackParityFailed,
    /// Candidate exceeded `manifest.limits.max_error_rate_bps`; execution aborted immediately.
    RollbackAbortThresholdExceeded,
    /// Manifest failed authorization policy checks prior to execution.
    DeniedByPolicy,
}

/// Structured evidence record emitted by [`run_interleaved_experiment`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExperimentResult {
    /// Contract schema version (`1.0.0`).
    pub schema_version: String,
    /// Experiment identifier from the authorized manifest.
    pub experiment_id: String,
    /// Lowercase SHA-256 hex digest of the canonical JSON manifest bytes.
    pub manifest_hash: String,
    /// Deterministic PRNG seed used to generate the interleaved A/B schedule.
    pub schedule_seed: u64,
    /// Target number of independent repeats per arm.
    pub repeats_per_arm: usize,
    /// Whether the behavioral parity gate passed.
    pub parity_passed: bool,
    /// `true` if execution was aborted due to parity failure or safety threshold breach.
    pub aborted: bool,
    /// Human-readable abort reason when `aborted == true`.
    pub abort_reason: Option<String>,
    /// Final experiment decision.
    pub decision: ExperimentDecision,
    /// Collected independent baseline arm measurements.
    pub baseline_runs: Vec<ArmRunMeasurement>,
    /// Collected independent candidate arm measurements.
    pub candidate_runs: Vec<ArmRunMeasurement>,
    /// 95% bootstrap CI of `mean(candidate) - mean(baseline)` over independent run means.
    pub mean_diff_ns_ci: Option<BootstrapInterval>,
    /// 95% bootstrap CI of `mean(candidate_p95) - mean(baseline_p95)` over independent runs.
    pub p95_diff_ns_ci: Option<BootstrapInterval>,
    /// Epistemic provenance (always [`EvidenceClass::Experimental`]).
    pub evidence_class: EvidenceClass,
    /// Non-fatal methodological or operational warnings.
    pub warnings: Vec<String>,
}

/// Enforces deny-by-default authorization on `manifest` against `policy` and `now_utc`.
///
/// Fails closed with [`ContractError::PermissionDenied`] for unapproved, production, disallowed
/// environment, external-write, or expired manifests, and [`ContractError::LimitExceeded`] when
/// `manifest.limits.max_duration_secs` exceeds `policy.max_allowed_duration_secs`.
pub fn authorize_manifest(
    manifest: &ExperimentManifest,
    policy: &EnvironmentPolicy,
    now_utc: &str,
) -> Result<(), ContractError> {
    if manifest.schema_version != SCHEMA_VERSION_V1 {
        return Err(ContractError::Validation(format!(
            "unsupported experiment manifest schema_version: '{}'",
            manifest.schema_version
        )));
    }

    let allowed_refs: Vec<&str> = policy
        .allowed_environments
        .iter()
        .map(String::as_str)
        .collect();
    manifest.validate_for_execution(&allowed_refs)?;

    if !policy.allowed_environments.contains(&manifest.environment) {
        return Err(ContractError::PermissionDenied(format!(
            "environment '{}' is not in policy.allowed_environments",
            manifest.environment
        )));
    }

    validate_iso8601_utc(now_utc, "now_utc")?;
    validate_iso8601_utc(&manifest.expires_at_utc, "manifest.expires_at_utc")?;

    if now_utc >= manifest.expires_at_utc.as_str() {
        return Err(ContractError::PermissionDenied(
            "experiment manifest expired".to_owned(),
        ));
    }

    if manifest.limits.max_duration_secs > policy.max_allowed_duration_secs {
        return Err(ContractError::LimitExceeded(format!(
            "manifest max_duration_secs ({}) exceeds policy max_allowed_duration_secs ({})",
            manifest.limits.max_duration_secs, policy.max_allowed_duration_secs
        )));
    }

    if manifest.limits.max_error_rate_bps > 10_000 {
        return Err(ContractError::Validation(format!(
            "manifest max_error_rate_bps ({}) exceeds 10000 basis points",
            manifest.limits.max_error_rate_bps
        )));
    }

    Ok(())
}

/// Executes a policy-gated, parity-gated, randomized interleaved A/B experiment.
///
/// 1. Enforces [`authorize_manifest`] (failing closed with `Err` if denied).
/// 2. Enforces `parity_report.enforce_gate()` when `policy.require_parity_gate` is enabled; on
///    failure, aborts immediately with [`ExperimentDecision::RollbackParityFailed`] without
///    executing any benchmark arm.
/// 3. Generates a deterministic paired interleaved schedule via [`generate_interleaved_schedule`].
/// 4. Executes each scheduled arm, aborting immediately with
///    [`ExperimentDecision::RollbackAbortThresholdExceeded`] if any candidate repeat exceeds
///    `manifest.limits.max_error_rate_bps`.
/// 5. Computes 95% bootstrap CIs over independent run means and p95s; promotes ONLY if
///    `ci_high_ns < -(min_practical_improvement_ns as f64)` and `aborted == false`.
#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
pub fn run_interleaved_experiment<F>(
    manifest: &ExperimentManifest,
    policy: &EnvironmentPolicy,
    now_utc: &str,
    parity_report: &ParityReport,
    repeats_per_arm: usize,
    seed: u64,
    min_practical_improvement_ns: u64,
    execute_arm: F,
) -> Result<ExperimentResult, ContractError>
where
    F: FnMut(Arm, usize) -> ArmRunMeasurement,
{
    // Step 1: Deny-by-default authorization.
    authorize_manifest(manifest, policy, now_utc)?;

    if repeats_per_arm == 0 || repeats_per_arm < policy.min_repeats {
        return Err(ContractError::Validation(format!(
            "repeats_per_arm ({repeats_per_arm}) must be >= policy.min_repeats ({})",
            policy.min_repeats
        )));
    }

    let manifest_bytes = canonical_json_bytes(manifest)?;
    let manifest_hash = sha256_hex(&manifest_bytes);
    let mut warnings = Vec::new();

    // Step 2: Hard behavioral parity gate.
    let parity_gate_result = parity_report.enforce_gate();
    let parity_passed = parity_gate_result.is_ok();
    if let Err(err) = parity_gate_result {
        if policy.require_parity_gate {
            return Ok(build_aborted_result(
                manifest,
                manifest_hash,
                seed,
                repeats_per_arm,
                false,
                err.to_string(),
                ExperimentDecision::RollbackParityFailed,
                Vec::new(),
                Vec::new(),
                vec!["behavioral parity gate failed; candidate benchmarking skipped".to_owned()],
            ));
        }
        warnings.push(format!(
            "behavioral parity gate failed but policy.require_parity_gate=false: {err}"
        ));
    }

    // Step 3 & 4: Execute deterministic interleaved A/B schedule with immediate abort on error breach.
    let (baseline_runs, candidate_runs, abort_reason) = execute_schedule(
        repeats_per_arm,
        seed,
        manifest.limits.max_error_rate_bps,
        execute_arm,
    );
    if let Some(reason) = abort_reason {
        return Ok(build_aborted_result(
            manifest,
            manifest_hash,
            seed,
            repeats_per_arm,
            parity_passed,
            reason,
            ExperimentDecision::RollbackAbortThresholdExceeded,
            baseline_runs,
            candidate_runs,
            warnings,
        ));
    }

    if baseline_runs.iter().any(|r| r.failed_requests > 0)
        || candidate_runs.iter().any(|r| r.failed_requests > 0)
    {
        warnings.push(
            "non-zero failed_requests observed; review matched-success and all-outcome latencies separately"
                .to_owned(),
        );
    }

    // Step 5: Bootstrap 95% CIs over independent run means and p95s.
    let (mean_ci, p95_ci, decision) = compute_bootstrap_decision(
        &baseline_runs,
        &candidate_runs,
        seed,
        min_practical_improvement_ns,
    );

    Ok(ExperimentResult {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: manifest.experiment_id.clone(),
        manifest_hash,
        schedule_seed: seed,
        repeats_per_arm,
        parity_passed,
        aborted: false,
        abort_reason: None,
        decision,
        baseline_runs,
        candidate_runs,
        mean_diff_ns_ci: Some(mean_ci),
        p95_diff_ns_ci: Some(p95_ci),
        evidence_class: EvidenceClass::Experimental,
        warnings,
    })
}

fn execute_schedule<F>(
    repeats_per_arm: usize,
    seed: u64,
    max_error_rate_bps: u32,
    mut execute_arm: F,
) -> (
    Vec<ArmRunMeasurement>,
    Vec<ArmRunMeasurement>,
    Option<String>,
)
where
    F: FnMut(Arm, usize) -> ArmRunMeasurement,
{
    let schedule = generate_interleaved_schedule(repeats_per_arm, seed);
    let mut baseline_runs = Vec::with_capacity(repeats_per_arm);
    let mut candidate_runs = Vec::with_capacity(repeats_per_arm);
    let mut baseline_idx: usize = 0;
    let mut candidate_idx: usize = 0;

    for arm in schedule {
        match arm {
            Arm::Baseline => {
                let measurement = execute_arm(Arm::Baseline, baseline_idx);
                baseline_idx += 1;
                baseline_runs.push(measurement);
            }
            Arm::Candidate => {
                let repeat_idx = candidate_idx;
                let measurement = execute_arm(Arm::Candidate, repeat_idx);
                candidate_idx += 1;
                let exceeded = measurement.error_rate_bps > max_error_rate_bps;
                let observed_bps = measurement.error_rate_bps;
                candidate_runs.push(measurement);

                if exceeded {
                    let reason = format!(
                        "candidate repeat {repeat_idx} error_rate_bps ({observed_bps}) \
                         exceeded max_error_rate_bps ({max_error_rate_bps})"
                    );
                    return (baseline_runs, candidate_runs, Some(reason));
                }
            }
        }
    }

    (baseline_runs, candidate_runs, None)
}

#[allow(clippy::too_many_arguments)]
fn build_aborted_result(
    manifest: &ExperimentManifest,
    manifest_hash: String,
    schedule_seed: u64,
    repeats_per_arm: usize,
    parity_passed: bool,
    abort_reason: String,
    decision: ExperimentDecision,
    baseline_runs: Vec<ArmRunMeasurement>,
    candidate_runs: Vec<ArmRunMeasurement>,
    warnings: Vec<String>,
) -> ExperimentResult {
    ExperimentResult {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: manifest.experiment_id.clone(),
        manifest_hash,
        schedule_seed,
        repeats_per_arm,
        parity_passed,
        aborted: true,
        abort_reason: Some(abort_reason),
        decision,
        baseline_runs,
        candidate_runs,
        mean_diff_ns_ci: None,
        p95_diff_ns_ci: None,
        evidence_class: EvidenceClass::Experimental,
        warnings,
    }
}

#[allow(clippy::cast_precision_loss)]
fn compute_bootstrap_decision(
    baseline_runs: &[ArmRunMeasurement],
    candidate_runs: &[ArmRunMeasurement],
    seed: u64,
    min_practical_improvement_ns: u64,
) -> (BootstrapInterval, BootstrapInterval, ExperimentDecision) {
    let baseline_means: Vec<u64> = baseline_runs.iter().map(|r| r.mean_ns).collect();
    let candidate_means: Vec<u64> = candidate_runs.iter().map(|r| r.mean_ns).collect();
    let mean_ci = bootstrap_ci_diff_mean_ns(
        &baseline_means,
        &candidate_means,
        DEFAULT_BOOTSTRAP_RESAMPLES,
        seed ^ 0xA5A5_5A5A_1234_5678,
    );

    let baseline_p95s: Vec<u64> = baseline_runs.iter().map(|r| r.p95_ns).collect();
    let candidate_p95s: Vec<u64> = candidate_runs.iter().map(|r| r.p95_ns).collect();
    let p95_ci = bootstrap_ci_diff_mean_ns(
        &baseline_p95s,
        &candidate_p95s,
        DEFAULT_BOOTSTRAP_RESAMPLES,
        seed ^ 0x5A5A_A5A5_8765_4321,
    );

    let min_effect_threshold = -(min_practical_improvement_ns as f64);
    let decision = if mean_ci.ci_high_ns < min_effect_threshold {
        ExperimentDecision::Promote
    } else {
        ExperimentDecision::RejectNoPracticalImprovement
    };

    (mean_ci, p95_ci, decision)
}

/// Validates strict fixed-width ISO-8601 UTC format (`YYYY-MM-DDTHH:MM:SSZ`) so that
/// lexicographic comparison accurately reflects chronological UTC order.
pub fn validate_iso8601_utc(ts: &str, field_name: &str) -> Result<(), ContractError> {
    let bytes = ts.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return Err(ContractError::Validation(format!(
            "{field_name} must be strict ISO-8601 UTC 'YYYY-MM-DDTHH:MM:SSZ', got '{ts}'"
        )));
    }

    let digit_indices = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if !digit_indices.iter().all(|&i| bytes[i].is_ascii_digit()) {
        return Err(ContractError::Validation(format!(
            "{field_name} contains non-digit timestamp fields: '{ts}'"
        )));
    }

    let month: u8 = ts[5..7].parse().unwrap_or(0);
    let day: u8 = ts[8..10].parse().unwrap_or(0);
    let hour: u8 = ts[11..13].parse().unwrap_or(99);
    let minute: u8 = ts[14..16].parse().unwrap_or(99);
    let second: u8 = ts[17..19].parse().unwrap_or(99);

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(ContractError::Validation(format!(
            "{field_name} has out-of-range calendar or clock values: '{ts}'"
        )));
    }

    Ok(())
}
