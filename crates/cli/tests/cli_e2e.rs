//! End-to-end integration and golden tests for the `sc` CLI binary and local explorer.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use systemcircuit_cli::{
    ExperimentPlanOutput, ExperimentRunOutput, GraphOutput, ImportOutput, PluginsResponse,
    VersionOutput, ViewOutput, WorkerSummary,
};
use systemcircuit_contracts::{
    ComparisonNodeStatus, ComparisonReport, EvidenceClass, ExperimentLimits, ExperimentManifest,
    GraphSnapshot, GraphWarning, SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_simulation::{
    PrunedGraphView, WARNING_SIMULATION_PATH_SWITCHED, WARNING_SIMULATION_ZERO_SAVINGS,
};
use systemcircuit_store::RunManifest;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped to a single integration test.
struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "systemcircuit-cli-e2e-{}-{}-{seq}",
            label,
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

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn sc_bin() -> &'static str {
    env!("CARGO_BIN_EXE_sc")
}

fn run_sc(args: &[&str]) -> Output {
    Command::new(sc_bin())
        .args(args)
        .output()
        .expect("failed to execute sc binary")
}

#[test]
fn version_outputs_deterministic_schema_v1_json() {
    let out = run_sc(&["version"]);
    assert!(
        out.status.success(),
        "sc version failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty(), "expected empty stderr");

    let parsed: VersionOutput =
        serde_json::from_slice(&out.stdout).expect("parse version output JSON");
    assert_eq!(parsed.schema_version, SCHEMA_VERSION_V1);
    assert_ne!(parsed.cli_version, "");
}

fn run_sc_ok(args: &[&str]) -> Vec<u8> {
    let out = run_sc(args);
    assert!(
        out.status.success(),
        "sc {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn e2e_worked_example_import_graph_export_view() {
    let tmp = TempTestDir::new("worked-example");
    let store_dir = tmp.path().join("store");
    let export_dir = tmp.path().join("exported");
    let html_path = tmp.path().join("explorer.html");
    let fixture = workspace_root().join("fixtures/synthetic/worked_example.json");
    let store_str = store_dir.to_str().unwrap();

    // 1. sc import
    let import_stdout = run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "worked-run-01",
        "--store",
        store_str,
    ]);
    let imported: ImportOutput =
        serde_json::from_slice(&import_stdout).expect("parse ImportOutput");
    assert_eq!(imported.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(imported.run_id, "worked-run-01");
    assert_eq!(
        imported.trace_ids,
        vec!["00000000000000000000000000000001".to_owned()]
    );
    // A pre-built GraphSnapshot import stores the graph itself; there is no separate trace form,
    // and the raw input bundle is never persisted.
    assert!(!imported
        .manifest_artifacts
        .contains_key("traces/input.json"));
    assert!(imported
        .manifest_artifacts
        .contains_key("graphs/00000000000000000000000000000001.json"));
    assert!(imported
        .manifest_artifacts
        .contains_key("analysis/00000000000000000000000000000001.path.json"));
    assert!(imported
        .manifest_artifacts
        .contains_key("analysis/00000000000000000000000000000001.attribution.json"));

    // 2. sc graph (defaulting to first trace)
    let graph_stdout = run_sc_ok(&["graph", "--run", "worked-run-01", "--store", store_str]);
    let graph_res: GraphOutput = serde_json::from_slice(&graph_stdout).expect("parse GraphOutput");
    assert_eq!(
        graph_res.critical_path.critical_path_duration_ns,
        100_000_000
    );
    assert!(!graph_res.critical_path.is_lower_bound_only);

    let branch_b = graph_res
        .critical_path
        .node_timings
        .get("branch_b")
        .expect("branch_b timing");
    assert_eq!(branch_b.slack_ns, 30_000_000);
    assert!(!branch_b.is_critical);

    let branch_a = graph_res
        .critical_path
        .node_timings
        .get("branch_a")
        .expect("branch_a timing");
    assert_eq!(branch_a.slack_ns, 0);
    assert!(branch_a.is_critical);

    // 3. sc export
    let export_stdout = run_sc_ok(&[
        "export",
        "--run",
        "worked-run-01",
        "--out",
        export_dir.to_str().unwrap(),
        "--store",
        store_str,
    ]);
    let manifest: RunManifest =
        serde_json::from_slice(&export_stdout).expect("parse exported RunManifest");
    assert_eq!(manifest.run_id, "worked-run-01");
    assert!(export_dir.join("manifest.json").is_file());
    assert!(!export_dir.join("traces/input.json").exists());
    assert!(export_dir
        .join("graphs/00000000000000000000000000000001.json")
        .is_file());

    // 4. sc view
    let view_stdout = run_sc_ok(&[
        "view",
        "--run",
        "worked-run-01",
        "--out",
        html_path.to_str().unwrap(),
        "--store",
        store_str,
    ]);
    let view_res: ViewOutput = serde_json::from_slice(&view_stdout).expect("parse ViewOutput");
    assert!(!view_res.is_lower_bound_only);
    assert_eq!(view_res.warning_count, 0);

    let html = fs::read_to_string(&html_path).expect("read generated HTML");
    assert!(html.contains("<!DOCTYPE html>"));
    assert!(html.contains("<svg "));
    assert!(html.contains("100.000 ms"));
    assert!(html.contains("order.inventory"));
    assert!(html.contains("order.payment"));
    assert!(html.contains("systemcircuit-analysis/0.1.0"));
    assert!(!html.contains("https://"));
    assert!(!html.contains("http://"));
}

#[test]
fn e2e_csharp_and_rust_otlp_gold_bundles() {
    let tmp = TempTestDir::new("otlp-gold");
    let store_dir = tmp.path().join("store");

    let cases = [
        (
            "csharp-gold-run",
            "fixtures/migration/traces/csharp-order-gold.otlp.json",
            "csharp-rev-01",
            "order-gold-workload",
        ),
        (
            "rust-gold-run",
            "fixtures/migration/traces/rust-order-gold.otlp.json",
            "rust-rev-01",
            "order-gold-workload",
        ),
    ];

    let store_str = store_dir.to_str().unwrap();

    for (run_id, rel_fixture, rev, workload) in cases {
        let fixture = workspace_root().join(rel_fixture);
        let export_dir = tmp.path().join(format!("export-{run_id}"));
        let html_path = tmp.path().join(format!("{run_id}.html"));

        let import_stdout = run_sc_ok(&[
            "import",
            fixture.to_str().unwrap(),
            "--run",
            run_id,
            "--store",
            store_str,
            "--source-revision",
            rev,
            "--workload-id",
            workload,
        ]);
        let imported: ImportOutput =
            serde_json::from_slice(&import_stdout).expect("parse ImportOutput");
        assert_eq!(imported.run_id, run_id);
        assert_eq!(imported.source_revision, rev);
        assert_eq!(imported.workload_id, workload);
        assert!(
            !imported.trace_ids.is_empty(),
            "expected at least one trace"
        );

        let trace_id = &imported.trace_ids[0];
        let graph_stdout = run_sc_ok(&[
            "graph", "--run", run_id, "--trace", trace_id, "--store", store_str,
        ]);
        let graph_res: GraphOutput =
            serde_json::from_slice(&graph_stdout).expect("parse GraphOutput");
        assert_eq!(graph_res.trace_id, *trace_id);
        assert!(!graph_res.graph.nodes.is_empty(), "expected graph nodes");
        assert!(graph_res.critical_path.critical_path_duration_ns > 0);
        assert!(
            !graph_res.attribution.operations.is_empty(),
            "expected attributed operations"
        );

        run_sc_ok(&[
            "export",
            "--run",
            run_id,
            "--out",
            export_dir.to_str().unwrap(),
            "--store",
            store_str,
        ]);
        assert!(export_dir.join("manifest.json").is_file());

        run_sc_ok(&[
            "view",
            "--run",
            run_id,
            "--trace",
            trace_id,
            "--out",
            html_path.to_str().unwrap(),
            "--store",
            store_str,
        ]);
        let html = fs::read_to_string(&html_path).expect("read HTML");
        assert!(html.contains(trace_id));
        assert!(html.contains("order.create"));
    }
}

#[test]
fn view_strictly_escapes_xss_in_node_names_and_attributes() {
    let tmp = TempTestDir::new("xss-escape");
    let store_dir = tmp.path().join("store");
    let html_path = tmp.path().join("xss.html");
    let malicious_bundle = tmp.path().join("malicious_graph.json");

    let base_fixture = workspace_root().join("fixtures/synthetic/worked_example.json");
    let mut snapshot: GraphSnapshot =
        serde_json::from_slice(&fs::read(&base_fixture).expect("read worked_example"))
            .expect("parse worked_example");

    let payload = "<script>alert(1)</script>";
    let attr_payload = r#"" onmouseover="alert('xss')" & <b>bold</b>"#;
    snapshot.nodes[0].canonical_operation_id = Some(format!("order.{payload}"));
    snapshot.nodes[0].service = format!("svc-{payload}");
    snapshot.nodes[0].attributes.insert(
        "http.route".to_owned(),
        format!("/orders/{payload}{attr_payload}"),
    );

    fs::write(
        &malicious_bundle,
        serde_json::to_vec_pretty(&snapshot).expect("serialize malicious snapshot"),
    )
    .expect("write malicious bundle");

    let import_out = run_sc(&[
        "import",
        malicious_bundle.to_str().unwrap(),
        "--run",
        "xss-run-01",
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        import_out.status.success(),
        "sc import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    let view_out = run_sc(&[
        "view",
        "--run",
        "xss-run-01",
        "--out",
        html_path.to_str().unwrap(),
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        view_out.status.success(),
        "sc view failed: {}",
        String::from_utf8_lossy(&view_out.stderr)
    );

    let html = fs::read_to_string(&html_path).expect("read generated HTML");
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "raw XSS payload must NEVER appear in generated HTML"
    );
    assert!(
        !html.contains(r#"onmouseover="alert('xss')""#),
        "raw attribute injection must NEVER appear in generated HTML"
    );
    assert!(
        html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "escaped XSS payload should be safely rendered as text"
    );
}

#[test]
fn rejects_malformed_otlp_and_path_traversal_run_ids_with_nonzero_exit() {
    let tmp = TempTestDir::new("reject-invalid");
    let store_dir = tmp.path().join("store");
    let malformed = workspace_root().join("fixtures/synthetic/otlp/invalid_malformed.otlp.json");
    let valid_fixture = workspace_root().join("fixtures/synthetic/worked_example.json");

    // 1. Malformed OTLP JSON -> nonzero exit, stderr populated, stdout empty
    let bad_otlp = run_sc(&[
        "import",
        malformed.to_str().unwrap(),
        "--run",
        "bad-otlp-run",
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(!bad_otlp.status.success(), "malformed OTLP must fail");
    assert!(bad_otlp.stdout.is_empty(), "stdout must be empty on error");
    assert!(!bad_otlp.stderr.is_empty(), "stderr must report error");

    // 2. Path-traversal run IDs -> nonzero exit
    for evil_id in ["../escape", "..\\escape", "a/b", "..", "."] {
        let res = run_sc(&[
            "import",
            valid_fixture.to_str().unwrap(),
            "--run",
            evil_id,
            "--store",
            store_dir.to_str().unwrap(),
        ]);
        assert!(
            !res.status.success(),
            "path-traversal run ID '{evil_id}' must be rejected"
        );
        assert!(res.stdout.is_empty(), "stdout must be empty on error");
        assert!(!res.stderr.is_empty(), "stderr must report error");
    }
}

#[test]
fn unknown_gap_warnings_and_lower_bound_are_explicit_in_graph_and_view() {
    let tmp = TempTestDir::new("unknown-gap");
    let store_dir = tmp.path().join("store");
    let html_path = tmp.path().join("unknown_gap.html");
    let fixture = workspace_root().join("fixtures/synthetic/unknown_gap.json");

    let import_out = run_sc(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "gap-run-01",
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        import_out.status.success(),
        "sc import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    let imported: ImportOutput =
        serde_json::from_slice(&import_out.stdout).expect("parse ImportOutput");
    assert!(
        imported
            .warnings
            .iter()
            .any(|w| w.code == "UNKNOWN_TIME_GAP"),
        "import output must surface UNKNOWN_TIME_GAP warning"
    );

    let graph_out = run_sc(&[
        "graph",
        "--run",
        "gap-run-01",
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        graph_out.status.success(),
        "sc graph failed: {}",
        String::from_utf8_lossy(&graph_out.stderr)
    );
    let graph_res: GraphOutput =
        serde_json::from_slice(&graph_out.stdout).expect("parse GraphOutput");
    assert!(
        graph_res.critical_path.is_lower_bound_only,
        "unknown gap trace must set is_lower_bound_only = true"
    );
    assert!(
        graph_res
            .critical_path
            .warnings
            .iter()
            .any(|w| w.code == "UNKNOWN_TIME_GAP"),
        "sc graph must surface UNKNOWN_TIME_GAP"
    );

    let view_out = run_sc(&[
        "view",
        "--run",
        "gap-run-01",
        "--out",
        html_path.to_str().unwrap(),
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        view_out.status.success(),
        "sc view failed: {}",
        String::from_utf8_lossy(&view_out.stderr)
    );
    let view_res: ViewOutput = serde_json::from_slice(&view_out.stdout).expect("parse ViewOutput");
    assert!(view_res.is_lower_bound_only);
    assert!(view_res.warning_count >= 1);

    let html = fs::read_to_string(&html_path).expect("read generated HTML");
    assert!(
        html.contains("LOWER-BOUND ONLY WARNING"),
        "sc view HTML must prominently display lower-bound warning banner"
    );
    assert!(
        html.contains("UNKNOWN_TIME_GAP"),
        "sc view HTML must explicitly render UNKNOWN_TIME_GAP warning"
    );
    assert!(
        html.contains("incomplete_unknown_gap"),
        "sc view HTML must display completeness status badge"
    );
}

#[test]
fn e2e_compare_csharp_and_rust_gold_runs_validates_against_schema() {
    let tmp = TempTestDir::new("compare-gold");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();

    let csharp_fixture =
        workspace_root().join("fixtures/migration/traces/csharp-order-gold.otlp.json");
    let rust_fixture = workspace_root().join("fixtures/migration/traces/rust-order-gold.otlp.json");
    let mapping_path = workspace_root().join("fixtures/migration/operation-mapping.v1.json");
    let schema_path = workspace_root().join("schemas/comparison-report.v1.schema.json");

    run_sc_ok(&[
        "import",
        csharp_fixture.to_str().unwrap(),
        "--run",
        "csharp-gold-run",
        "--store",
        store_str,
        "--source-revision",
        "csharp-rev-01",
        "--workload-id",
        "order-gold-workload",
    ]);

    run_sc_ok(&[
        "import",
        rust_fixture.to_str().unwrap(),
        "--run",
        "rust-gold-run",
        "--store",
        store_str,
        "--source-revision",
        "rust-rev-01",
        "--workload-id",
        "order-gold-workload",
    ]);

    let compare_stdout = run_sc_ok(&[
        "compare",
        "--baseline",
        "csharp-gold-run",
        "--candidate",
        "rust-gold-run",
        "--mapping",
        mapping_path.to_str().unwrap(),
        "--store",
        store_str,
    ]);

    // Determinism: running `sc compare` a second time produces byte-identical output.
    let compare_stdout_2 = run_sc_ok(&[
        "compare",
        "--baseline",
        "csharp-gold-run",
        "--candidate",
        "rust-gold-run",
        "--mapping",
        mapping_path.to_str().unwrap(),
        "--store",
        store_str,
    ]);
    assert_eq!(compare_stdout, compare_stdout_2);

    // Validate stdout JSON against schemas/comparison-report.v1.schema.json.
    let schema_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&schema_path).expect("read comparison schema"))
            .expect("parse comparison schema");
    let validator = jsonschema::validator_for(&schema_json).expect("compile comparison schema");
    let instance: serde_json::Value =
        serde_json::from_slice(&compare_stdout).expect("parse compare stdout JSON");
    let errors: Vec<String> = validator
        .iter_errors(&instance)
        .map(|err| err.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "sc compare output failed comparison-report.v1.schema.json validation:\n{}",
        errors.join("\n")
    );

    let report: ComparisonReport =
        serde_json::from_slice(&compare_stdout).expect("deserialize ComparisonReport");
    assert_eq!(report.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(report.baseline_run_id, "csharp-gold-run");
    assert_eq!(report.candidate_run_id, "rust-gold-run");
    assert_eq!(report.provenance, EvidenceClass::Derived);
    assert_eq!(report.unmatched_baseline_operations, Vec::<String>::new());
    assert_eq!(report.unmatched_candidate_operations, Vec::<String>::new());
    assert_eq!(report.operation_comparisons.len(), 5);
    assert!(report
        .operation_comparisons
        .iter()
        .all(|op| op.status == ComparisonNodeStatus::Matched));

    let payment = report
        .operation_comparisons
        .iter()
        .find(|op| op.canonical_operation_id == "order.payment")
        .expect("order.payment comparison");
    let base_payment_p50 = payment.baseline_exclusive_ns.as_ref().unwrap().p50_ns;
    let cand_payment_p50 = payment.candidate_exclusive_ns.as_ref().unwrap().p50_ns;
    assert!(base_payment_p50 > 0);
    assert!(cand_payment_p50 > 0);
    assert_eq!(
        payment.delta_p50_ns,
        Some(i64::try_from(i128::from(cand_payment_p50) - i128::from(base_payment_p50)).unwrap())
    );
}

#[test]
fn e2e_simulate_on_worked_example() {
    let tmp = TempTestDir::new("simulate");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();
    let fixture = workspace_root().join("fixtures/synthetic/worked_example.json");

    run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "worked-sim-01",
        "--store",
        store_str,
    ]);

    // 1. sc simulate branch_a -> 30ms => 70ms critical path, path_switched = true
    let branch_a_stdout = run_sc_ok(&[
        "simulate",
        "--run",
        "worked-sim-01",
        "--node",
        "branch_a",
        "--duration-ms",
        "30",
        "--store",
        store_str,
    ]);
    let branch_a_stdout_2 = run_sc_ok(&[
        "simulate",
        "--run",
        "worked-sim-01",
        "--node",
        "branch_a",
        "--duration-ms",
        "30",
        "--store",
        store_str,
    ]);
    assert_eq!(
        branch_a_stdout, branch_a_stdout_2,
        "sc simulate must be deterministic"
    );

    let sim_a: SimulationResult =
        serde_json::from_slice(&branch_a_stdout).expect("parse SimulationResult for branch_a");
    assert_eq!(sim_a.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(sim_a.provenance, EvidenceClass::Simulated);
    assert_eq!(sim_a.baseline_critical_path_ns, 100_000_000);
    assert_eq!(sim_a.simulated_critical_path_ns, 70_000_000);
    assert_eq!(sim_a.predicted_savings_ns, 30_000_000);
    assert!(sim_a.path_switched);
    assert!(
        !sim_a.assumptions.is_empty(),
        "expected explicit fixed-DAG modeling assumptions"
    );
    assert!(sim_a
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_PATH_SWITCHED));

    // 2. sc simulate branch_b -> 10ms => 100ms critical path (0 savings, off critical path)
    let noncritical_stdout = run_sc_ok(&[
        "simulate",
        "--run",
        "worked-sim-01",
        "--node",
        "branch_b",
        "--duration-ms",
        "10",
        "--store",
        store_str,
    ]);
    let sim_b: SimulationResult =
        serde_json::from_slice(&noncritical_stdout).expect("parse SimulationResult for branch_b");
    assert_eq!(sim_b.provenance, EvidenceClass::Simulated);
    assert_eq!(sim_b.baseline_critical_path_ns, 100_000_000);
    assert_eq!(sim_b.simulated_critical_path_ns, 100_000_000);
    assert_eq!(sim_b.predicted_savings_ns, 0);
    assert!(!sim_b.path_switched);
    assert!(sim_b
        .warnings
        .iter()
        .any(|w| w.code == WARNING_SIMULATION_ZERO_SAVINGS));
}

#[test]
fn e2e_prune_on_worked_example() {
    let tmp = TempTestDir::new("prune");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();
    let fixture = workspace_root().join("fixtures/synthetic/worked_example.json");

    run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "worked-prune-01",
        "--store",
        store_str,
    ]);

    // sc prune --min-share-bps 5000 collapses branch_b while preserving critical path & conservation
    let prune_stdout = run_sc_ok(&[
        "prune",
        "--run",
        "worked-prune-01",
        "--min-share-bps",
        "5000",
        "--store",
        store_str,
    ]);
    let pruned: PrunedGraphView =
        serde_json::from_slice(&prune_stdout).expect("parse PrunedGraphView");
    assert_eq!(pruned.min_share_bps, 5000);
    assert_eq!(pruned.original_critical_path_ns, 100_000_000);
    assert_eq!(pruned.original_total_exclusive_ns, 140_000_000);
    assert_eq!(
        pruned.retained_plus_collapsed_exclusive_ns,
        pruned.original_total_exclusive_ns
    );
    assert!(pruned.retained_node_ids.contains(&"root_setup".to_owned()));
    assert!(pruned.retained_node_ids.contains(&"branch_a".to_owned()));
    assert!(pruned
        .retained_node_ids
        .contains(&"root_join_final".to_owned()));
    assert_eq!(pruned.collapsed_groups.len(), 1);
    assert_eq!(
        pruned.collapsed_groups[0].member_node_ids,
        vec!["branch_b".to_owned()]
    );
    assert_eq!(pruned.collapsed_groups[0].omitted_exclusive_ns, 40_000_000);
}

#[test]
fn e2e_view_with_simulation_and_compare_renders_caveats_and_escapes_xss() {
    let tmp = TempTestDir::new("view-sim-compare");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();
    let sim_path = tmp.path().join("sim.json");
    let cmp_path = tmp.path().join("compare.json");
    let html_path = tmp.path().join("explorer_overlays.html");

    let csharp = workspace_root().join("fixtures/migration/traces/csharp-order-gold.otlp.json");
    let rust = workspace_root().join("fixtures/migration/traces/rust-order-gold.otlp.json");
    let mapping = workspace_root().join("fixtures/migration/operation-mapping.v1.json");
    let worked = workspace_root().join("fixtures/synthetic/worked_example.json");

    for (fixture, run_id, rev) in [
        (&worked, "worked-view-01", "worked-rev-01"),
        (&csharp, "csharp-view-01", "csharp-rev-01"),
        (&rust, "rust-view-01", "rust-rev-01"),
    ] {
        run_sc_ok(&[
            "import",
            fixture.to_str().unwrap(),
            "--run",
            run_id,
            "--store",
            store_str,
            "--source-revision",
            rev,
            "--workload-id",
            "order-gold-workload",
        ]);
    }

    let sim_stdout = run_sc_ok(&[
        "simulate",
        "--run",
        "worked-view-01",
        "--node",
        "branch_a",
        "--duration-ms",
        "30",
        "--store",
        store_str,
    ]);
    let mut sim_res: SimulationResult =
        serde_json::from_slice(&sim_stdout).expect("parse SimulationResult");
    sim_res
        .assumptions
        .push("Untrusted assumption <script>alert('sim-xss')</script>".to_owned());
    fs::write(&sim_path, serde_json::to_vec_pretty(&sim_res).unwrap()).expect("write sim.json");

    let cmp_stdout = run_sc_ok(&[
        "compare",
        "--baseline",
        "csharp-view-01",
        "--candidate",
        "rust-view-01",
        "--mapping",
        mapping.to_str().unwrap(),
        "--store",
        store_str,
    ]);
    let mut cmp_report: ComparisonReport =
        serde_json::from_slice(&cmp_stdout).expect("parse ComparisonReport");
    cmp_report.warnings.push(GraphWarning {
        code: "OUTCOME_STRATIFICATION_ERRORS".to_owned(),
        message: "Outcome stratification warning <script>alert('cmp-xss')</script>".to_owned(),
        node_ids: vec!["order.payment".to_owned()],
    });
    fs::write(&cmp_path, serde_json::to_vec_pretty(&cmp_report).unwrap())
        .expect("write compare.json");

    run_sc_ok(&[
        "view",
        "--run",
        "worked-view-01",
        "--out",
        html_path.to_str().unwrap(),
        "--simulation",
        sim_path.to_str().unwrap(),
        "--compare",
        cmp_path.to_str().unwrap(),
        "--store",
        store_str,
    ]);

    let html = fs::read_to_string(&html_path).expect("read generated HTML");

    assert!(
        html.contains("SIMULATED \u{2014} Fixed-DAG Conditional Estimate (Not a Causal Guarantee)")
    );
    assert!(html.contains("Fixed-DAG Modeling Assumptions"));
    assert!(html.contains("70.000 ms"));
    assert!(html.contains("+30.000 ms"));
    assert!(html.contains("Yes (bottleneck shifted)"));

    assert!(html.contains("Baseline vs Candidate Comparison"));
    assert!(html.contains("Side-by-Side Operation Comparison"));
    assert!(html.contains("OUTCOME_STRATIFICATION_ERRORS"));
    assert!(html.contains("order.payment"));
    assert!(html.contains("matched"));

    assert!(!html.contains("<script>alert('sim-xss')</script>"));
    assert!(!html.contains("<script>alert('cmp-xss')</script>"));
    assert!(html.contains("&lt;script&gt;alert(&#x27;sim-xss&#x27;)&lt;/script&gt;"));
    assert!(html.contains("&lt;script&gt;alert(&#x27;cmp-xss&#x27;)&lt;/script&gt;"));
}

fn sample_experiment_manifest() -> ExperimentManifest {
    ExperimentManifest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: "exp-cli-01".to_owned(),
        approved: true,
        target: "synthetic-order-rust".to_owned(),
        action: "ab_benchmark_compare".to_owned(),
        limits: ExperimentLimits {
            max_duration_secs: 300,
            max_cpu_millicores: Some(2000),
            max_memory_bytes: Some(256 * 1024 * 1024),
            max_error_rate_bps: 100,
            allow_external_writes: false,
        },
        expires_at_utc: "2026-12-31T23:59:59Z".to_owned(),
        rollback_plan: "Revert candidate revision and restore baseline".to_owned(),
        owner: "perf-eng@example.com".to_owned(),
        environment: "local".to_owned(),
        hypothesis: "Candidate reduces p95 latency by >= 5ms".to_owned(),
        provenance: EvidenceClass::Experimental,
        artifact_hashes: std::collections::BTreeMap::new(),
    }
}

#[test]
fn e2e_experiment_plan_and_run_enforce_deny_by_default_policy() {
    let tmp = TempTestDir::new("experiment-cli");
    let approved_path = tmp.path().join("approved_manifest.json");
    let unapproved_path = tmp.path().join("unapproved_manifest.json");
    let expired_path = tmp.path().join("expired_manifest.json");
    let prod_path = tmp.path().join("prod_manifest.json");
    let writes_path = tmp.path().join("writes_manifest.json");

    let base_manifest = sample_experiment_manifest();

    let mut unapproved = base_manifest.clone();
    unapproved.approved = false;

    let mut expired = base_manifest.clone();
    expired.expires_at_utc = "2026-11-01T00:00:00Z".to_owned();

    let mut prod = base_manifest.clone();
    prod.environment = "production".to_owned();

    let mut ext_writes = base_manifest.clone();
    ext_writes.limits.allow_external_writes = true;

    for (path, manifest) in [
        (&approved_path, &base_manifest),
        (&unapproved_path, &unapproved),
        (&expired_path, &expired),
        (&prod_path, &prod),
        (&writes_path, &ext_writes),
    ] {
        fs::write(path, serde_json::to_vec_pretty(manifest).unwrap()).expect("write manifest");
    }

    let now = "2026-11-29T12:00:00Z";

    // 1. `sc experiment plan` on approved manifest -> authorized: true, deterministic output
    let plan_ok_1 = run_sc_ok(&[
        "experiment",
        "plan",
        approved_path.to_str().unwrap(),
        "--now-utc",
        now,
    ]);
    let plan_ok_2 = run_sc_ok(&[
        "experiment",
        "plan",
        approved_path.to_str().unwrap(),
        "--now-utc",
        now,
    ]);
    assert_eq!(
        plan_ok_1, plan_ok_2,
        "sc experiment plan must be deterministic"
    );
    let plan_res: ExperimentPlanOutput =
        serde_json::from_slice(&plan_ok_1).expect("parse ExperimentPlanOutput");
    assert!(plan_res.authorized);
    assert!(plan_res.denial_reason.is_none());
    assert_eq!(plan_res.experiment_id, "exp-cli-01");

    // 2. `sc experiment plan` on unapproved manifest -> authorized: false with denial_reason
    let plan_denied = run_sc_ok(&[
        "experiment",
        "plan",
        unapproved_path.to_str().unwrap(),
        "--now-utc",
        now,
    ]);
    let plan_denied_res: ExperimentPlanOutput =
        serde_json::from_slice(&plan_denied).expect("parse denied ExperimentPlanOutput");
    assert!(!plan_denied_res.authorized);
    assert!(plan_denied_res.denial_reason.is_some());

    // 3. `sc experiment run` on approved manifest -> exit 0, authorized: true
    let run_ok = run_sc_ok(&[
        "experiment",
        "run",
        approved_path.to_str().unwrap(),
        "--now-utc",
        now,
    ]);
    let run_res: ExperimentRunOutput =
        serde_json::from_slice(&run_ok).expect("parse ExperimentRunOutput");
    assert!(run_res.authorized);
    assert_eq!(run_res.evidence_class, EvidenceClass::Experimental);

    // 4. `sc experiment run` on unapproved, expired, prod, or external-writes -> NONZERO EXIT!
    for (label, path) in [
        ("unapproved", &unapproved_path),
        ("expired", &expired_path),
        ("production", &prod_path),
        ("external_writes", &writes_path),
    ] {
        let out = run_sc(&[
            "experiment",
            "run",
            path.to_str().unwrap(),
            "--now-utc",
            now,
        ]);
        assert!(
            !out.status.success(),
            "sc experiment run MUST exit nonzero for {label} manifest"
        );
        assert!(out.stdout.is_empty(), "stdout must be empty on denial");
        assert!(
            !out.stderr.is_empty(),
            "stderr must explain denial for {label} manifest"
        );
    }
}

#[test]
fn serve_rejects_non_loopback_bind_by_default_with_nonzero_exit() {
    let tmp = TempTestDir::new("serve-guard");
    let store_dir = tmp.path().join("store");

    let out = run_sc(&[
        "serve",
        "--bind",
        "0.0.0.0:8090",
        "--store",
        store_dir.to_str().unwrap(),
    ]);
    assert!(
        !out.status.success(),
        "sc serve --bind 0.0.0.0:8090 MUST fail with nonzero exit code"
    );
    assert!(out.stdout.is_empty(), "stdout must be empty on bind error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("non-loopback") || stderr.contains("localhost"),
        "stderr must explain localhost-only guard, got: {stderr}"
    );
}

#[test]
fn tampered_graph_artifact_is_rejected_by_sc_graph() {
    let tmp = TempTestDir::new("tamper-read");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();
    let fixture = workspace_root().join("fixtures/synthetic/worked_example.json");

    run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "tamper-run-01",
        "--store",
        store_str,
    ]);

    let graph_file = store_dir
        .join("tamper-run-01")
        .join("graphs")
        .join("00000000000000000000000000000001.json");
    let mut contents = fs::read_to_string(&graph_file).expect("read stored graph");
    contents.push(' ');
    fs::write(&graph_file, contents).expect("tamper stored graph");

    let out = run_sc(&["graph", "--run", "tamper-run-01", "--store", store_str]);
    assert!(
        !out.status.success(),
        "sc graph MUST fail with nonzero exit code when stored graph is tampered"
    );
    assert!(
        out.stdout.is_empty(),
        "stdout must be empty on tamper error"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("integrity"),
        "stderr must report integrity failure, got: {stderr}"
    );
}

