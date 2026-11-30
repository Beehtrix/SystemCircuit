#![forbid(unsafe_code)]

//! Env-gated integration tests against local cloud storage emulators:
//! - `SC_IT_MINIO=1` -> MinIO at `http://127.0.0.1:9000` (requires `--features cloud-aws`)
//! - `SC_IT_AZURITE=1` -> Azurite at `http://127.0.0.1:10000` (requires `--features cloud-azure`)
//! - `SC_IT_GCS=1` -> fake-gcs-server at `http://127.0.0.1:4443` (requires `--features cloud-gcp`)
//!
//! When the corresponding environment variable is unset, each test returns cleanly without
//! performing any network I/O.

#[cfg(feature = "cloud-object-store")]
fn run_emulator_round_trip(
    store: &systemcircuit_store::TenantScopedStore<
        systemcircuit_store::ObjectStoreArtifactStore,
        systemcircuit_store::ObjectStoreMetadataIndex,
    >,
    tenant_id: &str,
    run_id: &str,
) {
    use systemcircuit_store::ArtifactStore;

    // Best-effort cleanup of any prior interrupted run.
    let _ = store.delete_run(tenant_id, run_id);

    store
        .init_run(tenant_id, run_id, "it-rev-1", "it-workload-1")
        .expect("init_run against emulator");

    let payload = serde_json::json!({
        "service": "checkout",
        "latency_ns": 42_000,
    });
    store
        .write_json_artifact(tenant_id, run_id, "graphs/trace-1.json", &payload)
        .expect("write_json_artifact against emulator");

    let runs = store.list_runs(tenant_id).expect("list_runs");
    assert!(
        runs.contains(&run_id.to_owned()),
        "expected {run_id} in {runs:?}"
    );

    let manifest = store
        .read_manifest(tenant_id, run_id)
        .expect("read_manifest");
    assert_eq!(manifest.run_id, run_id);
    assert!(manifest.artifacts.contains_key("graphs/trace-1.json"));

    let decoded: serde_json::Value = store
        .read_json_artifact(tenant_id, run_id, "graphs/trace-1.json")
        .expect("read_json_artifact");
    assert_eq!(decoded, payload);

    assert!(store
        .verify_run_integrity(tenant_id, run_id)
        .expect("verify_run_integrity before tamper"));

    // Tamper directly in the object store and verify SHA-256 detection.
    store
        .artifacts()
        .put_object(
            &format!("tenants/{tenant_id}/runs/{run_id}/graphs/trace-1.json"),
            br#"{"tampered":true}"#,
        )
        .expect("overwrite artifact to simulate tampering");
    let err = store
        .verify_run_integrity(tenant_id, run_id)
        .expect_err("tampered artifact must fail integrity check");
    assert!(
        err.to_string().contains("integrity check failed"),
        "unexpected tamper error: {err}"
    );

    // Clean up and confirm deletion.
    store.delete_run(tenant_id, run_id).expect("delete_run");
    assert!(store.read_manifest(tenant_id, run_id).is_err());
}

#[test]
fn it_minio_round_trip() {
    if std::env::var("SC_IT_MINIO").as_deref() != Ok("1") {
        return;
    }

    #[cfg(not(feature = "cloud-aws"))]
    panic!("SC_IT_MINIO=1 requires compiling with --features cloud-aws (or --all-features)");

    #[cfg(feature = "cloud-aws")]
    {
        use object_store::aws::AmazonS3Builder;
        use std::sync::Arc;
        use systemcircuit_store::TenantScopedStore;

        let endpoint = std::env::var("SC_IT_MINIO_ENDPOINT")
            .unwrap_or_else(|_| "http://127.0.0.1:9000".to_owned());
        let bucket =
            std::env::var("SC_IT_MINIO_BUCKET").unwrap_or_else(|_| "systemcircuit-test".to_owned());
        let access_key =
            std::env::var("AWS_ACCESS_KEY_ID").unwrap_or_else(|_| "minioadmin".to_owned());
        let secret_key =
            std::env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_else(|_| "minioadmin".to_owned());

        let raw = AmazonS3Builder::new()
            .with_endpoint(&endpoint)
            .with_region("us-east-1")
            .with_bucket_name(&bucket)
            .with_access_key_id(access_key)
            .with_secret_access_key(secret_key)
            .with_virtual_hosted_style_request(false)
            .with_allow_http(endpoint.starts_with("http://"))
            .build()
            .expect("build MinIO AmazonS3 store");

        let store =
            TenantScopedStore::from_object_store(Arc::new(raw), "s3-compatible", "it-minio")
                .expect("create TenantScopedStore for MinIO");
        run_emulator_round_trip(&store, "tenant-minio", "run-minio-01");
    }
}

