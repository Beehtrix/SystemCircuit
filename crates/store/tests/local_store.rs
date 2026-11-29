use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;
use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ContractError, HASH_ALGORITHM_SHA256, SCHEMA_VERSION_V1,
};
use systemcircuit_store::{validate_safe_id, LocalRunStore, MANIFEST_FILENAME};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "systemcircuit-store-test-{label}-{}-{seq}",
            std::process::id()
        ));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SampleMetrics {
    p50_ns: u64,
    p99_ns: u64,
    endpoint: String,
}

#[test]
fn rejects_unsafe_ids_and_traversal() {
    let invalid_ids = [
        "",
        ".",
        "..",
        "../evil",
        "evil/..",
        "foo..bar",
        "a/b",
        r"a\b",
        "run\0id",
        "run with spaces",
        "run:1",
        "run$1",
        "run;rm",
    ];

    for bad in invalid_ids {
        let err = validate_safe_id(bad).unwrap_err();
        assert!(
            matches!(err, ContractError::Validation(_)),
            "expected Validation error for '{bad}', got {err:?}"
        );
    }

    let valid_ids = ["run-001", "baseline_v1.2", "A9-z0._", "2026-11-29_run.1"];
    for good in valid_ids {
        assert!(
            validate_safe_id(good).is_ok(),
            "expected '{good}' to be accepted"
        );
    }
}

#[test]
fn rejects_traversal_in_run_id_and_rel_path() {
    let tmp = TempDir::new("traversal");
    let store = LocalRunStore::create_or_open(tmp.path()).expect("open store");

    for bad_run_id in ["../evil", "a/b", r"a\b", "", "bad\0id"] {
        assert!(matches!(
            store.init_run(bad_run_id, "rev1", "wl1"),
            Err(ContractError::Validation(_))
        ));
        assert!(matches!(
            store.read_manifest(bad_run_id),
            Err(ContractError::Validation(_))
        ));
        assert!(matches!(
            store.verify_run_integrity(bad_run_id),
            Err(ContractError::Validation(_))
        ));
    }

    store
        .init_run("safe-run-1", "abc123", "order-api")
        .expect("init run");

    let bad_rel_paths = [
        "",
        "../evil.json",
        "traces/../evil.json",
        "traces/../../secret.txt",
        r"traces\evil.json",
        "/absolute.json",
        "traces/",
        "traces//double.json",
        "traces/./dot.json",
        "traces/nul\0.json",
        "traces/bad name.json",
        MANIFEST_FILENAME,
    ];

    for bad_rel in bad_rel_paths {
        assert!(
            matches!(
                store.write_raw_artifact("safe-run-1", bad_rel, b"payload"),
                Err(ContractError::Validation(_))
            ),
            "expected write_raw_artifact to reject '{bad_rel}'"
        );
        assert!(
            matches!(
                store.write_json_artifact("safe-run-1", bad_rel, &json!({"k": "v"})),
                Err(ContractError::Validation(_))
            ),
            "expected write_json_artifact to reject '{bad_rel}'"
        );
        assert!(
            matches!(
                store.read_json_artifact::<serde_json::Value>("safe-run-1", bad_rel),
                Err(ContractError::Validation(_))
            ),
            "expected read_json_artifact to reject '{bad_rel}'"
        );
    }
}

