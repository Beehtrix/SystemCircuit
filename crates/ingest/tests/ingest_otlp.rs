//! Integration tests for OTLP/JSON ingestion, validation, redaction, limits, and determinism.

use std::io::Write;
use std::path::PathBuf;

use flate2::write::GzEncoder;
use flate2::Compression;
use prost::Message;
use systemcircuit_contracts::{ContractError, NodeStatus};
use systemcircuit_ingest::otlp_proto::{
    any_value, AnyValue, ExportTraceServiceRequest as ProtoExportTraceServiceRequest,
    InstrumentationScope as ProtoInstrumentationScope, KeyValue as ProtoKeyValue,
    Link as ProtoLink, Resource as ProtoResource, ResourceSpans as ProtoResourceSpans,
    ScopeSpans as ProtoScopeSpans, Span as ProtoSpan, Status as ProtoStatus,
};
use systemcircuit_ingest::{
    normalize, normalize_auto, normalize_protobuf, normalize_with_policy, IngestLimits,
    IngestPolicy, WARNING_DUPLICATE_SPAN_ID,
};

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/synthetic/otlp")
        .join(name);
    std::fs::read(&path)
        .unwrap_or_else(|err| panic!("failed reading fixture {}: {err}", path.display()))
}

#[test]
fn valid_order_trace_normalizes_and_redacts_secrets() {
    let bytes = fixture_bytes("valid_order_trace.otlp.json");
    let policy = IngestPolicy {
        run_id: "run-order-001".to_owned(),
        source_revision: "abc1234".to_owned(),
        workload_id: "checkout-steady-v1".to_owned(),
        ..IngestPolicy::default()
    };

    let run = normalize_with_policy(&bytes, &policy).expect("valid OTLP fixture must normalize");
    assert_eq!(run.run_id, "run-order-001");
    assert_eq!(run.source_revision, "abc1234");
    assert_eq!(run.workload_id, "checkout-steady-v1");
    assert_eq!(run.input_sha256.len(), 64);
    assert_eq!(run.total_spans_seen, 3);
    assert_eq!(run.total_spans_kept, 3);
    assert_eq!(run.total_duplicates_removed, 0);
    assert_eq!(run.warnings, Vec::new());
    assert_eq!(run.traces.len(), 1);

    let trace = &run.traces[0];
    assert_eq!(trace.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(trace.spans.len(), 3);
    assert_eq!(trace.duplicate_span_ids, Vec::<String>::new());
    // Dropped span+link attributes:
    // root: authorization, http.request.header.cookie, user_id, request.body, custom.unlisted.flag (5)
    // inventory: db.connection_string (1)
    // pricing: pricing.discount_ratio (1) + link auth_token (1) = 8 total
    assert_eq!(trace.dropped_attribute_count, 8);

    // Deterministic order: (start_utc_ns, span_id)
    let root = &trace.spans[0];
    assert_eq!(root.span_id, "00f067aa0ba902b7");
    assert_eq!(root.parent_span_id, None);
    assert_eq!(
        root.canonical_operation_id.as_deref(),
        Some("order.checkout")
    );
    assert_eq!(root.service, "order-service");
    assert_eq!(root.host.as_deref(), Some("order-node-01"));
    assert_eq!(
        root.instrumentation_scope.as_deref(),
        Some("systemcircuit.synthetic.order@0.1.0")
    );
    assert_eq!(root.kind, "server");
    assert_eq!(root.duration_ns, 100_000_000);
    assert_eq!(root.status, NodeStatus::Ok);
    assert_eq!(
        root.attributes
            .get("http.response.status_code")
            .map(String::as_str),
        Some("200")
    );
    assert_eq!(
        root.attributes
            .get("telemetry.sdk.language")
            .map(String::as_str),
        Some("rust")
    );

    let inventory = &trace.spans[1];
    assert_eq!(inventory.span_id, "1111111111111111");
    assert_eq!(
        inventory.parent_span_id.as_deref(),
        Some("00f067aa0ba902b7")
    );
    assert_eq!(
        inventory.canonical_operation_id.as_deref(),
        Some("order.inventory")
    );
    assert_eq!(inventory.kind, "client");
    assert_eq!(inventory.duration_ns, 70_000_000);
    assert_eq!(inventory.status, NodeStatus::Ok);
    assert_eq!(
        inventory
            .attributes
            .get("retry.attempt")
            .map(String::as_str),
        Some("0")
    );

    let pricing = &trace.spans[2];
    assert_eq!(pricing.span_id, "2222222222222222");
    assert_eq!(pricing.kind, "internal");
    assert_eq!(pricing.duration_ns, 40_000_000);
    assert_eq!(pricing.status, NodeStatus::Unset);
    assert_eq!(pricing.links.len(), 1);
    assert_eq!(
        pricing.links[0]
            .attributes
            .get("systemcircuit.edge.kind")
            .map(String::as_str),
        Some("follows_from")
    );
    assert!(!pricing.links[0].attributes.contains_key("auth_token"));

    // Verify no sensitive keys or secret values leaked anywhere in serialized output.
    let serialized = serde_json::to_string(&run).expect("NormalizedRun must serialize");
    for forbidden in [
        "super-secret-token-123",
        "session=xyz",
        "synthetic-user-42",
        "postgres://user:pass",
        "should-never-appear",
        "leak-me-not",
        "authorization",
        "connection_string",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "redacted token/value '{forbidden}' leaked into normalized output"
        );
    }
}

