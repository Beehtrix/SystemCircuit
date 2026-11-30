//! Localhost-only HTTP v1 API & live OTLP/HTTP receiver server for SystemCircuit.
//!
//! Enforces strict loopback-only binding (`127.0.0.1` / `::1`) by default per `SECURITY.md`,
//! validates all run/trace/job/experiment identifiers against path traversal before touching the
//! filesystem, enforces bounded OTLP ingestion limits (including gzip decompression-ratio caps),
//! enforces deny-by-default experiment governance, and serves deterministic, versioned JSON
//! payloads with typed error envelopes.

#![forbid(unsafe_code)]

pub mod events;
pub mod oidc;
pub mod spi;

pub use events::{
    build_ingest_event, build_lifecycle_event, is_lifecycle_event_type, open_event_publisher,
    queue_publisher_for_server, run_worker, EventPublisher, InMemoryEventPublisher,
    QueuedEventPublisher, WorkerConfig, WorkerSummary, EVENT_SOURCE,
    EVENT_TYPE_COMPARISON_COMPLETED, EVENT_TYPE_IMPORT_FAILED, EVENT_TYPE_RUN_IMPORTED,
    EVENT_TYPE_SIMULATION_COMPLETED, EVENT_TYPE_TRACE_INGEST,
};
#[cfg(feature = "oidc")]
pub use oidc::OidcJwtAuth;
pub use oidc::{
    OidcConfig, DEFAULT_OIDC_CLOCK_LEEWAY_SECS, DEFAULT_OIDC_JWKS_CACHE_TTL_SECS,
    DEFAULT_OIDC_MIN_JWKS_REFETCH_SECS, DEFAULT_OIDC_SCOPES_CLAIM, DEFAULT_OIDC_TENANT_CLAIM,
};
pub use spi::{
    constant_time_eq, BearerApiKeyAuth, CloudEventV1, EventBrokerConfig, HashedBearerApiKeyAuth,
    InMemoryJobQueue, JobQueue, LoopbackNoAuth, TenantAuthProvider, TenantContext,
    TokenBucketRateLimiter, CLOUDEVENTS_SPEC_VERSION_1_0, REGISTERED_EVENT_BROKERS,
    REGISTERED_STORAGE_BACKENDS,
};

use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::header::{
    HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE,
};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use systemcircuit_analysis::{
    attribute_trace, compare_runs, critical_path, AttributionReport, PathResult,
};
use systemcircuit_contracts::{
    canonical_json_bytes, sha256_hex, ArtifactHash, ComparisonReport, ContractError, EvidenceClass,
    ExperimentManifest, GraphSnapshot, OperationMapping, SimulationRequest, SimulationResult,
    SCHEMA_VERSION_V1,
};
use systemcircuit_experiments::{authorize_manifest, EnvironmentPolicy};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::{normalize_auto, AdapterRegistry, IngestPolicy};
use systemcircuit_simulation::simulate;
use systemcircuit_store::{
    open_cloud_store, validate_safe_id, LocalRunStore, RunManifest, StorageBackendConfig,
    MANIFEST_FILENAME,
};
#[cfg(feature = "cloud-object-store")]
use systemcircuit_store::{
    ArtifactStore, ObjectStoreArtifactStore, ObjectStoreMetadataIndex, TenantScopedStore,
};

/// Default port for the localhost-only HTTP v1 server.
pub const DEFAULT_PORT: u16 = 8090;

/// Default local run store root directory.
pub const DEFAULT_STORE_ROOT: &str = ".systemcircuit/runs";

/// Header name for client-supplied idempotency keys on `POST /v1/imports`.
pub const HEADER_IDEMPOTENCY_KEY: &str = "idempotency-key";

/// Header name for optional client-supplied or server-generated run identifiers.
pub const HEADER_RUN_ID: &str = "x-systemcircuit-run-id";

/// Authentication mode for the SystemCircuit HTTP v1 server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// No authentication; all requests map to the default `"local"` tenant.
    #[default]
    None,
    /// Static Bearer API key authentication backed by SHA-256 hashed keys.
    Bearer,
    /// OIDC / JWT authentication (requires Cargo feature `oidc`).
    Oidc,
}

impl fmt::Display for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("none"),
            Self::Bearer => f.write_str("bearer"),
            Self::Oidc => f.write_str("oidc"),
        }
    }
}

impl FromStr for AuthMode {
    type Err = ContractError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "bearer" => Ok(Self::Bearer),
            "oidc" => Ok(Self::Oidc),
            other => Err(ContractError::Validation(format!(
                "unsupported --auth mode '{other}'; expected one of: none, bearer, oidc"
            ))),
        }
    }
}

/// Per-tenant token-bucket rate limit configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitConfig {
    /// Steady-state refill rate in requests per second per tenant.
    pub rps: u64,
    /// Maximum burst capacity in requests per tenant.
    pub burst: u64,
}

/// Unified run store handle supporting local filesystem and feature-gated cloud object stores.
#[derive(Debug, Clone)]
pub enum ServerRunStore {
    /// Local filesystem content-addressed run store.
    Local(LocalRunStore),
    /// Cloud object-store backed multi-tenant run store (`s3://`, `azblob://`, `gcs://`).
    #[cfg(feature = "cloud-object-store")]
    Cloud(Arc<TenantScopedStore<ObjectStoreArtifactStore, ObjectStoreMetadataIndex>>),
}

impl ServerRunStore {
    fn list_runs(&self, tenant_id: &str) -> Result<Vec<String>, ContractError> {
        match self {
            Self::Local(base) => tenant_store(base, tenant_id)?.list_runs(),
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.list_runs(tenant_id),
        }
    }

