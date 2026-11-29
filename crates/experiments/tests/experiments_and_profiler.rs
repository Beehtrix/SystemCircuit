//! Integration tests for B16 (gated experiment runner, policy enforcement, randomized A/B,
//! parity/error-rate abort) and B17 (folded-stack profiler import adapter & content-addressed
//! reproducible evidence bundle).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use systemcircuit_contracts::{
    ContractError, EvidenceClass, ExperimentLimits, ExperimentManifest, SCHEMA_VERSION_V1,
};
use systemcircuit_experiments::{
    authorize_manifest, parse_folded_stacks, run_interleaved_experiment, write_experiment_bundle,
    Arm, ArmRunMeasurement, EnvironmentPolicy, ExperimentDecision, ParityReport,
    ParityVectorResult,
};
use systemcircuit_store::LocalRunStore;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-experiments-{label}-{}-{seq}",
            std::process::id()
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn valid_manifest() -> ExperimentManifest {
    ExperimentManifest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: "exp-order-rust-01".to_owned(),
        approved: true,
        target: "synthetic-order-rust".to_owned(),
        action: "ab_benchmark_compare".to_owned(),
        limits: ExperimentLimits {
            max_duration_secs: 600,
            max_cpu_millicores: Some(2000),
            max_memory_bytes: Some(512 * 1024 * 1024),
            max_error_rate_bps: 100,
            allow_external_writes: false,
        },
        expires_at_utc: "2026-12-31T23:59:59Z".to_owned(),
        rollback_plan: "Revert candidate binary and restore baseline routing".to_owned(),
        owner: "perf-eng@example.com".to_owned(),
        environment: "staging-isolated".to_owned(),
        hypothesis: "Rust candidate reduces order creation mean latency by >= 5ms".to_owned(),
        provenance: EvidenceClass::Experimental,
        artifact_hashes: BTreeMap::new(),
    }
}

fn passing_parity_report() -> ParityReport {
    ParityReport::from_results(
        "order-api-contract.v1",
        "synthetic-order-rust",
        vec![
            ParityVectorResult {
                vector_id: "v1-gold-order".to_owned(),
                passed: true,
                expected_status: 201,
                actual_status: 201,
                diffs: Vec::new(),
            },
            ParityVectorResult {
                vector_id: "v2-declined-payment".to_owned(),
                passed: true,
                expected_status: 402,
                actual_status: 402,
                diffs: Vec::new(),
            },
        ],
    )
}

fn failing_parity_report() -> ParityReport {
    ParityReport::from_results(
        "order-api-contract.v1",
        "synthetic-order-rust-broken",
        vec![
            ParityVectorResult {
                vector_id: "v1-gold-order".to_owned(),
                passed: true,
                expected_status: 201,
                actual_status: 201,
                diffs: Vec::new(),
            },
            ParityVectorResult {
                vector_id: "v2-discount-bug".to_owned(),
                passed: false,
                expected_status: 201,
                actual_status: 201,
                diffs: vec!["discount_cents: expected 1000, got 500".to_owned()],
            },
        ],
    )
}

fn make_measurement(
    arm: Arm,
    repeat_index: usize,
    mean_ns: u64,
    p95_ns: u64,
    error_rate_bps: u32,
) -> ArmRunMeasurement {
    let total_requests = 1_000;
    let failed_requests = (total_requests * u64::from(error_rate_bps)) / 10_000;
    ArmRunMeasurement {
        repeat_index,
        arm,
        mean_ns,
        p50_ns: mean_ns.saturating_sub(50_000),
        p95_ns,
        p99_ns: p95_ns.saturating_add(100_000),
        total_requests,
        failed_requests,
        error_rate_bps,
    }
}

