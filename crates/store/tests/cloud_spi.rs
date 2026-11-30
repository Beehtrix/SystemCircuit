#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use systemcircuit_contracts::SCHEMA_VERSION_V1;
use systemcircuit_store::{
    ArtifactStore, InMemoryArtifactStore, InMemoryMetadataIndex, MetadataIndex, RunManifest,
    StorageBackendConfig, TenantScopedStore,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SamplePayload {
    service: String,
    latency_us: u64,
}

#[test]
fn storage_backend_config_from_uri_parses_supported_schemes() {
    assert_eq!(
        StorageBackendConfig::from_uri("file:///var/lib/systemcircuit/runs").unwrap(),
        StorageBackendConfig::LocalFs {
            root: PathBuf::from("/var/lib/systemcircuit/runs"),
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("s3://sc-prod-bucket/org/runs/").unwrap(),
        StorageBackendConfig::AwsS3 {
            bucket: "sc-prod-bucket".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "org/runs".to_owned(),
            endpoint: None,
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri(
            "s3://sc-prod-bucket/runs?region=eu-west-1&endpoint=https://s3.internal.local"
        )
        .unwrap(),
        StorageBackendConfig::AwsS3 {
            bucket: "sc-prod-bucket".to_owned(),
            region: "eu-west-1".to_owned(),
            prefix: "runs".to_owned(),
            endpoint: Some("https://s3.internal.local".to_owned()),
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("s3://sc-bare-bucket").unwrap(),
        StorageBackendConfig::AwsS3 {
            bucket: "sc-bare-bucket".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: String::new(),
            endpoint: None,
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("azblob://scaccount/traces/v1/prod").unwrap(),
        StorageBackendConfig::AzureBlob {
            account: "scaccount".to_owned(),
            container: "traces".to_owned(),
            prefix: "v1/prod".to_owned(),
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("azblob://scaccount/traces").unwrap(),
        StorageBackendConfig::AzureBlob {
            account: "scaccount".to_owned(),
            container: "traces".to_owned(),
            prefix: String::new(),
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("gcs://sc-gcp-bucket/evidence/v1").unwrap(),
        StorageBackendConfig::GcpGcs {
            bucket: "sc-gcp-bucket".to_owned(),
            prefix: "evidence/v1".to_owned(),
        }
    );

    assert_eq!(
        StorageBackendConfig::from_uri("gcs://sc-gcp-bucket").unwrap(),
        StorageBackendConfig::GcpGcs {
            bucket: "sc-gcp-bucket".to_owned(),
            prefix: String::new(),
        }
    );
}

#[test]
fn storage_backend_config_from_uri_rejects_invalid_and_traversal_uris() {
    let invalid_uris = [
        "",
        "   ",
        "s3:/missing-slash",
        "http://example.com/bucket",
        "file://",
        "file:///var/lib/../etc/passwd",
        "file://C:/runs/..\\secret",
        "s3://",
        "s3:///only-prefix",
        "s3://bucket/../escape",
        "s3://bucket/a//b",
        "s3://bucket\\prefix",
        "s3://bucket/prefix?unknown=1",
        "s3://bucket/prefix?endpoint=ftp://bad",
        "azblob://",
        "azblob://account-only",
        "azblob://account/",
        "azblob:///container",
        "azblob://account/container/../escape",
        "gcs://",
        "gcs:///prefix",
        "gcs://bucket/./current",
        "gcs://bucket/a/../b",
        "gcs://bucket/prefix\0null",
    ];

    for uri in invalid_uris {
        assert!(
            StorageBackendConfig::from_uri(uri).is_err(),
            "expected URI to be rejected: {uri:?}"
        );
    }
}

#[test]
fn storage_backend_config_round_trips_json() {
    let config = StorageBackendConfig::S3Compatible {
        bucket: "minio-traces".to_owned(),
        endpoint: "http://127.0.0.1:9000".to_owned(),
        prefix: "prod/v1".to_owned(),
    };
    let json = serde_json::to_string(&config).unwrap();
    let decoded: StorageBackendConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, config);
}

#[test]
fn tenant_scoped_store_enforces_hard_multi_tenant_isolation() {
    let store = TenantScopedStore::new(InMemoryArtifactStore::new(), InMemoryMetadataIndex::new());
    assert_eq!(store.artifacts().backend_name(), "in-memory");
    assert_eq!(store.metadata().backend_name(), "in-memory");

    // Both tenants initialize a run with the same run_id and each also initializes a unique run.
    store
        .init_run("tenant-a", "shared-run", "rev-a", "workload-a")
        .unwrap();
    store
        .init_run("tenant-a", "only-a", "rev-a2", "workload-a")
        .unwrap();
    store
        .init_run("tenant-b", "shared-run", "rev-b", "workload-b")
        .unwrap();
    store
        .init_run("tenant-b", "only-b", "rev-b2", "workload-b")
        .unwrap();
    // Prefix-collision tenant to ensure `tenant-a` never collides with `tenant-ab`.
    store
        .init_run("tenant-ab", "shared-run", "rev-ab", "workload-ab")
        .unwrap();

    let payload_a = SamplePayload {
        service: "checkout-a".to_owned(),
        latency_us: 120,
    };
    let payload_b = SamplePayload {
        service: "checkout-b".to_owned(),
        latency_us: 950,
    };

    store
        .write_json_artifact(
            "tenant-a",
            "shared-run",
            "evidence/summary.json",
            &payload_a,
        )
        .unwrap();
    store
        .write_json_artifact(
            "tenant-b",
            "shared-run",
            "evidence/summary.json",
            &payload_b,
        )
        .unwrap();
    store
        .write_raw_artifact("tenant-b", "only-b", "raw/trace.bin", b"secret-tenant-b")
        .unwrap();

    // Object keys in the underlying store must be strictly tenant-prefixed.
    let keys_a = store
        .artifacts()
        .list_prefix("tenants/tenant-a/runs/")
        .unwrap();
    assert!(keys_a.contains(&"tenants/tenant-a/runs/shared-run/evidence/summary.json".to_owned()));
    assert!(keys_a
        .iter()
        .all(|k| k.starts_with("tenants/tenant-a/runs/")));

    // Listing is strictly isolated per tenant.
    assert_eq!(
        store.list_runs("tenant-a").unwrap(),
        vec!["only-a".to_owned(), "shared-run".to_owned()]
    );
    assert_eq!(
        store.list_runs("tenant-b").unwrap(),
        vec!["only-b".to_owned(), "shared-run".to_owned()]
    );
    assert_eq!(
        store.list_runs("tenant-ab").unwrap(),
        vec!["shared-run".to_owned()]
    );

    // Same run_id resolves to each tenant's own payload without cross-tenant leakage.
    let read_a: SamplePayload = store
        .read_json_artifact("tenant-a", "shared-run", "evidence/summary.json")
        .unwrap();
    let read_b: SamplePayload = store
        .read_json_artifact("tenant-b", "shared-run", "evidence/summary.json")
        .unwrap();
    assert_eq!(read_a, payload_a);
    assert_eq!(read_b, payload_b);

    // Tenant A cannot read, verify, or delete Tenant B's runs.
    assert!(store.read_manifest("tenant-a", "only-b").is_err());
    assert!(store
        .read_json_artifact::<SamplePayload>("tenant-a", "only-b", "evidence/summary.json")
        .is_err());
    assert!(store.verify_run_integrity("tenant-a", "only-b").is_err());
    assert!(store.delete_run("tenant-a", "only-b").is_err());

    // Traversal attempts in tenant_id, run_id, or rel_path are strictly rejected.
    assert!(store.list_runs("../tenant-b").is_err());
    assert!(store.read_manifest("tenant-a/runs", "shared-run").is_err());
    assert!(store.read_manifest("tenant-a", "../only-b").is_err());
    assert!(store
        .write_raw_artifact("tenant-a", "shared-run", "../escape.bin", b"nope")
        .is_err());
    assert!(store
        .write_raw_artifact("tenant-a", "shared-run", "manifest.json", b"nope")
        .is_err());

    // Deleting tenant-a's `shared-run` must not affect tenant-b or tenant-ab.
    store.delete_run("tenant-a", "shared-run").unwrap();
    assert!(store.read_manifest("tenant-a", "shared-run").is_err());
    assert!(store
        .verify_run_integrity("tenant-b", "shared-run")
        .unwrap());
    assert!(store
        .verify_run_integrity("tenant-ab", "shared-run")
        .unwrap());
}

#[test]
fn tenant_scoped_store_detects_tampered_artifact() {
    let store = TenantScopedStore::new(InMemoryArtifactStore::new(), InMemoryMetadataIndex::new());

    store
        .init_run("tenant-a", "run-1", "rev-1", "wk-1")
        .unwrap();
    store
        .init_run("tenant-b", "run-1", "rev-1", "wk-1")
        .unwrap();

    store
        .write_raw_artifact("tenant-a", "run-1", "graph.json", br#"{"ok":true}"#)
        .unwrap();
    store
        .write_raw_artifact("tenant-b", "run-1", "graph.json", br#"{"ok":true}"#)
        .unwrap();

    assert!(store.verify_run_integrity("tenant-a", "run-1").unwrap());
    assert!(store.verify_run_integrity("tenant-b", "run-1").unwrap());

    // Tamper directly with tenant-a's object in the underlying ArtifactStore.
    store
        .artifacts()
        .put_object("tenants/tenant-a/runs/run-1/graph.json", br#"{"ok":false}"#)
        .unwrap();

    // Integrity check fails for tenant-a, but tenant-b remains intact.
    let err = store.verify_run_integrity("tenant-a", "run-1").unwrap_err();
    assert!(
        err.to_string().contains("integrity check failed"),
        "unexpected error: {err}"
    );
    assert!(store.verify_run_integrity("tenant-b", "run-1").unwrap());
}

#[test]
fn tenant_scoped_store_enforce_retention_is_strictly_tenant_scoped() {
    let store = TenantScopedStore::new(InMemoryArtifactStore::new(), InMemoryMetadataIndex::new());

    // Seed three runs per tenant with explicit deterministic timestamps.
    for (run_id, created_at) in [
        ("run-oldest", "2026-01-01T00:00:00Z"),
        ("run-middle", "2026-01-02T00:00:00Z"),
        ("run-newest", "2026-01-03T00:00:00Z"),
    ] {
        for tenant in ["tenant-a", "tenant-b"] {
            let manifest = RunManifest {
                schema_version: SCHEMA_VERSION_V1.to_owned(),
                run_id: run_id.to_owned(),
                source_revision: "rev".to_owned(),
                workload_id: "wk".to_owned(),
                created_at_utc: created_at.to_owned(),
                artifacts: BTreeMap::new(),
            };
            store.metadata().upsert_manifest(tenant, &manifest).unwrap();
            store
                .write_raw_artifact(tenant, run_id, "data.bin", run_id.as_bytes())
                .unwrap();
        }
    }

    // Enforce retention of max_runs = 1 on tenant-a only.
    let deleted = store.enforce_retention("tenant-a", 1).unwrap();
    assert_eq!(
        deleted,
        vec!["run-oldest".to_owned(), "run-middle".to_owned()]
    );

    // Tenant A retains only `run-newest` and its objects.
    assert_eq!(
        store.list_runs("tenant-a").unwrap(),
        vec!["run-newest".to_owned()]
    );
    assert_eq!(
        store
            .artifacts()
            .list_prefix("tenants/tenant-a/runs/run-oldest/")
            .unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        store
            .artifacts()
            .list_prefix("tenants/tenant-a/runs/run-middle/")
            .unwrap(),
        Vec::<String>::new()
    );
    assert!(store
        .verify_run_integrity("tenant-a", "run-newest")
        .unwrap());

    // Tenant B is completely untouched.
    assert_eq!(
        store.list_runs("tenant-b").unwrap(),
        vec![
            "run-middle".to_owned(),
            "run-newest".to_owned(),
            "run-oldest".to_owned(),
        ]
    );
    for run_id in ["run-oldest", "run-middle", "run-newest"] {
        assert!(store.verify_run_integrity("tenant-b", run_id).unwrap());
    }
}

#[test]
fn storage_backend_config_from_uri_rejects_credential_query_params() {
    let credential_uris = [
        "s3://my-bucket/prefix?access_key=AKIAEXAMPLE",
        "s3://my-bucket/prefix?secret_key=supersecret",
        "s3://my-bucket/prefix?token=sessiontok",
        "s3://my-bucket/prefix?sas=sv=2022",
        "s3://my-bucket/prefix?password=hunter2",
        "s3://my-bucket/prefix?key=rawkey",
        "s3://my-bucket/prefix?region=us-east-1&ACCESS_KEY=AKIAUPPER",
        "azblob://myacct/mycontainer?sas=sv=2022",
        "azblob://myacct/mycontainer?key=acctkey",
        "gcs://my-bucket/prefix?token=ya29.fake",
        "gcs://my-bucket/prefix?password=nope",
    ];

    for uri in credential_uris {
        let err = StorageBackendConfig::from_uri(uri)
            .expect_err(&format!("expected credential URI to be rejected: {uri}"));
        let msg = err.to_string();
        assert!(
            msg.contains("credential query parameter") && msg.contains("forbidden"),
            "expected explicit credential rejection error for {uri}, got: {msg}"
        );
    }
}

#[test]
fn open_cloud_store_reports_missing_feature_when_disabled() {
    use systemcircuit_store::open_cloud_store;

    #[cfg(not(feature = "cloud-aws"))]
    {
        let cfg = StorageBackendConfig::from_uri("s3://my-bucket/prefix").unwrap();
        let err = open_cloud_store(&cfg).unwrap_err();
        assert!(
            err.to_string().contains("cloud-aws"),
            "expected error mentioning cloud-aws, got: {err}"
        );
    }

    #[cfg(not(feature = "cloud-azure"))]
    {
        let cfg = StorageBackendConfig::from_uri("azblob://myacct/mycontainer/prefix").unwrap();
        let err = open_cloud_store(&cfg).unwrap_err();
        assert!(
            err.to_string().contains("cloud-azure"),
            "expected error mentioning cloud-azure, got: {err}"
        );
    }

    #[cfg(not(feature = "cloud-gcp"))]
    {
        let cfg = StorageBackendConfig::from_uri("gcs://my-bucket/prefix").unwrap();
        let err = open_cloud_store(&cfg).unwrap_err();
        assert!(
            err.to_string().contains("cloud-gcp"),
            "expected error mentioning cloud-gcp, got: {err}"
        );
    }

    let local_cfg = StorageBackendConfig::from_uri("file:///tmp/sc-runs").unwrap();
    let err = open_cloud_store(&local_cfg).unwrap_err();
    assert!(
        err.to_string().contains("LocalRunStore"),
        "expected error explaining LocalRunStore for file://, got: {err}"
    );
}
