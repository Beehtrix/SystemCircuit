//! Cloud-agnostic storage Service Provider Interface (SPI) for SystemCircuit.
//!
//! Defines [`ArtifactStore`], [`MetadataIndex`], [`StorageBackendConfig`], thread-safe in-memory
//! reference implementations, and [`TenantScopedStore`] for hard multi-tenant isolation across
//! Local FS, AWS S3, Azure Blob Storage, Google Cloud Storage, and S3-compatible object stores
//! without pulling heavy cloud SDKs into the core crate.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ArtifactHash, ContractError, SCHEMA_VERSION_V1,
};

use crate::{
    current_utc_rfc3339, validate_safe_id, validate_safe_rel_path, RunManifest, MANIFEST_FILENAME,
};

/// Default AWS region assigned when an `s3://` URI does not explicitly specify `?region=...`.
const DEFAULT_AWS_REGION: &str = "us-east-1";

/// Cloud-agnostic configuration for an artifact storage backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageBackendConfig {
    /// Local filesystem directory backend.
    LocalFs { root: PathBuf },
    /// Amazon Web Services S3 backend.
    AwsS3 {
        bucket: String,
        region: String,
        prefix: String,
        endpoint: Option<String>,
    },
    /// Microsoft Azure Blob Storage backend.
    AzureBlob {
        account: String,
        container: String,
        prefix: String,
    },
    /// Google Cloud Storage backend.
    GcpGcs { bucket: String, prefix: String },
    /// Generic S3-compatible object store (e.g. MinIO, Ceph RGW, Cloudflare R2).
    S3Compatible {
        bucket: String,
        endpoint: String,
        prefix: String,
    },
}

impl StorageBackendConfig {
    /// Parses a backend URI into a validated [`StorageBackendConfig`].
    ///
    /// Supported schemes:
    /// - `file://<path>` -> [`StorageBackendConfig::LocalFs`]
    /// - `s3://<bucket>[/<prefix>][?region=<region>&endpoint=<url>]` -> [`StorageBackendConfig::AwsS3`]
    /// - `azblob://<account>/<container>[/<prefix>]` -> [`StorageBackendConfig::AzureBlob`]
    /// - `gcs://<bucket>[/<prefix>]` -> [`StorageBackendConfig::GcpGcs`]
    ///
    /// Strictly rejects empty buckets/containers/accounts, NUL bytes, backslashes in cloud URIs,
    /// and any path-traversal segments (`.` or `..`).
    pub fn from_uri(uri: &str) -> Result<Self, ContractError> {
        let trimmed = uri.trim();
        if trimmed.is_empty() {
            return Err(ContractError::Validation(
                "storage backend URI must not be empty".to_owned(),
            ));
        }
        if trimmed.contains('\0') {
            return Err(ContractError::Validation(
                "storage backend URI must not contain NUL bytes".to_owned(),
            ));
        }

        let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
            ContractError::Validation(format!(
                "storage backend URI missing '://' scheme separator: {trimmed}"
            ))
        })?;

        match scheme {
            "file" => parse_file_uri(rest),
            "s3" => parse_s3_uri(rest),
            "azblob" => parse_azblob_uri(rest),
            "gcs" => parse_gcs_uri(rest),
            other => Err(ContractError::Validation(format!(
                "unsupported storage backend URI scheme '{other}' (supported: file, s3, azblob, gcs)"
            ))),
        }
    }
}

fn parse_file_uri(rest: &str) -> Result<StorageBackendConfig, ContractError> {
    if rest.trim().is_empty() {
        return Err(ContractError::Validation(
            "file:// URI must specify a non-empty root path".to_owned(),
        ));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(ContractError::Validation(format!(
            "file:// URI must not contain query or fragment components: file://{rest}"
        )));
    }
    // Reject any parent-directory traversal in both POSIX and Windows style separators.
    for segment in rest.split(['/', '\\']) {
        if segment == ".." {
            return Err(ContractError::Validation(format!(
                "file:// URI must not contain parent directory traversal: file://{rest}"
            )));
        }
    }
    let path = PathBuf::from(rest);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(ContractError::Validation(format!(
            "file:// URI must not contain parent directory traversal: file://{rest}"
        )));
    }
    Ok(StorageBackendConfig::LocalFs { root: path })
}