#[test]
fn policy_denies_unapproved_expired_prod_external_writes_and_excess_duration() {
    let policy = EnvironmentPolicy::default();
    let now = "2026-11-29T12:00:00Z";

    // Valid manifest succeeds
    assert!(authorize_manifest(&valid_manifest(), &policy, now).is_ok());

    // 1. Unapproved
    let mut unapproved = valid_manifest();
    unapproved.approved = false;
    assert!(matches!(
        authorize_manifest(&unapproved, &policy, now),
        Err(ContractError::PermissionDenied(_))
    ));

    // 2. Expired (now == expires_at_utc and now > expires_at_utc)
    let mut expired = valid_manifest();
    expired.expires_at_utc = "2026-11-29T12:00:00Z".to_owned();
    let err = authorize_manifest(&expired, &policy, now).unwrap_err();
    assert!(matches!(err, ContractError::PermissionDenied(_)));
    assert!(err.to_string().contains("expired"));

    expired.expires_at_utc = "2026-11-28T23:59:59Z".to_owned();
    assert!(matches!(
        authorize_manifest(&expired, &policy, now),
        Err(ContractError::PermissionDenied(_))
    ));

    // 3. Production environment
    for prod_env in ["production", "prod", "PRODUCTION"] {
        let mut prod = valid_manifest();
        prod.environment = prod_env.to_owned();
        assert!(matches!(
            authorize_manifest(&prod, &policy, now),
            Err(ContractError::PermissionDenied(_))
        ));
    }

    // 4. Disallowed non-prod environment
    let mut unknown_env = valid_manifest();
    unknown_env.environment = "canary-shared".to_owned();
    assert!(matches!(
        authorize_manifest(&unknown_env, &policy, now),
        Err(ContractError::PermissionDenied(_))
    ));

    // 5. External writes enabled
    let mut ext_writes = valid_manifest();
    ext_writes.limits.allow_external_writes = true;
    assert!(matches!(
        authorize_manifest(&ext_writes, &policy, now),
        Err(ContractError::PermissionDenied(_))
    ));

    // 6. Duration limit exceeded
    let mut too_long = valid_manifest();
    too_long.limits.max_duration_secs = policy.max_allowed_duration_secs + 1;
    assert!(matches!(
        authorize_manifest(&too_long, &policy, now),
        Err(ContractError::LimitExceeded(_))
    ));
}

#[test]
fn runner_aborts_before_benchmarking_when_parity_gate_fails() {
    let manifest = valid_manifest();
    let policy = EnvironmentPolicy::default();
    let parity = failing_parity_report();
    let mut arm_executions = 0usize;

    let result = run_interleaved_experiment(
        &manifest,
        &policy,
        "2026-11-29T12:00:00Z",
        &parity,
        5,
        0x5EED_0001,
        1_000_000,
        |arm, idx| {
            arm_executions += 1;
            make_measurement(arm, idx, 10_000_000, 15_000_000, 0)
        },
    )
    .expect("parity failure returns RollbackParityFailed result");

    assert_eq!(
        arm_executions, 0,
        "must never benchmark a candidate that failed parity"
    );
    assert!(!result.parity_passed);
    assert!(result.aborted);
    assert_eq!(result.decision, ExperimentDecision::RollbackParityFailed);
    assert_eq!(result.baseline_runs, Vec::<ArmRunMeasurement>::new());
    assert_eq!(result.candidate_runs, Vec::<ArmRunMeasurement>::new());
    assert!(result.mean_diff_ns_ci.is_none());
    assert_eq!(result.evidence_class, EvidenceClass::Experimental);
}

#[test]
fn runner_aborts_immediately_when_candidate_error_rate_exceeds_limit() {
    let manifest = valid_manifest(); // max_error_rate_bps = 100
    let policy = EnvironmentPolicy::default();
    let parity = passing_parity_report();
    let mut candidate_calls = 0usize;

    let result = run_interleaved_experiment(
        &manifest,
        &policy,
        "2026-11-29T12:00:00Z",
        &parity,
        6,
        0x5EED_0002,
        1_000_000,
        |arm, idx| match arm {
            Arm::Baseline => make_measurement(arm, idx, 20_000_000, 25_000_000, 10),
            Arm::Candidate => {
                candidate_calls += 1;
                // Second candidate repeat breaches 100 bps limit (250 bps)
                let err_bps = if idx == 1 { 250 } else { 10 };
                make_measurement(arm, idx, 10_000_000, 12_000_000, err_bps)
            }
        },
    )
    .expect("error rate breach returns RollbackAbortThresholdExceeded result");

    assert!(result.parity_passed);
    assert!(result.aborted);
    assert_eq!(
        result.decision,
        ExperimentDecision::RollbackAbortThresholdExceeded
    );
    assert_eq!(
        candidate_calls, 2,
        "runner must abort immediately on repeat 1 without running remaining repeats"
    );
    assert!(result
        .abort_reason
        .as_deref()
        .is_some_and(|r| r.contains("250")));
    assert!(result.mean_diff_ns_ci.is_none());
}

