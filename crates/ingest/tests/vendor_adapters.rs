use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use flate2::write::GzEncoder;
use flate2::Compression;
use systemcircuit_contracts::{sha256_hex, ContractError, NodeStatus};
use systemcircuit_ingest::{
    finalize_adapter_spans, prepare_adapter_payload, AdapterRegistry, IngestPolicy, NormalizedRun,
    RawAdapterSpan, TelemetryAdapter, WARNING_CHRONICLE_SECURITY_EVENT, WARNING_DUPLICATE_SPAN_ID,
};

fn vendor_fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/synthetic/vendors")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|err| panic!("failed reading {}: {err}", path.display()))
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).expect("write gzip");
    encoder.finish().expect("finish gzip")
}

fn assert_no_sensitive_leaks(run: &NormalizedRun, label: &str) {
    let serialized = serde_json::to_string(run).expect("serialize NormalizedRun");
    for forbidden in [
        "secret",
        "password",
        "authorization",
        "Bearer ",
        "Basic ",
        "db.connection_string",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "{label}: sensitive substring '{forbidden}' leaked into NormalizedRun"
        );
    }
    let total_dropped: usize = run.traces.iter().map(|t| t.dropped_attribute_count).sum();
    assert!(
        total_dropped > 0,
        "{label}: expected at least one sensitive attribute to be dropped"
    );
}