#[test]
fn duplicate_spans_are_deduplicated_with_warning() {
    let bytes = fixture_bytes("duplicate_spans.otlp.json");
    let run = normalize(&bytes).expect("duplicate spans fixture must normalize");

    assert_eq!(run.total_spans_seen, 4);
    assert_eq!(run.total_spans_kept, 2);
    assert_eq!(run.total_duplicates_removed, 2);
    assert_eq!(run.traces.len(), 1);

    let trace = &run.traces[0];
    assert_eq!(trace.spans.len(), 2);
    assert_eq!(trace.duplicate_span_ids, vec!["0000000000000002"]);
    assert_eq!(trace.spans[0].duplicate_count, 0);
    assert_eq!(trace.spans[1].duplicate_count, 2);
    assert_eq!(trace.warnings.len(), 1);
    assert_eq!(trace.warnings[0].code, WARNING_DUPLICATE_SPAN_ID);
    assert_eq!(trace.warnings[0].node_ids, vec!["0000000000000002"]);
    assert_eq!(run.warnings, trace.warnings);
}

#[test]
fn invalid_malformed_fixture_is_rejected() {
    let bytes = fixture_bytes("invalid_malformed.otlp.json");
    let err = normalize(&bytes).expect_err("malformed JSON must be rejected");
    assert!(
        matches!(err, ContractError::Serialization(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn invalid_missing_ids_fixture_is_rejected() {
    let bytes = fixture_bytes("invalid_missing_ids.otlp.json");
    let err = normalize(&bytes).expect_err("missing traceId/spanId must be rejected");
    assert!(
        matches!(err, ContractError::Validation(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn invalid_negative_duration_fixture_is_rejected() {
    let bytes = fixture_bytes("invalid_negative_duration.otlp.json");
    let err = normalize(&bytes).expect_err("negative span duration must be rejected");
    assert!(
        matches!(err, ContractError::Validation(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn cross_span_clock_skew_is_preserved() {
    let payload = br#"{
      "resourceSpans": [{
        "resource": { "attributes": [{ "key": "service.name", "value": { "stringValue": "svc-a" } }] },
        "scopeSpans": [{
          "spans": [
            {
              "traceId": "11111111111111111111111111111111",
              "spanId": "aaaaaaaaaaaaaaaa",
              "name": "parent",
              "kind": 2,
              "startTimeUnixNano": "1000000",
              "endTimeUnixNano": "2000000"
            },
            {
              "traceId": "11111111111111111111111111111111",
              "spanId": "bbbbbbbbbbbbbbbb",
              "parentSpanId": "aaaaaaaaaaaaaaaa",
              "name": "child-skewed-early",
              "kind": 3,
              "startTimeUnixNano": "950000",
              "endTimeUnixNano": "1500000"
            }
          ]
        }]
      }]
    }"#;

    let run = normalize(payload).expect("cross-span clock skew must be preserved");
    assert_eq!(run.traces[0].spans.len(), 2);
    // Child starts earlier due to skew, so deterministic (start_utc_ns, span_id) places it first.
    assert_eq!(run.traces[0].spans[0].span_id, "bbbbbbbbbbbbbbbb");
    assert_eq!(run.traces[0].spans[0].duration_ns, 550_000);
    assert_eq!(run.traces[0].spans[1].span_id, "aaaaaaaaaaaaaaaa");
    assert_eq!(run.traces[0].spans[1].duration_ns, 1_000_000);
}

#[test]
fn sensitive_keys_are_stripped_even_if_misconfigured_in_allowlist() {
    let payload = br#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [{
            "traceId": "22222222222222222222222222222222",
            "spanId": "cccccccccccccccc",
            "name": "auth.op",
            "startTimeUnixNano": "100",
            "endTimeUnixNano": "200",
            "attributes": [
              { "key": "authorization", "value": { "stringValue": "Bearer topsecret" } },
              { "key": "custom.api_token", "value": { "stringValue": "tok_123" } },
              { "key": "http.request.method", "value": { "stringValue": "GET" } }
            ]
          }]
        }]
      }]
    }"#;

    let mut policy = IngestPolicy::default();
    policy.attribute_allowlist.push("authorization".to_owned());
    policy
        .attribute_allowlist
        .push("custom.api_token".to_owned());

    let run = normalize_with_policy(payload, &policy).expect("should normalize with redaction");
    let attrs = &run.traces[0].spans[0].attributes;
    assert!(!attrs.contains_key("authorization"));
    assert!(!attrs.contains_key("custom.api_token"));
    assert_eq!(
        attrs.get("http.request.method").map(String::as_str),
        Some("GET")
    );
}

#[test]
fn enforces_payload_size_limit() {
    let bytes = fixture_bytes("valid_order_trace.otlp.json");
    let policy = IngestPolicy {
        limits: IngestLimits {
            max_payload_bytes: 64,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };

    let err = normalize_with_policy(&bytes, &policy).expect_err("oversize payload must fail");
    assert!(
        matches!(err, ContractError::LimitExceeded(_)),
        "unexpected error: {err:?}"
    );
}

#[test]
fn enforces_max_total_spans_and_max_spans_per_trace() {
    let bytes = fixture_bytes("valid_order_trace.otlp.json");

    let policy_total = IngestPolicy {
        limits: IngestLimits {
            max_total_spans: 2,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    let err = normalize_with_policy(&bytes, &policy_total)
        .expect_err("exceeding max_total_spans must fail");
    assert!(matches!(err, ContractError::LimitExceeded(_)));

    let policy_per_trace = IngestPolicy {
        limits: IngestLimits {
            max_spans_per_trace: 2,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    let err = normalize_with_policy(&bytes, &policy_per_trace)
        .expect_err("exceeding max_spans_per_trace must fail");
    assert!(matches!(err, ContractError::LimitExceeded(_)));
}

#[test]
fn enforces_max_traces_attributes_value_len_and_links() {
    let two_traces = br#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [
            { "traceId": "11111111111111111111111111111111", "spanId": "1111111111111111", "name": "a", "startTimeUnixNano": "1", "endTimeUnixNano": "2" },
            { "traceId": "22222222222222222222222222222222", "spanId": "2222222222222222", "name": "b", "startTimeUnixNano": "1", "endTimeUnixNano": "2" }
          ]
        }]
      }]
    }"#;
    let max_traces_policy = IngestPolicy {
        limits: IngestLimits {
            max_traces: 1,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    assert!(matches!(
        normalize_with_policy(two_traces, &max_traces_policy),
        Err(ContractError::LimitExceeded(_))
    ));

    let bytes = fixture_bytes("valid_order_trace.otlp.json");

    let max_attrs_policy = IngestPolicy {
        limits: IngestLimits {
            max_attributes_per_span: 2,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    assert!(matches!(
        normalize_with_policy(&bytes, &max_attrs_policy),
        Err(ContractError::LimitExceeded(_))
    ));

    let max_val_len_policy = IngestPolicy {
        limits: IngestLimits {
            max_attr_value_len: 8,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    assert!(matches!(
        normalize_with_policy(&bytes, &max_val_len_policy),
        Err(ContractError::LimitExceeded(_))
    ));

    let max_links_policy = IngestPolicy {
        limits: IngestLimits {
            max_links_per_span: 0,
            ..IngestLimits::default()
        },
        ..IngestPolicy::default()
    };
    assert!(matches!(
        normalize_with_policy(&bytes, &max_links_policy),
        Err(ContractError::LimitExceeded(_))
    ));
}

#[test]
fn normalization_is_deterministic_across_input_permutations() {
    let bundle_a = br#"{
      "resourceSpans": [{
        "resource": { "attributes": [{ "key": "service.name", "value": { "stringValue": "svc" } }] },
        "scopeSpans": [{
          "spans": [
            { "traceId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "spanId": "0000000000000002", "name": "b2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "300" },
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000002", "name": "a2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "400" },
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000001", "name": "a1", "kind": 2, "startTimeUnixNano": "100", "endTimeUnixNano": "500" },
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000002", "name": "a2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "400" }
          ]
        }]
      }]
    }"#;

    let bundle_b = br#"{
      "resourceSpans": [{
        "resource": { "attributes": [{ "key": "service.name", "value": { "stringValue": "svc" } }] },
        "scopeSpans": [{
          "spans": [
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000001", "name": "a1", "kind": 2, "startTimeUnixNano": "100", "endTimeUnixNano": "500" },
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000002", "name": "a2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "400" },
            { "traceId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "spanId": "0000000000000002", "name": "b2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "300" },
            { "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "spanId": "0000000000000002", "name": "a2", "kind": 1, "startTimeUnixNano": "200", "endTimeUnixNano": "400" }
          ]
        }]
      }]
    }"#;

    let run_a = normalize(bundle_a).expect("bundle A must normalize");
    let run_b = normalize(bundle_b).expect("bundle B must normalize");

    assert_eq!(run_a.traces, run_b.traces);
    assert_eq!(run_a.warnings, run_b.warnings);
    assert_eq!(run_a.total_spans_seen, run_b.total_spans_seen);
    assert_eq!(run_a.total_spans_kept, run_b.total_spans_kept);
    assert_eq!(
        run_a.total_duplicates_removed,
        run_b.total_duplicates_removed
    );
    assert_ne!(run_a.input_sha256, run_b.input_sha256);
}

#[test]
fn rejects_invalid_kind_status_and_all_zero_ids() {
    let bad_kind = br#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [{
            "traceId": "11111111111111111111111111111111",
            "spanId": "1111111111111111",
            "kind": 99,
            "startTimeUnixNano": "1",
            "endTimeUnixNano": "2"
          }]
        }]
      }]
    }"#;
    assert!(matches!(
        normalize(bad_kind),
        Err(ContractError::Validation(_))
    ));

    let bad_status = br#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [{
            "traceId": "11111111111111111111111111111111",
            "spanId": "1111111111111111",
            "status": { "code": "STATUS_CODE_BOGUS" },
            "startTimeUnixNano": "1",
            "endTimeUnixNano": "2"
          }]
        }]
      }]
    }"#;
    assert!(matches!(
        normalize(bad_status),
        Err(ContractError::Validation(_))
    ));

    let zero_trace = br#"{
      "resourceSpans": [{
        "scopeSpans": [{
          "spans": [{
            "traceId": "00000000000000000000000000000000",
            "spanId": "1111111111111111",
            "startTimeUnixNano": "1",
            "endTimeUnixNano": "2"
          }]
        }]
      }]
    }"#;
    assert!(matches!(
        normalize(zero_trace),
        Err(ContractError::Validation(_))
    ));
}