#[test]
fn e2e_import_vendor_formats_and_plugins_command() {
    let tmp = TempTestDir::new("vendor-formats-plugins");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();

    // 1. sc import --format datadog
    let dd_fixture = workspace_root().join("fixtures/synthetic/vendors/datadog.json");
    let dd_stdout = run_sc_ok(&[
        "import",
        "--format",
        "datadog",
        dd_fixture.to_str().unwrap(),
        "--run",
        "dd-1",
        "--store",
        store_str,
    ]);
    let dd_imported: ImportOutput =
        serde_json::from_slice(&dd_stdout).expect("parse datadog ImportOutput");
    assert_eq!(dd_imported.run_id, "dd-1");
    assert_eq!(
        dd_imported.trace_ids,
        vec!["dd77b34da6a3ce929d0e0e4736000001".to_owned()]
    );

    let dd_graph_stdout = run_sc_ok(&["graph", "--run", "dd-1", "--store", store_str]);
    let dd_graph: GraphOutput =
        serde_json::from_slice(&dd_graph_stdout).expect("parse datadog GraphOutput");
    assert_eq!(dd_graph.graph.nodes.len(), 3);
    assert!(dd_graph.critical_path.critical_path_duration_ns > 0);

    // 2. sc import --format kusto
    let kusto_fixture = workspace_root().join("fixtures/synthetic/vendors/kusto.json");
    let kusto_stdout = run_sc_ok(&[
        "import",
        "--format",
        "kusto",
        kusto_fixture.to_str().unwrap(),
        "--run",
        "kusto-1",
        "--store",
        store_str,
    ]);
    let kusto_imported: ImportOutput =
        serde_json::from_slice(&kusto_stdout).expect("parse kusto ImportOutput");
    assert_eq!(kusto_imported.run_id, "kusto-1");
    assert_eq!(
        kusto_imported.trace_ids,
        vec!["ku77b34da6a3ce929d0e0e4736000005".to_owned()]
    );

    let kusto_graph_stdout = run_sc_ok(&["graph", "--run", "kusto-1", "--store", store_str]);
    let kusto_graph: GraphOutput =
        serde_json::from_slice(&kusto_graph_stdout).expect("parse kusto GraphOutput");
    assert_eq!(kusto_graph.graph.nodes.len(), 3);
    assert!(kusto_graph.critical_path.critical_path_duration_ns > 0);

    // 3. sc plugins
    let plugins_stdout_1 = run_sc_ok(&["plugins"]);
    let plugins_stdout_2 = run_sc_ok(&["plugins"]);
    assert_eq!(
        plugins_stdout_1, plugins_stdout_2,
        "sc plugins must be byte-for-byte deterministic"
    );
    let plugins: PluginsResponse =
        serde_json::from_slice(&plugins_stdout_1).expect("parse PluginsResponse");
    assert_eq!(plugins.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        plugins.telemetry_adapters,
        vec![
            "chronicle",
            "datadog",
            "elastic",
            "grafana",
            "kusto",
            "newrelic",
            "otlp",
            "splunk",
        ]
    );
    assert_eq!(
        plugins.storage_backends,
        vec!["file", "s3", "azblob", "gcs"]
    );
    assert_eq!(
        plugins.event_brokers,
        vec![
            "memory",
            "kafka",
            "eventhubs",
            "eventgrid",
            "sqs",
            "pubsub",
            "nats",
        ]
    );
}

