//! Deterministic fixed-DAG counterfactual simulation engine.
//!
//! Evaluates conditional duration overrides on a fixed execution DAG by recomputing the
//! topological DP critical path without modifying graph topology or edges. All outputs are
//! strictly classified as [`EvidenceClass::Simulated`] with explicit modeling assumptions
//! and uncertainty warnings; they are never causal guarantees.

use std::collections::{BTreeMap, BTreeSet};

use systemcircuit_analysis::{critical_path, critical_path_with_weight_overrides, PathResult};
use systemcircuit_contracts::{
    checked_add_ns, sha256_hex, ArtifactHash, ClockQuality, CompletenessStatus, ConfidenceClass,
    ContractError, EvidenceClass, EvidenceRecord, GraphSnapshot, GraphWarning, SimulationRequest,
    SimulationResult, SCHEMA_VERSION_V1,
};

/// Version identifier stamped onto simulation outputs and evidence records.
pub const SIMULATION_ALGORITHM_VERSION: &str = "systemcircuit-simulation/0.1.0";

/// Warning code emitted when simulating over an incomplete execution graph.
pub const WARNING_SIMULATION_INCOMPLETE_GRAPH: &str = "SIMULATION_INCOMPLETE_GRAPH";

/// Warning code emitted when simulating over a graph with suspected clock skew.
pub const WARNING_SIMULATION_CLOCK_SKEW: &str = "SIMULATION_CLOCK_SKEW";

/// Warning code emitted when the simulated graph has tied critical paths.
pub const WARNING_SIMULATION_CRITICAL_PATH_TIE: &str = "SIMULATION_CRITICAL_PATH_TIE";

/// Warning code emitted when duration reductions produce zero critical-path savings.
pub const WARNING_SIMULATION_ZERO_SAVINGS: &str = "SIMULATION_ZERO_SAVINGS";

/// Warning code emitted when counterfactual overrides shift the critical path to a new branch.
pub const WARNING_SIMULATION_PATH_SWITCHED: &str = "SIMULATION_PATH_SWITCHED";

/// Executes a bounded, deterministic fixed-DAG counterfactual simulation for `request` against
/// `snapshot`.
///
/// # Semantics
/// - Rejects empty/invalid requests, unknown override node IDs, duplicate override targets,
///   unsupported schema versions, and cyclic graphs.
/// - Preserves graph topology and all edges verbatim; only the overridden nodes' exclusive
///   durations (and inclusive durations consistently) are updated in a counterfactual clone.
/// - Computes `predicted_savings_ns = baseline_critical_path_ns - simulated_critical_path_ns`
///   with checked integer conversion (positive = latency reduction, negative = regression).
/// - Always stamps [`EvidenceClass::Simulated`] provenance and explicit fixed-DAG assumptions.
pub fn simulate(
    snapshot: &GraphSnapshot,
    request: &SimulationRequest,
) -> Result<SimulationResult, ContractError> {
    let override_map = validate_request(snapshot, request)?;
    let outcome_ref = request.outcome_id.as_deref();

    let baseline = critical_path(snapshot, outcome_ref)?;
    let (sim_snapshot, any_duration_decreased) = apply_overrides(snapshot, &override_map)?;
    // Fixed DAG: dependencies come from the observed snapshot; only the overridden weights change
    // (the edited timestamps in `sim_snapshot` must not add or remove dependencies).
    let simulated = critical_path_with_weight_overrides(snapshot, outcome_ref, &override_map)?;

    let baseline_cp = baseline.critical_path_duration_ns;
    let simulated_cp = simulated.critical_path_duration_ns;
    let predicted_savings_ns = checked_savings_ns(baseline_cp, simulated_cp)?;
    let path_switched = baseline.critical_path_node_ids != simulated.critical_path_node_ids;

    let warnings = build_warnings(
        snapshot,
        &simulated,
        &override_map,
        predicted_savings_ns,
        any_duration_decreased,
        path_switched,
    );
    let assumptions = build_assumptions(snapshot, &override_map);
    let artifact_hashes = build_artifact_hashes(snapshot, request, &sim_snapshot)?;

    Ok(SimulationResult {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        request_id: request.request_id.clone(),
        provenance: EvidenceClass::Simulated,
        completeness: snapshot.completeness,
        baseline_critical_path_ns: baseline_cp,
        simulated_critical_path_ns: simulated_cp,
        predicted_savings_ns,
        baseline_critical_nodes: baseline.critical_path_node_ids,
        simulated_critical_nodes: simulated.critical_path_node_ids,
        path_switched,
        assumptions,
        warnings,
        artifact_hashes,
    })
}