fn gzip_compress(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("write gzip bytes");
    encoder.finish().expect("finish gzip stream")
}

fn proto_kv_str(key: &str, value: &str) -> ProtoKeyValue {
    ProtoKeyValue {
        key: key.to_owned(),
        value: Some(AnyValue {
            value: Some(any_value::Value::StringValue(value.to_owned())),
        }),
    }
}

fn proto_kv_int(key: &str, value: i64) -> ProtoKeyValue {
    ProtoKeyValue {
        key: key.to_owned(),
        value: Some(AnyValue {
            value: Some(any_value::Value::IntValue(value)),
        }),
    }
}

fn proto_kv_bool(key: &str, value: bool) -> ProtoKeyValue {
    ProtoKeyValue {
        key: key.to_owned(),
        value: Some(AnyValue {
            value: Some(any_value::Value::BoolValue(value)),
        }),
    }
}

#[test]
fn valid_gzipped_otlp_json_bundle_ingests_cleanly() {
    let raw_bytes = fixture_bytes("valid_order_trace.otlp.json");
    let gz_bytes = gzip_compress(&raw_bytes);
    assert!(gz_bytes.len() < raw_bytes.len());

    let policy = IngestPolicy {
        run_id: "run-gz-001".to_owned(),
        source_revision: "rev-gz".to_owned(),
        workload_id: "wl-gz".to_owned(),
        ..IngestPolicy::default()
    };

    let raw_run = normalize_with_policy(&raw_bytes, &policy).expect("raw JSON must normalize");
    let gz_run = normalize_with_policy(&gz_bytes, &policy).expect("gzipped JSON must normalize");
    let auto_run = normalize_auto(&gz_bytes, Some("application/json"), &policy)
        .expect("normalize_auto must handle gzipped JSON");
    let sniff_run = normalize_auto(&gz_bytes, None, &policy)
        .expect("normalize_auto without content-type must sniff gzipped JSON");

    assert_eq!(gz_run.traces, raw_run.traces);
    assert_eq!(gz_run.warnings, raw_run.warnings);
    assert_eq!(gz_run.total_spans_seen, raw_run.total_spans_seen);
    assert_eq!(gz_run.total_spans_kept, raw_run.total_spans_kept);
    assert_eq!(auto_run, gz_run);
    assert_eq!(sniff_run, gz_run);
    assert_ne!(gz_run.input_sha256, raw_run.input_sha256);
}

