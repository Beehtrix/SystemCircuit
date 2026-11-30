#![forbid(unsafe_code)]
#![cfg(feature = "cloud-object-store")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use object_store::local::LocalFileSystem;
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt};
use serde::{Deserialize, Serialize};
use systemcircuit_contracts::SCHEMA_VERSION_V1;
use systemcircuit_store::{
    ArtifactStore, MetadataIndex, ObjectStoreArtifactStore, ObjectStoreMetadataIndex, RunManifest,
    TenantScopedStore,
};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sc-cloud-store-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TraceMeta {
    service: String,
    duration_ns: u64,
}

#[allow(clippy::too_many_lines)]
fn run_full_object_store_suite(
    raw_store: &Arc<dyn ObjectStore>,
    backend_name: &'static str,
    prefix: &str,
) {
    let store: TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex> =
        TenantScopedStore::from_object_store(Arc::clone(raw_store), backend_name, prefix)
            .expect("construct TenantScopedStore from object_store");

    assert_eq!(store.artifacts().backend_name(), backend_name);
    assert_eq!(store.metadata().backend_name(), backend_name);

    // 1. Multi-tenant initialization and deterministic listing.
    for (tenant, run_id) in [
        ("tenant-a", "run-zeta"),
        ("tenant-a", "run-alpha"),
        ("tenant-b", "run-alpha"),
        ("tenant-b", "run-beta"),
    ] {
        store
            .init_run(tenant, run_id, "rev-1", "workload-1")
            .expect("init_run");
    }

    assert_eq!(
        store.list_runs("tenant-a").expect("list tenant-a"),
        vec!["run-alpha".to_owned(), "run-zeta".to_owned()]
    );
    assert_eq!(
        store.list_runs("tenant-b").expect("list tenant-b"),
        vec!["run-alpha".to_owned(), "run-beta".to_owned()]
    );
    assert_eq!(
        store.list_runs("tenant-empty").expect("list empty"),
        Vec::<String>::new()
    );

    // 2. Write & read JSON and raw artifacts with tenant isolation.
    let meta_a = TraceMeta {
        service: "checkout-a".to_owned(),
        duration_ns: 12_000,
    };
    let meta_b = TraceMeta {
        service: "checkout-b".to_owned(),
        duration_ns: 99_000,
    };
    store
        .write_json_artifact("tenant-a", "run-alpha", "graphs/t1.json", &meta_a)
        .expect("write tenant-a graph");
    store
        .write_json_artifact("tenant-b", "run-alpha", "graphs/t1.json", &meta_b)
        .expect("write tenant-b graph");
    store
        .write_raw_artifact("tenant-a", "run-alpha", "traces/raw.bin", b"payload-a")
        .expect("write tenant-a raw");

    let read_a: TraceMeta = store
        .read_json_artifact("tenant-a", "run-alpha", "graphs/t1.json")
        .expect("read tenant-a graph");
    let read_b: TraceMeta = store
        .read_json_artifact("tenant-b", "run-alpha", "graphs/t1.json")
        .expect("read tenant-b graph");
    assert_eq!(read_a, meta_a);
    assert_eq!(read_b, meta_b);

    // Cross-tenant reads and deletes fail.
    assert!(store.read_manifest("tenant-a", "run-beta").is_err());
    assert!(store.delete_run("tenant-a", "run-beta").is_err());

    // 3. Verify manifests are stored at <prefix>/tenants/<tenant>/manifests/<run_id>.json in the same ObjectStore.
    let expected_manifest_path = if prefix.is_empty() {
        "tenants/tenant-a/manifests/run-alpha.json".to_owned()
    } else {
        format!("{prefix}/tenants/tenant-a/manifests/run-alpha.json")
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("temp rt");
    let head = rt
        .block_on(raw_store.head(&ObjectPath::parse(&expected_manifest_path).expect("path")))
        .expect("manifest object must exist at tenants/<tenant>/manifests/<run_id>.json");
    assert!(head.size > 0);

    // 4. Deterministic prefix listing on ArtifactStore.
    let listed = store
        .artifacts()
        .list_prefix("tenants/tenant-a/runs/run-alpha/")
        .expect("list_prefix");
    assert_eq!(
        listed,
        vec![
            "tenants/tenant-a/runs/run-alpha/graphs/t1.json".to_owned(),
            "tenants/tenant-a/runs/run-alpha/manifest.json".to_owned(),
            "tenants/tenant-a/runs/run-alpha/traces/raw.bin".to_owned(),
        ]
    );

    // 5. SHA-256 tamper detection.
    assert!(store
        .verify_run_integrity("tenant-a", "run-alpha")
        .expect("verify before tamper"));
    store
        .artifacts()
        .put_object(
            "tenants/tenant-a/runs/run-alpha/traces/raw.bin",
            b"tampered-bytes",
        )
        .expect("tamper object");
    let tamper_err = store
        .verify_run_integrity("tenant-a", "run-alpha")
        .expect_err("tampered artifact must fail integrity check");
    assert!(
        tamper_err.to_string().contains("integrity check failed"),
        "unexpected error: {tamper_err}"
    );
    // Tenant B remains intact.
    assert!(store
        .verify_run_integrity("tenant-b", "run-alpha")
        .expect("tenant-b unaffected"));

    // 6. Retention enforcement (strictly tenant-scoped, ordered by created_at_utc, run_id).
    for (run_id, created_at) in [
        ("ret-1", "2026-01-01T00:00:00Z"),
        ("ret-2", "2026-01-02T00:00:00Z"),
        ("ret-3", "2026-01-03T00:00:00Z"),
    ] {
        let manifest = RunManifest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            run_id: run_id.to_owned(),
            source_revision: "rev".to_owned(),
            workload_id: "wk".to_owned(),
            created_at_utc: created_at.to_owned(),
            artifacts: BTreeMap::new(),
        };
        store
            .metadata()
            .upsert_manifest("tenant-ret", &manifest)
            .expect("upsert retention manifest");
        store
            .write_raw_artifact("tenant-ret", run_id, "data.bin", run_id.as_bytes())
            .expect("write retention data");
    }
    let deleted = store
        .enforce_retention("tenant-ret", 1)
        .expect("enforce_retention");
    assert_eq!(deleted, vec!["ret-1".to_owned(), "ret-2".to_owned()]);
    assert_eq!(
        store.list_runs("tenant-ret").expect("list after retention"),
        vec!["ret-3".to_owned()]
    );
    assert_eq!(
        store
            .artifacts()
            .list_prefix("tenants/tenant-ret/runs/ret-1/")
            .expect("list deleted prefix"),
        Vec::<String>::new()
    );
    assert!(store
        .verify_run_integrity("tenant-ret", "ret-3")
        .expect("retained run intact"));
}