/// Computes the signed critical-path delta (`simulated_critical_path_ns - baseline_critical_path_ns`)
/// with checked integer arithmetic.
///
/// Negative values indicate predicted latency reduction; positive values indicate regression.
pub fn delta_ns(result: &SimulationResult) -> Result<i64, ContractError> {
    checked_delta_ns(
        result.baseline_critical_path_ns,
        result.simulated_critical_path_ns,
    )
}

/// Constructs an immutable [`EvidenceRecord`] with [`EvidenceClass::Simulated`] provenance
/// corresponding to a completed [`SimulationResult`].
pub fn build_simulation_evidence(
    snapshot: &GraphSnapshot,
    result: &SimulationResult,
) -> Result<EvidenceRecord, ContractError> {
    let source_hash = ArtifactHash::from_canonical_json(snapshot)?;
    let hash_prefix = &source_hash.value[..12];

    let is_uncertain = snapshot.completeness != CompletenessStatus::Complete
        || snapshot.clock_quality == ClockQuality::UnsynchronizedSkewSuspected;
    let confidence = if is_uncertain {
        ConfidenceClass::Low
    } else {
        ConfidenceClass::Medium
    };

    let delta = delta_ns(result)?;
    let claim = format!(
        "Simulated fixed-DAG counterfactual for trace {}: baseline_cp={} ns, simulated_cp={} ns, delta={} ns, path_switched={}",
        snapshot.trace_id,
        result.baseline_critical_path_ns,
        result.simulated_critical_path_ns,
        delta,
        result.path_switched
    );

    let created_at_utc_ns = snapshot
        .nodes
        .iter()
        .map(|n| n.end_utc_ns)
        .max()
        .unwrap_or(0);

    let mut metadata = BTreeMap::new();
    metadata.insert("request_id".to_owned(), result.request_id.clone());
    metadata.insert("run_id".to_owned(), snapshot.run_id.clone());
    metadata.insert("trace_id".to_owned(), snapshot.trace_id.clone());
    metadata.insert("delta_ns".to_owned(), delta.to_string());
    metadata.insert(
        "predicted_savings_ns".to_owned(),
        result.predicted_savings_ns.to_string(),
    );
    metadata.insert("path_switched".to_owned(), result.path_switched.to_string());
    for (name, digest) in &result.artifact_hashes {
        metadata.insert(format!("artifact_hash.{name}"), digest.clone());
    }

    Ok(EvidenceRecord {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        evidence_id: format!("ev-sim-{}-{hash_prefix}", result.request_id),
        evidence_class: EvidenceClass::Simulated,
        claim,
        source_ref: format!("run:{}/trace:{}", snapshot.run_id, snapshot.trace_id),
        source_hash,
        algorithm_version: SIMULATION_ALGORITHM_VERSION.to_owned(),
        confidence,
        uncertainty_ns: None,
        coverage_bps: None,
        limitations: result.assumptions.clone(),
        created_at_utc_ns,
        metadata,
    })
}