#[test]
fn registry_lists_all_builtin_formats_deterministically() {
    let registry = AdapterRegistry::default_builtin();
    assert_eq!(
        registry.list_formats(),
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
    for fmt in registry.list_formats() {
        let adapter = registry.get(fmt).expect("adapter present");
        assert_eq!(adapter.format_id(), fmt);
        assert_ne!(adapter.display_name(), "");
    }
}

#[test]
fn all_seven_vendor_fixtures_normalize_with_explicit_and_auto_format() {
    let registry = AdapterRegistry::default_builtin();
    let policy = IngestPolicy::default();

    let cases: [(&str, &str, usize, &str); 7] = [
        ("datadog", "datadog.json", 3, "checkout.submit"),
        ("elastic", "elastic.json", 3, "search.orders"),
        ("grafana", "grafana.json", 2, "catalog.list"),
        ("newrelic", "newrelic.json", 3, "billing.create_invoice"),
        ("kusto", "kusto.json", 3, "shipping.dispatch"),
        ("splunk", "splunk.json", 3, "auth.issue_token"),
        ("chronicle", "chronicle.json", 3, "edge.waf_inspect"),
    ];

    for (format_id, fixture_file, expected_spans, expected_root_op) in cases {
        let bytes = vendor_fixture(fixture_file);
        let explicit = registry
            .normalize_with_format(format_id, &bytes, &policy)
            .unwrap_or_else(|err| panic!("{format_id} explicit normalize failed: {err}"));

        assert_eq!(explicit.input_sha256, sha256_hex(&bytes));
        assert_eq!(explicit.traces.len(), 1, "{format_id}: expected 1 trace");
        assert_eq!(
            explicit.total_spans_kept, expected_spans,
            "{format_id}: unexpected span count"
        );

        let trace = &explicit.traces[0];
        let root = trace
            .spans
            .iter()
            .find(|s| s.parent_span_id.is_none())
            .unwrap_or_else(|| panic!("{format_id}: missing root span"));
        assert_eq!(
            root.canonical_operation_id.as_deref(),
            Some(expected_root_op),
            "{format_id}: unexpected root canonical_operation_id"
        );
        assert!(
            root.duration_ns > 0,
            "{format_id}: root duration must be > 0"
        );

        let child_count = trace
            .spans
            .iter()
            .filter(|s| s.parent_span_id.as_deref() == Some(root.span_id.as_str()))
            .count();
        assert_eq!(
            child_count,
            expected_spans - 1,
            "{format_id}: expected child spans attached to root"
        );

        assert_no_sensitive_leaks(&explicit, format_id);

        // Verify `"auto"` produces the exact same NormalizedRun as explicit format_id.
        let auto_run = registry
            .normalize_with_format("auto", &bytes, &policy)
            .unwrap_or_else(|err| panic!("{format_id} auto normalize failed: {err}"));
        assert_eq!(
            auto_run, explicit,
            "{format_id}: auto-detected normalization diverged from explicit"
        );
    }
}

#[test]
fn chronicle_emits_security_event_warnings_for_block_and_alert_only() {
    let registry = AdapterRegistry::default_builtin();
    let bytes = vendor_fixture("chronicle.json");
    let run = registry
        .normalize_with_format("chronicle", &bytes, &IngestPolicy::default())
        .expect("chronicle normalize");

    let sec_warnings: Vec<_> = run
        .warnings
        .iter()
        .filter(|w| w.code == WARNING_CHRONICLE_SECURITY_EVENT)
        .collect();
    assert_eq!(
        sec_warnings.len(),
        2,
        "expected 2 CHRONICLE_SECURITY_EVENT warnings (ALERT + BLOCK, not ALLOW)"
    );
    assert!(sec_warnings
        .iter()
        .any(|w| w.node_ids == vec!["ch00000000000001".to_owned()] && w.message.contains("ALERT")));
    assert!(sec_warnings
        .iter()
        .any(|w| w.node_ids == vec!["ch00000000000002".to_owned()] && w.message.contains("BLOCK")));

    let blocked_span = run.traces[0]
        .spans
        .iter()
        .find(|s| s.span_id == "ch00000000000002")
        .expect("blocked span");
    assert_eq!(blocked_span.status, NodeStatus::Error);

    let allowed_span = run.traces[0]
        .spans
        .iter()
        .find(|s| s.span_id == "ch00000000000003")
        .expect("allowed span");
    assert_eq!(allowed_span.status, NodeStatus::Ok);
}

#[test]
fn gzip_compressed_vendor_payload_and_gzip_bomb_protection() {
    let registry = AdapterRegistry::default_builtin();
    let policy = IngestPolicy::default();

    // Valid gzipped Datadog payload works via both explicit and `"auto"`.
    let raw = vendor_fixture("datadog.json");
    let gz = gzip_bytes(&raw);
    let run_explicit = registry
        .normalize_with_format("datadog", &gz, &policy)
        .expect("gzipped datadog explicit");
    let run_auto = registry
        .normalize_with_format("auto", &gz, &policy)
        .expect("gzipped datadog auto");
    assert_eq!(run_explicit.input_sha256, sha256_hex(&gz));
    assert_eq!(run_explicit, run_auto);
    assert_eq!(run_explicit.total_spans_kept, 3);

    // Gzip bomb (highly compressible zeros exceeding max_decompress_ratio) must be rejected.
    let bomb_raw = vec![b'0'; 256 * 1024];
    let bomb_gz = gzip_bytes(&bomb_raw);
    for fmt in [
        "datadog",
        "elastic",
        "grafana",
        "newrelic",
        "kusto",
        "splunk",
        "chronicle",
        "auto",
    ] {
        let err = registry
            .normalize_with_format(fmt, &bomb_gz, &policy)
            .expect_err("gzip bomb must be rejected");
        assert!(
            matches!(err, ContractError::LimitExceeded(_)),
            "{fmt}: expected LimitExceeded for gzip bomb, got {err:?}"
        );
    }
}

#[test]
fn deterministic_output_and_duplicate_span_deduplication() {
    let registry = AdapterRegistry::default_builtin();
    let policy = IngestPolicy::default();

    let payload_order_a = br#"[
        {"trace_id":"t1","span_id":"s2","parent_id":"s1","service":"svc","name":"child","start":1732896000010000000,"duration":20000000,"error":0,"meta":{"systemcircuit.operation.id":"op.child"}},
        {"trace_id":"t1","span_id":"s1","parent_id":"0","service":"svc","name":"root","start":1732896000000000000,"duration":50000000,"error":0,"meta":{"systemcircuit.operation.id":"op.root"}},
        {"trace_id":"t1","span_id":"s2","parent_id":"s1","service":"svc","name":"child","start":1732896000010000000,"duration":20000000,"error":0,"meta":{"systemcircuit.operation.id":"op.child"}}
    ]"#;
    let payload_order_b = br#"[
        {"trace_id":"t1","span_id":"s1","parent_id":"0","service":"svc","name":"root","start":1732896000000000000,"duration":50000000,"error":0,"meta":{"systemcircuit.operation.id":"op.root"}},
        {"trace_id":"t1","span_id":"s2","parent_id":"s1","service":"svc","name":"child","start":1732896000010000000,"duration":20000000,"error":0,"meta":{"systemcircuit.operation.id":"op.child"}},
        {"trace_id":"t1","span_id":"s2","parent_id":"s1","service":"svc","name":"child","start":1732896000010000000,"duration":20000000,"error":0,"meta":{"systemcircuit.operation.id":"op.child"}}
    ]"#;

    let run_a = registry
        .normalize_with_format("datadog", payload_order_a, &policy)
        .expect("order A");
    let run_b = registry
        .normalize_with_format("datadog", payload_order_b, &policy)
        .expect("order B");

    assert_eq!(run_a.traces, run_b.traces);
    assert_eq!(run_a.warnings, run_b.warnings);
    assert_eq!(run_a.total_spans_seen, 3);
    assert_eq!(run_a.total_spans_kept, 2);
    assert_eq!(run_a.total_duplicates_removed, 1);
    assert!(run_a
        .warnings
        .iter()
        .any(|w| w.code == WARNING_DUPLICATE_SPAN_ID && w.node_ids == vec!["s2".to_owned()]));
}