#[test]
fn object_store_in_memory_without_prefix() {
    let raw: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    run_full_object_store_suite(&raw, "in-memory-object-store", "");
}

#[test]
fn object_store_in_memory_with_prefix() {
    let raw: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    run_full_object_store_suite(&raw, "in-memory-object-store", "prod/v1");
}

#[test]
fn object_store_local_filesystem_with_prefix() {
    let tmp = TempDir::new("local-fs");
    let raw: Arc<dyn ObjectStore> =
        Arc::new(LocalFileSystem::new_with_prefix(&tmp.path).expect("LocalFileSystem"));
    run_full_object_store_suite(&raw, "local-object-store", "org/runs");
}

#[tokio::test]
async fn object_store_callable_from_inside_tokio_runtime_without_panicking() {
    let raw: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let store = TenantScopedStore::from_object_store(raw, "in-memory-tokio", "nested")
        .expect("create store inside tokio::test");

    store
        .init_run("tenant-tokio", "run-1", "rev-1", "wk-1")
        .expect("init_run inside tokio runtime");
    store
        .write_raw_artifact("tenant-tokio", "run-1", "raw/data.bin", b"hello-tokio")
        .expect("write_raw_artifact inside tokio runtime");

    let runs = store
        .list_runs("tenant-tokio")
        .expect("list_runs inside tokio runtime");
    assert_eq!(runs, vec!["run-1".to_owned()]);
    assert!(store
        .verify_run_integrity("tenant-tokio", "run-1")
        .expect("verify inside tokio runtime"));
}