    fn read_manifest_checked(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<RunManifest, ApiError> {
        validate_safe_id(run_id)
            .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;

        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id).map_err(ApiError::from_contract)?;
                let manifest_path = store.root().join(run_id).join(MANIFEST_FILENAME);
                if !manifest_path.is_file() {
                    return Err(ApiError::not_found(
                        "RUN_NOT_FOUND",
                        format!("run '{run_id}' not found"),
                    ));
                }
                store.read_manifest(run_id).map_err(ApiError::from_contract)
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => {
                let exists = store
                    .metadata()
                    .manifest_exists(tenant_id, run_id)
                    .map_err(ApiError::from_contract)?;
                if !exists {
                    return Err(ApiError::not_found(
                        "RUN_NOT_FOUND",
                        format!("run '{run_id}' not found"),
                    ));
                }
                store
                    .read_manifest(tenant_id, run_id)
                    .map_err(ApiError::from_contract)
            }
        }
    }

    fn verify_and_read_manifest(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<RunManifest, ApiError> {
        let _ = self.read_manifest_checked(tenant_id, run_id)?;
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id).map_err(ApiError::from_contract)?;
                store
                    .verify_run_integrity(run_id)
                    .map_err(|err| ApiError::conflict("INTEGRITY_FAILED", err.to_string()))?;
                store
                    .read_manifest(run_id)
                    .map_err(|err| ApiError::conflict("INTEGRITY_FAILED", err.to_string()))
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => {
                store
                    .verify_run_integrity(tenant_id, run_id)
                    .map_err(|err| ApiError::conflict("INTEGRITY_FAILED", err.to_string()))?;
                store
                    .read_manifest(tenant_id, run_id)
                    .map_err(|err| ApiError::conflict("INTEGRITY_FAILED", err.to_string()))
            }
        }
    }

    fn read_json_artifact<T: DeserializeOwned>(
        &self,
        tenant_id: &str,
        run_id: &str,
        rel_path: &str,
    ) -> Result<T, ContractError> {
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                store.read_json_artifact(run_id, rel_path)
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.read_json_artifact(tenant_id, run_id, rel_path),
        }
    }

    fn init_run(
        &self,
        tenant_id: &str,
        run_id: &str,
        source_revision: &str,
        workload_id: &str,
    ) -> Result<RunManifest, ContractError> {
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                store.init_run(run_id, source_revision, workload_id)
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.init_run(tenant_id, run_id, source_revision, workload_id),
        }
    }

    fn write_json_artifact<T: Serialize>(
        &self,
        tenant_id: &str,
        run_id: &str,
        rel_path: &str,
        value: &T,
    ) -> Result<ArtifactHash, ContractError> {
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                store.write_json_artifact(run_id, rel_path, value)
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.write_json_artifact(tenant_id, run_id, rel_path, value),
        }
    }

    fn persist_job(&self, tenant_id: &str, job: &ImportJob) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(&job.job_id)?;
        let bytes = canonical_json_bytes(job)?;
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                let jobs_dir = store.root().join("jobs");
                std::fs::create_dir_all(&jobs_dir).map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to create jobs directory '{}': {err}",
                        jobs_dir.display()
                    ))
                })?;
                let job_path = jobs_dir.join(format!("{}.json", job.job_id));
                std::fs::write(&job_path, bytes).map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to persist job record '{}': {err}",
                        job_path.display()
                    ))
                })?;
                Ok(())
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => {
                let key = format!("tenants/{tenant_id}/jobs/{}.json", job.job_id);
                let _ = store.artifacts().put_object(&key, &bytes)?;
                Ok(())
            }
        }
    }

    fn load_job(&self, tenant_id: &str, job_id: &str) -> Result<Option<ImportJob>, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(job_id)?;
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                let job_path = store.root().join("jobs").join(format!("{job_id}.json"));
                if !job_path.is_file() {
                    return Ok(None);
                }
                let bytes = std::fs::read(&job_path).map_err(|err| {
                    ContractError::Validation(format!(
                        "failed to read persisted job record '{}': {err}",
                        job_path.display()
                    ))
                })?;
                let job: ImportJob = serde_json::from_slice(&bytes).map_err(|err| {
                    ContractError::Serialization(format!(
                        "failed to parse persisted job record '{}': {err}",
                        job_path.display()
                    ))
                })?;
                Ok(Some(job))
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => {
                let key = format!("tenants/{tenant_id}/jobs/{job_id}.json");
                match store.artifacts().try_get_object(&key)? {
                    Some(bytes) => {
                        let job: ImportJob = serde_json::from_slice(&bytes).map_err(|err| {
                            ContractError::Serialization(format!(
                                "failed to parse persisted cloud job record '{key}': {err}"
                            ))
                        })?;
                        Ok(Some(job))
                    }
                    None => Ok(None),
                }
            }
        }
    }

    #[cfg_attr(
        not(any(
            feature = "nats",
            feature = "kafka",
            feature = "eventhubs",
            feature = "sqs",
            feature = "pubsub"
        )),
        allow(dead_code)
    )]
    /// Returns whether `run_id` already has a manifest in `tenant_id`'s partition.
    pub(crate) fn run_exists(&self, tenant_id: &str, run_id: &str) -> Result<bool, ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        match self {
            Self::Local(base) => {
                let store = tenant_store(base, tenant_id)?;
                Ok(store.root().join(run_id).join(MANIFEST_FILENAME).is_file())
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.metadata().manifest_exists(tenant_id, run_id),
        }
    }

    #[cfg_attr(
        not(any(
            feature = "nats",
            feature = "kafka",
            feature = "eventhubs",
            feature = "sqs",
            feature = "pubsub"
        )),
        allow(dead_code)
    )]
    /// Deletes a (possibly partially written) run from `tenant_id`'s partition.
    pub(crate) fn delete_run(&self, tenant_id: &str, run_id: &str) -> Result<(), ContractError> {
        validate_safe_id(tenant_id)?;
        validate_safe_id(run_id)?;
        match self {
            Self::Local(base) => tenant_store(base, tenant_id)?.delete_run(run_id),
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store.delete_run(tenant_id, run_id),
        }
    }

    #[cfg_attr(
        not(any(
            feature = "nats",
            feature = "kafka",
            feature = "eventhubs",
            feature = "sqs",
            feature = "pubsub"
        )),
        allow(dead_code)
    )]
    /// Reads a small worker bookkeeping record (e.g. Kafka consumer offsets) by `name`.
    ///
    /// `name` is a `/`-separated list of safe identifiers. Local stores keep these under
    /// `<root>/.worker-state/`, cloud stores under `worker-state/`; neither is listed as a run.
    pub(crate) fn get_worker_state(&self, name: &str) -> Result<Option<Vec<u8>>, ContractError> {
        let rel = validate_worker_state_name(name)?;
        match self {
            Self::Local(base) => {
                let path = base
                    .root()
                    .join(".worker-state")
                    .join(format!("{rel}.json"));
                match std::fs::read(&path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(err) => Err(ContractError::Validation(format!(
                        "failed to read worker state '{}': {err}",
                        path.display()
                    ))),
                }
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => store
                .artifacts()
                .try_get_object(&format!("worker-state/{rel}.json")),
        }
    }

    #[cfg_attr(
        not(any(
            feature = "nats",
            feature = "kafka",
            feature = "eventhubs",
            feature = "sqs",
            feature = "pubsub"
        )),
        allow(dead_code)
    )]
    /// Writes a small worker bookkeeping record by `name` (see [`Self::get_worker_state`]).
    pub(crate) fn put_worker_state(&self, name: &str, bytes: &[u8]) -> Result<(), ContractError> {
        let rel = validate_worker_state_name(name)?;
        match self {
            Self::Local(base) => {
                let path = base
                    .root()
                    .join(".worker-state")
                    .join(format!("{rel}.json"));
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        ContractError::Validation(format!(
                            "failed to create worker state directory '{}': {err}",
                            parent.display()
                        ))
                    })?;
                }
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)
                    .and_then(|()| std::fs::rename(&tmp, &path))
                    .map_err(|err| {
                        ContractError::Validation(format!(
                            "failed to write worker state '{}': {err}",
                            path.display()
                        ))
                    })
            }
            #[cfg(feature = "cloud-object-store")]
            Self::Cloud(store) => {
                let _ = store
                    .artifacts()
                    .put_object(&format!("worker-state/{rel}.json"), bytes)?;
                Ok(())
            }
        }
    }
}

#[cfg_attr(
    not(any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    )),
    allow(dead_code)
)]
fn validate_worker_state_name(name: &str) -> Result<String, ContractError> {
    let segments: Vec<&str> = name.split('/').collect();
    if segments.is_empty() || segments.len() > 8 {
        return Err(ContractError::Validation(format!(
            "invalid worker state name '{name}'"
        )));
    }
    for segment in &segments {
        validate_safe_id(segment)?;
        if segment.starts_with('.') {
            return Err(ContractError::Validation(format!(
                "invalid worker state name segment '{segment}'"
            )));
        }
    }
    Ok(segments.join("/"))
}

/// Runtime configuration for the SystemCircuit HTTP v1 server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Socket address to bind the HTTP listener to. Defaults to `127.0.0.1:8090`.
    pub bind_addr: SocketAddr,
    /// Root directory of the [`LocalRunStore`] (used when `store_uri` is `None`).
    pub store_root: PathBuf,
    /// Optional storage URI (`file://`, `s3://`, `azblob://`, `gcs://`) or bare path overriding `store_root`.
    pub store_uri: Option<String>,
    /// Optional event broker URI (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `eventgrid://`, `sqs://`, `pubsub://`).
    pub events_uri: Option<String>,
    /// Explicit opt-in required to bind to a non-loopback address (defaults to `false`).
    pub allow_non_loopback: bool,
    /// Authentication mode (defaults to [`AuthMode::None`]).
    pub auth_mode: AuthMode,
    /// Path to JSON file containing SHA-256 hashed API keys (required when `auth_mode == AuthMode::Bearer`).
    pub api_keys_file: Option<PathBuf>,
    /// OIDC / JWT authentication settings (required when `auth_mode == AuthMode::Oidc`).
    pub oidc: Option<OidcConfig>,
    /// Explicit opt-in allowing non-loopback bind with `AuthMode::None` (logs a loud warning).
    pub insecure_no_auth: bool,
    /// Optional per-tenant token-bucket rate limit (`None` = unlimited for local/test defaults).
    pub rate_limit: Option<RateLimitConfig>,
    /// Enforce `runs:read` (GET) / `runs:write` (POST) scopes on authenticated principals.
    /// `runs:*` and `*` grant both. Defaults to `false` (any authenticated principal has full
    /// access to its own tenant).
    pub require_scopes: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
            store_root: PathBuf::from(DEFAULT_STORE_ROOT),
            store_uri: None,
            events_uri: None,
            allow_non_loopback: false,
            auth_mode: AuthMode::None,
            api_keys_file: None,
            oidc: None,
            insecure_no_auth: false,
            rate_limit: None,
            require_scopes: false,
        }
    }
}

/// Validates that `config.bind_addr` is a loopback address unless `config.allow_non_loopback`
/// has been explicitly enabled.
pub fn validate_bind_addr(config: &ServerConfig) -> Result<(), ContractError> {
    if !config.bind_addr.ip().is_loopback() && !config.allow_non_loopback {
        return Err(ContractError::PermissionDenied(format!(
            "refusing to bind to non-loopback address '{}'; localhost-only binding is enforced by default (set allow_non_loopback = true only after threat-model review)",
            config.bind_addr
        )));
    }
    Ok(())
}

/// Validates the full [`ServerConfig`], enforcing fail-closed bind, authentication, storage URI,
/// and rate-limiting policies before opening storage or binding a socket.
pub fn validate_server_config(config: &ServerConfig) -> Result<(), ContractError> {
    validate_bind_addr(config)?;

    if config.allow_non_loopback && config.auth_mode == AuthMode::None {
        if !config.insecure_no_auth {
            return Err(ContractError::PermissionDenied(
                "refusing non-loopback bind with --auth none; configure --auth bearer|oidc or pass --insecure-no-auth explicitly"
                    .to_owned(),
            ));
        }
        eprintln!(
            "WARNING: starting SystemCircuit server on '{}' with --allow-non-loopback and --auth none (--insecure-no-auth); all API endpoints are unauthenticated!",
            config.bind_addr
        );
    }

    match config.auth_mode {
        AuthMode::None => {}
        AuthMode::Bearer => {
            if config.api_keys_file.is_none() {
                return Err(ContractError::Validation(
                    "--api-keys-file is required when --auth bearer is configured".to_owned(),
                ));
            }
        }
        AuthMode::Oidc => {
            let oidc_cfg = config.oidc.as_ref().ok_or_else(|| {
                ContractError::Validation(
                    "--oidc-issuer and --oidc-audience are required when --auth oidc is configured"
                        .to_owned(),
                )
            })?;
            oidc_cfg.validate()?;
            #[cfg(not(feature = "oidc"))]
            {
                return Err(ContractError::Unsupported(
                    "OIDC auth requires Cargo feature `oidc`".to_owned(),
                ));
            }
        }
    }

    if let Some(rl) = config.rate_limit {
        if rl.rps == 0 || rl.burst == 0 {
            return Err(ContractError::Validation(
                "rate limit rps and burst must both be >= 1".to_owned(),
            ));
        }
    }

    if let Some(ref uri) = config.store_uri {
        if uri.contains("://") {
            let _ = StorageBackendConfig::from_uri(uri)?;
        }
    }

    if let Some(ref events_uri) = config.events_uri {
        let broker = EventBrokerConfig::from_uri(events_uri)?;
        let _ = open_event_publisher(&broker)?;
    }

    Ok(())
}