#[test]
fn serve_fail_closed_auth_and_rate_limit_flags() {
    let tmp = TempTestDir::new("serve-auth-guard");
    let store_dir = tmp.path().join("store");
    let store_str = store_dir.to_str().unwrap();

    // 1. Non-loopback + --allow-non-loopback + default --auth none (no --insecure-no-auth) -> FAIL CLOSED.
    let out = run_sc(&[
        "serve",
        "--bind",
        "0.0.0.0:8090",
        "--allow-non-loopback",
        "--store",
        store_str,
    ]);
    assert!(
        !out.status.success(),
        "sc serve --bind 0.0.0.0:8090 --allow-non-loopback without auth MUST fail closed"
    );
    assert!(out.stdout.is_empty(), "stdout must be empty on error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--auth none") && stderr.contains("--insecure-no-auth"),
        "stderr must explain fail-closed auth requirement, got: {stderr}"
    );

    // 2. --auth bearer without --api-keys-file -> FAIL.
    let out = run_sc(&["serve", "--auth", "bearer", "--store", store_str]);
    assert!(
        !out.status.success(),
        "sc serve --auth bearer without --api-keys-file MUST fail"
    );
    assert_eq!(
        out.stdout,
        Vec::<u8>::new(),
        "stdout must be empty on error"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--api-keys-file"),
        "stderr must mention --api-keys-file, got: {stderr}"
    );

    // 3a. --auth oidc without --oidc-issuer / --oidc-audience -> FAIL validation.
    let out = run_sc(&["serve", "--auth", "oidc", "--store", store_str]);
    assert!(
        !out.status.success(),
        "sc serve --auth oidc without issuer/audience MUST fail"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--oidc-issuer") && stderr.contains("--oidc-audience"),
        "stderr must mention --oidc-issuer and --oidc-audience, got: {stderr}"
    );

    // 3b. --auth oidc with issuer & audience when `oidc` feature is disabled -> clear feature-off error.
    #[cfg(not(feature = "oidc"))]
    {
        let out = run_sc(&[
            "serve",
            "--auth",
            "oidc",
            "--oidc-issuer",
            "https://issuer.example.com",
            "--oidc-audience",
            "systemcircuit-api",
            "--store",
            store_str,
        ]);
        assert!(
            !out.status.success(),
            "sc serve --auth oidc MUST fail when oidc feature is disabled"
        );
        assert!(out.stdout.is_empty(), "stdout must be empty on error");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("oidc"),
            "stderr must name Cargo feature `oidc`, got: {stderr}"
        );
    }

    // 4. --rate-limit-burst without --rate-limit-rps -> FAIL.
    let out = run_sc(&["serve", "--rate-limit-burst", "10", "--store", store_str]);
    assert!(
        !out.status.success(),
        "sc serve --rate-limit-burst without --rate-limit-rps MUST fail"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--rate-limit-rps"),
        "stderr must mention --rate-limit-rps, got: {stderr}"
    );
}