#[test]
fn it_azurite_round_trip() {
    if std::env::var("SC_IT_AZURITE").as_deref() != Ok("1") {
        return;
    }

    #[cfg(not(feature = "cloud-azure"))]
    panic!("SC_IT_AZURITE=1 requires compiling with --features cloud-azure (or --all-features)");

    #[cfg(feature = "cloud-azure")]
    {
        use object_store::azure::MicrosoftAzureBuilder;
        use std::sync::Arc;
        use systemcircuit_store::TenantScopedStore;

        // Well-known public Azurite emulator default credentials (never production secrets).
        const AZURITE_DEFAULT_ACCOUNT: &str = "devstoreaccount1";
        const AZURITE_DEFAULT_KEY: &str = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

        let endpoint = std::env::var("SC_IT_AZURITE_ENDPOINT")
            .unwrap_or_else(|_| "http://127.0.0.1:10000/devstoreaccount1".to_owned());
        let container = std::env::var("SC_IT_AZURITE_CONTAINER")
            .unwrap_or_else(|_| "systemcircuit-test".to_owned());
        let account = std::env::var("AZURE_STORAGE_ACCOUNT_NAME")
            .unwrap_or_else(|_| AZURITE_DEFAULT_ACCOUNT.to_owned());
        let access_key = std::env::var("AZURE_STORAGE_ACCOUNT_KEY")
            .unwrap_or_else(|_| AZURITE_DEFAULT_KEY.to_owned());

        let raw = MicrosoftAzureBuilder::new()
            .with_account(account)
            .with_access_key(access_key)
            .with_container_name(container)
            .with_endpoint(endpoint.clone())
            .with_allow_http(endpoint.starts_with("http://"))
            .build()
            .expect("build Azurite MicrosoftAzure store");

        let store = TenantScopedStore::from_object_store(Arc::new(raw), "azure-blob", "it-azurite")
            .expect("create TenantScopedStore for Azurite");
        run_emulator_round_trip(&store, "tenant-azurite", "run-azurite-01");
    }
}

#[test]
fn it_gcs_round_trip() {
    if std::env::var("SC_IT_GCS").as_deref() != Ok("1") {
        return;
    }

    #[cfg(not(feature = "cloud-gcp"))]
    panic!("SC_IT_GCS=1 requires compiling with --features cloud-gcp (or --all-features)");

    #[cfg(feature = "cloud-gcp")]
    {
        use object_store::gcp::GoogleCloudStorageBuilder;
        use std::sync::Arc;
        use systemcircuit_store::TenantScopedStore;

        let endpoint = std::env::var("STORAGE_EMULATOR_HOST")
            .unwrap_or_else(|_| "http://127.0.0.1:4443".to_owned());
        let bucket =
            std::env::var("SC_IT_GCS_BUCKET").unwrap_or_else(|_| "systemcircuit-test".to_owned());

        // object_store 0.11 takes a custom GCS endpoint only via service-account credentials
        // (`gcs_base_url`); `disable_oauth` skips token exchange against the emulator.
        let emulator_credentials = serde_json::json!({
            "private_key": "",
            "private_key_id": "",
            "client_email": "",
            "gcs_base_url": endpoint.trim_end_matches('/'),
            "disable_oauth": true
        })
        .to_string();
        let raw = GoogleCloudStorageBuilder::new()
            .with_service_account_key(emulator_credentials)
            .with_bucket_name(&bucket)
            .with_client_options(
                object_store::ClientOptions::new().with_allow_http(endpoint.starts_with("http://")),
            )
            .build()
            .expect("build fake-gcs-server GoogleCloudStorage store");

        let store = TenantScopedStore::from_object_store(Arc::new(raw), "gcp-gcs", "it-gcs")
            .expect("create TenantScopedStore for fake-gcs-server");
        run_emulator_round_trip(&store, "tenant-gcs", "run-gcs-01");
    }
}