/// Opens a [`ServerRunStore`] from either a storage URI (`file://`, `s3://`, `azblob://`, `gcs://`)
/// or a bare local filesystem path.
pub fn open_server_store_from_uri(uri_or_path: &str) -> Result<ServerRunStore, ContractError> {
    if uri_or_path.contains("://") {
        let backend = StorageBackendConfig::from_uri(uri_or_path)?;
        return match backend {
            StorageBackendConfig::LocalFs { root } => {
                Ok(ServerRunStore::Local(LocalRunStore::create_or_open(root)?))
            }
            other => {
                let cloud_store = open_cloud_store(&other)?;
                #[cfg(feature = "cloud-object-store")]
                {
                    Ok(ServerRunStore::Cloud(Arc::new(cloud_store)))
                }
                #[cfg(not(feature = "cloud-object-store"))]
                {
                    let _ = cloud_store;
                    Err(ContractError::Unsupported(
                        "cloud object storage is disabled in this build".to_owned(),
                    ))
                }
            }
        };
    }
    Ok(ServerRunStore::Local(LocalRunStore::create_or_open(
        PathBuf::from(uri_or_path),
    )?))
}

/// Opens the configured [`ServerRunStore`] from `config.store_uri` (if set) or `config.store_root`.
pub fn open_server_store(config: &ServerConfig) -> Result<ServerRunStore, ContractError> {
    if let Some(ref uri) = config.store_uri {
        return open_server_store_from_uri(uri);
    }

    Ok(ServerRunStore::Local(LocalRunStore::create_or_open(
        &config.store_root,
    )?))
}

/// Starts the HTTP v1 server after enforcing [`validate_server_config`] and opening the configured store.
pub async fn serve(config: ServerConfig) -> Result<(), ContractError> {
    validate_server_config(&config)?;
    let store = open_server_store(&config)?;

    let auth: Arc<dyn TenantAuthProvider> = match config.auth_mode {
        AuthMode::None => Arc::new(LoopbackNoAuth),
        AuthMode::Bearer => {
            let keys_path = config.api_keys_file.as_deref().ok_or_else(|| {
                ContractError::Validation(
                    "--api-keys-file is required when --auth bearer is configured".to_owned(),
                )
            })?;
            Arc::new(HashedBearerApiKeyAuth::from_json_file(keys_path)?)
        }
        AuthMode::Oidc => {
            #[cfg(feature = "oidc")]
            {
                let oidc_cfg = config.oidc.clone().ok_or_else(|| {
                    ContractError::Validation(
                        "--oidc-issuer and --oidc-audience are required when --auth oidc is configured"
                            .to_owned(),
                    )
                })?;
                Arc::new(OidcJwtAuth::new(oidc_cfg)?)
            }
            #[cfg(not(feature = "oidc"))]
            {
                return Err(ContractError::Unsupported(
                    "OIDC auth requires Cargo feature `oidc`".to_owned(),
                ));
            }
        }
    };

    let rate_limiter = config
        .rate_limit
        .map(|rl| Arc::new(TokenBucketRateLimiter::new(rl.burst, rl.rps)));

    let broker_config = match config.events_uri.as_deref() {
        Some(uri) => EventBrokerConfig::from_uri(uri)?,
        None => EventBrokerConfig::InMemory,
    };
    let publisher = queue_publisher_for_server(open_event_publisher(&broker_config)?)?;

    let router = build_router_with_router_options(
        store,
        auth,
        rate_limiter,
        publisher,
        RouterOptions {
            require_scopes: config.require_scopes,
        },
    );

    let listener = tokio::net::TcpListener::bind(config.bind_addr)
        .await
        .map_err(|err| {
            ContractError::Validation(format!(
                "failed to bind HTTP listener on '{}': {err}",
                config.bind_addr
            ))
        })?;

    axum::serve(listener, router)
        .await
        .map_err(|err| ContractError::Validation(format!("HTTP server exited with error: {err}")))
}

/// Response payload for `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Health status string (`"ok"`).
    pub status: String,
    /// Contract schema version (currently `"1.0.0"`).
    pub schema_version: String,
}

/// Response payload for `GET /v1/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListRunsResponse {
    /// Deterministically sorted list of valid run identifiers in the store.
    pub runs: Vec<String>,
}

/// Response payload for `GET /v1/runs/{run_id}/graphs/{trace_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDetailResponse {
    /// Stored execution graph snapshot.
    pub graph: GraphSnapshot,
    /// Deterministic critical-path and slack analysis result.
    pub critical_path: PathResult,
    /// Deterministic zero-double-counting operation attribution report.
    pub attribution: AttributionReport,
}

/// Request payload for `POST /v1/comparisons`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonApiRequest {
    /// Baseline run identifier in the local run store.
    pub baseline_run_id: String,
    /// Candidate run identifier in the local run store.
    pub candidate_run_id: String,
    /// Optional canonical operation mappings applied during alignment.
    #[serde(default)]
    pub mapping: Vec<OperationMapping>,
}

/// Request payload for `POST /v1/simulations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulationApiRequest {
    /// Run identifier containing the target trace.
    pub run_id: String,
    /// Trace identifier of the execution graph to simulate.
    pub trace_id: String,
    /// Fixed-DAG counterfactual simulation request.
    pub request: SimulationRequest,
}

/// Lifecycle state of an asynchronous trace import job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportJobStatus {
    /// Import task has been accepted and is queued or running.
    Queued,
    /// Import task succeeded and persisted all run artifacts.
    Succeeded,
    /// Import task failed validation, limit checks, or storage persistence.
    Failed,
}

/// Status record for an asynchronous import job (`GET /v1/jobs/{job_id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportJob {
    /// Unique job identifier.
    pub job_id: String,
    /// Target run identifier in the local run store.
    pub run_id: String,
    /// Current lifecycle status (`queued`, `succeeded`, or `failed`).
    pub status: ImportJobStatus,
    /// Deterministically sorted list of imported trace identifiers once succeeded.
    pub trace_ids: Vec<String>,
    /// Failure description when `status == failed`.
    pub error: Option<String>,
}

/// Optional query parameters for `POST /v1/imports`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ImportQuery {
    /// Telemetry format (`auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`,
    /// `splunk`, `chronicle`). Defaults to `"auto"`.
    pub format: Option<String>,
}

/// Response payload for `POST /v1/imports` (`202 Accepted`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportAcceptedResponse {
    /// Unique job identifier for polling `GET /v1/jobs/{job_id}`.
    pub job_id: String,
    /// Target run identifier in the local run store.
    pub run_id: String,
    /// Current lifecycle status (`queued`, `succeeded`, or `failed`).
    pub status: ImportJobStatus,
}

/// Response payload for `POST /v1/events/cloudevents` (`202 Accepted`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudEventAcceptedResponse {
    /// CloudEvents `id` echoed from the accepted envelope.
    pub event_id: String,
    /// Unique job identifier for polling `GET /v1/jobs/{job_id}`.
    pub job_id: String,
    /// Target run identifier in the local run store.
    pub run_id: String,
    /// Current lifecycle status (`queued`, `succeeded`, or `failed`).
    pub status: ImportJobStatus,
}

/// Response payload for `GET /v1/plugins` (and `sc plugins`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginsResponse {
    /// Contract schema version (currently `"1.0.0"`).
    pub schema_version: String,
    /// Registered telemetry adapter format identifiers in deterministic sorted order.
    pub telemetry_adapters: Vec<String>,
    /// Registered storage backend schemes.
    pub storage_backends: Vec<String>,
    /// Registered event broker schemes.
    pub event_brokers: Vec<String>,
}

/// Builds the deterministic [`PluginsResponse`] describing builtin adapters, storage backends,
/// and event brokers.
pub fn registered_plugins() -> PluginsResponse {
    let registry = AdapterRegistry::default_builtin();
    PluginsResponse {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        telemetry_adapters: registry
            .list_formats()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        storage_backends: REGISTERED_STORAGE_BACKENDS
            .iter()
            .copied()
            .map(str::to_owned)
            .collect(),
        event_brokers: REGISTERED_EVENT_BROKERS
            .iter()
            .copied()
            .map(str::to_owned)
            .collect(),
    }
}

/// Response payload for `GET /v1/evidence/{run_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceResponse {
    /// Verified run identifier.
    pub run_id: String,
    /// Always `true` on `200 OK`; tampered runs return `409 Conflict`.
    pub integrity_verified: bool,
    /// Verified SHA-256 run manifest.
    pub manifest: RunManifest,
}

/// Optional query parameters for experiment planning and execution endpoints.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ExperimentQuery {
    /// Optional UTC timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`) for expiration checking.
    pub now_utc: Option<String>,
}

/// Response payload for `POST /v1/experiments/plans`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperimentPlanResponse {
    /// Experiment identifier from the manifest.
    pub experiment_id: String,
    /// Lowercase SHA-256 hex digest of the canonical manifest JSON bytes.
    pub manifest_hash: String,
    /// Whether the manifest passed all deny-by-default authorization checks.
    pub authorized: bool,
    /// Denial reason when `authorized == false`.
    pub denial_reason: Option<String>,
    /// Target execution environment declared in the manifest.
    pub environment: String,
}

/// Response payload for `POST /v1/experiments/{experiment_id}/execute`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperimentExecuteResponse {
    /// Authorized experiment identifier.
    pub experiment_id: String,
    /// Execution status (`"authorized_dry_run"`).
    pub status: String,
    /// Lowercase SHA-256 hex digest of the canonical manifest JSON bytes.
    pub manifest_hash: String,
    /// Epistemic provenance (`EvidenceClass::Experimental`).
    pub evidence_class: EvidenceClass,
}

