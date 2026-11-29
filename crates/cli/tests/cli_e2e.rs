//! End-to-end integration and golden tests for the `sc` CLI binary and local explorer.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use systemcircuit_cli::{GraphOutput, ImportOutput, VersionOutput, ViewOutput};
use systemcircuit_contracts::{
    ComparisonNodeStatus, ComparisonReport, EvidenceClass, GraphSnapshot, SCHEMA_VERSION_V1,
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
    assert!(imported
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
    assert!(export_dir.join("traces/input.json").is_file());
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
