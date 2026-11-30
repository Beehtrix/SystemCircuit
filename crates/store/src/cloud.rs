//! Feature-gated cloud object storage backends (`ArtifactStore` + `MetadataIndex`) built on
//! [`object_store`].
//!
//! Keeps [`ArtifactStore`] and [`MetadataIndex`] synchronous (`Send + Sync`) by executing async
//! `object_store` operations on a dedicated multi-threaded Tokio runtime via
//! [`ObjectStoreRuntime`] and awaiting results over a bounded `std::sync::mpsc::sync_channel(1)`.
//! This avoids panicking when invoked from within an existing Tokio runtime thread, while server
//! handlers wrap store operations in `tokio::task::spawn_blocking` to keep HTTP worker threads
//! non-blocking.

#![forbid(unsafe_code)]

use systemcircuit_contracts::ContractError;

use crate::spi::{ArtifactStore, MetadataIndex, StorageBackendConfig, TenantScopedStore};

#[cfg(feature = "cloud-object-store")]
use std::future::Future;
#[cfg(feature = "cloud-object-store")]
use std::sync::Arc;

#[cfg(feature = "cloud-object-store")]
use futures_util::TryStreamExt;
#[cfg(feature = "cloud-object-store")]
use object_store::path::Path as ObjectPath;
#[cfg(feature = "cloud-object-store")]
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
#[cfg(feature = "cloud-object-store")]
use systemcircuit_contracts::{canonical_json_bytes, ArtifactHash};

#[cfg(feature = "cloud-object-store")]
use crate::spi::{validate_and_normalize_prefix, validate_object_key, validate_object_prefix};
#[cfg(feature = "cloud-object-store")]
use crate::{validate_safe_id, RunManifest};

#[cfg(feature = "cloud-object-store")]
#[derive(Debug)]
struct RuntimeInner {
    runtime: Option<tokio::runtime::Runtime>,
}

#[cfg(feature = "cloud-object-store")]
impl Drop for RuntimeInner {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            // Shut down non-blockingly if dropped from within another Tokio runtime thread so
            // dropping a cloud store inside an async context never panics.
            if tokio::runtime::Handle::try_current().is_ok() {
                rt.shutdown_background();
            } else {
                drop(rt);
            }
        }
    }
}

/// Dedicated multi-threaded Tokio runtime handle used to bridge synchronous [`ArtifactStore`]
/// and [`MetadataIndex`] calls to asynchronous `object_store` clients.
#[cfg(feature = "cloud-object-store")]
#[derive(Debug, Clone)]
pub struct ObjectStoreRuntime {
    inner: Arc<RuntimeInner>,
}

#[cfg(feature = "cloud-object-store")]
impl ObjectStoreRuntime {
    /// Creates a new dedicated multi-threaded Tokio runtime for cloud object storage I/O.
    pub fn new() -> Result<Self, ContractError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("sc-object-store")
            .build()
            .map_err(|err| {
                ContractError::Validation(format!(
                    "failed to initialize cloud object store Tokio runtime: {err}"
                ))
            })?;
        Ok(Self {
            inner: Arc::new(RuntimeInner {
                runtime: Some(runtime),
            }),
        })
    }

    /// Spawns `future` onto the dedicated runtime and blocks the calling thread on a
    /// `std::sync::mpsc::sync_channel(1)` until completion.
    ///
    /// Safe to call (and drop) even from inside an existing Tokio runtime thread without panicking.
    pub fn execute<F, T>(&self, future: F) -> Result<T, ContractError>
    where
        F: Future<Output = Result<T, ContractError>> + Send + 'static,
        T: Send + 'static,
    {
        let runtime = self.inner.runtime.as_ref().ok_or_else(|| {
            ContractError::Validation("cloud object store runtime has been shut down".to_owned())
        })?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            let outcome = future.await;
            let _ = tx.send(outcome);
        });
        rx.recv().map_err(|err| {
            ContractError::Validation(format!(
                "cloud object store runtime task terminated unexpectedly: {err}"
            ))
        })?
    }
}