#[test]
fn serve_cloud_store_uri_validation_and_feature_gate() {
    // 1. Credential query parameters in --store URI are always rejected regardless of features.
    let out = run_sc(&[
        "serve",
        "--store",
        "s3://my-bucket/prefix?access_key=AKIAEXAMPLE",
    ]);
    assert!(
        !out.status.success(),
        "sc serve with credential query param in --store MUST fail"
    );
    assert!(out.stdout.is_empty(), "stdout must be empty on error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("credential query parameter") && stderr.contains("forbidden"),
        "stderr must reject credential query params, got: {stderr}"
    );

    // 2. When cloud-aws is disabled, s3:// URI must fail naming 'cloud-aws'.
    #[cfg(not(feature = "cloud-aws"))]
    {
        let out = run_sc(&["serve", "--store", "s3://my-bucket/prefix"]);
        assert!(
            !out.status.success(),
            "sc serve --store s3://my-bucket/prefix MUST fail when cloud-aws is disabled"
        );
        assert!(out.stdout.is_empty(), "stdout must be empty on error");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("cloud-aws"),
            "stderr must name Cargo feature 'cloud-aws', got: {stderr}"
        );
    }
}

#[test]
fn worker_eventgrid_push_only_and_serve_events_validation() {
    let tmp = TempTestDir::new("worker-and-events");
    let store_str = tmp.path().to_str().unwrap();

    // 1. sc worker --from eventgrid://... must return push-only guidance and exit nonzero.
    let out = run_sc(&[
        "worker",
        "--from",
        "eventgrid://my-topic.eastus-1.eventgrid.azure.net/api/events",
        "--store",
        store_str,
    ]);
    assert!(
        !out.status.success(),
        "sc worker --from eventgrid:// MUST fail as push-only"
    );
    assert!(out.stdout.is_empty(), "stdout must be empty on error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("push-only") && stderr.contains("/v1/events/cloudevents"),
        "stderr must explain Event Grid is push-only and targets /v1/events/cloudevents, got: {stderr}"
    );

    // 2. sc worker --from memory:// succeeds cleanly with 0 messages processed.
    let stdout = run_sc_ok(&[
        "worker",
        "--from",
        "memory://",
        "--store",
        store_str,
        "--tenant",
        "local",
        "--format",
        "auto",
        "--max-messages",
        "5",
    ]);
    let summary: WorkerSummary = serde_json::from_slice(&stdout).expect("parse WorkerSummary JSON");
    assert_eq!(summary.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(summary.broker, "memory");
    assert_eq!(summary.tenant_id, "local");
    assert_eq!(summary.messages_processed, 0);
    assert_eq!(summary.messages_failed, 0);

    // 3. sc serve --events with unsupported scheme fails validation.
    let out = run_sc(&[
        "serve",
        "--store",
        store_str,
        "--events",
        "unsupported://broker/topic",
    ]);
    assert!(
        !out.status.success(),
        "sc serve --events unsupported:// MUST fail validation"
    );
    assert!(out.stdout.is_empty(), "stdout must be empty on error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unsupported event broker URI scheme"),
        "stderr must report unsupported event broker URI scheme, got: {stderr}"
    );

    // 4. When kafka feature is disabled, sc serve --events kafka://... must name 'kafka'.
    #[cfg(not(feature = "kafka"))]
    {
        let out = run_sc(&[
            "serve",
            "--store",
            store_str,
            "--events",
            "kafka://127.0.0.1:9092/traces",
        ]);
        assert!(
            !out.status.success(),
            "sc serve --events kafka:// MUST fail when kafka feature is disabled"
        );
        assert!(out.stdout.is_empty(), "stdout must be empty on error");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("kafka"),
            "stderr must name Cargo feature 'kafka', got: {stderr}"
        );
    }
}

