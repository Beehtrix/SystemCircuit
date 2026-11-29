#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use systemcircuit_ingest::{normalize_auto, IngestLimits, IngestPolicy};

fuzz_target!(|data: &[u8]| {
    let policy = IngestPolicy {
        limits: IngestLimits {
            max_payload_bytes: 256 * 1024,
            max_traces: 64,
            max_spans_per_trace: 512,
            max_total_spans: 1024,
            max_attributes_per_span: 64,
            max_attr_value_len: 1024,
            max_links_per_span: 32,
            max_decompress_ratio: 20,
        },
        ..IngestPolicy::default()
    };

    let _ = normalize_auto(data, None, &policy);
    let _ = normalize_auto(data, Some("application/json"), &policy);
    let _ = normalize_auto(data, Some("application/x-protobuf"), &policy);
});
