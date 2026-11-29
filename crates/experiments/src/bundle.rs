//! Reproducible content-addressed experiment evidence bundle writer (B17).

use systemcircuit_contracts::{ContractError, ExperimentManifest};
use systemcircuit_store::{LocalRunStore, RunManifest};

use crate::parity::ParityReport;
use crate::profiler::ProfileSummary;
use crate::runner::ExperimentResult;

/// Writes a complete, reproducible, SHA-256 content-addressed experiment evidence bundle into
/// `store` under `run_id`, then verifies bundle integrity via [`LocalRunStore::verify_run_integrity`].
///
/// Recorded artifacts:
/// - `experiment_manifest.json`
/// - `parity.json`
/// - `experiment.json`
/// - `profiles/folded_summary.json` (when `profile` is `Some`)
/// - `hypothesis.md`
/// - `decision.md`
#[allow(clippy::too_many_arguments)]
pub fn write_experiment_bundle(
    store: &LocalRunStore,
    run_id: &str,
    manifest: &ExperimentManifest,
    parity: &ParityReport,
    result: &ExperimentResult,
    profile: Option<&ProfileSummary>,
    hypothesis_md: &str,
    decision_md: &str,
) -> Result<RunManifest, ContractError> {
    let source_revision = if manifest.target.trim().is_empty() {
        "unknown"
    } else {
        manifest.target.as_str()
    };
    let workload_id = if manifest.experiment_id.trim().is_empty() {
        run_id
    } else {
        manifest.experiment_id.as_str()
    };

    store.init_run(run_id, source_revision, workload_id)?;
    store.write_json_artifact(run_id, "experiment_manifest.json", manifest)?;
    store.write_json_artifact(run_id, "parity.json", parity)?;
    store.write_json_artifact(run_id, "experiment.json", result)?;

    if let Some(profile_summary) = profile {
        store.write_json_artifact(run_id, "profiles/folded_summary.json", profile_summary)?;
    }

    store.write_raw_artifact(run_id, "hypothesis.md", hypothesis_md.as_bytes())?;
    store.write_raw_artifact(run_id, "decision.md", decision_md.as_bytes())?;

    store.verify_run_integrity(run_id)?;
    store.read_manifest(run_id)
}