/// [`ArtifactStore`] implementation backed by any [`object_store::ObjectStore`].
#[cfg(feature = "cloud-object-store")]
#[derive(Debug, Clone)]
pub struct ObjectStoreArtifactStore {
    store: Arc<dyn ObjectStore>,
    runtime: ObjectStoreRuntime,
    backend_name: &'static str,
    prefix: String,
}

#[cfg(feature = "cloud-object-store")]
impl ObjectStoreArtifactStore {
    /// Constructs a new [`ObjectStoreArtifactStore`] with an optional validated key prefix.
    pub fn new(
        store: Arc<dyn ObjectStore>,
        runtime: ObjectStoreRuntime,
        backend_name: &'static str,
        prefix: impl Into<String>,
    ) -> Result<Self, ContractError> {
        let normalized_prefix = validate_and_normalize_prefix("object-store", &prefix.into())?;
        Ok(Self {
            store,
            runtime,
            backend_name,
            prefix: normalized_prefix,
        })
    }

    /// Returns the normalized base prefix prepended to all object keys (empty if none).
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Retrieves the raw bytes stored at `key`, returning `Ok(None)` only when the object does
    /// not exist. Every other backend failure (network, auth, throttling) is returned as `Err`.
    pub fn try_get_object(&self, key: &str) -> Result<Option<Vec<u8>>, ContractError> {
        validate_object_key(key)?;
        let full = join_prefix(&self.prefix, key);
        let path = parse_object_path(&full)?;
        let store = Arc::clone(&self.store);

        self.runtime.execute(async move {
            let result = match store.get(&path).await {
                Ok(result) => result,
                Err(object_store::Error::NotFound { .. }) => return Ok(None),
                Err(err) => {
                    return Err(ContractError::Validation(format!(
                        "failed to get object '{full}' from cloud store: {err}"
                    )))
                }
            };
            let bytes = result.bytes().await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to read object bytes for '{full}': {err}"
                ))
            })?;
            Ok(Some(bytes.to_vec()))
        })
    }
}

#[cfg(feature = "cloud-object-store")]
impl ArtifactStore for ObjectStoreArtifactStore {
    fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn put_object(&self, key: &str, bytes: &[u8]) -> Result<ArtifactHash, ContractError> {
        validate_object_key(key)?;
        let hash = ArtifactHash::sha256(bytes);
        let full = join_prefix(&self.prefix, key);
        let path = parse_object_path(&full)?;
        let payload = PutPayload::from(bytes.to_vec());
        let store = Arc::clone(&self.store);

        self.runtime.execute(async move {
            store.put(&path, payload).await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to put object '{full}' to cloud store: {err}"
                ))
            })?;
            Ok(())
        })?;

        Ok(hash)
    }

    fn get_object(&self, key: &str) -> Result<Vec<u8>, ContractError> {
        validate_object_key(key)?;
        let full = join_prefix(&self.prefix, key);

        match self.try_get_object(key)? {
            Some(bytes) => Ok(bytes),
            None => Err(ContractError::Validation(format!(
                "artifact object not found '{full}'"
            ))),
        }
    }

    fn delete_prefix(&self, prefix: &str) -> Result<usize, ContractError> {
        validate_object_prefix(prefix)?;
        let keys = list_relative_keys(&self.store, &self.runtime, &self.prefix, prefix)?;
        let mut paths = Vec::with_capacity(keys.len());
        for rel_key in &keys {
            let full = join_prefix(&self.prefix, rel_key);
            paths.push(parse_object_path(&full)?);
        }

        let store = Arc::clone(&self.store);
        self.runtime.execute(async move {
            let mut deleted = 0usize;
            for path in paths {
                match store.delete(&path).await {
                    Ok(()) => {
                        deleted += 1;
                    }
                    Err(object_store::Error::NotFound { .. }) => {}
                    Err(err) => {
                        return Err(ContractError::Validation(format!(
                            "failed to delete object '{}' from cloud store: {err}",
                            path.as_ref()
                        )));
                    }
                }
            }
            Ok(deleted)
        })
    }

    fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, ContractError> {
        validate_object_prefix(prefix)?;
        list_relative_keys(&self.store, &self.runtime, &self.prefix, prefix)
    }
}

