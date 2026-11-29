//! Localhost-only HTTP v1 read & simulation API server for SystemCircuit.
//!
//! Enforces strict loopback-only binding (`127.0.0.1` / `::1`) by default per `SECURITY.md`,
//! validates all run/trace identifiers against path traversal before touching the filesystem,
//! and serves deterministic, versioned JSON payloads with typed error envelopes.

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use systemcircuit_analysis::{
    attribute_trace, compare_runs, critical_path, AttributionReport, PathResult,
};
use systemcircuit_contracts::{
    ComparisonReport, ContractError, GraphSnapshot, OperationMapping, SimulationRequest,
    SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_simulation::simulate;
use systemcircuit_store::{validate_safe_id, LocalRunStore, RunManifest, MANIFEST_FILENAME};

/// Default port for the localhost-only HTTP v1 server.
pub const DEFAULT_PORT: u16 = 8090;

/// Default local run store root directory.
pub const DEFAULT_STORE_ROOT: &str = ".systemcircuit/runs";

/// Runtime configuration for the SystemCircuit HTTP v1 server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Socket address to bind the HTTP listener to. Defaults to `127.0.0.1:8090`.
    pub bind_addr: SocketAddr,
    /// Root directory of the [`LocalRunStore`].
    pub store_root: PathBuf,
    /// Explicit opt-in required to bind to a non-loopback address (defaults to `false`).
    pub allow_non_loopback: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
            store_root: PathBuf::from(DEFAULT_STORE_ROOT),
            allow_non_loopback: false,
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

/// Starts the HTTP v1 server after enforcing [`validate_bind_addr`] and opening `config.store_root`.
pub async fn serve(config: ServerConfig) -> Result<(), ContractError> {
    validate_bind_addr(&config)?;
    let store = LocalRunStore::create_or_open(&config.store_root)?;
    let router = build_router(store);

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

#[derive(Debug, Clone)]
struct AppState {
    store: Arc<LocalRunStore>,
}

/// Builds the HTTP v1 [`Router`] backed by `store`.
pub fn build_router(store: LocalRunStore) -> Router {
    let state = AppState {
        store: Arc::new(store),
    };

    Router::new()
        .route("/v1/health", get(handle_health))
        .route("/v1/runs", get(handle_list_runs))
        .route("/v1/runs/{run_id}/manifest", get(handle_get_manifest))
        .route(
            "/v1/runs/{run_id}/graphs/{trace_id}",
            get(handle_get_graph_detail),
        )
        .route("/v1/comparisons", post(handle_post_comparison))
        .route("/v1/simulations", post(handle_post_simulation))
        .with_state(state)
}

async fn handle_health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        schema_version: SCHEMA_VERSION_V1.to_owned(),
    })
}

async fn handle_list_runs(
    State(state): State<AppState>,
) -> Result<Json<ListRunsResponse>, ApiError> {
    let runs = state.store.list_runs().map_err(ApiError::from_contract)?;
    Ok(Json(ListRunsResponse { runs }))
}

async fn handle_get_manifest(
    State(state): State<AppState>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<RunManifest>, ApiError> {
    let manifest = load_manifest_checked(&state.store, &run_id)?;
    Ok(Json(manifest))
}

async fn handle_get_graph_detail(
    State(state): State<AppState>,
    AxumPath((run_id, trace_id)): AxumPath<(String, String)>,
) -> Result<Json<GraphDetailResponse>, ApiError> {
    validate_safe_id(&run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;
    validate_safe_id(&trace_id)
        .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;

    let manifest = load_manifest_checked(&state.store, &run_id)?;
    let graph_key = format!("graphs/{trace_id}.json");
    if !manifest.artifacts.contains_key(&graph_key) {
        return Err(ApiError::not_found(
            "TRACE_NOT_FOUND",
            format!("trace '{trace_id}' not found in run '{run_id}'"),
        ));
    }

    let graph: GraphSnapshot = state
        .store
        .read_json_artifact(&run_id, &graph_key)
        .map_err(ApiError::from_contract)?;

    let path_key = format!("analysis/{trace_id}.path.json");
    let path_result: PathResult = if manifest.artifacts.contains_key(&path_key) {
        state
            .store
            .read_json_artifact(&run_id, &path_key)
            .map_err(ApiError::from_contract)?
    } else {
        critical_path(&graph, None).map_err(ApiError::from_contract)?
    };

    let attr_key = format!("analysis/{trace_id}.attribution.json");
    let attribution: AttributionReport = if manifest.artifacts.contains_key(&attr_key) {
        state
            .store
            .read_json_artifact(&run_id, &attr_key)
            .map_err(ApiError::from_contract)?
    } else {
        attribute_trace(&graph, &path_result).map_err(ApiError::from_contract)?
    };

    Ok(Json(GraphDetailResponse {
        graph,
        critical_path: path_result,
        attribution,
    }))
}

async fn handle_post_comparison(
    State(state): State<AppState>,
    Json(payload): Json<ComparisonApiRequest>,
) -> Result<Json<ComparisonReport>, ApiError> {
    let baseline_snapshots = load_run_snapshots_checked(&state.store, &payload.baseline_run_id)?;
    let candidate_snapshots = load_run_snapshots_checked(&state.store, &payload.candidate_run_id)?;

    let report = compare_runs(&baseline_snapshots, &candidate_snapshots, &payload.mapping)
        .map_err(ApiError::from_contract)?;
    Ok(Json(report))
}

async fn handle_post_simulation(
    State(state): State<AppState>,
    Json(payload): Json<SimulationApiRequest>,
) -> Result<Json<SimulationResult>, ApiError> {
    validate_safe_id(&payload.run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;
    validate_safe_id(&payload.trace_id)
        .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;

    let manifest = load_manifest_checked(&state.store, &payload.run_id)?;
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

    let graph: GraphSnapshot = state
        .store
        .read_json_artifact(&payload.run_id, &graph_key)
        .map_err(ApiError::from_contract)?;

    let result = simulate(&graph, &payload.request).map_err(ApiError::from_contract)?;
    Ok(Json(result))
}

fn load_manifest_checked(store: &LocalRunStore, run_id: &str) -> Result<RunManifest, ApiError> {
    validate_safe_id(run_id)
        .map_err(|err| ApiError::bad_request("INVALID_RUN_ID", err.to_string()))?;

    let manifest_path = store.root().join(run_id).join(MANIFEST_FILENAME);
    if !manifest_path.is_file() {
        return Err(ApiError::not_found(
            "RUN_NOT_FOUND",
            format!("run '{run_id}' not found"),
        ));
    }

    store.read_manifest(run_id).map_err(ApiError::from_contract)
}

fn load_run_snapshots_checked(
    store: &LocalRunStore,
    run_id: &str,
) -> Result<Vec<GraphSnapshot>, ApiError> {
    let manifest = load_manifest_checked(store, run_id)?;
    let mut snapshots = Vec::new();
    for key in manifest.artifacts.keys() {
        if let Some(rest) = key.strip_prefix("graphs/") {
            if let Some(trace_id) = rest.strip_suffix(".json") {
                validate_safe_id(trace_id)
                    .map_err(|err| ApiError::bad_request("INVALID_TRACE_ID", err.to_string()))?;
                let snapshot: GraphSnapshot = store
                    .read_json_artifact(run_id, key)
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