fn is_credential_query_param(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "access_key"
            | "access_key_id"
            | "aws_access_key_id"
            | "secret_key"
            | "secret_access_key"
            | "aws_secret_access_key"
            | "token"
            | "session_token"
            | "aws_session_token"
            | "sas"
            | "sas_token"
            | "sig"
            | "password"
            | "key"
            | "api_key"
            | "account_key"
            | "credential"
            | "credentials"
    )
}

fn reject_credential_query_params(scheme: &str, query: &str) -> Result<(), ContractError> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split_once('=').map_or(pair, |(k, _)| k);
        if is_credential_query_param(key) {
            return Err(ContractError::Validation(format!(
                "credential query parameter '{key}' is forbidden in {scheme}:// URI; supply credentials via environment variables or cloud workload/managed identity"
            )));
        }
    }
    Ok(())
}

fn parse_s3_uri(rest: &str) -> Result<StorageBackendConfig, ContractError> {
    let (path_part, query_part) = split_cloud_path_and_query("s3", rest)?;
    let (bucket, prefix) = parse_bucket_and_prefix("s3", path_part)?;

    // `?region=` wins; otherwise the standard AWS environment variables; otherwise us-east-1.
    let mut region = ["AWS_REGION", "AWS_DEFAULT_REGION"]
        .iter()
        .find_map(|name| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_AWS_REGION.to_owned());
    let mut endpoint = None;

    if let Some(query) = query_part {
        reject_credential_query_params("s3", query)?;
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = pair.split_once('=').ok_or_else(|| {
                ContractError::Validation(format!(
                    "malformed query parameter '{pair}' in s3:// URI"
                ))
            })?;
            if value.trim().is_empty() {
                return Err(ContractError::Validation(format!(
                    "empty value for query parameter '{key}' in s3:// URI"
                )));
            }
            match key {
                "region" => {
                    validate_safe_id(value)?;
                    value.clone_into(&mut region);
                }
                "endpoint" => {
                    if !(value.starts_with("http://") || value.starts_with("https://")) {
                        return Err(ContractError::Validation(format!(
                            "s3:// endpoint must start with http:// or https://: {value}"
                        )));
                    }
                    endpoint = Some(value.to_owned());
                }
                other => {
                    return Err(ContractError::Validation(format!(
                        "unsupported query parameter '{other}' in s3:// URI"
                    )));
                }
            }
        }
    }

    Ok(StorageBackendConfig::AwsS3 {
        bucket,
        region,
        prefix,
        endpoint,
    })
}

fn parse_azblob_uri(rest: &str) -> Result<StorageBackendConfig, ContractError> {
    let (path_part, query_part) = split_cloud_path_and_query("azblob", rest)?;
    if let Some(query) = query_part {
        reject_credential_query_params("azblob", query)?;
        return Err(ContractError::Validation(
            "azblob:// URI does not accept query parameters".to_owned(),
        ));
    }

    let (account, after_account) = path_part.split_once('/').ok_or_else(|| {
        ContractError::Validation(format!(
            "azblob:// URI must specify both account and container (azblob://<account>/<container>[/<prefix>]): azblob://{rest}"
        ))
    })?;
    validate_safe_id(account).map_err(|err| {
        ContractError::Validation(format!("invalid Azure storage account '{account}': {err}"))
    })?;

    let (container, raw_prefix) = match after_account.split_once('/') {
        Some((container, prefix)) => (container, prefix),
        None => (after_account, ""),
    };
    validate_safe_id(container).map_err(|err| {
        ContractError::Validation(format!("invalid Azure Blob container '{container}': {err}"))
    })?;

    let prefix = validate_and_normalize_prefix("azblob", raw_prefix)?;
    Ok(StorageBackendConfig::AzureBlob {
        account: account.to_owned(),
        container: container.to_owned(),
        prefix,
    })
}