/// [`MetadataIndex`] implementation that stores canonical JSON [`RunManifest`] objects under
/// `<prefix>/tenants/<tenant_id>/manifests/<run_id>.json` in the same [`object_store::ObjectStore`].
#[cfg(feature = "cloud-object-store")]
#[derive(Debug, Clone)]
pub struct ObjectStoreMetadataIndex {
    store: Arc<dyn ObjectStore>,
    runtime: ObjectStoreRuntime,
    backend_name: &'static str,
    prefix: String,
}

#[cfg(feature = "cloud-object-store")]
impl ObjectStoreMetadataIndex {
    /// Constructs a new [`ObjectStoreMetadataIndex`] with an optional validated key prefix.
    pub fn new(
        store: Arc<dyn ObjectStore>,
        runtime: ObjectStoreRuntime,
        backend_name: &'static str,
        prefix: impl Into<String>,
    ) -> Result<Self, ContractError> {
        let normalized_prefix = validate_and_normalize_prefix("object-store", &prefix.into())?;
        Ok(Self {
            store,
            runtime,
            backend_name,
            prefix: normalized_prefix,
        })
    }

    fn manifest_rel_key(tenant_id: &str, run_id: &str) -> String {
        format!("tenants/{tenant_id}/manifests/{run_id}.json")
    }

    /// Returns whether a manifest exists for `(tenant_id, run_id)`. Backend failures other than
    /// "not found" are returned as `Err` rather than being treated as absence.
    pub fn manifest_exists(&self, tenant_id: &str, run_id: &str) -> Result<bool, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        let full = join_prefix(&self.prefix, &Self::manifest_rel_key(tenant_id, run_id));
        let path = parse_object_path(&full)?;
        let store = Arc::clone(&self.store);
        self.runtime.execute(async move {
            match store.head(&path).await {
                Ok(_) => Ok(true),
                Err(object_store::Error::NotFound { .. }) => Ok(false),
                Err(err) => Err(ContractError::Validation(format!(
                    "failed to check manifest '{full}' in cloud store: {err}"
                ))),
            }
        })
    }

    fn manifests_rel_prefix(tenant_id: &str) -> String {
        format!("tenants/{tenant_id}/manifests/")
    }
}

#[cfg(feature = "cloud-object-store")]
impl MetadataIndex for ObjectStoreMetadataIndex {
    fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn upsert_manifest(
        &self,
        tenant_id: &str,
        manifest: &RunManifest,
    ) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        manifest.validate()?;
        let bytes = canonical_json_bytes(manifest)?;
        let rel_key = Self::manifest_rel_key(tenant_id, &manifest.run_id);
        let full = join_prefix(&self.prefix, &rel_key);
        let path = parse_object_path(&full)?;
        let payload = PutPayload::from(bytes);
        let store = Arc::clone(&self.store);