/// Empty OTLP `partialSuccess` object returned by `POST /v1/traces`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtlpPartialSuccess {}

/// Standard OTLP/HTTP trace export response (`{"partialSuccess":{}}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtlpTraceResponse {
    /// OTLP partial success descriptor (empty object on full acceptance).
    #[serde(rename = "partialSuccess")]
    pub partial_success: OtlpPartialSuccess,
}

/// Typed JSON error envelope returned for all HTTP v1 error responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    /// Human-readable error message.
    pub error: String,
    /// Stable machine-readable error code.
    pub code: String,
}

/// Internal HTTP error wrapper mapping domain errors to status codes and [`ApiErrorBody`].
#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }

    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code,
            message: message.into(),
        }
    }

    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
        }
    }

    fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code,
            message: message.into(),
        }
    }

    fn from_contract(err: ContractError) -> Self {
        match err {
            ContractError::Validation(msg) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "VALIDATION_ERROR",
                message: msg,
            },
            ContractError::Unsupported(msg) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "UNSUPPORTED",
                message: msg,
            },
            ContractError::ArithmeticOverflow(msg) => Self {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "ARITHMETIC_OVERFLOW",
                message: msg,
            },
            ContractError::LimitExceeded(msg) => Self {
                status: StatusCode::PAYLOAD_TOO_LARGE,
                code: "LIMIT_EXCEEDED",
                message: msg,
            },
            ContractError::Serialization(msg) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "SERIALIZATION_ERROR",
                message: msg,
            },
            ContractError::Integrity(msg) => Self {
                status: StatusCode::CONFLICT,
                code: "INTEGRITY_FAILED",
                message: msg,
            },
            ContractError::PermissionDenied(msg) => Self {
                status: StatusCode::FORBIDDEN,
                code: "PERMISSION_DENIED",
                message: msg,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ApiErrorBody {
            error: self.message,
            code: self.code.to_owned(),
        };
        (self.status, Json(body)).into_response()
    }
}

/// Maximum number of job records (and their idempotency keys) kept in memory. Older records are
/// evicted first; persisted job records remain readable via `GET /v1/jobs/{job_id}`.
const MAX_TRACKED_JOBS: usize = 10_000;

/// Maximum accepted `Idempotency-Key` length in bytes.
const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;

#[derive(Debug, Default)]
struct JobRegistryInner {
    jobs: BTreeMap<(String, String), ImportJob>,
    idempotency: BTreeMap<(String, String), String>,
    /// Idempotency key registered for each job, used to drop the key when the job is evicted.
    job_keys: BTreeMap<(String, String), String>,
    /// Insertion order for bounded eviction.
    order: std::collections::VecDeque<(String, String)>,
}

/// Thread-safe, tenant-scoped in-memory registry for asynchronous import jobs and
/// `Idempotency-Key` deduplication.
#[derive(Debug, Clone)]
struct JobRegistry {
    inner: Arc<Mutex<JobRegistryInner>>,
    next_seq: Arc<AtomicU64>,
}

impl JobRegistry {
    /// Creates a registry whose job sequence starts at the current Unix time in microseconds, so
    /// job IDs (and the persisted `jobs/<job_id>.json` records) stay unique across restarts.
    fn new() -> Self {
        let start = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX / 2));
        Self {
            inner: Arc::new(Mutex::new(JobRegistryInner::default())),
            next_seq: Arc::new(AtomicU64::new(start)),
        }
    }

    fn next_sequence(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Atomically registers `job`, or returns the job already registered for
    /// `(tenant_id, idempotency_key)` without inserting anything.
    fn insert_queued_or_existing(
        &self,
        tenant_id: &str,
        job: ImportJob,
        idempotency_key: Option<String>,
    ) -> Option<ImportJob> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tenant = tenant_id.to_owned();
        if let Some(ref key) = idempotency_key {
            if let Some(existing_id) = guard.idempotency.get(&(tenant.clone(), key.clone())) {
                if let Some(existing) = guard.jobs.get(&(tenant.clone(), existing_id.clone())) {
                    return Some(existing.clone());
                }
            }
        }
        let job_key = (tenant.clone(), job.job_id.clone());
        if let Some(key) = idempotency_key {
            guard
                .idempotency
                .insert((tenant.clone(), key.clone()), job.job_id.clone());
            guard.job_keys.insert(job_key.clone(), key);
        }
        guard.jobs.insert(job_key.clone(), job);
        guard.order.push_back(job_key);
        while guard.jobs.len() > MAX_TRACKED_JOBS {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            guard.jobs.remove(&oldest);
            if let Some(key) = guard.job_keys.remove(&oldest) {
                guard.idempotency.remove(&(oldest.0.clone(), key));
            }
        }
        None
    }

    fn lookup_idempotent(&self, tenant_id: &str, key: &str) -> Option<ImportJob> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tenant = tenant_id.to_owned();
        let job_id = guard.idempotency.get(&(tenant.clone(), key.to_owned()))?;
        guard.jobs.get(&(tenant, job_id.clone())).cloned()
    }

    fn mark_succeeded(&self, tenant_id: &str, job_id: &str, trace_ids: Vec<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(job) = guard
            .jobs
            .get_mut(&(tenant_id.to_owned(), job_id.to_owned()))
        {
            job.status = ImportJobStatus::Succeeded;
            job.trace_ids = trace_ids;
            job.error = None;
        }
    }

    fn mark_failed(&self, tenant_id: &str, job_id: &str, err: String) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(job) = guard
            .jobs
            .get_mut(&(tenant_id.to_owned(), job_id.to_owned()))
        {
            job.status = ImportJobStatus::Failed;
            job.error = Some(err);
        }
    }

    fn get(&self, tenant_id: &str, job_id: &str) -> Option<ImportJob> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .jobs
            .get(&(tenant_id.to_owned(), job_id.to_owned()))
            .cloned()
    }
}

#[derive(Clone)]
struct AppState {
    store: ServerRunStore,
    jobs: JobRegistry,
    environment_policy: EnvironmentPolicy,
    ingest_policy: IngestPolicy,
    auth: Arc<dyn TenantAuthProvider>,
    rate_limiter: Option<Arc<TokenBucketRateLimiter>>,
    publisher: Arc<dyn EventPublisher>,
    require_scopes: bool,
}

/// Builds the HTTP v1 [`Router`] backed by `store` using [`LoopbackNoAuth`] and no rate limiter.
pub fn build_router(store: LocalRunStore) -> Router {
    build_router_with_options(store, Arc::new(LoopbackNoAuth), None)
}

/// Builds the HTTP v1 [`Router`] backed by `store`, an explicit [`TenantAuthProvider`], and an
/// optional per-tenant [`TokenBucketRateLimiter`].
///
/// `GET /v1/health` remains unauthenticated and unthrottled for liveness/readiness probes.
/// Every other route enforces authentication (returning `401 Unauthorized` with
/// `WWW-Authenticate: Bearer`) and optional rate limiting (returning `429 Too Many Requests`
/// with `Retry-After: 1`) and partitions run storage and job state by `tenant_id`.
pub fn build_router_with_options(
    store: LocalRunStore,
    auth: Arc<dyn TenantAuthProvider>,
    rate_limiter: Option<Arc<TokenBucketRateLimiter>>,
) -> Router {
    build_router_with_run_store(ServerRunStore::Local(store), auth, rate_limiter)
}

/// Builds the HTTP v1 [`Router`] backed by any [`ServerRunStore`] (local filesystem or
/// feature-gated cloud object store), an explicit [`TenantAuthProvider`], and an optional
/// per-tenant [`TokenBucketRateLimiter`].
pub fn build_router_with_run_store(
    store: ServerRunStore,
    auth: Arc<dyn TenantAuthProvider>,
    rate_limiter: Option<Arc<TokenBucketRateLimiter>>,
) -> Router {
    build_router_full(
        store,
        auth,
        rate_limiter,
        Arc::new(InMemoryEventPublisher::new()),
    )
}

/// Builds the HTTP v1 [`Router`] backed by any [`ServerRunStore`], [`TenantAuthProvider`],
/// optional [`TokenBucketRateLimiter`], and [`EventPublisher`].
pub fn build_router_full(
    store: ServerRunStore,
    auth: Arc<dyn TenantAuthProvider>,
    rate_limiter: Option<Arc<TokenBucketRateLimiter>>,
    publisher: Arc<dyn EventPublisher>,
) -> Router {
    build_router_with_router_options(
        store,
        auth,
        rate_limiter,
        publisher,
        RouterOptions::default(),
    )
}

/// Optional HTTP router behaviors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouterOptions {
    /// Enforce `runs:read` / `runs:write` scopes (see [`ServerConfig::require_scopes`]).
    pub require_scopes: bool,
}