fn validate_request(
    snapshot: &GraphSnapshot,
    request: &SimulationRequest,
) -> Result<BTreeMap<String, u64>, ContractError> {
    if request.schema_version != SCHEMA_VERSION_V1 {
        return Err(ContractError::Unsupported(format!(
            "unsupported simulation request schema_version '{}'; expected '{SCHEMA_VERSION_V1}'",
            request.schema_version
        )));
    }
    if request.request_id.trim().is_empty() {
        return Err(ContractError::Validation(
            "simulation request_id must not be empty".to_owned(),
        ));
    }
    if !request.trace_id.is_empty() && request.trace_id != snapshot.trace_id {
        return Err(ContractError::Validation(format!(
            "simulation request trace_id '{}' does not match snapshot trace_id '{}'",
            request.trace_id, snapshot.trace_id
        )));
    }
    if !request.run_id.is_empty() && request.run_id != snapshot.run_id {
        return Err(ContractError::Validation(format!(
            "simulation request run_id '{}' does not match snapshot run_id '{}'",
            request.run_id, snapshot.run_id
        )));
    }
    if request.overrides.is_empty() {
        return Err(ContractError::Validation(
            "simulation request must include at least one duration override".to_owned(),
        ));
    }

    let valid_nodes: BTreeSet<&str> = snapshot.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut override_map = BTreeMap::new();

    for ov in &request.overrides {
        if ov.node_id.trim().is_empty() {
            return Err(ContractError::Validation(
                "duration override node_id must not be empty".to_owned(),
            ));
        }
        if !valid_nodes.contains(ov.node_id.as_str()) {
            return Err(ContractError::Validation(format!(
                "override target node '{}' not found in snapshot",
                ov.node_id
            )));
        }
        if override_map
            .insert(ov.node_id.clone(), ov.target_duration_ns)
            .is_some()
        {
            return Err(ContractError::Validation(format!(
                "duplicate duration override for node '{}'",
                ov.node_id
            )));
        }
    }

    Ok(override_map)
}

fn apply_overrides(
    snapshot: &GraphSnapshot,
    override_map: &BTreeMap<String, u64>,
) -> Result<(GraphSnapshot, bool), ContractError> {
    let mut sim_snapshot = snapshot.clone();
    let mut any_decreased = false;

    for node in &mut sim_snapshot.nodes {
        if let Some(&target_excl_ns) = override_map.get(&node.id) {
            let original_excl_ns = node.exclusive_duration_ns.unwrap_or(node.duration_ns);
            if target_excl_ns < original_excl_ns {
                any_decreased = true;
            }
            let contained_child_ns = node.duration_ns.saturating_sub(original_excl_ns);
            let new_duration_ns = checked_add_ns(contained_child_ns, target_excl_ns)?;
            let new_duration_i64 = i64::try_from(new_duration_ns).map_err(|_| {
                ContractError::ArithmeticOverflow(format!(
                    "simulated duration for node '{}' exceeds i64::MAX: {new_duration_ns}",
                    node.id
                ))
            })?;
            let new_end_ns = node
                .start_utc_ns
                .checked_add(new_duration_i64)
                .ok_or_else(|| {
                    ContractError::ArithmeticOverflow(format!(
                        "simulated end timestamp overflow for node '{}'",
                        node.id
                    ))
                })?;

            node.exclusive_duration_ns = Some(target_excl_ns);
            node.duration_ns = new_duration_ns;
            node.end_utc_ns = new_end_ns;
            node.provenance = EvidenceClass::Simulated;
        }
    }

    Ok((sim_snapshot, any_decreased))
}

fn checked_savings_ns(baseline_ns: u64, simulated_ns: u64) -> Result<i64, ContractError> {
    if baseline_ns >= simulated_ns {
        let diff = baseline_ns - simulated_ns;
        i64::try_from(diff).map_err(|_| {
            ContractError::ArithmeticOverflow(format!(
                "predicted savings overflowed i64: baseline={baseline_ns}, simulated={simulated_ns}"
            ))
        })
    } else {
        let diff = simulated_ns - baseline_ns;
        let signed = i64::try_from(diff).map_err(|_| {
            ContractError::ArithmeticOverflow(format!(
                "predicted regression overflowed i64: baseline={baseline_ns}, simulated={simulated_ns}"
            ))
        })?;
        signed.checked_neg().ok_or_else(|| {
            ContractError::ArithmeticOverflow(format!(
                "predicted regression negation overflowed i64: baseline={baseline_ns}, simulated={simulated_ns}"
            ))
        })
    }
}

fn checked_delta_ns(baseline_ns: u64, simulated_ns: u64) -> Result<i64, ContractError> {
    checked_savings_ns(simulated_ns, baseline_ns)
}