fn parse_gcs_uri(rest: &str) -> Result<StorageBackendConfig, ContractError> {
    let (path_part, query_part) = split_cloud_path_and_query("gcs", rest)?;
    if let Some(query) = query_part {
        reject_credential_query_params("gcs", query)?;
        return Err(ContractError::Validation(
            "gcs:// URI does not accept query parameters".to_owned(),
        ));
    }
    let (bucket, prefix) = parse_bucket_and_prefix("gcs", path_part)?;
    Ok(StorageBackendConfig::GcpGcs { bucket, prefix })
}

fn split_cloud_path_and_query<'a>(
    scheme: &str,
    rest: &'a str,
) -> Result<(&'a str, Option<&'a str>), ContractError> {
    if rest.is_empty() {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI must not be empty"
        )));
    }
    if rest.contains('\\') {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI must not contain backslashes: {scheme}://{rest}"
        )));
    }
    if rest.contains('#') {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI must not contain '#' fragments: {scheme}://{rest}"
        )));
    }
    Ok(match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    })
}

fn parse_bucket_and_prefix(
    scheme: &str,
    path_part: &str,
) -> Result<(String, String), ContractError> {
    let (bucket, raw_prefix) = match path_part.split_once('/') {
        Some((bucket, prefix)) => (bucket, prefix),
        None => (path_part, ""),
    };
    if bucket.is_empty() {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI must specify a non-empty bucket"
        )));
    }
    validate_safe_id(bucket).map_err(|err| {
        ContractError::Validation(format!("invalid {scheme}:// bucket '{bucket}': {err}"))
    })?;
    let prefix = validate_and_normalize_prefix(scheme, raw_prefix)?;
    Ok((bucket.to_owned(), prefix))
}

pub(crate) fn validate_and_normalize_prefix(
    scheme: &str,
    raw_prefix: &str,
) -> Result<String, ContractError> {
    let trimmed = raw_prefix.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with('/') {
        return Err(ContractError::Validation(format!(
            "{scheme}:// URI prefix must not contain leading or duplicate '/': {raw_prefix}"
        )));
    }
    for segment in trimmed.split('/') {
        validate_safe_id(segment).map_err(|err| {
            ContractError::Validation(format!(
                "invalid segment '{segment}' in {scheme}:// prefix '{raw_prefix}': {err}"
            ))
        })?;
    }
    Ok(trimmed.to_owned())
}

/// Validates an object key passed to [`ArtifactStore`] implementations.
pub(crate) fn validate_object_key(key: &str) -> Result<(), ContractError> {
    if key.is_empty() {
        return Err(ContractError::Validation(
            "object key must not be empty".to_owned(),
        ));
    }
    if key.contains('\0') {
        return Err(ContractError::Validation(
            "object key must not contain NUL bytes".to_owned(),
        ));
    }
    if key.contains('\\') {
        return Err(ContractError::Validation(format!(
            "object key must use '/' separators only: {key}"
        )));
    }
    if key.starts_with('/') || key.ends_with('/') {
        return Err(ContractError::Validation(format!(
            "object key must not start or end with '/': {key}"
        )));
    }
    for segment in key.split('/') {
        validate_safe_id(segment).map_err(|err| {
            ContractError::Validation(format!("invalid segment in object key '{key}': {err}"))
        })?;
    }
    let path = Path::new(key);
    if !path
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(ContractError::Validation(format!(
            "object key contains non-normal path components: {key}"
        )));
    }
    Ok(())
}

/// Validates an object prefix passed to [`ArtifactStore::list_prefix`] or
/// [`ArtifactStore::delete_prefix`].
pub(crate) fn validate_object_prefix(prefix: &str) -> Result<(), ContractError> {
    if prefix.is_empty() {
        return Ok(());
    }
    if prefix.contains('\0') {
        return Err(ContractError::Validation(
            "object prefix must not contain NUL bytes".to_owned(),
        ));
    }
    if prefix.contains('\\') {
        return Err(ContractError::Validation(format!(
            "object prefix must use '/' separators only: {prefix}"
        )));
    }
    if prefix.starts_with('/') {
        return Err(ContractError::Validation(format!(
            "object prefix must not start with '/': {prefix}"
        )));
    }
    let trimmed = prefix.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ContractError::Validation(format!(
            "object prefix must not consist solely of '/': {prefix}"
        )));
    }
    for segment in trimmed.split('/') {
        validate_safe_id(segment).map_err(|err| {
            ContractError::Validation(format!(
                "invalid segment in object prefix '{prefix}': {err}"
            ))
        })?;
    }
    Ok(())
}