/// Builds the HTTP v1 [`Router`] with explicit [`RouterOptions`].
pub fn build_router_with_router_options(
    store: ServerRunStore,
    auth: Arc<dyn TenantAuthProvider>,
    rate_limiter: Option<Arc<TokenBucketRateLimiter>>,
    publisher: Arc<dyn EventPublisher>,
    options: RouterOptions,
) -> Router {
    let ingest_policy = IngestPolicy::default();
    let max_body = ingest_policy.limits.max_payload_bytes.saturating_add(1024);

    let state = AppState {
        store,
        jobs: JobRegistry::new(),
        environment_policy: EnvironmentPolicy::default(),
        ingest_policy,
        auth,
        rate_limiter,
        publisher,
        require_scopes: options.require_scopes,
    };

    let protected = Router::new()
        .route("/v1/runs", get(handle_list_runs))
        .route("/v1/runs/{run_id}/manifest", get(handle_get_manifest))
        .route(
            "/v1/runs/{run_id}/graphs/{trace_id}",
            get(handle_get_graph_detail),
        )
        .route("/v1/comparisons", post(handle_post_comparison))
        .route("/v1/simulations", post(handle_post_simulation))
        .route("/v1/imports", post(handle_post_import))
        .route("/v1/events/cloudevents", post(handle_post_cloudevents))
        .route("/v1/plugins", get(handle_get_plugins))
        .route("/v1/jobs/{job_id}", get(handle_get_job))
        .route("/v1/evidence/{run_id}", get(handle_get_evidence))
        .route("/v1/experiments/plans", post(handle_post_experiment_plan))
        .route(
            "/v1/experiments/{experiment_id}/execute",
            post(handle_post_experiment_execute),
        )
        .route("/v1/traces", post(handle_post_otlp_traces))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_and_rate_limit_middleware,
        ));

    Router::new()
        .route("/v1/health", get(handle_health))
        .merge(protected)
        .layer(DefaultBodyLimit::max(max_body))
        .with_state(state)
}

async fn auth_and_rate_limit_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let auth_header = match req.headers().get(AUTHORIZATION) {
        Some(value) => match value.to_str() {
            Ok(text) => Some(text.to_owned()),
            Err(_) => {
                return unauthorized_response(
                    "Authorization header contains invalid UTF-8/ASCII bytes",
                );
            }
        },
        None => None,
    };

    let auth_provider = Arc::clone(&state.auth);
    let provider_name = auth_provider.provider_name();
    let tenant = match tokio::task::spawn_blocking(move || {
        auth_provider.authenticate(auth_header.as_deref())
    })
    .await
    {
        Ok(Ok(ctx)) => ctx,
        Ok(Err(err)) => {
            // Details (IdP URLs, upstream errors) stay in the server log, never in the response.
            eprintln!("systemcircuit: authentication failed ({provider_name}): {err}");
            return unauthorized_response(UNAUTHORIZED_MESSAGE);
        }
        Err(err) => {
            eprintln!("systemcircuit: authentication task failed ({provider_name}): {err}");
            return unauthorized_response(UNAUTHORIZED_MESSAGE);
        }
    };

    if validate_safe_id(&tenant.tenant_id).is_err() {
        eprintln!("systemcircuit: authenticated principal has an invalid tenant_id");
        return unauthorized_response(UNAUTHORIZED_MESSAGE);
    }

    // `local` is the store-root tenant used by unauthenticated (`--auth none`) mode; an
    // authenticated principal must never alias it.
    if tenant.tenant_id == LOCAL_TENANT_ID && provider_name != LoopbackNoAuth.provider_name() {
        eprintln!(
            "systemcircuit: rejected authenticated principal using reserved tenant_id '{LOCAL_TENANT_ID}'"
        );
        return unauthorized_response(UNAUTHORIZED_MESSAGE);
    }

    if state.require_scopes {
        let needed = if matches!(*req.method(), Method::GET | Method::HEAD) {
            SCOPE_RUNS_READ
        } else {
            SCOPE_RUNS_WRITE
        };
        let granted = tenant
            .scopes
            .iter()
            .any(|scope| scope == needed || scope == SCOPE_RUNS_ALL || scope == "*");
        if !granted {
            return ApiError {
                status: StatusCode::FORBIDDEN,
                code: "INSUFFICIENT_SCOPE",
                message: format!("this operation requires the '{needed}' scope"),
            }
            .into_response();
        }
    }

    if let Some(ref limiter) = state.rate_limiter {
        if let Err(err) = limiter.check_and_consume(&tenant.tenant_id, current_unix_secs()) {
            return match err {
                ContractError::LimitExceeded(msg) => rate_limited_response(&msg),
                other => ApiError::from_contract(other).into_response(),
            };
        }
    }

    req.extensions_mut().insert(tenant);
    next.run(req).await
}

/// Generic body returned for every authentication failure.
const UNAUTHORIZED_MESSAGE: &str = "missing or invalid credentials";

/// Tenant identifier used by unauthenticated (`--auth none`) mode; reserved otherwise.
const LOCAL_TENANT_ID: &str = "local";

/// Scope required for read-only (`GET`/`HEAD`) routes when scope enforcement is enabled.
pub const SCOPE_RUNS_READ: &str = "runs:read";

/// Scope required for mutating (`POST`) routes when scope enforcement is enabled.
pub const SCOPE_RUNS_WRITE: &str = "runs:write";

/// Scope granting both [`SCOPE_RUNS_READ`] and [`SCOPE_RUNS_WRITE`].
pub const SCOPE_RUNS_ALL: &str = "runs:*";