#[test]
fn write_read_deterministic_hashing_list_and_export() {
    let tmp = TempDir::new("roundtrip");
    let store_root = tmp.path().join("runs");
    let store = LocalRunStore::create_or_open(&store_root).expect("create store");

    let init_manifest = store
        .init_run("run-b", "git-rev-b", "workload-order-v1")
        .expect("init run-b");
    assert_eq!(init_manifest.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(init_manifest.run_id, "run-b");
    assert_eq!(init_manifest.source_revision, "git-rev-b");
    assert_eq!(init_manifest.workload_id, "workload-order-v1");
    assert!(init_manifest.created_at_utc.ends_with('Z'));
    assert!(init_manifest.artifacts.is_empty());

    // Duplicate init must fail.
    assert!(matches!(
        store.init_run("run-b", "git-rev-b", "workload-order-v1"),
        Err(ContractError::Validation(_))
    ));

    // Write JSON artifact and verify canonical JSON hashing.
    let metrics = SampleMetrics {
        p50_ns: 12_500_000,
        p99_ns: 48_000_000,
        endpoint: "/orders".to_owned(),
    };
    let expected_json_bytes = canonical_json_bytes(&metrics).expect("canonical bytes");
    let expected_json_sha = sha256_hex(&expected_json_bytes);

    let json_hash = store
        .write_json_artifact("run-b", "metrics.json", &metrics)
        .expect("write metrics.json");
    assert_eq!(json_hash.algorithm, HASH_ALGORITHM_SHA256);
    assert_eq!(json_hash.value, expected_json_sha);

    // Write nested raw artifact.
    let raw_payload = b"span-1,span-2,12345\n";
    let raw_hash = store
        .write_raw_artifact("run-b", "traces/trace-01.csv", raw_payload)
        .expect("write nested raw artifact");
    assert_eq!(raw_hash.value, sha256_hex(raw_payload));

    // Verify deterministic canonical JSON hashing across different key insertion orders.
    let mut map_a = BTreeMap::new();
    map_a.insert("z_key", 1_u64);
    map_a.insert("a_key", 2_u64);
    let json_val_b = json!({ "a_key": 2, "z_key": 1 });

    let hash_a = store
        .write_json_artifact("run-b", "traces/order-a.json", &map_a)
        .expect("write order-a");
    let hash_b = store
        .write_json_artifact("run-b", "traces/order-b.json", &json_val_b)
        .expect("write order-b");
    assert_eq!(hash_a, hash_b);

    // Read back manifest and JSON artifact.
    let manifest = store.read_manifest("run-b").expect("read manifest");
    assert_eq!(manifest.artifacts.len(), 4);
    assert_eq!(
        manifest.artifacts.get("metrics.json").map(String::as_str),
        Some(expected_json_sha.as_str())
    );
    assert_eq!(
        manifest
            .artifacts
            .get("traces/trace-01.csv")
            .map(String::as_str),
        Some(raw_hash.value.as_str())
    );

    let read_metrics: SampleMetrics = store
        .read_json_artifact("run-b", "metrics.json")
        .expect("read metrics.json");
    assert_eq!(read_metrics, metrics);

    // Integrity check passes.
    assert!(store
        .verify_run_integrity("run-b")
        .expect("verify integrity"));

    // Initialize additional runs out of lexicographical order and verify sorted list_runs.
    store.init_run("run-c", "rev-c", "wl").expect("init run-c");
    store.init_run("run-a", "rev-a", "wl").expect("init run-a");
    // Stray directory without manifest.json and stray file should be ignored by list_runs.
    fs::create_dir_all(store_root.join("stray-dir")).expect("create stray dir");
    fs::write(store_root.join("notes.txt"), b"ignore me").expect("create stray file");

    let runs = store.list_runs().expect("list runs");
    assert_eq!(runs, vec!["run-a", "run-b", "run-c"]);

    // Export run-b to a separate directory and verify exported contents.
    let export_dir = tmp.path().join("exported-run-b");
    let exported_manifest = store
        .export_run("run-b", &export_dir)
        .expect("export run-b");
    assert_eq!(exported_manifest, manifest);

    assert!(export_dir.join(MANIFEST_FILENAME).is_file());
    let exported_metrics_bytes =
        fs::read(export_dir.join("metrics.json")).expect("read exported metrics");
    assert_eq!(sha256_hex(&exported_metrics_bytes), expected_json_sha);
    let exported_trace_bytes =
        fs::read(export_dir.join("traces").join("trace-01.csv")).expect("read exported trace");
    assert_eq!(exported_trace_bytes, raw_payload);
}

#[test]
fn detects_tampered_and_missing_artifacts() {
    let tmp = TempDir::new("tamper");
    let store = LocalRunStore::create_or_open(tmp.path().join("runs")).expect("open store");

    store
        .init_run("run-tamper", "rev-1", "wl-1")
        .expect("init run");
    store
        .write_json_artifact("run-tamper", "graph.json", &json!({"nodes": [1, 2, 3]}))
        .expect("write graph.json");
    store
        .write_raw_artifact("run-tamper", "profiles/cpu.txt", b"sample-profile-data")
        .expect("write profile");

    assert!(store
        .verify_run_integrity("run-tamper")
        .expect("initial integrity check"));

    // Modify a single byte in graph.json on disk after writing.
    let graph_path = tmp
        .path()
        .join("runs")
        .join("run-tamper")
        .join("graph.json");
    let mut tampered = fs::read(&graph_path).expect("read graph.json");
    tampered[0] ^= 0x01;
    fs::write(&graph_path, &tampered).expect("write tampered graph.json");

    let err = store
        .verify_run_integrity("run-tamper")
        .expect_err("tampered artifact must fail integrity check");
    assert!(matches!(err, ContractError::Validation(_)));

    // Export must also fail when integrity is compromised.
    let export_dir = tmp.path().join("should-not-export");
    let export_err = store
        .export_run("run-tamper", &export_dir)
        .expect_err("export must fail on tampered run");
    assert!(matches!(export_err, ContractError::Validation(_)));
    assert!(!export_dir.exists());

    // Missing artifact detection on another run.
    store
        .init_run("run-missing", "rev-2", "wl-2")
        .expect("init run-missing");
    store
        .write_raw_artifact("run-missing", "profiles/mem.bin", b"mem-data")
        .expect("write mem.bin");
    fs::remove_file(
        tmp.path()
            .join("runs")
            .join("run-missing")
            .join("profiles")
            .join("mem.bin"),
    )
    .expect("remove mem.bin");

    let missing_err = store
        .verify_run_integrity("run-missing")
        .expect_err("missing artifact must fail integrity check");
    assert!(matches!(missing_err, ContractError::Validation(_)));
}

#[test]
fn rejects_windows_reserved_device_names() {
    let reserved = [
        "CON",
        "con",
        "PRN",
        "AUX",
        "NUL",
        "nul",
        "CON.json",
        "AUX.json",
        "nul.txt",
        "COM1",
        "com9",
        "com4.log",
        "LPT1",
        "LPT9",
        "lpt3.tar.gz",
    ];

    for bad in reserved {
        let err = validate_safe_id(bad).unwrap_err();
        assert!(
            matches!(err, ContractError::Validation(_)),
            "expected Validation error for Windows reserved name '{bad}', got {err:?}"
        );
    }

    // Non-reserved names sharing prefixes should still be allowed.
    for allowed in [
        "console",
        "auxiliary",
        "nullable",
        "COM10",
        "LPT0",
        "my-con",
    ] {
        assert!(
            validate_safe_id(allowed).is_ok(),
            "expected '{allowed}' to be accepted"
        );
    }

    let tmp = TempDir::new("win-reserved");
    let store = LocalRunStore::create_or_open(tmp.path().join("runs")).expect("open store");
    for bad_run in ["CON", "NUL", "AUX.json", "COM1", "LPT9"] {
        assert!(matches!(
            store.init_run(bad_run, "rev", "wl"),
            Err(ContractError::Validation(_))
        ));
    }

    store
        .init_run("safe-run-win", "rev", "wl")
        .expect("init safe run");
    for bad_rel in [
        "CON.json",
        "traces/AUX.json",
        "traces/nul.txt",
        "COM1/trace.json",
        "LPT9",
    ] {
        assert!(
            matches!(
                store.write_raw_artifact("safe-run-win", bad_rel, b"{}"),
                Err(ContractError::Validation(_))
            ),
            "expected write_raw_artifact to reject '{bad_rel}'"
        );
    }
}

#[test]
fn delete_run_and_enforce_retention_work_deterministically() {
    let tmp = TempDir::new("retention");
    let store = LocalRunStore::create_or_open(tmp.path().join("runs")).expect("open store");

    // Initialize 4 runs with explicit distinct created_at_utc timestamps so ordering is tested
    // across both timestamp differences and deterministic run_id tie-breaking.
    let runs_spec = [
        ("run-04", "2026-11-29T10:00:03Z"),
        ("run-02", "2026-11-29T10:00:01Z"),
        ("run-01", "2026-11-29T10:00:01Z"), // same timestamp as run-02; tie-break by run_id
        ("run-03", "2026-11-29T10:00:02Z"),
    ];
    for (run_id, created_at) in runs_spec {
        let mut manifest = store
            .init_run(run_id, "rev-1", "wl-1")
            .expect("init retention run");
        manifest.created_at_utc = created_at.to_owned();
        let manifest_path = store.root().join(run_id).join(MANIFEST_FILENAME);
        let bytes = canonical_json_bytes(&manifest).expect("canonical manifest");
        fs::write(&manifest_path, bytes).expect("rewrite manifest timestamp");
    }

    // No-op when max_runs >= current count.
    let none_deleted = store.enforce_retention(4).expect("retention no-op");
    assert_eq!(none_deleted, Vec::<String>::new());

    // Keep 2 newest runs (run-03 and run-04); oldest two (run-01 then run-02) must be deleted.
    let deleted = store.enforce_retention(2).expect("enforce retention to 2");
    assert_eq!(deleted, vec!["run-01", "run-02"]);
    assert_eq!(
        store.list_runs().expect("list runs"),
        vec!["run-03", "run-04"]
    );

    // Direct delete_run removes run-03.
    store.delete_run("run-03").expect("delete run-03");
    assert_eq!(store.list_runs().expect("list runs"), vec!["run-04"]);

    // Deleting missing or invalid run ID fails with Validation error.
    assert!(matches!(
        store.delete_run("run-03"),
        Err(ContractError::Validation(_))
    ));
    assert!(matches!(
        store.delete_run("../escape"),
        Err(ContractError::Validation(_))
    ));
}