        self.runtime.execute(async move {
            store.put(&path, payload).await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to write manifest object '{full}': {err}"
                ))
            })?;
            Ok(())
        })
    }

    fn get_manifest(&self, tenant_id: &str, run_id: &str) -> Result<RunManifest, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        let rel_key = Self::manifest_rel_key(tenant_id, run_id);
        let full = join_prefix(&self.prefix, &rel_key);
        let path = parse_object_path(&full)?;
        let store = Arc::clone(&self.store);
        let tenant_owned = tenant_id.to_owned();
        let run_owned = run_id.to_owned();

        let bytes = self.runtime.execute(async move {
            let result = store.get(&path).await.map_err(|err| match err {
                object_store::Error::NotFound { .. } => ContractError::Validation(format!(
                    "manifest not found for tenant '{tenant_owned}', run '{run_owned}'"
                )),
                other => ContractError::Validation(format!(
                    "failed to get manifest for tenant '{tenant_owned}', run '{run_owned}': {other}"
                )),
            })?;
            let raw = result.bytes().await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to read manifest bytes for tenant '{tenant_owned}', run '{run_owned}': {err}"
                ))
            })?;
            Ok(raw.to_vec())
        })?;

        let manifest: RunManifest = serde_json::from_slice(&bytes).map_err(|err| {
            ContractError::Serialization(format!(
                "failed to parse manifest for tenant '{tenant_id}', run '{run_id}': {err}"
            ))
        })?;
        manifest.validate()?;
        if manifest.run_id != run_id {
            return Err(ContractError::Validation(format!(
                "manifest run_id mismatch for tenant '{tenant_id}': expected '{run_id}', found '{}'",
                manifest.run_id
            )));
        }
        Ok(manifest)
    }

    fn list_runs(&self, tenant_id: &str) -> Result<Vec<String>, ContractError> {
        validate_safe_id(tenant_id)?;
        let rel_prefix = Self::manifests_rel_prefix(tenant_id);
        let keys = list_relative_keys(&self.store, &self.runtime, &self.prefix, &rel_prefix)?;

        let mut runs = Vec::new();
        for key in keys {
            if let Some(rest) = key.strip_prefix(&rel_prefix) {
                if let Some(run_id) = rest.strip_suffix(".json") {
                    if !run_id.contains('/') && validate_safe_id(run_id).is_ok() {
                        runs.push(run_id.to_owned());
                    }
                }
            }
        }
        runs.sort();
        runs.dedup();
        Ok(runs)
    }

    fn delete_manifest(&self, tenant_id: &str, run_id: &str) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        let rel_key = Self::manifest_rel_key(tenant_id, run_id);
        let full = join_prefix(&self.prefix, &rel_key);
        let path = parse_object_path(&full)?;
        let store = Arc::clone(&self.store);
        let tenant_owned = tenant_id.to_owned();
        let run_owned = run_id.to_owned();

        self.runtime.execute(async move {
            store.head(&path).await.map_err(|err| {
                ContractError::Validation(format!(
                    "manifest does not exist for tenant '{tenant_owned}', run '{run_owned}': {err}"
                ))
            })?;
            store.delete(&path).await.map_err(|err| {
                ContractError::Validation(format!(
                    "failed to delete manifest for tenant '{tenant_owned}', run '{run_owned}': {err}"
                ))
            })?;
            Ok(())
        })
    }
}

#[cfg(feature = "cloud-object-store")]
impl TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex> {
    /// Constructs a [`TenantScopedStore`] backed by a shared [`object_store::ObjectStore`] and a
    /// single [`ObjectStoreRuntime`].
    ///
    /// Works with cloud object stores as well as `object_store::memory::InMemory` and
    /// `object_store::local::LocalFileSystem` for offline testing.
    pub fn from_object_store(
        store: Arc<dyn ObjectStore>,
        backend_name: &'static str,
        prefix: impl Into<String>,
    ) -> Result<Self, ContractError> {
        let runtime = ObjectStoreRuntime::new()?;
        let normalized_prefix = validate_and_normalize_prefix("object-store", &prefix.into())?;
        let artifacts = ObjectStoreArtifactStore::new(
            Arc::clone(&store),
            runtime.clone(),
            backend_name,
            normalized_prefix.clone(),
        )?;
        let metadata =
            ObjectStoreMetadataIndex::new(store, runtime, backend_name, normalized_prefix)?;
        Ok(Self::new(artifacts, metadata))
    }
}

/// Placeholder [`ArtifactStore`] type present when the `cloud-object-store` Cargo feature is
/// disabled so [`open_cloud_store`] remains callable with a stable signature.
#[cfg(not(feature = "cloud-object-store"))]
#[derive(Debug, Clone)]
pub struct ObjectStoreArtifactStore {
    _private: (),
}

#[cfg(not(feature = "cloud-object-store"))]
impl ArtifactStore for ObjectStoreArtifactStore {
    fn backend_name(&self) -> &'static str {
        "cloud-disabled"
    }

    fn put_object(
        &self,
        _key: &str,
        _bytes: &[u8],
    ) -> Result<systemcircuit_contracts::ArtifactHash, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn get_object(&self, _key: &str) -> Result<Vec<u8>, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn delete_prefix(&self, _prefix: &str) -> Result<usize, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn list_prefix(&self, _prefix: &str) -> Result<Vec<String>, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }
}