#[test]
fn runner_promotes_genuine_improvement_and_rejects_noisy_or_negative_results() {
    let manifest = valid_manifest();
    let policy = EnvironmentPolicy::default();
    let parity = passing_parity_report();

    // Case 1: Genuine improvement (baseline ~20ms, candidate ~10ms, threshold 5ms -> Promote)
    let baseline_latencies = [20_100_000, 19_900_000, 20_200_000, 19_800_000, 20_000_000];
    let candidate_latencies = [10_100_000, 9_900_000, 10_200_000, 9_800_000, 10_000_000];

    let promoted = run_interleaved_experiment(
        &manifest,
        &policy,
        "2026-11-29T12:00:00Z",
        &parity,
        5,
        0xCAFE_BABE,
        5_000_000,
        |arm, idx| match arm {
            Arm::Baseline => make_measurement(
                arm,
                idx,
                baseline_latencies[idx],
                baseline_latencies[idx] + 2_000_000,
                0,
            ),
            Arm::Candidate => make_measurement(
                arm,
                idx,
                candidate_latencies[idx],
                candidate_latencies[idx] + 1_000_000,
                0,
            ),
        },
    )
    .expect("promoted experiment succeeds");

    assert!(!promoted.aborted);
    assert!(promoted.parity_passed);
    assert_eq!(promoted.decision, ExperimentDecision::Promote);
    assert_eq!(promoted.evidence_class, EvidenceClass::Experimental);
    let mean_ci = promoted.mean_diff_ns_ci.as_ref().expect("mean CI present");
    assert!(mean_ci.ci_high_ns < -5_000_000.0);
    assert!(promoted.p95_diff_ns_ci.is_some());

    // Case 2: Noisy / negative result (candidate slightly slower/overlapping -> RejectNoPracticalImprovement)
    let noisy_candidate = [20_500_000, 19_700_000, 21_000_000, 19_600_000, 20_400_000];
    let rejected = run_interleaved_experiment(
        &manifest,
        &policy,
        "2026-11-29T12:00:00Z",
        &parity,
        5,
        0xCAFE_BABE,
        1_000_000,
        |arm, idx| match arm {
            Arm::Baseline => make_measurement(
                arm,
                idx,
                baseline_latencies[idx],
                baseline_latencies[idx] + 2_000_000,
                0,
            ),
            Arm::Candidate => make_measurement(
                arm,
                idx,
                noisy_candidate[idx],
                noisy_candidate[idx] + 2_000_000,
                0,
            ),
        },
    )
    .expect("negative result is retained cleanly");

    assert!(!rejected.aborted);
    assert_eq!(
        rejected.decision,
        ExperimentDecision::RejectNoPracticalImprovement
    );
    assert!(rejected.mean_diff_ns_ci.is_some());
}