#[test]
fn rejects_high_ratio_gzip_bomb_without_oom() {
    let zeros = vec![0_u8; 512 * 1024]; // 512 KiB of zeros
    let bomb = gzip_compress(&zeros);
    // Compression ratio is well above the 20:1 default cap (~900:1).
    assert!(bomb.len() < 2048, "expected highly compressed gzip bomb");

    let policy = IngestPolicy::default();

    let err_json = normalize_with_policy(&bomb, &policy)
        .expect_err("gzip bomb must be rejected by normalize_with_policy");
    assert!(
        matches!(err_json, ContractError::LimitExceeded(_)),
        "expected LimitExceeded, got {err_json:?}"
    );

    let err_proto = normalize_protobuf(&bomb, &policy)
        .expect_err("gzip bomb must be rejected by normalize_protobuf");
    assert!(
        matches!(err_proto, ContractError::LimitExceeded(_)),
        "expected LimitExceeded, got {err_proto:?}"
    );

    let err_auto = normalize_auto(&bomb, Some("application/x-protobuf"), &policy)
        .expect_err("gzip bomb must be rejected by normalize_auto");
    assert!(
        matches!(err_auto, ContractError::LimitExceeded(_)),
        "expected LimitExceeded, got {err_auto:?}"
    );
}

fn sample_proto_request() -> ProtoExportTraceServiceRequest {
    let trace_id = hex::decode("4bf92f3577b34da6a3ce929d0e0e4736").expect("valid hex");
    let root_span_id = hex::decode("00f067aa0ba902b7").expect("valid hex");
    let child_span_id = hex::decode("1111111111111111").expect("valid hex");
    let linked_trace_id = hex::decode("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").expect("valid hex");
    let linked_span_id = hex::decode("bbbbbbbbbbbbbbbb").expect("valid hex");

    let child_span = ProtoSpan {
        trace_id: trace_id.clone(),
        span_id: child_span_id,
        trace_state: String::new(),
        parent_span_id: root_span_id.clone(),
        name: "order.inventory".to_owned(),
        kind: 3, // SPAN_KIND_CLIENT
        start_time_unix_nano: 1_700_000_000_010_000_000,
        end_time_unix_nano: 1_700_000_000_080_000_000,
        attributes: vec![
            proto_kv_str("systemcircuit.operation.id", "order.inventory"),
            proto_kv_int("retry.attempt", 1),
            proto_kv_bool("cache.hit", false),
            proto_kv_str("db.connection_string", "postgres://secret:pass@db/orders"),
        ],
        dropped_attributes_count: 0,
        links: vec![ProtoLink {
            trace_id: linked_trace_id,
            span_id: linked_span_id,
            trace_state: String::new(),
            attributes: vec![
                proto_kv_str("systemcircuit.edge.kind", "follows_from"),
                proto_kv_str("auth_token", "must-not-leak"),
            ],
        }],
        status: Some(ProtoStatus {
            message: String::new(),
            code: 1, // STATUS_CODE_OK
        }),
    };

    ProtoExportTraceServiceRequest {
        resource_spans: vec![ProtoResourceSpans {
            resource: Some(ProtoResource {
                attributes: vec![
                    proto_kv_str("service.name", "order-service"),
                    proto_kv_str("host.name", "order-node-01"),
                    proto_kv_str("telemetry.sdk.language", "rust"),
                ],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ProtoScopeSpans {
                scope: Some(ProtoInstrumentationScope {
                    name: "systemcircuit.proto.test".to_owned(),
                    version: "0.1.0".to_owned(),
                    attributes: Vec::new(),
                    dropped_attributes_count: 0,
                }),
                spans: vec![
                    ProtoSpan {
                        trace_id,
                        span_id: root_span_id,
                        trace_state: String::new(),
                        parent_span_id: Vec::new(),
                        name: "POST /orders".to_owned(),
                        kind: 2, // SPAN_KIND_SERVER
                        start_time_unix_nano: 1_700_000_000_000_000_000,
                        end_time_unix_nano: 1_700_000_000_100_000_000,
                        attributes: vec![
                            proto_kv_str("systemcircuit.operation.id", "order.checkout"),
                            proto_kv_str("http.request.method", "POST"),
                            proto_kv_int("http.response.status_code", 200),
                            proto_kv_str("authorization", "Bearer super-secret-proto"),
                        ],
                        dropped_attributes_count: 0,
                        links: Vec::new(),
                        status: Some(ProtoStatus {
                            message: String::new(),
                            code: 1, // STATUS_CODE_OK
                        }),
                    },
                    child_span.clone(),
                    child_span, // intentional duplicate to verify deduplication
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

const SAMPLE_PROTO_JSON_EQUIVALENT: &[u8] = br#"{
      "resourceSpans": [{
        "resource": {
          "attributes": [
            { "key": "service.name", "value": { "stringValue": "order-service" } },
            { "key": "host.name", "value": { "stringValue": "order-node-01" } },
            { "key": "telemetry.sdk.language", "value": { "stringValue": "rust" } }
          ]
        },
        "scopeSpans": [{
          "scope": { "name": "systemcircuit.proto.test", "version": "0.1.0" },
          "spans": [
            {
              "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
              "spanId": "00f067aa0ba902b7",
              "name": "POST /orders",
              "kind": 2,
              "startTimeUnixNano": "1700000000000000000",
              "endTimeUnixNano": "1700000000100000000",
              "attributes": [
                { "key": "systemcircuit.operation.id", "value": { "stringValue": "order.checkout" } },
                { "key": "http.request.method", "value": { "stringValue": "POST" } },
                { "key": "http.response.status_code", "value": { "intValue": 200 } },
                { "key": "authorization", "value": { "stringValue": "Bearer super-secret-proto" } }
              ],
              "status": { "code": 1 }
            },
            {
              "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
              "spanId": "1111111111111111",
              "parentSpanId": "00f067aa0ba902b7",
              "name": "order.inventory",
              "kind": 3,
              "startTimeUnixNano": "1700000000010000000",
              "endTimeUnixNano": "1700000000080000000",
              "attributes": [
                { "key": "systemcircuit.operation.id", "value": { "stringValue": "order.inventory" } },
                { "key": "retry.attempt", "value": { "intValue": 1 } },
                { "key": "cache.hit", "value": { "boolValue": false } },
                { "key": "db.connection_string", "value": { "stringValue": "postgres://secret:pass@db/orders" } }
              ],
              "links": [{
                "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "spanId": "bbbbbbbbbbbbbbbb",
                "attributes": [
                  { "key": "systemcircuit.edge.kind", "value": { "stringValue": "follows_from" } },
                  { "key": "auth_token", "value": { "stringValue": "must-not-leak" } }
                ]
              }],
              "status": { "code": 1 }
            },
            {
              "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
              "spanId": "1111111111111111",
              "parentSpanId": "00f067aa0ba902b7",
              "name": "order.inventory",
              "kind": 3,
              "startTimeUnixNano": "1700000000010000000",
              "endTimeUnixNano": "1700000000080000000",
              "attributes": [
                { "key": "systemcircuit.operation.id", "value": { "stringValue": "order.inventory" } },
                { "key": "retry.attempt", "value": { "intValue": 1 } },
                { "key": "cache.hit", "value": { "boolValue": false } },
                { "key": "db.connection_string", "value": { "stringValue": "postgres://secret:pass@db/orders" } }
              ],
              "links": [{
                "traceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "spanId": "bbbbbbbbbbbbbbbb",
                "attributes": [
                  { "key": "systemcircuit.edge.kind", "value": { "stringValue": "follows_from" } },
                  { "key": "auth_token", "value": { "stringValue": "must-not-leak" } }
                ]
              }],
              "status": { "code": 1 }
            }
          ]
        }]
      }]
    }"#;

#[test]
fn protobuf_binary_raw_and_gzipped_matches_json_with_redaction_and_dedup() {
    let proto_request = sample_proto_request();

    let policy = IngestPolicy {
        run_id: "run-proto-001".to_owned(),
        source_revision: "rev-proto".to_owned(),
        workload_id: "wl-proto".to_owned(),
        ..IngestPolicy::default()
    };

    let proto_bytes = proto_request.encode_to_vec();
    let proto_gz_bytes = gzip_compress(&proto_bytes);

    let json_run = normalize_with_policy(SAMPLE_PROTO_JSON_EQUIVALENT, &policy)
        .expect("JSON equivalent must normalize");
    let proto_run = normalize_protobuf(&proto_bytes, &policy).expect("raw protobuf must normalize");
    let proto_auto_run = normalize_auto(&proto_bytes, Some("application/x-protobuf"), &policy)
        .expect("normalize_auto protobuf must normalize");
    let proto_sniff_run = normalize_auto(&proto_bytes, None, &policy)
        .expect("normalize_auto must sniff raw protobuf");
    let proto_gz_run = normalize_auto(&proto_gz_bytes, Some("application/x-protobuf"), &policy)
        .expect("normalize_auto must handle gzipped protobuf");

    assert_eq!(proto_run.traces, json_run.traces);
    assert_eq!(proto_run.warnings, json_run.warnings);
    assert_eq!(proto_run.total_spans_seen, 3);
    assert_eq!(proto_run.total_spans_kept, 2);
    assert_eq!(proto_run.total_duplicates_removed, 1);
    assert_eq!(proto_auto_run, proto_run);
    assert_eq!(proto_sniff_run, proto_run);
    assert_eq!(proto_gz_run.traces, proto_run.traces);
    assert_eq!(proto_gz_run.warnings, proto_run.warnings);

    // Ensure sensitive attributes were stripped on protobuf path too.
    let serialized = serde_json::to_string(&proto_run).expect("serialize NormalizedRun");
    for forbidden in [
        "super-secret-proto",
        "postgres://secret",
        "must-not-leak",
        "authorization",
        "connection_string",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "secret '{forbidden}' leaked from protobuf ingest"
        );
    }
}

#[test]
fn adversarial_fuzz_corpus_never_panics() {
    let policy = IngestPolicy::default();
    let mut corpus: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"{}".to_vec(),
        b"[]".to_vec(),
        b"null".to_vec(),
        b"{\"resourceSpans\":null}".to_vec(),
        b"{\"resourceSpans\":[{}]}".to_vec(),
        b"{\"resourceSpans\":[{\"scopeSpans\":[{\"spans\":[{}]}]}]}".to_vec(),
        b"{".to_vec(),
        b"{\"resourceSpans\":".to_vec(),
        vec![0x1f, 0x8b],                   // truncated gzip magic
        vec![0x1f, 0x8b, 0x08, 0x00, 0xff], // corrupt gzip header
        vec![0x00],
        vec![0xff; 32],
        vec![0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f], // invalid protobuf varint length
        vec![0x0a, 0x05, 0x01, 0x02],             // truncated protobuf length-delimited
        vec![0x08, 0x96, 0x01],                   // unexpected wire type for tag 1
        b"   \t\n{not json}".to_vec(),
        b"{\"resourceSpans\":[{\"scopeSpans\":[{\"spans\":[{\"traceId\":\"aa\",\"spanId\":\"bb\",\"startTimeUnixNano\":\"999999999999999999999999999\",\"endTimeUnixNano\":\"1\"}]}]}]}".to_vec(),
        b"{\"resourceSpans\":[{\"scopeSpans\":[{\"spans\":[{\"traceId\":\"aa\",\"spanId\":\"bb\",\"startTimeUnixNano\":-5,\"endTimeUnixNano\":-10}]}]}]}".to_vec(),
        b"{\"resourceSpans\":[{\"scopeSpans\":[{\"spans\":[{\"traceId\":\"aa\",\"spanId\":\"bb\",\"startTimeUnixNano\":10,\"endTimeUnixNano\":20,\"attributes\":[{\"key\":\"k\",\"value\":{\"doubleValue\":1e309}}]}]}]}]}".to_vec(),
    ];

    // Add 40 deterministic pseudo-random byte payloads (LCG PRNG) to exceed 50+ total inputs.
    let mut state: u64 = 0x5157_E3C1_ACED_BEEF;
    for case_idx in 0..40_usize {
        let len = (case_idx * 17 + 3) % 256;
        let mut buf = Vec::with_capacity(len);
        if case_idx % 5 == 0 {
            // Prefix some cases with gzip magic to exercise corrupt gzip decoding paths.
            buf.extend_from_slice(&[0x1f, 0x8b]);
        } else if case_idx % 5 == 1 {
            // Prefix some cases with '{' to exercise JSON parser error paths.
            buf.push(b'{');
        }
        while buf.len() < len {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((state >> 56) as u8);
        }
        corpus.push(buf);
    }

    assert!(corpus.len() >= 50);

    let content_types = [
        None,
        Some("application/json"),
        Some("application/x-protobuf"),
        Some("application/octet-stream"),
    ];

    for payload in &corpus {
        for ct in content_types {
            let _ = normalize_auto(payload, ct, &policy);
        }
    }
}