/// Cloud-agnostic object storage SPI for immutable run artifacts.
pub trait ArtifactStore: Send + Sync {
    /// Returns a static identifier for this storage backend (e.g. `"in-memory"`, `"aws-s3"`).
    fn backend_name(&self) -> &'static str;

    /// Stores `bytes` at `key` and returns its SHA-256 [`ArtifactHash`].
    fn put_object(&self, key: &str, bytes: &[u8]) -> Result<ArtifactHash, ContractError>;

    /// Retrieves raw bytes stored at `key`.
    fn get_object(&self, key: &str) -> Result<Vec<u8>, ContractError>;

    /// Deletes all objects whose key starts with `prefix`, returning the count of deleted objects.
    fn delete_prefix(&self, prefix: &str) -> Result<usize, ContractError>;

    /// Lists all object keys starting with `prefix` in deterministic lexicographical order.
    fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, ContractError>;
}

/// Cloud-agnostic metadata index SPI for tenant-scoped [`RunManifest`] records.
pub trait MetadataIndex: Send + Sync {
    /// Returns a static identifier for this metadata index backend.
    fn backend_name(&self) -> &'static str;

    /// Inserts or replaces a validated [`RunManifest`] under `tenant_id`.
    fn upsert_manifest(&self, tenant_id: &str, manifest: &RunManifest)
        -> Result<(), ContractError>;

    /// Retrieves the [`RunManifest`] for `(tenant_id, run_id)`.
    fn get_manifest(&self, tenant_id: &str, run_id: &str) -> Result<RunManifest, ContractError>;

    /// Lists all run IDs belonging to `tenant_id` in deterministic lexicographical order.
    fn list_runs(&self, tenant_id: &str) -> Result<Vec<String>, ContractError>;

    /// Deletes the [`RunManifest`] for `(tenant_id, run_id)`.
    fn delete_manifest(&self, tenant_id: &str, run_id: &str) -> Result<(), ContractError>;
}

/// Thread-safe in-memory [`ArtifactStore`] reference implementation for unit tests and ephemeral
/// sandboxes.
#[derive(Debug, Default)]
pub struct InMemoryArtifactStore {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl InMemoryArtifactStore {
    /// Creates an empty in-memory artifact store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl ArtifactStore for InMemoryArtifactStore {
    fn backend_name(&self) -> &'static str {
        "in-memory"
    }

    fn put_object(&self, key: &str, bytes: &[u8]) -> Result<ArtifactHash, ContractError> {
        validate_object_key(key)?;
        let hash = ArtifactHash::sha256(bytes);
        let mut guard = self.objects.lock().map_err(|_| {
            ContractError::Validation("in-memory artifact store lock poisoned".to_owned())
        })?;
        guard.insert(key.to_owned(), bytes.to_vec());
        Ok(hash)
    }

    fn get_object(&self, key: &str) -> Result<Vec<u8>, ContractError> {
        validate_object_key(key)?;
        let guard = self.objects.lock().map_err(|_| {
            ContractError::Validation("in-memory artifact store lock poisoned".to_owned())
        })?;
        guard
            .get(key)
            .cloned()
            .ok_or_else(|| ContractError::Validation(format!("artifact object not found: '{key}'")))
    }

    fn delete_prefix(&self, prefix: &str) -> Result<usize, ContractError> {
        validate_object_prefix(prefix)?;
        let mut guard = self.objects.lock().map_err(|_| {
            ContractError::Validation("in-memory artifact store lock poisoned".to_owned())
        })?;
        let keys_to_delete: Vec<String> = guard
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        let deleted_count = keys_to_delete.len();
        for key in keys_to_delete {
            guard.remove(&key);
        }
        Ok(deleted_count)
    }

    fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, ContractError> {
        validate_object_prefix(prefix)?;
        let guard = self.objects.lock().map_err(|_| {
            ContractError::Validation("in-memory artifact store lock poisoned".to_owned())
        })?;
        Ok(guard
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect())
    }
}

/// Thread-safe in-memory [`MetadataIndex`] reference implementation for unit tests and ephemeral
/// sandboxes.
#[derive(Debug, Default)]
pub struct InMemoryMetadataIndex {
    manifests: Mutex<BTreeMap<String, BTreeMap<String, RunManifest>>>,
}

impl InMemoryMetadataIndex {
    /// Creates an empty in-memory metadata index.
    pub fn new() -> Self {
        Self::default()
    }
}

impl MetadataIndex for InMemoryMetadataIndex {
    fn backend_name(&self) -> &'static str {
        "in-memory"
    }

    fn upsert_manifest(
        &self,
        tenant_id: &str,
        manifest: &RunManifest,
    ) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        manifest.validate()?;
        let mut guard = self.manifests.lock().map_err(|_| {
            ContractError::Validation("in-memory metadata index lock poisoned".to_owned())
        })?;
        guard
            .entry(tenant_id.to_owned())
            .or_default()
            .insert(manifest.run_id.clone(), manifest.clone());
        Ok(())
    }

    fn get_manifest(&self, tenant_id: &str, run_id: &str) -> Result<RunManifest, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        let guard = self.manifests.lock().map_err(|_| {
            ContractError::Validation("in-memory metadata index lock poisoned".to_owned())
        })?;
        guard
            .get(tenant_id)
            .and_then(|tenant_runs| tenant_runs.get(run_id))
            .cloned()
            .ok_or_else(|| {
                ContractError::Validation(format!(
                    "manifest not found for tenant '{tenant_id}', run '{run_id}'"
                ))
            })
    }

    fn list_runs(&self, tenant_id: &str) -> Result<Vec<String>, ContractError> {
        validate_safe_id(tenant_id)?;
        let guard = self.manifests.lock().map_err(|_| {
            ContractError::Validation("in-memory metadata index lock poisoned".to_owned())
        })?;
        Ok(guard
            .get(tenant_id)
            .map(|tenant_runs| tenant_runs.keys().cloned().collect())
            .unwrap_or_default())
    }

    fn delete_manifest(&self, tenant_id: &str, run_id: &str) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        let mut guard = self.manifests.lock().map_err(|_| {
            ContractError::Validation("in-memory metadata index lock poisoned".to_owned())
        })?;
        let removed = guard
            .get_mut(tenant_id)
            .and_then(|tenant_runs| tenant_runs.remove(run_id));
        if removed.is_none() {
            return Err(ContractError::Validation(format!(
                "manifest does not exist for tenant '{tenant_id}', run '{run_id}'"
            )));
        }
        Ok(())
    }
}

/// Multi-tenant run store that enforces strict tenant and run isolation on top of any
/// [`ArtifactStore`] and [`MetadataIndex`].
///
/// Every object key is strictly prefixed with `tenants/{tenant_id}/runs/{run_id}/{rel_path}`
/// after validating both `tenant_id` and `run_id` with [`validate_safe_id`].
#[derive(Debug)]
pub struct TenantScopedStore<A: ArtifactStore, M: MetadataIndex> {
    artifacts: A,
    metadata: M,
}

impl<A: ArtifactStore, M: MetadataIndex> TenantScopedStore<A, M> {
    /// Constructs a new [`TenantScopedStore`] backed by `artifacts` and `metadata`.
    pub fn new(artifacts: A, metadata: M) -> Self {
        Self {
            artifacts,
            metadata,
        }
    }