fn graph_json(store: &Path, run: &str) -> serde_json::Value {
    let out = run_sc_ok(&["graph", "--run", run, "--store", store.to_str().unwrap()]);
    serde_json::from_slice(&out).expect("parse sc graph JSON")
}

#[test]
fn plain_parent_child_trace_gets_full_critical_path_and_raw_input_is_not_stored() {
    let tmp = TempTestDir::new("plain-tree");
    let store = tmp.path().join("runs");
    let fixture = workspace_root().join("fixtures/synthetic/otlp/plain_parent_child.otlp.json");
    run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "plain",
        "--store",
        store.to_str().unwrap(),
    ]);

    // Root (100ms) with db (10-80ms) and cache (10-30ms) in parallel: the request's critical path
    // is db (70ms) followed by the root's own time (30ms) = the full 100ms; cache has 50ms slack.
    let g = graph_json(&store, "plain");
    let cp = &g["critical_path"];
    assert_eq!(cp["critical_path_duration_ns"], 100_000_000);
    assert_eq!(cp["observed_wall_duration_ns"], 100_000_000);
    assert_eq!(cp["unexplained_gap_ns"], 0);
    assert_eq!(
        cp["critical_path_node_ids"],
        serde_json::json!(["a000000000000002", "a000000000000001"])
    );
    assert_eq!(
        cp["node_timings"]["a000000000000003"]["slack_ns"],
        50_000_000
    );
    assert_eq!(cp["outcome_node_id"], "a000000000000001");

    // The raw upload (which carried a `password` attribute) is never persisted: only the
    // normalized, redacted trace is stored.
    let run_dir = store.join("plain");
    assert!(!run_dir.join("traces/input.json").exists());
    assert!(run_dir.join("traces/normalized.json").is_file());
    for entry in walk(&run_dir) {
        let text = fs::read_to_string(&entry).unwrap_or_default();
        assert!(
            !text.contains("sc-test-secret-do-not-store"),
            "secret leaked into {}",
            entry.display()
        );
    }
}