fn unauthorized_response(message: &str) -> Response {
    let body = ApiErrorBody {
        error: message.to_owned(),
        code: "UNAUTHORIZED".to_owned(),
    };
    let mut response = (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    response
        .headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn rate_limited_response(message: &str) -> Response {
    let body = ApiErrorBody {
        error: message.to_owned(),
        code: "RATE_LIMITED".to_owned(),
    };
    let mut response = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn extract_idempotency_key(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let key = extract_optional_header(headers, HEADER_IDEMPOTENCY_KEY)?;
    if let Some(ref value) = key {
        if value.len() > MAX_IDEMPOTENCY_KEY_BYTES {
            return Err(ApiError::bad_request(
                "INVALID_IDEMPOTENCY_KEY",
                format!("Idempotency-Key must be at most {MAX_IDEMPOTENCY_KEY_BYTES} bytes"),
            ));
        }
    }
    Ok(key)
}

fn tenant_store(
    base_store: &LocalRunStore,
    tenant_id: &str,
) -> Result<LocalRunStore, ContractError> {
    if tenant_id == "local" {
        return Ok(base_store.clone());
    }
    validate_safe_id(tenant_id)?;
    LocalRunStore::create_or_open(base_store.root().join("tenants").join(tenant_id))
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

async fn handle_health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        schema_version: SCHEMA_VERSION_V1.to_owned(),
    })
}

async fn handle_list_runs(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
) -> Result<Json<ListRunsResponse>, ApiError> {
    let store = state.store.clone();
    let tenant_id = tenant.tenant_id;
    let runs = tokio::task::spawn_blocking(move || store.list_runs(&tenant_id))
        .await
        .map_err(|err| ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}")))?
        .map_err(ApiError::from_contract)?;
    Ok(Json(ListRunsResponse { runs }))
}

async fn handle_get_manifest(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<RunManifest>, ApiError> {
    let store = state.store.clone();
    let tenant_id = tenant.tenant_id;
    let manifest =
        tokio::task::spawn_blocking(move || store.read_manifest_checked(&tenant_id, &run_id))
            .await
            .map_err(|err| {
                ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}"))
            })??;
    Ok(Json(manifest))
}

async fn handle_get_graph_detail(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    AxumPath((run_id, trace_id)): AxumPath<(String, String)>,
) -> Result<Json<GraphDetailResponse>, ApiError> {
    validate_safe_id(&run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;
    validate_safe_id(&trace_id)
        .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;

    let store = state.store.clone();
    let tenant_id = tenant.tenant_id;
    let detail = tokio::task::spawn_blocking(move || -> Result<GraphDetailResponse, ApiError> {
        let manifest = store.read_manifest_checked(&tenant_id, &run_id)?;
        let graph_key = format!("graphs/{trace_id}.json");
        if !manifest.artifacts.contains_key(&graph_key) {
            return Err(ApiError::not_found(
                "TRACE_NOT_FOUND",
                format!("trace '{trace_id}' not found in run '{run_id}'"),
            ));
        }

        let graph: GraphSnapshot = store
            .read_json_artifact(&tenant_id, &run_id, &graph_key)
            .map_err(ApiError::from_contract)?;

        let path_key = format!("analysis/{trace_id}.path.json");
        let path_result: PathResult = if manifest.artifacts.contains_key(&path_key) {
            store
                .read_json_artifact(&tenant_id, &run_id, &path_key)
                .map_err(ApiError::from_contract)?
        } else {
            critical_path(&graph, None).map_err(ApiError::from_contract)?
        };

        let attr_key = format!("analysis/{trace_id}.attribution.json");
        let attribution: AttributionReport = if manifest.artifacts.contains_key(&attr_key) {
            store
                .read_json_artifact(&tenant_id, &run_id, &attr_key)
                .map_err(ApiError::from_contract)?
        } else {
            attribute_trace(&graph, &path_result).map_err(ApiError::from_contract)?
        };

        Ok(GraphDetailResponse {
            graph,
            critical_path: path_result,
            attribution,
        })
    })
    .await
    .map_err(|err| ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}")))??;

    Ok(Json(detail))
}

async fn handle_post_comparison(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Json(payload): Json<ComparisonApiRequest>,
) -> Result<Json<ComparisonReport>, ApiError> {
    let store = state.store.clone();
    let publisher = Arc::clone(&state.publisher);
    let seq = state.jobs.next_sequence();
    let tenant_id = tenant.tenant_id;
    let baseline_run_id = payload.baseline_run_id.clone();
    let candidate_run_id = payload.candidate_run_id.clone();

    let report = tokio::task::spawn_blocking(move || -> Result<ComparisonReport, ApiError> {
        let baseline_snapshots =
            load_run_snapshots_checked(&store, &tenant_id, &payload.baseline_run_id)?;
        let candidate_snapshots =
            load_run_snapshots_checked(&store, &tenant_id, &payload.candidate_run_id)?;

        let report = compare_runs(&baseline_snapshots, &candidate_snapshots, &payload.mapping)
            .map_err(ApiError::from_contract)?;

        let event = build_lifecycle_event(
            format!("evt-comparison-{seq:06}"),
            EVENT_TYPE_COMPARISON_COMPLETED,
            &tenant_id,
            Some(&candidate_run_id),
            Some(format!("comparisons/{baseline_run_id}..{candidate_run_id}")),
            serde_json::json!({
                "report_id": report.report_id,
                "baseline_run_id": baseline_run_id,
                "candidate_run_id": candidate_run_id,
                "tenant_id": tenant_id,
                "operation_count": report.operation_comparisons.len(),
                "warning_count": report.warnings.len(),
            }),
        );
        let _ = publisher.publish(&event);

        Ok(report)
    })
    .await
    .map_err(|err| ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}")))??;
    Ok(Json(report))
}

async fn handle_post_simulation(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Json(payload): Json<SimulationApiRequest>,
) -> Result<Json<SimulationResult>, ApiError> {
    validate_safe_id(&payload.run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;
    validate_safe_id(&payload.trace_id)
        .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;

    let store = state.store.clone();
    let publisher = Arc::clone(&state.publisher);
    let seq = state.jobs.next_sequence();
    let tenant_id = tenant.tenant_id;
    let run_id = payload.run_id.clone();
    let trace_id = payload.trace_id.clone();

    let result = tokio::task::spawn_blocking(move || -> Result<SimulationResult, ApiError> {
        let manifest = store.read_manifest_checked(&tenant_id, &payload.run_id)?;
        let graph_key = format!("graphs/{}.json", payload.trace_id);
        if !manifest.artifacts.contains_key(&graph_key) {
            return Err(ApiError::not_found(
                "TRACE_NOT_FOUND",
                format!(
                    "trace '{}' not found in run '{}'",
                    payload.trace_id, payload.run_id
                ),
            ));
        }

        let graph: GraphSnapshot = store
            .read_json_artifact(&tenant_id, &payload.run_id, &graph_key)
            .map_err(ApiError::from_contract)?;

        let result = simulate(&graph, &payload.request).map_err(ApiError::from_contract)?;

        let event = build_lifecycle_event(
            format!("evt-simulation-{seq:06}"),
            EVENT_TYPE_SIMULATION_COMPLETED,
            &tenant_id,
            Some(&run_id),
            Some(format!("runs/{run_id}/graphs/{trace_id}")),
            serde_json::json!({
                "run_id": run_id,
                "trace_id": trace_id,
                "tenant_id": tenant_id,
                "baseline_critical_path_ns": result.baseline_critical_path_ns,
                "simulated_critical_path_ns": result.simulated_critical_path_ns,
                "predicted_savings_ns": result.predicted_savings_ns,
            }),
        );
        let _ = publisher.publish(&event);

        Ok(result)
    })
    .await
    .map_err(|err| ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}")))??;
    Ok(Json(result))
}

async fn handle_post_import(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    Query(query): Query<ImportQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<ImportAcceptedResponse>), ApiError> {
    enforce_payload_limit(&body, state.ingest_policy.limits.max_payload_bytes)?;

    let format = normalize_requested_format(query.format.as_deref())?;

    let idempotency_key = extract_idempotency_key(&headers)?;
    if let Some(ref key) = idempotency_key {
        if let Some(existing) = state.jobs.lookup_idempotent(&tenant.tenant_id, key) {
            return Ok((
                StatusCode::ACCEPTED,
                Json(ImportAcceptedResponse {
                    job_id: existing.job_id,
                    run_id: existing.run_id,
                    status: existing.status,
                }),
            ));
        }
    }

    let store = state.store.clone();
    let seq = state.jobs.next_sequence();
    let run_id = resolve_or_generate_run_id(&headers, &body, "import", seq)?;
    let job_id = format!("job-{seq:06}");

    let job = ImportJob {
        job_id: job_id.clone(),
        run_id: run_id.clone(),
        status: ImportJobStatus::Queued,
        trace_ids: Vec::new(),
        error: None,
    };
    if let Some(existing) =
        state
            .jobs
            .insert_queued_or_existing(&tenant.tenant_id, job.clone(), idempotency_key)
    {
        return Ok((
            StatusCode::ACCEPTED,
            Json(ImportAcceptedResponse {
                job_id: existing.job_id,
                run_id: existing.run_id,
                status: existing.status,
            }),
        ));
    }
    persist_job_async(store.clone(), tenant.tenant_id.clone(), job).await;

    spawn_import_job(
        &state,
        store,
        tenant.tenant_id,
        job_id.clone(),
        run_id.clone(),
        format,
        body.to_vec(),
    );

    Ok((
        StatusCode::ACCEPTED,
        Json(ImportAcceptedResponse {
            job_id,
            run_id,
            status: ImportJobStatus::Queued,
        }),
    ))
}

async fn handle_post_cloudevents(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    headers: HeaderMap,
    Json(event): Json<CloudEventV1>,
) -> Result<(StatusCode, Json<CloudEventAcceptedResponse>), ApiError> {
    event.validate().map_err(ApiError::from_contract)?;
    // Data is always stored in the authenticated tenant; an event that names a different tenant
    // is rejected rather than silently re-homed (the ingest worker applies the same rule).
    if let Some(ref named) = event.systemcircuittenantid {
        if named != &tenant.tenant_id {
            return Err(ApiError {
                status: StatusCode::FORBIDDEN,
                code: "TENANT_MISMATCH",
                message: format!(
                    "event names tenant '{named}' but the caller is authenticated as tenant '{}'",
                    tenant.tenant_id
                ),
            });
        }
    }
    if is_lifecycle_event_type(&event.event_type) {
        // Ingesting SystemCircuit's own lifecycle notifications would create a feedback loop
        // (e.g. an Event Grid subscription routing `run.imported` back to this endpoint).
        return Err(ApiError::bad_request(
            "LIFECYCLE_EVENT_NOT_INGESTIBLE",
            format!(
                "CloudEvent type '{}' is a SystemCircuit lifecycle notification and cannot be ingested; send telemetry as '{EVENT_TYPE_TRACE_INGEST}' (or any non-SystemCircuit type)",
                event.event_type
            ),
        ));
    }

    let format = normalize_requested_format(event.systemcircuitformat.as_deref())?;
    let payload_bytes = event
        .extract_payload_bytes()
        .map_err(ApiError::from_contract)?;
    enforce_payload_limit(&payload_bytes, state.ingest_policy.limits.max_payload_bytes)?;

    let idempotency_key = extract_idempotency_key(&headers)?;
    if let Some(ref key) = idempotency_key {
        if let Some(existing) = state.jobs.lookup_idempotent(&tenant.tenant_id, key) {
            return Ok((
                StatusCode::ACCEPTED,
                Json(CloudEventAcceptedResponse {
                    event_id: event.id,
                    job_id: existing.job_id,
                    run_id: existing.run_id,
                    status: existing.status,
                }),
            ));
        }
    }

    let store = state.store.clone();
    let seq = state.jobs.next_sequence();
    let run_id = match event.systemcircuitrunid {
        Some(ref explicit_run_id) => explicit_run_id.clone(),
        None => resolve_or_generate_run_id(&headers, &payload_bytes, "ce", seq)?,
    };
    let job_id = format!("job-{seq:06}");

    let job = ImportJob {
        job_id: job_id.clone(),
        run_id: run_id.clone(),
        status: ImportJobStatus::Queued,
        trace_ids: Vec::new(),
        error: None,
    };
    if let Some(existing) =
        state
            .jobs
            .insert_queued_or_existing(&tenant.tenant_id, job.clone(), idempotency_key)
    {
        return Ok((
            StatusCode::ACCEPTED,
            Json(CloudEventAcceptedResponse {
                event_id: event.id,
                job_id: existing.job_id,
                run_id: existing.run_id,
                status: existing.status,
            }),
        ));
    }
    persist_job_async(store.clone(), tenant.tenant_id.clone(), job).await;

    spawn_import_job(
        &state,
        store,
        tenant.tenant_id,
        job_id.clone(),
        run_id.clone(),
        format,
        payload_bytes,
    );

    Ok((
        StatusCode::ACCEPTED,
        Json(CloudEventAcceptedResponse {
            event_id: event.id,
            job_id,
            run_id,
            status: ImportJobStatus::Queued,
        }),
    ))
}

async fn handle_get_plugins(Extension(_tenant): Extension<TenantContext>) -> Json<PluginsResponse> {
    Json(registered_plugins())
}

fn normalize_requested_format(raw: Option<&str>) -> Result<String, ApiError> {
    let trimmed = raw.map_or("auto", str::trim);
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok("auto".to_owned());
    }
    let registry = AdapterRegistry::default_builtin();
    if registry.get(trimmed).is_none() {
        return Err(ApiError::bad_request(
            "UNSUPPORTED_FORMAT",
            format!(
                "unsupported telemetry format '{trimmed}'; supported formats: auto, {}",
                registry.list_formats().join(", ")
            ),
        ));
    }
    Ok(trimmed.to_owned())
}

async fn persist_job_async(store: ServerRunStore, tenant_id: String, job: ImportJob) {
    let _ = tokio::task::spawn_blocking(move || store.persist_job(&tenant_id, &job)).await;
}

fn persist_and_publish_import_outcome(
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
    tenant_id: &str,
    job_id: &str,
    run_id: &str,
    outcome: &Result<Vec<String>, ContractError>,
) {
    match outcome {
        Ok(trace_ids) => {
            let completed = ImportJob {
                job_id: job_id.to_owned(),
                run_id: run_id.to_owned(),
                status: ImportJobStatus::Succeeded,
                trace_ids: trace_ids.clone(),
                error: None,
            };
            let _ = store.persist_job(tenant_id, &completed);
            let event = build_lifecycle_event(
                format!("evt-import-{job_id}"),
                EVENT_TYPE_RUN_IMPORTED,
                tenant_id,
                Some(run_id),
                Some(format!("runs/{run_id}")),
                serde_json::json!({
                    "job_id": job_id,
                    "run_id": run_id,
                    "tenant_id": tenant_id,
                    "trace_ids": trace_ids,
                }),
            );
            let _ = publisher.publish(&event);
        }
        Err(err) => {
            persist_and_publish_import_failure(
                store,
                publisher,
                tenant_id,
                job_id,
                run_id,
                &err.to_string(),
            );
        }
    }
}

fn persist_and_publish_import_failure(
    store: &ServerRunStore,
    publisher: &Arc<dyn EventPublisher>,
    tenant_id: &str,
    job_id: &str,
    run_id: &str,
    err_msg: &str,
) {
    let failed = ImportJob {
        job_id: job_id.to_owned(),
        run_id: run_id.to_owned(),
        status: ImportJobStatus::Failed,
        trace_ids: Vec::new(),
        error: Some(err_msg.to_owned()),
    };
    let _ = store.persist_job(tenant_id, &failed);
    let event = build_lifecycle_event(
        format!("evt-import-failed-{job_id}"),
        EVENT_TYPE_IMPORT_FAILED,
        tenant_id,
        Some(run_id),
        Some(format!("jobs/{job_id}")),
        serde_json::json!({
            "job_id": job_id,
            "run_id": run_id,
            "tenant_id": tenant_id,
            "error": err_msg,
        }),
    );
    let _ = publisher.publish(&event);
}

fn spawn_import_job(
    state: &AppState,
    store: ServerRunStore,
    tenant_id: String,
    job_id: String,
    run_id: String,
    format: String,
    payload_bytes: Vec<u8>,
) {
    let jobs = state.jobs.clone();
    let policy = state.ingest_policy.clone();
    let publisher = Arc::clone(&state.publisher);

    tokio::spawn(async move {
        let store_for_task = store.clone();
        let tenant_for_task = tenant_id.clone();
        let run_id_for_task = run_id.clone();
        let job_id_for_task = job_id.clone();
        let publisher_for_task = Arc::clone(&publisher);

        let result = tokio::task::spawn_blocking(move || {
            let outcome = ingest_and_store_with_format(
                &store_for_task,
                &tenant_for_task,
                &policy,
                &payload_bytes,
                &format,
                &run_id_for_task,
            );
            persist_and_publish_import_outcome(
                &store_for_task,
                &publisher_for_task,
                &tenant_for_task,
                &job_id_for_task,
                &run_id_for_task,
                &outcome,
            );
            outcome
        })
        .await;

        match result {
            Ok(Ok(trace_ids)) => jobs.mark_succeeded(&tenant_id, &job_id, trace_ids),
            Ok(Err(err)) => jobs.mark_failed(&tenant_id, &job_id, err.to_string()),
            Err(join_err) => {
                let err_msg = format!("import task failed: {join_err}");
                let tenant_clone = tenant_id.clone();
                let job_id_clone = job_id.clone();
                let run_id_clone = run_id.clone();
                let err_clone = err_msg.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    persist_and_publish_import_failure(
                        &store,
                        &publisher,
                        &tenant_clone,
                        &job_id_clone,
                        &run_id_clone,
                        &err_clone,
                    );
                })
                .await;
                jobs.mark_failed(&tenant_id, &job_id, err_msg);
            }
        }
    });
}