fn build_assumptions(
    snapshot: &GraphSnapshot,
    override_map: &BTreeMap<String, u64>,
) -> Vec<String> {
    let overridden_ids: Vec<&str> = override_map.keys().map(String::as_str).collect();
    vec![
        format!(
            "Fixed-DAG counterfactual replay ({SIMULATION_ALGORITHM_VERSION}): dependency topology and edge semantics (FollowsFrom, Awaits, ResourceDependency) are held strictly constant."
        ),
        "No queueing, lock contention, thread-pool saturation, retry, or backpressure model is applied; changing node duration is assumed not to alter downstream or shared-resource behavior.".to_owned(),
        "Workload arrival rate, concurrency level, payload distribution, and operation success/error outcomes are held constant.".to_owned(),
        format!(
            "Conditional SIMULATED prediction over {} overridden node(s) [{}] on trace {}; NOT a causal guarantee until verified by controlled experimentation (EXPERIMENTAL).",
            override_map.len(),
            overridden_ids.join(", "),
            snapshot.trace_id
        ),
    ]
}

fn build_warnings(
    snapshot: &GraphSnapshot,
    simulated: &PathResult,
    override_map: &BTreeMap<String, u64>,
    predicted_savings_ns: i64,
    any_duration_decreased: bool,
    path_switched: bool,
) -> Vec<GraphWarning> {
    let mut warnings = snapshot.warnings.clone();

    if snapshot.completeness != CompletenessStatus::Complete {
        warnings.push(GraphWarning {
            code: WARNING_SIMULATION_INCOMPLETE_GRAPH.to_owned(),
            message: format!(
                "Source graph completeness is {:?}; simulated critical-path prediction is a conditional lower-bound/uncertain estimate only.",
                snapshot.completeness
            ),
            node_ids: Vec::new(),
        });
    }

    if snapshot.clock_quality == ClockQuality::UnsynchronizedSkewSuspected {
        warnings.push(GraphWarning {
            code: WARNING_SIMULATION_CLOCK_SKEW.to_owned(),
            message: "Source graph has suspected cross-host clock skew; simulated critical-path prediction is uncertain / lower-bound only.".to_owned(),
            node_ids: Vec::new(),
        });
    }

    if simulated.has_critical_path_ties {
        let tie_nodes: Vec<String> = simulated
            .node_timings
            .values()
            .filter(|t| t.is_tie_critical)
            .map(|t| t.node_id.clone())
            .collect();
        warnings.push(GraphWarning {
            code: WARNING_SIMULATION_CRITICAL_PATH_TIE.to_owned(),
            message: "Simulated execution graph contains multiple equal-length critical paths; canonical representative path reported.".to_owned(),
            node_ids: tie_nodes,
        });
    }

    if path_switched {
        warnings.push(GraphWarning {
            code: WARNING_SIMULATION_PATH_SWITCHED.to_owned(),
            message: "Counterfactual override shifted the critical path to a different bottleneck branch; further reductions on the former bottleneck will exhibit diminishing returns.".to_owned(),
            node_ids: simulated.critical_path_node_ids.clone(),
        });
    }

    if any_duration_decreased && predicted_savings_ns == 0 {
        warnings.push(GraphWarning {
            code: WARNING_SIMULATION_ZERO_SAVINGS.to_owned(),
            message: "Duration reduction produced 0 ns critical-path savings because overridden node(s) had schedule slack or remained off the critical path.".to_owned(),
            node_ids: override_map.keys().cloned().collect(),
        });
    }

    warnings
}

fn build_artifact_hashes(
    snapshot: &GraphSnapshot,
    request: &SimulationRequest,
    sim_snapshot: &GraphSnapshot,
) -> Result<BTreeMap<String, String>, ContractError> {
    let mut hashes = BTreeMap::new();
    hashes.insert(
        "algorithm_version_sha256".to_owned(),
        sha256_hex(SIMULATION_ALGORITHM_VERSION.as_bytes()),
    );
    hashes.insert(
        "simulated_snapshot".to_owned(),
        ArtifactHash::from_canonical_json(sim_snapshot)?.value,
    );
    hashes.insert(
        "simulation_request".to_owned(),
        ArtifactHash::from_canonical_json(request)?.value,
    );
    hashes.insert(
        "source_snapshot".to_owned(),
        ArtifactHash::from_canonical_json(snapshot)?.value,
    );
    Ok(hashes)
}