    /// Returns a reference to the underlying [`ArtifactStore`].
    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }

    /// Returns a reference to the underlying [`MetadataIndex`].
    pub fn metadata(&self) -> &M {
        &self.metadata
    }

    /// Initializes a new run for `tenant_id` and persists its initial manifest.
    pub fn init_run(
        &self,
        tenant_id: &str,
        run_id: &str,
        source_revision: &str,
        workload_id: &str,
    ) -> Result<RunManifest, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        if source_revision.trim().is_empty() {
            return Err(ContractError::Validation(
                "source_revision must not be empty".to_owned(),
            ));
        }
        if workload_id.trim().is_empty() {
            return Err(ContractError::Validation(
                "workload_id must not be empty".to_owned(),
            ));
        }

        if self.metadata.get_manifest(tenant_id, run_id).is_ok() {
            return Err(ContractError::Validation(format!(
                "run already exists for tenant '{tenant_id}': {run_id}"
            )));
        }

        let manifest = RunManifest {
            schema_version: SCHEMA_VERSION_V1.to_owned(),
            run_id: run_id.to_owned(),
            source_revision: source_revision.to_owned(),
            workload_id: workload_id.to_owned(),
            created_at_utc: current_utc_rfc3339(),
            artifacts: BTreeMap::new(),
        };

        let manifest_bytes = canonical_json_bytes(&manifest)?;
        let manifest_key = Self::object_key(tenant_id, run_id, MANIFEST_FILENAME);
        self.artifacts.put_object(&manifest_key, &manifest_bytes)?;
        self.metadata.upsert_manifest(tenant_id, &manifest)?;

        Ok(manifest)
    }

    /// Writes raw artifact bytes under `tenants/{tenant_id}/runs/{run_id}/{rel_path}` and updates
    /// the run's manifest with its SHA-256 digest.
    pub fn write_raw_artifact(
        &self,
        tenant_id: &str,
        run_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<ArtifactHash, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let mut manifest = self.read_manifest(tenant_id, run_id)?;
        let expected_hash = ArtifactHash::sha256(bytes);

        let key = Self::object_key(tenant_id, run_id, rel_path);
        let stored_hash = self.artifacts.put_object(&key, bytes)?;
        if stored_hash != expected_hash {
            return Err(ContractError::Validation(format!(
                "artifact backend hash mismatch for '{rel_path}' in tenant '{tenant_id}', run '{run_id}': \
                 expected {}, got {}",
                expected_hash.value, stored_hash.value
            )));
        }

        manifest
            .artifacts
            .insert(rel_path.to_owned(), stored_hash.value.clone());

        let manifest_bytes = canonical_json_bytes(&manifest)?;
        let manifest_key = Self::object_key(tenant_id, run_id, MANIFEST_FILENAME);
        self.artifacts.put_object(&manifest_key, &manifest_bytes)?;
        self.metadata.upsert_manifest(tenant_id, &manifest)?;

        Ok(stored_hash)
    }

    /// Serializes `value` using canonical deterministic JSON bytes, writes it under the tenant and
    /// run scope, and records its SHA-256 digest in the run manifest.
    pub fn write_json_artifact<T: Serialize>(
        &self,
        tenant_id: &str,
        run_id: &str,
        rel_path: &str,
        value: &T,
    ) -> Result<ArtifactHash, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let bytes = canonical_json_bytes(value)?;
        self.write_raw_artifact(tenant_id, run_id, rel_path, &bytes)
    }

    /// Reads and validates the [`RunManifest`] for `(tenant_id, run_id)`.
    pub fn read_manifest(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<RunManifest, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;

        let manifest = self.metadata.get_manifest(tenant_id, run_id)?;
        manifest.validate()?;
        if manifest.run_id != run_id {
            return Err(ContractError::Validation(format!(
                "manifest run_id mismatch for tenant '{tenant_id}': expected '{run_id}', found '{}'",
                manifest.run_id
            )));
        }
        Ok(manifest)
    }

    /// Reads and deserializes a JSON artifact from `tenants/{tenant_id}/runs/{run_id}/{rel_path}`.
    pub fn read_json_artifact<T: DeserializeOwned>(
        &self,
        tenant_id: &str,
        run_id: &str,
        rel_path: &str,
    ) -> Result<T, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        validate_safe_rel_path(rel_path)?;

        let key = Self::object_key(tenant_id, run_id, rel_path);
        let bytes = self.artifacts.get_object(&key)?;
        let manifest = self.read_manifest(tenant_id, run_id)?;
        crate::verify_artifact_digest(&manifest, run_id, rel_path, &bytes)?;
        serde_json::from_slice(&bytes).map_err(|err| {
            ContractError::Serialization(format!(
                "failed to parse JSON artifact '{rel_path}' in tenant '{tenant_id}', run '{run_id}': {err}"
            ))
        })
    }

    /// Re-hashes every artifact listed in the tenant's run manifest and verifies it matches its
    /// recorded SHA-256 digest.
    ///
    /// Returns `Ok(true)` if all artifacts exist and match their recorded digests, or
    /// `Err(ContractError::Validation(...))` if any artifact is missing or tampered.
    pub fn verify_run_integrity(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<bool, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;

        let manifest = self.read_manifest(tenant_id, run_id)?;
        for (rel_path, expected_digest) in &manifest.artifacts {
            validate_safe_rel_path(rel_path)?;
            let key = Self::object_key(tenant_id, run_id, rel_path);
            let bytes = self.artifacts.get_object(&key).map_err(|err| {
                ContractError::Validation(format!(
                    "missing or unreadable artifact '{rel_path}' in tenant '{tenant_id}', run '{run_id}': {err}"
                ))
            })?;
            let actual_digest = sha256_hex(&bytes);
            if actual_digest != *expected_digest {
                return Err(ContractError::Validation(format!(
                    "artifact integrity check failed for '{rel_path}' in tenant '{tenant_id}', run '{run_id}': \
                     expected sha256 {expected_digest}, got {actual_digest}"
                )));
            }
        }

        Ok(true)
    }

    /// Lists all run IDs belonging to `tenant_id` in deterministic sorted order.
    pub fn list_runs(&self, tenant_id: &str) -> Result<Vec<String>, ContractError> {
        validate_safe_id(tenant_id)?;
        let mut runs = self.metadata.list_runs(tenant_id)?;
        for run_id in &runs {
            validate_safe_id(run_id)?;
        }
        runs.sort();
        Ok(runs)
    }

    /// Deletes a run's manifest and all artifacts under `tenants/{tenant_id}/runs/{run_id}/`.
    pub fn delete_run(&self, tenant_id: &str, run_id: &str) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;

        // Delete artifacts first so a partial failure leaves the manifest in place and the
        // run stays addressable for a retried delete (rather than orphaning its artifacts).
        let prefix = Self::run_prefix(tenant_id, run_id);
        let _ = self.artifacts.delete_prefix(&prefix)?;
        self.metadata.delete_manifest(tenant_id, run_id)?;
        Ok(())
    }

    /// Enforces a maximum retained run count strictly within `tenant_id`, deterministically
    /// deleting the oldest runs beyond `max_runs` ordered by `(manifest.created_at_utc, run_id)`
    /// ascending.
    ///
    /// Returns the list of deleted run IDs in deletion order.
    pub fn enforce_retention(
        &self,
        tenant_id: &str,
        max_runs: usize,
    ) -> Result<Vec<String>, ContractError> {
        validate_safe_id(tenant_id)?;

        let runs = self.list_runs(tenant_id)?;
        if runs.len() <= max_runs {
            return Ok(Vec::new());
        }

        let mut dated_runs: Vec<(String, String)> = Vec::with_capacity(runs.len());
        for run_id in runs {
            let created_at = self
                .read_manifest(tenant_id, &run_id)
                .map(|m| m.created_at_utc)
                .unwrap_or_default();
            dated_runs.push((created_at, run_id));
        }

        dated_runs.sort();

        let delete_count = dated_runs.len() - max_runs;
        let mut deleted = Vec::with_capacity(delete_count);
        for (_, run_id) in dated_runs.into_iter().take(delete_count) {
            self.delete_run(tenant_id, &run_id)?;
            deleted.push(run_id);
        }

        Ok(deleted)
    }

    fn run_prefix(tenant_id: &str, run_id: &str) -> String {
        format!("tenants/{tenant_id}/runs/{run_id}/")
    }

    fn object_key(tenant_id: &str, run_id: &str, rel_path: &str) -> String {
        format!("tenants/{tenant_id}/runs/{run_id}/{rel_path}")
    }
}