async fn handle_get_job(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<Json<ImportJob>, ApiError> {
    validate_safe_id(&job_id)
        .map_err(|err| ApiError::bad_request("INVALID_JOB_ID", err.to_string()))?;

    if let Some(job) = state.jobs.get(&tenant.tenant_id, &job_id) {
        return Ok(Json(job));
    }

    let store = state.store.clone();
    let tenant_id = tenant.tenant_id;
    let job_id_for_task = job_id.clone();
    let persisted =
        tokio::task::spawn_blocking(move || store.load_job(&tenant_id, &job_id_for_task))
            .await
            .map_err(|err| {
                ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}"))
            })?
            .map_err(ApiError::from_contract)?;

    let job = persisted
        .ok_or_else(|| ApiError::not_found("JOB_NOT_FOUND", format!("job '{job_id}' not found")))?;

    Ok(Json(job))
}

async fn handle_get_evidence(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<EvidenceResponse>, ApiError> {
    validate_safe_id(&run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;

    let store = state.store.clone();
    let tenant_id = tenant.tenant_id;
    let run_id_for_task = run_id.clone();
    let manifest = tokio::task::spawn_blocking(move || {
        store.verify_and_read_manifest(&tenant_id, &run_id_for_task)
    })
    .await
    .map_err(|err| ApiError::internal("TASK_JOIN_ERROR", format!("store task failed: {err}")))??;

    Ok(Json(EvidenceResponse {
        run_id,
        integrity_verified: true,
        manifest,
    }))
}

async fn handle_post_experiment_plan(
    State(state): State<AppState>,
    Extension(_tenant): Extension<TenantContext>,
    Query(query): Query<ExperimentQuery>,
    Json(manifest): Json<ExperimentManifest>,
) -> Result<Json<ExperimentPlanResponse>, ApiError> {
    let manifest_bytes = canonical_json_bytes(&manifest).map_err(ApiError::from_contract)?;
    let manifest_hash = sha256_hex(&manifest_bytes);
    let checked_at_utc = query.now_utc.unwrap_or_else(current_utc_rfc3339);

    let (authorized, denial_reason) =
        match authorize_manifest(&manifest, &state.environment_policy, &checked_at_utc) {
            Ok(()) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };

    Ok(Json(ExperimentPlanResponse {
        experiment_id: manifest.experiment_id,
        manifest_hash,
        authorized,
        denial_reason,
        environment: manifest.environment,
    }))
}

async fn handle_post_experiment_execute(
    State(state): State<AppState>,
    Extension(_tenant): Extension<TenantContext>,
    AxumPath(experiment_id): AxumPath<String>,
    Query(query): Query<ExperimentQuery>,
    Json(manifest): Json<ExperimentManifest>,
) -> Result<Json<ExperimentExecuteResponse>, ApiError> {
    validate_safe_id(&experiment_id)
        .map_err(|err| ApiError::bad_request("INVALID_EXPERIMENT_ID", err.to_string()))?;

    if manifest.experiment_id != experiment_id {
        return Err(ApiError::bad_request(
            "EXPERIMENT_ID_MISMATCH",
            format!(
                "path experiment_id '{experiment_id}' does not match manifest.experiment_id '{}'",
                manifest.experiment_id
            ),
        ));
    }

    let checked_at_utc = query.now_utc.unwrap_or_else(current_utc_rfc3339);
    authorize_manifest(&manifest, &state.environment_policy, &checked_at_utc)
        .map_err(ApiError::from_contract)?;

    let manifest_bytes = canonical_json_bytes(&manifest).map_err(ApiError::from_contract)?;
    let manifest_hash = sha256_hex(&manifest_bytes);

    Ok(Json(ExperimentExecuteResponse {
        experiment_id: manifest.experiment_id,
        status: "authorized_dry_run".to_owned(),
        manifest_hash,
        evidence_class: EvidenceClass::Experimental,
    }))
}

async fn handle_post_otlp_traces(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantContext>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    enforce_payload_limit(&body, state.ingest_policy.limits.max_payload_bytes)?;

    let store = state.store.clone();
    let seq = state.jobs.next_sequence();
    let run_id = resolve_or_generate_run_id(&headers, &body, "otlp", seq)?;
    let content_type = extract_optional_header(&headers, CONTENT_TYPE.as_str())?;

    let policy = state.ingest_policy.clone();
    let publisher = Arc::clone(&state.publisher);
    let run_id_for_task = run_id.clone();
    let tenant_id = tenant.tenant_id;

    let ingest_res = tokio::task::spawn_blocking(move || {
        let trace_ids = ingest_and_store(
            &store,
            &tenant_id,
            &policy,
            &body,
            content_type.as_deref(),
            &run_id_for_task,
        )?;
        let event = build_lifecycle_event(
            format!("evt-otlp-{seq:06}"),
            EVENT_TYPE_RUN_IMPORTED,
            &tenant_id,
            Some(&run_id_for_task),
            Some(format!("runs/{run_id_for_task}")),
            serde_json::json!({
                "run_id": run_id_for_task,
                "tenant_id": tenant_id,
                "trace_ids": trace_ids,
            }),
        );
        let _ = publisher.publish(&event);
        Ok::<Vec<String>, ContractError>(trace_ids)
    })
    .await
    .map_err(|err| {
        ApiError::internal("TASK_JOIN_ERROR", format!("OTLP ingest task failed: {err}"))
    })?;

    ingest_res.map_err(ApiError::from_contract)?;

    let header_value = HeaderValue::from_str(&run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;

    let mut response = (StatusCode::OK, Json(OtlpTraceResponse::default())).into_response();
    response
        .headers_mut()
        .insert(HeaderName::from_static(HEADER_RUN_ID), header_value);
    Ok(response)
}

fn enforce_payload_limit(body: &[u8], max_payload_bytes: usize) -> Result<(), ApiError> {
    if body.len() > max_payload_bytes {
        return Err(ApiError::from_contract(ContractError::LimitExceeded(
            format!(
                "payload size {} bytes exceeds max_payload_bytes ({max_payload_bytes})",
                body.len()
            ),
        )));
    }
    Ok(())
}

fn extract_optional_header(headers: &HeaderMap, name: &str) -> Result<Option<String>, ApiError> {
    let Some(value) = headers.get(name) else {
        return Ok(None);
    };
    let text = value.to_str().map_err(|err| {
        ApiError::bad_request(
            "INVALID_HEADER",
            format!("header '{name}' is not valid UTF-8/ASCII: {err}"),
        )
    })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

fn resolve_or_generate_run_id(
    headers: &HeaderMap,
    body: &[u8],
    prefix: &str,
    seq: u64,
) -> Result<String, ApiError> {
    if let Some(run_id) = extract_optional_header(headers, HEADER_RUN_ID)? {
        validate_safe_id(&run_id)
            .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;
        return Ok(run_id);
    }
    let digest = sha256_hex(body);
    Ok(format!("{prefix}-{seq:06}-{}", &digest[..12]))
}

fn ingest_and_store(
    store: &ServerRunStore,
    tenant_id: &str,
    base_policy: &IngestPolicy,
    raw_bytes: &[u8],
    content_type: Option<&str>,
    run_id: &str,
) -> Result<Vec<String>, ContractError> {
    validate_safe_id(run_id)?;

    let mut policy = base_policy.clone();
    run_id.clone_into(&mut policy.run_id);

    let normalized = normalize_auto(raw_bytes, content_type, &policy)?;
    persist_normalized_run(store, tenant_id, &normalized, run_id)
}

fn ingest_and_store_with_format(
    store: &ServerRunStore,
    tenant_id: &str,
    base_policy: &IngestPolicy,
    raw_bytes: &[u8],
    format: &str,
    run_id: &str,
) -> Result<Vec<String>, ContractError> {
    validate_safe_id(run_id)?;

    let mut policy = base_policy.clone();
    run_id.clone_into(&mut policy.run_id);

    let registry = AdapterRegistry::default_builtin();
    let normalized = registry.normalize_with_format(format, raw_bytes, &policy)?;
    persist_normalized_run(store, tenant_id, &normalized, run_id)
}

#[cfg_attr(
    not(any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    )),
    allow(dead_code)
)]
/// Outcome of a worker ingest attempt, classified for broker acknowledgement.
#[derive(Debug)]
pub(crate) enum WorkerIngestOutcome {
    /// The run was imported; contains its trace IDs.
    Imported(Vec<String>),
    /// A run with this ID already exists (redelivery of an already-imported message).
    Duplicate,
    /// The payload can never be imported (malformed, over limits, no traces). Acknowledge it.
    Permanent(ContractError),
    /// A storage failure that may succeed later. Do not acknowledge; let the broker redeliver.
    Transient(ContractError),
}

#[cfg_attr(
    not(any(
        feature = "nats",
        feature = "kafka",
        feature = "eventhubs",
        feature = "sqs",
        feature = "pubsub"
    )),
    allow(dead_code)
)]
/// Worker variant of [`ingest_and_store_with_format`] that separates payload errors (permanent)
/// from storage errors (transient), treats an existing run as a duplicate delivery, and removes
/// partially written runs before reporting a transient failure so the retry starts clean.
pub(crate) fn worker_ingest(
    store: &ServerRunStore,
    tenant_id: &str,
    base_policy: &IngestPolicy,
    raw_bytes: &[u8],
    format: &str,
    run_id: &str,
) -> WorkerIngestOutcome {
    if let Err(err) = validate_safe_id(run_id).and_then(|()| validate_safe_id(tenant_id)) {
        return WorkerIngestOutcome::Permanent(err);
    }

    let mut policy = base_policy.clone();
    run_id.clone_into(&mut policy.run_id);

    let registry = AdapterRegistry::default_builtin();
    let normalized = match registry.normalize_with_format(format, raw_bytes, &policy) {
        Ok(normalized) => normalized,
        Err(err) => return WorkerIngestOutcome::Permanent(err),
    };
    let analyzed = match analyze_normalized_run(&normalized) {
        Ok(analyzed) => analyzed,
        Err(err) => return WorkerIngestOutcome::Permanent(err),
    };

    match store.run_exists(tenant_id, run_id) {
        Ok(true) => return WorkerIngestOutcome::Duplicate,
        Ok(false) => {}
        Err(err) => return WorkerIngestOutcome::Transient(err),
    }

    match write_analyzed_run(store, tenant_id, &normalized, &analyzed, run_id) {
        Ok(trace_ids) => WorkerIngestOutcome::Imported(trace_ids),
        Err(err) => {
            // A concurrent worker may have imported the same message between our existence
            // check and `init_run`.
            if matches!(store.run_exists(tenant_id, run_id), Ok(true))
                && err.to_string().contains("already exists")
            {
                return WorkerIngestOutcome::Duplicate;
            }
            if let Err(cleanup_err) = store.delete_run(tenant_id, run_id) {
                eprintln!(
                    "systemcircuit worker: failed to clean up partial run '{run_id}' for tenant '{tenant_id}': {cleanup_err}"
                );
            }
            WorkerIngestOutcome::Transient(err)
        }
    }
}