/// Placeholder [`MetadataIndex`] type present when the `cloud-object-store` Cargo feature is
/// disabled so [`open_cloud_store`] remains callable with a stable signature.
#[cfg(not(feature = "cloud-object-store"))]
#[derive(Debug, Clone)]
pub struct ObjectStoreMetadataIndex {
    _private: (),
}

#[cfg(not(feature = "cloud-object-store"))]
impl MetadataIndex for ObjectStoreMetadataIndex {
    fn backend_name(&self) -> &'static str {
        "cloud-disabled"
    }

    fn upsert_manifest(
        &self,
        _tenant_id: &str,
        _manifest: &crate::RunManifest,
    ) -> Result<(), ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn get_manifest(
        &self,
        _tenant_id: &str,
        _run_id: &str,
    ) -> Result<crate::RunManifest, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn list_runs(&self, _tenant_id: &str) -> Result<Vec<String>, ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }

    fn delete_manifest(&self, _tenant_id: &str, _run_id: &str) -> Result<(), ContractError> {
        Err(ContractError::Unsupported(
            "cloud object storage is disabled; recompile with Cargo feature 'cloud-aws', 'cloud-azure', 'cloud-gcp', or 'cloud-storage'".to_owned(),
        ))
    }
}

/// Opens a cloud [`TenantScopedStore`] from a validated [`StorageBackendConfig`].
///
/// Always callable even when cloud Cargo features are disabled: returns
/// `Err(ContractError::Unsupported(...))` naming the exact Cargo feature (`cloud-aws`,
/// `cloud-azure`, or `cloud-gcp`) required for the requested backend.
///
/// Credentials are NEVER read from URI query strings; they are loaded strictly from the standard
/// environment variables or cloud workload/managed identity chains.
pub fn open_cloud_store(
    config: &StorageBackendConfig,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    match config {
        StorageBackendConfig::LocalFs { .. } => Err(ContractError::Validation(
            "file:// storage backend must be opened with LocalRunStore rather than open_cloud_store"
                .to_owned(),
        )),
        StorageBackendConfig::AwsS3 {
            bucket,
            region,
            prefix,
            endpoint,
        } => open_aws_s3(bucket, Some(region), prefix, endpoint.as_deref(), "aws-s3"),
        StorageBackendConfig::S3Compatible {
            bucket,
            endpoint,
            prefix,
        } => open_aws_s3(bucket, None, prefix, Some(endpoint), "s3-compatible"),
        StorageBackendConfig::AzureBlob {
            account,
            container,
            prefix,
        } => open_azure_blob(account, container, prefix),
        StorageBackendConfig::GcpGcs { bucket, prefix } => open_gcp_gcs(bucket, prefix),
    }
}

#[cfg(feature = "cloud-aws")]
fn open_aws_s3(
    bucket: &str,
    region: Option<&str>,
    prefix: &str,
    endpoint: Option<&str>,
    backend_name: &'static str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    use object_store::aws::AmazonS3Builder;

    let mut builder = AmazonS3Builder::from_env().with_bucket_name(bucket);
    if let Some(region_name) = region {
        builder = builder.with_region(region_name);
    } else if std::env::var_os("AWS_REGION").is_none()
        && std::env::var_os("AWS_DEFAULT_REGION").is_none()
    {
        builder = builder.with_region("us-east-1");
    }
    if let Some(ep) = endpoint {
        builder = builder
            .with_endpoint(ep)
            .with_virtual_hosted_style_request(false)
            .with_allow_http(ep.starts_with("http://"));
    }

    let store = builder.build().map_err(|err| {
        ContractError::Validation(format!(
            "failed to initialize {backend_name} object store for bucket '{bucket}': {err}"
        ))
    })?;
    TenantScopedStore::from_object_store(Arc::new(store), backend_name, prefix)
}

#[cfg(not(feature = "cloud-aws"))]
fn open_aws_s3(
    _bucket: &str,
    _region: Option<&str>,
    _prefix: &str,
    _endpoint: Option<&str>,
    backend_name: &'static str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    Err(ContractError::Unsupported(format!(
        "{backend_name} storage backend is disabled in this build; recompile with Cargo feature 'cloud-aws' (or 'cloud-storage')"
    )))
}