struct CustomCsvAdapter;

impl TelemetryAdapter for CustomCsvAdapter {
    fn format_id(&self) -> &'static str {
        "custom-csv"
    }

    fn display_name(&self) -> &'static str {
        "Custom CSV Telemetry Adapter"
    }

    fn normalize(
        &self,
        bytes: &[u8],
        policy: &IngestPolicy,
    ) -> Result<NormalizedRun, ContractError> {
        let (input_sha256, decompressed) = prepare_adapter_payload(bytes, policy)?;
        let text = std::str::from_utf8(&decompressed)
            .map_err(|err| ContractError::Serialization(format!("invalid UTF-8 CSV: {err}")))?;

        let mut spans = Vec::new();
        for line in text.lines().skip(1) {
            if line.trim().is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() < 7 {
                return Err(ContractError::Validation("invalid CSV row".to_owned()));
            }
            let mut attrs = BTreeMap::new();
            attrs.insert("systemcircuit.operation.id".to_owned(), cols[6].to_owned());
            attrs.insert("authorization".to_owned(), "Bearer csv-secret".to_owned());
            spans.push(RawAdapterSpan {
                trace_id: cols[0].to_owned(),
                span_id: cols[1].to_owned(),
                parent_span_id: (!cols[2].is_empty()).then(|| cols[2].to_owned()),
                service: cols[3].to_owned(),
                name: cols[4].to_owned(),
                kind: "internal".to_owned(),
                instrumentation_scope: Some("adapter.custom-csv".to_owned()),
                start_utc_ns: cols[5].parse::<i64>().expect("start_ns"),
                end_utc_ns: cols[5].parse::<i64>().expect("start_ns") + 10_000_000,
                host: None,
                status: NodeStatus::Ok,
                attributes: attrs,
                links: Vec::new(),
            });
        }

        finalize_adapter_spans(spans, &BTreeMap::new(), input_sha256, policy)
    }
}

#[test]
fn custom_user_adapter_registration_and_redaction() {
    let mut registry = AdapterRegistry::default_builtin();
    registry.register(Box::new(CustomCsvAdapter));

    assert!(registry.list_formats().contains(&"custom-csv"));

    let csv = b"trace_id,span_id,parent_id,service,name,start_ns,op_id\n\
                ctrace1,cspan1,,csv-svc,csv.root,1732896000000000000,csv.op.root\n\
                ctrace1,cspan2,cspan1,csv-svc,csv.child,1732896000001000000,csv.op.child\n";

    let run = registry
        .normalize_with_format("custom-csv", csv, &IngestPolicy::default())
        .expect("custom-csv normalize");

    assert_eq!(run.total_spans_kept, 2);
    assert_eq!(
        run.traces[0].spans[0].canonical_operation_id.as_deref(),
        Some("csv.op.root")
    );
    assert_no_sensitive_leaks(&run, "custom-csv");

    let err = registry
        .normalize_with_format("nonexistent-vendor", csv, &IngestPolicy::default())
        .expect_err("unknown format must fail");
    assert!(matches!(err, ContractError::Validation(_)));
}