fn persist_normalized_run(
    store: &ServerRunStore,
    tenant_id: &str,
    normalized: &systemcircuit_ingest::NormalizedRun,
    run_id: &str,
) -> Result<Vec<String>, ContractError> {
    let analyzed = analyze_normalized_run(normalized)?;
    write_analyzed_run(store, tenant_id, normalized, &analyzed, run_id)
}

type AnalyzedTrace = (GraphSnapshot, PathResult, AttributionReport);

/// Pure (storage-free) graph construction and analysis; any error here is a property of the
/// payload itself and will never succeed on retry.
fn analyze_normalized_run(
    normalized: &systemcircuit_ingest::NormalizedRun,
) -> Result<Vec<AnalyzedTrace>, ContractError> {
    let graph_policy = GraphPolicy::from_run(normalized);
    let built = build_run_graphs(normalized, &graph_policy)?;

    let mut snapshots: Vec<GraphSnapshot> = built.into_iter().map(|g| g.snapshot).collect();
    if snapshots.is_empty() {
        return Err(ContractError::Validation(
            "telemetry payload produced zero traces".to_owned(),
        ));
    }
    snapshots.sort_by(|a, b| a.trace_id.cmp(&b.trace_id));

    let mut analyzed: Vec<AnalyzedTrace> = Vec::with_capacity(snapshots.len());

    for snapshot in snapshots {
        validate_safe_id(&snapshot.trace_id)?;
        let path_result = critical_path(&snapshot, None)?;
        let attribution = attribute_trace(&snapshot, &path_result)?;
        analyzed.push((snapshot, path_result, attribution));
    }
    Ok(analyzed)
}

/// Persists an analyzed run. Errors here come from the storage backend.
fn write_analyzed_run(
    store: &ServerRunStore,
    tenant_id: &str,
    normalized: &systemcircuit_ingest::NormalizedRun,
    analyzed: &[AnalyzedTrace],
    run_id: &str,
) -> Result<Vec<String>, ContractError> {
    let trace_ids: Vec<String> = analyzed
        .iter()
        .map(|(snapshot, _, _)| snapshot.trace_id.clone())
        .collect();

    store.init_run(
        tenant_id,
        run_id,
        &normalized.source_revision,
        &normalized.workload_id,
    )?;
    // Store the normalized, redacted trace (allowlisted attributes only) rather than the raw
    // upload, so secrets in span attributes never reach the run store. `input_sha256` inside it
    // still identifies the exact bytes that were submitted.
    store.write_json_artifact(tenant_id, run_id, "traces/normalized.json", normalized)?;

    for (snapshot, path_result, attribution) in analyzed {
        let tid = &snapshot.trace_id;
        store.write_json_artifact(tenant_id, run_id, &format!("graphs/{tid}.json"), snapshot)?;
        store.write_json_artifact(
            tenant_id,
            run_id,
            &format!("analysis/{tid}.path.json"),
            path_result,
        )?;
        store.write_json_artifact(
            tenant_id,
            run_id,
            &format!("analysis/{tid}.attribution.json"),
            attribution,
        )?;
    }

    Ok(trace_ids)
}

fn load_run_snapshots_checked(
    store: &ServerRunStore,
    tenant_id: &str,
    run_id: &str,
) -> Result<Vec<GraphSnapshot>, ApiError> {
    let manifest = store.read_manifest_checked(tenant_id, run_id)?;
    let mut snapshots = Vec::new();
    for key in manifest.artifacts.keys() {
        if let Some(rest) = key.strip_prefix("graphs/") {
            if let Some(trace_id) = rest.strip_suffix(".json") {
                validate_safe_id(trace_id)
                    .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;
                let snapshot: GraphSnapshot = store
                    .read_json_artifact(tenant_id, run_id, key)
                    .map_err(ApiError::from_contract)?;
                snapshots.push(snapshot);
            }
        }
    }
    if snapshots.is_empty() {
        return Err(ApiError::not_found(
            "NO_GRAPHS_FOUND",
            format!("no graph artifacts found in run '{run_id}'"),
        ));
    }
    snapshots.sort_by(|a, b| a.trace_id.cmp(&b.trace_id));
    Ok(snapshots)
}

fn current_utc_rfc3339() -> String {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_unix_secs_rfc3339(unix_secs)
}

fn format_unix_secs_rfc3339(unix_secs: u64) -> String {
    let days = i64::try_from(unix_secs / 86_400).unwrap_or(0);
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}