#[cfg(feature = "cloud-azure")]
fn open_azure_blob(
    account: &str,
    container: &str,
    prefix: &str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    use object_store::azure::MicrosoftAzureBuilder;

    let store = MicrosoftAzureBuilder::from_env()
        .with_account(account)
        .with_container_name(container)
        .build()
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to initialize azure-blob object store for '{account}/{container}': {err}"
            ))
        })?;
    TenantScopedStore::from_object_store(Arc::new(store), "azure-blob", prefix)
}

#[cfg(not(feature = "cloud-azure"))]
fn open_azure_blob(
    _account: &str,
    _container: &str,
    _prefix: &str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    Err(ContractError::Unsupported(
        "azure-blob storage backend is disabled in this build; recompile with Cargo feature 'cloud-azure' (or 'cloud-storage')".to_owned(),
    ))
}

#[cfg(feature = "cloud-gcp")]
fn open_gcp_gcs(
    bucket: &str,
    prefix: &str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    use object_store::gcp::GoogleCloudStorageBuilder;

    let store = GoogleCloudStorageBuilder::from_env()
        .with_bucket_name(bucket)
        .build()
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to initialize gcp-gcs object store for bucket '{bucket}': {err}"
            ))
        })?;
    TenantScopedStore::from_object_store(Arc::new(store), "gcp-gcs", prefix)
}

#[cfg(not(feature = "cloud-gcp"))]
fn open_gcp_gcs(
    _bucket: &str,
    _prefix: &str,
) -> Result<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>, ContractError> {
    Err(ContractError::Unsupported(
        "gcp-gcs storage backend is disabled in this build; recompile with Cargo feature 'cloud-gcp' (or 'cloud-storage')".to_owned(),
    ))
}

#[cfg(feature = "cloud-object-store")]
fn join_prefix(base_prefix: &str, key: &str) -> String {
    if base_prefix.is_empty() {
        key.to_owned()
    } else if key.is_empty() {
        base_prefix.to_owned()
    } else {
        format!("{base_prefix}/{key}")
    }
}

#[cfg(feature = "cloud-object-store")]
fn strip_base_prefix<'a>(base_prefix: &str, full_key: &'a str) -> Option<&'a str> {
    if base_prefix.is_empty() {
        Some(full_key)
    } else {
        full_key
            .strip_prefix(base_prefix)
            .and_then(|rest| rest.strip_prefix('/'))
    }
}

#[cfg(feature = "cloud-object-store")]
fn parse_object_path(full_key: &str) -> Result<ObjectPath, ContractError> {
    ObjectPath::parse(full_key).map_err(|err| {
        ContractError::Validation(format!("invalid cloud object path '{full_key}': {err}"))
    })
}

#[cfg(feature = "cloud-object-store")]
fn list_relative_keys(
    store: &Arc<dyn ObjectStore>,
    runtime: &ObjectStoreRuntime,
    base_prefix: &str,
    sub_prefix: &str,
) -> Result<Vec<String>, ContractError> {
    let combined = join_prefix(base_prefix, sub_prefix.trim_end_matches('/'));
    let list_path = if combined.is_empty() {
        None
    } else {
        Some(parse_object_path(&combined)?)
    };

    let store_clone = Arc::clone(store);
    let raw_keys: Vec<String> = runtime.execute(async move {
        let mut stream = store_clone.list(list_path.as_ref());
        let mut out = Vec::new();
        while let Some(meta) = stream.try_next().await.map_err(|err| {
            ContractError::Validation(format!("failed to list cloud objects: {err}"))
        })? {
            out.push(meta.location.as_ref().to_owned());
        }
        Ok(out)
    })?;

    let mut keys: Vec<String> = raw_keys
        .into_iter()
        .filter_map(|full| {
            let rel = strip_base_prefix(base_prefix, &full)?;
            if rel.starts_with(sub_prefix) {
                Some(rel.to_owned())
            } else {
                None
            }
        })
        .collect();
    keys.sort();
    keys.dedup();
    Ok(keys)
}