#[test]
fn folded_stack_profiler_parses_deterministically_and_rejects_malformed_or_oversized() {
    let folded = b"main;order::create;serde_json::to_vec 40\n\
                   main;order::create;discount::calc 10\n\
                   main;order::create;serde_json::to_vec 20\n\
                   main;order::create;db::insert 30\n";

    let summary = parse_folded_stacks(folded, 100).expect("valid folded stacks");
    assert_eq!(summary.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(summary.evidence_class, EvidenceClass::Observed);
    assert_eq!(summary.total_samples, 100);
    assert_eq!(summary.unique_stacks, 3);
    assert_eq!(summary.input_sha256.len(), 64);

    // Top self frame must be serde_json::to_vec with 60 self samples (6000 bps)
    assert_eq!(summary.top_frames[0].frame, "serde_json::to_vec");
    assert_eq!(summary.top_frames[0].self_samples, 60);
    assert_eq!(summary.top_frames[0].inclusive_samples, 60);
    assert_eq!(summary.top_frames[0].self_share_bps, 6_000);

    // Second must be db::insert with 30 self samples (3000 bps)
    assert_eq!(summary.top_frames[1].frame, "db::insert");
    assert_eq!(summary.top_frames[1].self_samples, 30);
    assert_eq!(summary.top_frames[1].self_share_bps, 3_000);

    // Third must be discount::calc with 10 self samples (1000 bps)
    assert_eq!(summary.top_frames[2].frame, "discount::calc");
    assert_eq!(summary.top_frames[2].self_samples, 10);
    assert_eq!(summary.top_frames[2].self_share_bps, 1_000);

    // Inclusive samples for root `main` must equal total_samples (100)
    let main_frame = summary
        .top_frames
        .iter()
        .find(|f| f.frame == "main")
        .expect("main frame");
    assert_eq!(main_frame.self_samples, 0);
    assert_eq!(main_frame.inclusive_samples, 100);

    // Malformed line (missing count)
    assert!(matches!(
        parse_folded_stacks(b"main;foo\n", 10),
        Err(ContractError::Validation(_))
    ));

    // Malformed line (non-integer count)
    assert!(matches!(
        parse_folded_stacks(b"main;foo notanumber\n", 10),
        Err(ContractError::Validation(_))
    ));

    // Malformed line (empty frame segment)
    assert!(matches!(
        parse_folded_stacks(b"main;;foo 5\n", 10),
        Err(ContractError::Validation(_))
    ));

    // Line limit exceeded
    assert!(matches!(
        parse_folded_stacks(folded, 2),
        Err(ContractError::LimitExceeded(_))
    ));
}

#[test]
fn experiment_bundle_writes_content_addressed_artifacts_and_detects_tampering() {
    let tmp = TempTestDir::new("evidence-bundle");
    let store = LocalRunStore::create_or_open(tmp.path().join("store")).expect("open store");
    let manifest = valid_manifest();
    let policy = EnvironmentPolicy::default();
    let parity = passing_parity_report();

    let result = run_interleaved_experiment(
        &manifest,
        &policy,
        "2026-11-29T12:00:00Z",
        &parity,
        5,
        0x1234_5678,
        5_000_000,
        |arm, idx| match arm {
            Arm::Baseline => make_measurement(arm, idx, 20_000_000, 22_000_000, 0),
            Arm::Candidate => make_measurement(arm, idx, 10_000_000, 11_000_000, 0),
        },
    )
    .expect("experiment runs");

    let profile = parse_folded_stacks(b"main;order::create 80\nmain;db::insert 20\n", 100)
        .expect("parse profile");

    let run_manifest = write_experiment_bundle(
        &store,
        "exp-bundle-01",
        &manifest,
        &parity,
        &result,
        Some(&profile),
        "# Hypothesis\nRust candidate reduces mean latency by >= 5ms.\n",
        "# Decision\nPromote candidate based on 95% bootstrap CI.\n",
    )
    .expect("write experiment bundle");

    assert_eq!(run_manifest.run_id, "exp-bundle-01");
    for expected_key in [
        "experiment_manifest.json",
        "parity.json",
        "experiment.json",
        "profiles/folded_summary.json",
        "hypothesis.md",
        "decision.md",
    ] {
        assert!(
            run_manifest.artifacts.contains_key(expected_key),
            "missing artifact key '{expected_key}'"
        );
    }

    assert!(store
        .verify_run_integrity("exp-bundle-01")
        .expect("integrity verified"));

    // Tamper with decision.md and confirm verify_run_integrity catches it!
    let decision_path = store.root().join("exp-bundle-01").join("decision.md");
    fs::write(&decision_path, b"# Decision\nTAMPERED CONTENT\n").expect("tamper decision.md");

    let err = store
        .verify_run_integrity("exp-bundle-01")
        .expect_err("tampered artifact must fail integrity check");
    assert!(matches!(err, ContractError::Validation(_)));
    assert!(err.to_string().contains("decision.md"));
}