#[test]
fn contradictory_span_link_is_ignored_and_critical_path_never_exceeds_wall_time() {
    let tmp = TempTestDir::new("causality");
    let store = tmp.path().join("runs");
    let fixture = workspace_root().join("fixtures/synthetic/otlp/valid_order_trace.otlp.json");
    run_sc_ok(&[
        "import",
        fixture.to_str().unwrap(),
        "--run",
        "order",
        "--store",
        store.to_str().unwrap(),
    ]);

    // pricing.quote links to inventory.check as a predecessor but starts at 10ms, long before
    // inventory ends at 80ms. Chaining them would claim 110ms for a 100ms request.
    let g = graph_json(&store, "order");
    let cp = &g["critical_path"];
    assert_eq!(cp["critical_path_duration_ns"], 100_000_000);
    assert!(cp["critical_path_duration_ns"].as_u64() <= cp["observed_wall_duration_ns"].as_u64());
    assert!(cp["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "CAUSALITY_CONFLICT"));
    assert_ne!(cp["evidence"]["confidence"], "exact");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).expect("read dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn short_sequential_siblings_are_chained_without_gaps() {
    // Sub-millisecond spans under a synchronized clock: the 1ms tolerance must not let a span
    // count as its own predecessor and drop the real sibling ordering.
    let tmp = TempTestDir::new("short-siblings");
    let store = tmp.path().join("runs");
    for (run, file) in [
        ("csharp", "csharp-order-gold.otlp.json"),
        ("rust", "rust-order-gold.otlp.json"),
    ] {
        let fixture = workspace_root()
            .join("fixtures/migration/traces")
            .join(file);
        run_sc_ok(&[
            "import",
            fixture.to_str().unwrap(),
            "--run",
            run,
            "--store",
            store.to_str().unwrap(),
        ]);
        let g = graph_json(&store, run);
        let cp = &g["critical_path"];
        assert_eq!(cp["unexplained_gap_ns"], 0, "{run}: {cp}");
        assert_eq!(
            cp["critical_path_duration_ns"], cp["observed_wall_duration_ns"],
            "{run}"
        );
        let names: Vec<String> = cp["critical_path_node_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| {
                g["graph"]["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|n| n["id"] == *id)
                    .and_then(|n| n["canonical_operation_id"].as_str())
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            names,
            [
                "order.validate",
                "order.inventory",
                "order.persist",
                "order.create"
            ],
            "{run}"
        );
    }
}
