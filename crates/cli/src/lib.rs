//! SystemCircuit CLI library (`sc`) for deterministic trace import, graph/critical-path
//! inspection, integrity-verified export, and self-contained XSS-safe local HTML exploration.

#![forbid(unsafe_code)]

pub mod explorer;

use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use systemcircuit_analysis::{
    attribute_trace, compare_runs, critical_path, parse_operation_mappings, AttributionReport,
    PathResult,
};
use systemcircuit_contracts::{
    canonical_json_bytes, checked_duration_ns, sha256_hex, ComparisonReport, ContractError,
    EvidenceClass, ExperimentManifest, GraphSnapshot, GraphWarning, NodeDurationOverride,
    SimulationRequest, SimulationResult, SCHEMA_VERSION_V1,
};
use systemcircuit_experiments::{authorize_manifest, EnvironmentPolicy};
use systemcircuit_graph::{build_run_graphs, GraphPolicy};
use systemcircuit_ingest::{
    AdapterRegistry, IngestPolicy, NormalizedRun, DEFAULT_MAX_PAYLOAD_BYTES,
};
use systemcircuit_server::{
    registered_plugins, run_worker, serve as serve_http, validate_server_config, AuthMode,
    OidcConfig, RateLimitConfig, ServerConfig, WorkerConfig, DEFAULT_OIDC_SCOPES_CLAIM,
    DEFAULT_OIDC_TENANT_CLAIM,
};
pub use systemcircuit_server::{PluginsResponse, WorkerSummary};
use systemcircuit_simulation::{prune_for_display, simulate, PrunedGraphView};
use systemcircuit_store::{validate_safe_id, LocalRunStore, RunManifest};

/// Default bind address for `sc serve` (loopback-only by default).
pub const DEFAULT_SERVE_BIND: &str = "127.0.0.1:8090";

/// Default local run store directory when `--store` is omitted.
pub const DEFAULT_STORE_DIR: &str = ".systemcircuit/runs";

/// SystemCircuit CLI argument parser (`sc`).
#[derive(Debug, Parser)]
#[command(name = "sc", version, about = "SystemCircuit causal observability CLI")]
pub struct Cli {
    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Commands,
}

/// Supported `sc` subcommands.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Print CLI and contract schema version metadata as deterministic JSON.
    Version,

    /// Import a telemetry trace bundle (OTLP, Datadog, Elastic, Grafana, New Relic, Kusto, Splunk,
    /// Chronicle) or pre-built GraphSnapshot into the local run store.
    Import {
        /// Path to the telemetry bundle or GraphSnapshot JSON file.
        bundle: PathBuf,
        /// Safe unique run identifier (`[A-Za-z0-9._-]`).
        #[arg(long)]
        run: String,
        /// Telemetry adapter format (`auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`,
        /// `kusto`, `splunk`, `chronicle`).
        #[arg(long, default_value = "auto")]
        format: String,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
        /// Optional source revision (e.g. Git commit SHA) override.
        #[arg(long)]
        source_revision: Option<String>,
        /// Optional workload identifier override.
        #[arg(long)]
        workload_id: Option<String>,
    },

    /// Print registered telemetry adapters, storage backends, and event brokers as deterministic JSON.
    Plugins,

    /// Print the stored GraphSnapshot, critical-path PathResult, and AttributionReport as JSON.
    Graph {
        /// Run identifier in the local run store.
        #[arg(long)]
        run: String,
        /// Optional trace identifier (defaults to the first trace in deterministic order).
        #[arg(long)]
        trace: Option<String>,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Verify SHA-256 run integrity and export the verified bundle to a destination directory.
    Export {
        /// Run identifier in the local run store.
        #[arg(long)]
        run: String,
        /// Destination directory for the verified run bundle.
        #[arg(long)]
        out: PathBuf,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Generate a standalone, zero-CDN, XSS-safe HTML+SVG local explorer for a stored trace.
    View {
        /// Run identifier in the local run store.
        #[arg(long)]
        run: String,
        /// Optional trace identifier (defaults to the first trace in deterministic order).
        #[arg(long)]
        trace: Option<String>,
        /// Output HTML file path.
        #[arg(long)]
        out: PathBuf,
        /// Optional path to a ComparisonReport JSON file to embed a side-by-side comparison panel.
        #[arg(long)]
        compare: Option<PathBuf>,
        /// Optional path to a SimulationResult JSON file to embed a what-if simulation panel.
        #[arg(long)]
        simulation: Option<PathBuf>,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Compare a baseline run against a candidate run using optional canonical operation mappings.
    Compare {
        /// Baseline run identifier in the local run store.
        #[arg(long)]
        baseline: String,
        /// Candidate run identifier in the local run store.
        #[arg(long)]
        candidate: String,
        /// Optional path to a JSON operation mapping file.
        #[arg(long)]
        mapping: Option<PathBuf>,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Run a bounded deterministic fixed-DAG counterfactual simulation on a stored trace.
    Simulate {
        /// Run identifier in the local run store.
        #[arg(long)]
        run: String,
        /// Optional trace identifier (defaults to the first trace in deterministic order).
        #[arg(long)]
        trace: Option<String>,
        /// Target node identifier to override.
        #[arg(long)]
        node: String,
        /// Hypothetical target duration in milliseconds.
        #[arg(long)]
        duration_ms: u64,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Compute a display-only pruned graph view collapsing low-impact non-critical nodes.
    Prune {
        /// Run identifier in the local run store.
        #[arg(long)]
        run: String,
        /// Optional trace identifier (defaults to the first trace in deterministic order).
        #[arg(long)]
        trace: Option<String>,
        /// Minimum exclusive-duration share in basis points (0..=10000) to retain a node.
        #[arg(long)]
        min_share_bps: u32,
        /// Local run store root directory.
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: PathBuf,
    },

    /// Plan or authorize (dry run) a policy-gated controlled experiment from a manifest JSON file.
    Experiment {
        /// Experiment action (`plan` or `run`).
        #[command(subcommand)]
        action: ExperimentCommands,
    },

    /// Start the localhost-only HTTP v1 API and live OTLP/HTTP receiver server.
    Serve {
        /// Socket address to bind the HTTP listener to (loopback-only by default).
        #[arg(long, default_value = DEFAULT_SERVE_BIND)]
        bind: String,
        /// Run store root directory path or storage URI (`file://`, `s3://`, `azblob://`, `gcs://`).
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: String,
        /// Explicit opt-in required to bind to a non-loopback address.
        #[arg(long, default_value_t = false)]
        allow_non_loopback: bool,
        /// Authentication mode (`none`, `bearer`, `oidc`). Defaults to `none`.
        #[arg(long, default_value = "none")]
        auth: String,
        /// Path to JSON file mapping SHA-256 API key hashes to tenant contexts (required for `--auth bearer`).
        #[arg(long)]
        api_keys_file: Option<PathBuf>,
        /// OIDC issuer URL (required for `--auth oidc`).
        #[arg(long)]
        oidc_issuer: Option<String>,
        /// Expected OIDC JWT audience (`aud`) claim (required for `--auth oidc`).
        #[arg(long)]
        oidc_audience: Option<String>,
        /// OIDC JWT claim name carrying the SystemCircuit tenant identifier.
        #[arg(long, default_value = DEFAULT_OIDC_TENANT_CLAIM)]
        oidc_tenant_claim: String,
        /// OIDC JWT claim name carrying authorization scopes.
        #[arg(long, default_value = DEFAULT_OIDC_SCOPES_CLAIM)]
        oidc_scopes_claim: String,
        /// Optional per-tenant steady-state rate limit in requests per second.
        #[arg(long)]
        rate_limit_rps: Option<u64>,
        /// Optional per-tenant token-bucket burst capacity (defaults to `--rate-limit-rps` if omitted).
        #[arg(long)]
        rate_limit_burst: Option<u64>,
        /// Explicit opt-in allowing non-loopback bind with `--auth none` (emits a loud warning).
        #[arg(long, default_value_t = false)]
        insecure_no_auth: bool,
        /// Require `runs:read` (GET) / `runs:write` (POST) scopes on API keys and OIDC tokens
        /// (`runs:*` or `*` grant both). Off by default.
        #[arg(long, default_value_t = false)]
        require_scopes: bool,
        /// Event broker URI for lifecycle CloudEvents (`memory://`, `nats://`, `kafka://`,
        /// `eventhubs://`, `eventgrid://`, `sqs://`, `pubsub://`). Defaults to `memory://`.
        #[arg(long, default_value = "memory://")]
        events: String,
    },

    /// Run the pull-based telemetry ingest worker consuming from an event broker into a run store.
    Worker {
        /// Source event broker URI (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `sqs://`, `pubsub://`).
        #[arg(long)]
        from: String,
        /// Destination run store directory path or storage URI (`file://`, `s3://`, `azblob://`, `gcs://`).
        #[arg(long, default_value = DEFAULT_STORE_DIR)]
        store: String,
        /// Target tenant identifier (`[A-Za-z0-9._-]+`).
        #[arg(long, default_value = "local")]
        tenant: String,
        /// Telemetry adapter format (`auto` or explicit adapter name).
        #[arg(long, default_value = "auto")]
        format: String,
        /// Where to publish lifecycle CloudEvents (`run.imported`, `import.failed`). Must be a
        /// different topic/queue/subject than `--from`. Defaults to `memory://` (not published).
        #[arg(long, default_value = "memory://")]
        events: String,
        /// Optional maximum number of messages to consume before exiting cleanly.
        #[arg(long)]
        max_messages: Option<usize>,
    },
}

/// Subcommands under `sc experiment`.
#[derive(Debug, Subcommand)]
pub enum ExperimentCommands {
    /// Parse an ExperimentManifest, validate policy, and emit a deterministic JSON plan without executing.
    Plan {
        /// Path to the ExperimentManifest JSON file.
        manifest: PathBuf,
        /// Optional UTC timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`) for expiration checking.
        #[arg(long)]
        now_utc: Option<String>,
    },

    /// Authorize a policy-gated ExperimentManifest for execution (dry run: checks policy, approval,
    /// and expiry, then exits; it does not run the experiment). Exits nonzero if denied.
    Run {
        /// Path to the ExperimentManifest JSON file.
        manifest: PathBuf,
        /// Optional UTC timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`) for expiration checking.
        #[arg(long)]
        now_utc: Option<String>,
    },
}

/// Version metadata emitted by `sc version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionOutput {
    /// CLI package version.
    pub cli_version: String,
    /// Contract schema version (currently `"1.0.0"`).
    pub schema_version: String,
}

/// Summary JSON emitted by `sc import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOutput {
    /// Contract schema version.
    pub schema_version: String,
    /// Run identifier stored in the run store.
    pub run_id: String,
    /// Effective source revision recorded in `manifest.json`.
    pub source_revision: String,
    /// Effective workload identifier recorded in `manifest.json`.
    pub workload_id: String,
    /// Deterministically sorted list of imported trace identifiers.
    pub trace_ids: Vec<String>,
    /// Map of relative artifact paths to SHA-256 digests recorded in `manifest.json`.
    pub manifest_artifacts: BTreeMap<String, String>,
    /// Aggregated non-fatal warnings across all imported traces (never hidden).
    pub warnings: Vec<GraphWarning>,
}

/// Composite JSON emitted by `sc graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphOutput {
    /// Contract schema version.
    pub schema_version: String,
    /// Run identifier.
    pub run_id: String,
    /// Selected trace identifier.
    pub trace_id: String,
    /// Stored execution graph snapshot.
    pub graph: GraphSnapshot,
    /// Deterministic critical-path and slack analysis result.
    pub critical_path: PathResult,
    /// Deterministic zero-double-counting operation attribution report.
    pub attribution: AttributionReport,
}

/// Summary JSON emitted by `sc view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewOutput {
    /// Contract schema version.
    pub schema_version: String,
    /// Run identifier.
    pub run_id: String,
    /// Selected trace identifier.
    pub trace_id: String,
    /// Output HTML file path.
    pub output_path: String,
    /// Number of UTF-8 bytes written to the output HTML file.
    pub bytes_written: usize,
    /// `true` if the rendered trace is lower-bound only (incomplete or clock skew suspected).
    pub is_lower_bound_only: bool,
    /// Number of warnings rendered in the explorer.
    pub warning_count: usize,
}

/// Deterministic JSON plan and authorization status emitted by `sc experiment plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperimentPlanOutput {
    /// Contract schema version.
    pub schema_version: String,
    /// Experiment identifier from the manifest.
    pub experiment_id: String,
    /// Lowercase SHA-256 hex digest of the canonical manifest JSON bytes.
    pub manifest_hash: String,
    /// Target service or binary under test.
    pub target: String,
    /// Bounded experiment action.
    pub action: String,
    /// Target execution environment.
    pub environment: String,
    /// Whether the manifest declares `approved: true`.
    pub approved: bool,
    /// Manifest UTC expiration timestamp.
    pub expires_at_utc: String,
    /// UTC timestamp used for expiration evaluation.
    pub checked_at_utc: String,
    /// Whether the manifest passed all policy authorization checks.
    pub authorized: bool,
    /// Denial reason when `authorized == false`.
    pub denial_reason: Option<String>,
    /// Effective environment policy evaluated against the manifest.
    pub policy: EnvironmentPolicy,
}

/// Deterministic JSON output emitted by `sc experiment run` after strict authorization succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperimentRunOutput {
    /// Contract schema version.
    pub schema_version: String,
    /// Experiment identifier from the manifest.
    pub experiment_id: String,
    /// Lowercase SHA-256 hex digest of the canonical manifest JSON bytes.
    pub manifest_hash: String,
    /// Target service or binary under test.
    pub target: String,
    /// Bounded experiment action.
    pub action: String,
    /// Target execution environment.
    pub environment: String,
    /// UTC timestamp used for expiration evaluation.
    pub checked_at_utc: String,
    /// Always `true` when `sc experiment run` succeeds (denied manifests exit nonzero).
    pub authorized: bool,
    /// Always `"authorized_dry_run"`: the manifest passed the policy gate; nothing was executed.
    pub status: String,
    /// Epistemic provenance (`EvidenceClass::Experimental`).
    pub evidence_class: EvidenceClass,
}

/// Executes a parsed [`Cli`] command and returns canonical deterministic JSON for stdout.
#[allow(clippy::too_many_lines)]
pub fn execute(cli: Cli) -> Result<String, ContractError> {
    match cli.command {
        Commands::Version => {
            let output = VersionOutput {
                cli_version: env!("CARGO_PKG_VERSION").to_owned(),
                schema_version: SCHEMA_VERSION_V1.to_owned(),
            };
            to_canonical_json_string(&output)
        }
        Commands::Import {
            bundle,
            run,
            format,
            store,
            source_revision,
            workload_id,
        } => {
            let output = cmd_import_with_format(
                &bundle,
                &run,
                &format,
                &store,
                source_revision.as_deref(),
                workload_id.as_deref(),
            )?;
            to_canonical_json_string(&output)
        }
        Commands::Plugins => {
            let output = cmd_plugins();
            to_canonical_json_string(&output)
        }
        Commands::Graph { run, trace, store } => {
            let output = cmd_graph(&run, trace.as_deref(), &store)?;
            to_canonical_json_string(&output)
        }
        Commands::Export { run, out, store } => {
            let manifest = cmd_export(&run, &out, &store)?;
            to_canonical_json_string(&manifest)
        }
        Commands::View {
            run,
            trace,
            out,
            compare,
            simulation,
            store,
        } => {
            let output = cmd_view(
                &run,
                trace.as_deref(),
                &out,
                compare.as_deref(),
                simulation.as_deref(),
                &store,
            )?;
            to_canonical_json_string(&output)
        }
        Commands::Compare {
            baseline,
            candidate,
            mapping,
            store,
        } => {
            let report = cmd_compare(&baseline, &candidate, mapping.as_deref(), &store)?;
            to_canonical_json_string(&report)
        }
        Commands::Simulate {
            run,
            trace,
            node,
            duration_ms,
            store,
        } => {
            let result = cmd_simulate(&run, trace.as_deref(), &node, duration_ms, &store)?;
            to_canonical_json_string(&result)
        }
        Commands::Prune {
            run,
            trace,
            min_share_bps,
            store,
        } => {
            let view = cmd_prune(&run, trace.as_deref(), min_share_bps, &store)?;
            to_canonical_json_string(&view)
        }
        Commands::Experiment { action } => match action {
            ExperimentCommands::Plan { manifest, now_utc } => {
                let plan = cmd_experiment_plan(&manifest, now_utc.as_deref())?;
                to_canonical_json_string(&plan)
            }
            ExperimentCommands::Run { manifest, now_utc } => {
                let run_out = cmd_experiment_run(&manifest, now_utc.as_deref())?;
                to_canonical_json_string(&run_out)
            }
        },
        Commands::Serve {
            bind,
            store,
            allow_non_loopback,
            auth,
            api_keys_file,
            oidc_issuer,
            oidc_audience,
            oidc_tenant_claim,
            oidc_scopes_claim,
            rate_limit_rps,
            rate_limit_burst,
            insecure_no_auth,
            require_scopes,
            events,
        } => {
            let bind_addr: SocketAddr = bind.parse().map_err(|err| {
                ContractError::Validation(format!("invalid --bind socket address '{bind}': {err}"))
            })?;
            let auth_mode: AuthMode = auth.parse()?;
            let rate_limit = resolve_rate_limit(rate_limit_rps, rate_limit_burst)?;
            let (store_root, store_uri) = if store.contains("://") {
                (PathBuf::from(DEFAULT_STORE_DIR), Some(store))
            } else {
                (PathBuf::from(store), None)
            };
            let oidc = match (oidc_issuer, oidc_audience) {
                (Some(issuer_url), Some(audience)) => {
                    let mut cfg = OidcConfig::new(issuer_url, audience);
                    cfg.tenant_claim = oidc_tenant_claim;
                    cfg.scopes_claim = oidc_scopes_claim;
                    Some(cfg)
                }
                (Some(issuer_url), None) => {
                    let mut cfg = OidcConfig::new(issuer_url, String::new());
                    cfg.tenant_claim = oidc_tenant_claim;
                    cfg.scopes_claim = oidc_scopes_claim;
                    Some(cfg)
                }
                (None, Some(audience)) => {
                    let mut cfg = OidcConfig::new(String::new(), audience);
                    cfg.tenant_claim = oidc_tenant_claim;
                    cfg.scopes_claim = oidc_scopes_claim;
                    Some(cfg)
                }
                (None, None) => None,
            };
            let config = ServerConfig {
                bind_addr,
                store_root,
                store_uri,
                events_uri: Some(events),
                allow_non_loopback,
                auth_mode,
                api_keys_file,
                oidc,
                insecure_no_auth,
                rate_limit,
                require_scopes,
            };
            cmd_serve_with_config(config)?;
            Ok("{}".to_owned())
        }
        Commands::Worker {
            from,
            store,
            tenant,
            format,
            events,
            max_messages,
        } => {
            let summary = cmd_worker(WorkerConfig {
                broker_uri: from,
                events_uri: events,
                store_uri: store,
                tenant_id: tenant,
                format,
                max_messages,
            })?;
            to_canonical_json_string(&summary)
        }
    }
}

/// Parses CLI arguments from an iterator and executes the requested subcommand.
pub fn execute_from<I, T>(args: I) -> Result<String, ContractError>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli =
        Cli::try_parse_from(args).map_err(|err| ContractError::Validation(err.to_string()))?;
    execute(cli)
}

/// Returns registered telemetry adapters, storage backends, and event brokers.
pub fn cmd_plugins() -> PluginsResponse {
    registered_plugins()
}

/// Imports an OTLP/JSON bundle or pre-built [`GraphSnapshot`] into `store_dir` using `"auto"`
/// format detection, running critical-path and attribution analysis for every trace.
pub fn cmd_import(
    bundle_path: &Path,
    run_id: &str,
    store_dir: &Path,
    source_revision: Option<&str>,
    workload_id: Option<&str>,
) -> Result<ImportOutput, ContractError> {
    cmd_import_with_format(
        bundle_path,
        run_id,
        "auto",
        store_dir,
        source_revision,
        workload_id,
    )
}

/// Imports a telemetry trace bundle (using the specified `format` or `"auto"`) or pre-built
/// [`GraphSnapshot`] into `store_dir`, running critical-path and attribution analysis for every
/// trace.
pub fn cmd_import_with_format(
    bundle_path: &Path,
    run_id: &str,
    format: &str,
    store_dir: &Path,
    source_revision: Option<&str>,
    workload_id: Option<&str>,
) -> Result<ImportOutput, ContractError> {
    validate_safe_id(run_id)?;

    let raw_bytes = read_bounded_bundle(bundle_path, DEFAULT_MAX_PAYLOAD_BYTES)?;
    let (mut snapshots, effective_rev, effective_workload, normalized) =
        parse_and_build_snapshots(&raw_bytes, run_id, format, source_revision, workload_id)?;

    if snapshots.is_empty() {
        return Err(ContractError::Validation(
            "bundle produced zero traces".to_owned(),
        ));
    }

    snapshots.sort_by(|a, b| a.trace_id.cmp(&b.trace_id));

    let mut analyzed: Vec<(GraphSnapshot, PathResult, AttributionReport)> =
        Vec::with_capacity(snapshots.len());
    let mut trace_ids = Vec::with_capacity(snapshots.len());
    let mut warnings: Vec<GraphWarning> = Vec::new();

    for snapshot in snapshots {
        validate_safe_id(&snapshot.trace_id)?;
        let path_result = critical_path(&snapshot, None)?;
        let attribution = attribute_trace(&snapshot, &path_result)?;
        warnings.extend(path_result.warnings.iter().cloned());
        trace_ids.push(snapshot.trace_id.clone());
        analyzed.push((snapshot, path_result, attribution));
    }

    dedup_and_sort_warnings(&mut warnings);

    let store = LocalRunStore::create_or_open(store_dir)?;
    store.init_run(run_id, &effective_rev, &effective_workload)?;
    // Store the normalized, redacted trace (allowlisted attributes only), never the raw bundle,
    // so secrets in span attributes do not reach the run store. Its `input_sha256` identifies the
    // exact input. Pre-built GraphSnapshot imports have no separate trace form to keep.
    if let Some(ref normalized) = normalized {
        store.write_json_artifact(run_id, "traces/normalized.json", normalized)?;
    }

    for (snapshot, path_result, attribution) in &analyzed {
        let tid = &snapshot.trace_id;
        store.write_json_artifact(run_id, &format!("graphs/{tid}.json"), snapshot)?;
        store.write_json_artifact(run_id, &format!("analysis/{tid}.path.json"), path_result)?;
        store.write_json_artifact(
            run_id,
            &format!("analysis/{tid}.attribution.json"),
            attribution,
        )?;
    }

    let manifest = store.read_manifest(run_id)?;
    Ok(ImportOutput {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: manifest.run_id,
        source_revision: manifest.source_revision,
        workload_id: manifest.workload_id,
        trace_ids,
        manifest_artifacts: manifest.artifacts,
        warnings,
    })
}

/// Loads stored graph, critical-path, and attribution artifacts for a run/trace.
pub fn cmd_graph(
    run_id: &str,
    trace_id: Option<&str>,
    store_dir: &Path,
) -> Result<GraphOutput, ContractError> {
    validate_safe_id(run_id)?;
    let store = LocalRunStore::create_or_open(store_dir)?;
    store.verify_run_integrity(run_id)?;
    let manifest = store.read_manifest(run_id)?;
    let resolved_trace = resolve_trace_id(&manifest, trace_id)?;

    let graph: GraphSnapshot =
        store.read_json_artifact(run_id, &format!("graphs/{resolved_trace}.json"))?;
    let path_result: PathResult =
        store.read_json_artifact(run_id, &format!("analysis/{resolved_trace}.path.json"))?;
    let attribution: AttributionReport = store.read_json_artifact(
        run_id,
        &format!("analysis/{resolved_trace}.attribution.json"),
    )?;

    Ok(GraphOutput {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: run_id.to_owned(),
        trace_id: resolved_trace,
        graph,
        critical_path: path_result,
        attribution,
    })
}

/// Verifies run SHA-256 integrity and exports the verified bundle to `out_dir`.
pub fn cmd_export(
    run_id: &str,
    out_dir: &Path,
    store_dir: &Path,
) -> Result<RunManifest, ContractError> {
    validate_safe_id(run_id)?;
    let store = LocalRunStore::create_or_open(store_dir)?;
    store.export_run(run_id, out_dir)
}

/// Generates a standalone, XSS-safe HTML+SVG local explorer file for a stored trace,
/// optionally embedding a [`ComparisonReport`] and/or [`SimulationResult`] overlay.
pub fn cmd_view(
    run_id: &str,
    trace_id: Option<&str>,
    out_html_path: &Path,
    compare_path: Option<&Path>,
    simulation_path: Option<&Path>,
    store_dir: &Path,
) -> Result<ViewOutput, ContractError> {
    validate_safe_id(run_id)?;
    let store = LocalRunStore::create_or_open(store_dir)?;
    store.verify_run_integrity(run_id)?;
    let manifest = store.read_manifest(run_id)?;
    let resolved_trace = resolve_trace_id(&manifest, trace_id)?;

    let graph: GraphSnapshot =
        store.read_json_artifact(run_id, &format!("graphs/{resolved_trace}.json"))?;
    let path_result: PathResult =
        store.read_json_artifact(run_id, &format!("analysis/{resolved_trace}.path.json"))?;
    let attribution: AttributionReport = store.read_json_artifact(
        run_id,
        &format!("analysis/{resolved_trace}.attribution.json"),
    )?;

    let comparison: Option<ComparisonReport> = match compare_path {
        Some(path) => {
            let raw = read_bounded_bundle(path, DEFAULT_MAX_PAYLOAD_BYTES)?;
            let parsed: ComparisonReport = serde_json::from_slice(&raw).map_err(|err| {
                ContractError::Serialization(format!(
                    "failed to parse ComparisonReport JSON '{}': {err}",
                    path.display()
                ))
            })?;
            Some(parsed)
        }
        None => None,
    };

    let simulation: Option<SimulationResult> = match simulation_path {
        Some(path) => {
            let raw = read_bounded_bundle(path, DEFAULT_MAX_PAYLOAD_BYTES)?;
            let parsed: SimulationResult = serde_json::from_slice(&raw).map_err(|err| {
                ContractError::Serialization(format!(
                    "failed to parse SimulationResult JSON '{}': {err}",
                    path.display()
                ))
            })?;
            Some(parsed)
        }
        None => None,
    };

    let html = explorer::render_html_with_overlays(
        &manifest,
        &graph,
        &path_result,
        &attribution,
        simulation.as_ref(),
        comparison.as_ref(),
    );

    if let Some(parent) = out_html_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| {
                ContractError::Validation(format!(
                    "failed to create output directory '{}': {err}",
                    parent.display()
                ))
            })?;
        }
    }

    fs::write(out_html_path, html.as_bytes()).map_err(|err| {
        ContractError::Validation(format!(
            "failed to write explorer HTML '{}': {err}",
            out_html_path.display()
        ))
    })?;

    Ok(ViewOutput {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        run_id: run_id.to_owned(),
        trace_id: resolved_trace,
        output_path: out_html_path.display().to_string(),
        bytes_written: html.len(),
        is_lower_bound_only: path_result.is_lower_bound_only,
        warning_count: path_result.warnings.len(),
    })
}

/// Runs a bounded deterministic fixed-DAG counterfactual simulation against a stored trace,
/// overriding `node_id` to `duration_ms` milliseconds.
pub fn cmd_simulate(
    run_id: &str,
    trace_id: Option<&str>,
    node_id: &str,
    duration_ms: u64,
    store_dir: &Path,
) -> Result<SimulationResult, ContractError> {
    validate_safe_id(run_id)?;
    let target_duration_ns = duration_ms.checked_mul(1_000_000).ok_or_else(|| {
        ContractError::ArithmeticOverflow(format!(
            "duration_ms ({duration_ms}) overflows u64 nanoseconds"
        ))
    })?;

    let store = LocalRunStore::create_or_open(store_dir)?;
    store.verify_run_integrity(run_id)?;
    let manifest = store.read_manifest(run_id)?;
    let resolved_trace = resolve_trace_id(&manifest, trace_id)?;
    let graph: GraphSnapshot =
        store.read_json_artifact(run_id, &format!("graphs/{resolved_trace}.json"))?;

    let request = SimulationRequest {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        request_id: format!("cli-sim-{run_id}-{resolved_trace}-{node_id}-{target_duration_ns}"),
        run_id: graph.run_id.clone(),
        trace_id: resolved_trace,
        outcome_id: None,
        overrides: vec![NodeDurationOverride {
            node_id: node_id.to_owned(),
            target_duration_ns,
        }],
    };

    simulate(&graph, &request)
}

/// Computes a deterministic display-only [`PrunedGraphView`] for a stored trace.
pub fn cmd_prune(
    run_id: &str,
    trace_id: Option<&str>,
    min_share_bps: u32,
    store_dir: &Path,
) -> Result<PrunedGraphView, ContractError> {
    validate_safe_id(run_id)?;
    let store = LocalRunStore::create_or_open(store_dir)?;
    store.verify_run_integrity(run_id)?;
    let manifest = store.read_manifest(run_id)?;
    let resolved_trace = resolve_trace_id(&manifest, trace_id)?;

    let graph: GraphSnapshot =
        store.read_json_artifact(run_id, &format!("graphs/{resolved_trace}.json"))?;
    let path_result: PathResult =
        store.read_json_artifact(run_id, &format!("analysis/{resolved_trace}.path.json"))?;

    prune_for_display(&graph, &path_result, min_share_bps)
}

/// Compares stored graphs of `baseline_run_id` and `candidate_run_id` using optional
/// canonical operation mappings and returns a deterministic [`ComparisonReport`].
pub fn cmd_compare(
    baseline_run_id: &str,
    candidate_run_id: &str,
    mapping_path: Option<&Path>,
    store_dir: &Path,
) -> Result<ComparisonReport, ContractError> {
    validate_safe_id(baseline_run_id)?;
    validate_safe_id(candidate_run_id)?;

    let store = LocalRunStore::create_or_open(store_dir)?;
    let baseline_snapshots = load_run_snapshots(&store, baseline_run_id)?;
    let candidate_snapshots = load_run_snapshots(&store, candidate_run_id)?;

    let mappings = match mapping_path {
        Some(path) => {
            let raw = read_bounded_bundle(path, DEFAULT_MAX_PAYLOAD_BYTES)?;
            parse_operation_mappings(&raw)?
        }
        None => Vec::new(),
    };

    compare_runs(&baseline_snapshots, &candidate_snapshots, &mappings)
}

fn load_run_snapshots(
    store: &LocalRunStore,
    run_id: &str,
) -> Result<Vec<GraphSnapshot>, ContractError> {
    store.verify_run_integrity(run_id)?;
    let manifest = store.read_manifest(run_id)?;
    let mut snapshots = Vec::new();
    for key in manifest.artifacts.keys() {
        if let Some(rest) = key.strip_prefix("graphs/") {
            if let Some(trace_id) = rest.strip_suffix(".json") {
                validate_safe_id(trace_id)?;
                let snapshot: GraphSnapshot = store.read_json_artifact(run_id, key)?;
                snapshots.push(snapshot);
            }
        }
    }
    if snapshots.is_empty() {
        return Err(ContractError::Validation(format!(
            "no graph artifacts found in run '{run_id}'"
        )));
    }
    snapshots.sort_by(|a, b| a.trace_id.cmp(&b.trace_id));
    Ok(snapshots)
}

fn read_bounded_bundle(path: &Path, max_bytes: usize) -> Result<Vec<u8>, ContractError> {
    let meta = fs::metadata(path).map_err(|err| {
        ContractError::Validation(format!("failed to stat bundle '{}': {err}", path.display()))
    })?;
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if meta.len() > max_u64 {
        return Err(ContractError::LimitExceeded(format!(
            "bundle '{}' size ({} bytes) exceeds maximum allowed ({max_bytes} bytes)",
            path.display(),
            meta.len()
        )));
    }
    fs::read(path).map_err(|err| {
        ContractError::Validation(format!("failed to read bundle '{}': {err}", path.display()))
    })
}

fn parse_and_build_snapshots(
    raw_bytes: &[u8],
    run_id: &str,
    format: &str,
    source_revision: Option<&str>,
    workload_id: Option<&str>,
) -> Result<(Vec<GraphSnapshot>, String, String, Option<NormalizedRun>), ContractError> {
    let trimmed_format = format.trim();
    if trimmed_format.is_empty() {
        return Err(ContractError::Validation(
            "--format must not be empty".to_owned(),
        ));
    }

    if trimmed_format.eq_ignore_ascii_case("auto") {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw_bytes) {
            if let Some(obj) = value.as_object() {
                if obj.contains_key("nodes")
                    && obj.contains_key("edges")
                    && obj.contains_key("trace_id")
                {
                    let mut snapshot: GraphSnapshot =
                        serde_json::from_slice(raw_bytes).map_err(|err| {
                            ContractError::Serialization(format!(
                                "failed to parse GraphSnapshot JSON: {err}"
                            ))
                        })?;
                    validate_prebuilt_snapshot(&snapshot)?;

                    run_id.clone_into(&mut snapshot.run_id);
                    if let Some(rev) = source_revision {
                        rev.clone_into(&mut snapshot.source_revision);
                    } else if snapshot.source_revision.trim().is_empty() {
                        "unknown".clone_into(&mut snapshot.source_revision);
                    }
                    if let Some(wl) = workload_id {
                        wl.clone_into(&mut snapshot.workload_id);
                    } else if snapshot.workload_id.trim().is_empty() {
                        "unknown".clone_into(&mut snapshot.workload_id);
                    }

                    let effective_rev = snapshot.source_revision.clone();
                    let effective_workload = snapshot.workload_id.clone();
                    return Ok((vec![snapshot], effective_rev, effective_workload, None));
                }
            }
        }
    }

    let effective_rev = source_revision.unwrap_or("unknown").to_owned();
    let effective_workload = workload_id.unwrap_or("unknown").to_owned();
    let policy = IngestPolicy {
        run_id: run_id.to_owned(),
        source_revision: effective_rev.clone(),
        workload_id: effective_workload.clone(),
        ..IngestPolicy::default()
    };
    let registry = AdapterRegistry::default_builtin();
    let normalized = registry.normalize_with_format(trimmed_format, raw_bytes, &policy)?;
    let graph_policy = GraphPolicy::from_run(&normalized);
    let built = build_run_graphs(&normalized, &graph_policy)?;
    let snapshots = built.into_iter().map(|g| g.snapshot).collect();
    Ok((
        snapshots,
        effective_rev,
        effective_workload,
        Some(normalized),
    ))
}

fn validate_prebuilt_snapshot(snapshot: &GraphSnapshot) -> Result<(), ContractError> {
    if snapshot.schema_version != SCHEMA_VERSION_V1 {
        return Err(ContractError::Validation(format!(
            "unsupported GraphSnapshot schema_version: '{}'",
            snapshot.schema_version
        )));
    }
    validate_safe_id(&snapshot.trace_id)?;
    if snapshot.nodes.is_empty() {
        return Err(ContractError::Validation(
            "GraphSnapshot must contain at least one node".to_owned(),
        ));
    }
    for node in &snapshot.nodes {
        let computed = checked_duration_ns(node.start_utc_ns, node.end_utc_ns)?;
        if node.duration_ns != computed {
            return Err(ContractError::Validation(format!(
                "node '{}' duration_ns ({}) does not match end_utc_ns - start_utc_ns ({computed})",
                node.id, node.duration_ns
            )));
        }
    }
    Ok(())
}

fn resolve_trace_id(
    manifest: &RunManifest,
    requested: Option<&str>,
) -> Result<String, ContractError> {
    if let Some(trace_id) = requested {
        validate_safe_id(trace_id)?;
        let expected_key = format!("graphs/{trace_id}.json");
        if !manifest.artifacts.contains_key(&expected_key) {
            return Err(ContractError::Validation(format!(
                "trace '{trace_id}' not found in run '{}'",
                manifest.run_id
            )));
        }
        return Ok(trace_id.to_owned());
    }

    for key in manifest.artifacts.keys() {
        if let Some(rest) = key.strip_prefix("graphs/") {
            if let Some(trace_id) = rest.strip_suffix(".json") {
                validate_safe_id(trace_id)?;
                return Ok(trace_id.to_owned());
            }
        }
    }

    Err(ContractError::Validation(format!(
        "no graph artifacts found in run '{}'",
        manifest.run_id
    )))
}

fn dedup_and_sort_warnings(warnings: &mut Vec<GraphWarning>) {
    warnings.sort_by(|a, b| {
        (&a.code, &a.message, &a.node_ids).cmp(&(&b.code, &b.message, &b.node_ids))
    });
    warnings.dedup();
}

/// Parses an [`ExperimentManifest`] JSON file and evaluates policy authorization without executing.
pub fn cmd_experiment_plan(
    manifest_path: &Path,
    now_utc: Option<&str>,
) -> Result<ExperimentPlanOutput, ContractError> {
    let manifest = load_experiment_manifest(manifest_path)?;
    let manifest_hash = sha256_hex(&canonical_json_bytes(&manifest)?);
    let policy = EnvironmentPolicy::default();
    let checked_at_utc = now_utc.map_or_else(current_utc_rfc3339, ToOwned::to_owned);

    let (authorized, denial_reason) = match authorize_manifest(&manifest, &policy, &checked_at_utc)
    {
        Ok(()) => (true, None),
        Err(err) => (false, Some(err.to_string())),
    };

    Ok(ExperimentPlanOutput {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: manifest.experiment_id,
        manifest_hash,
        target: manifest.target,
        action: manifest.action,
        environment: manifest.environment,
        approved: manifest.approved,
        expires_at_utc: manifest.expires_at_utc,
        checked_at_utc,
        authorized,
        denial_reason,
        policy,
    })
}

/// Strictly authorizes an [`ExperimentManifest`] JSON file before execution (dry run: nothing is
/// executed; the output's `status` is `"authorized_dry_run"`).
///
/// Fails closed with [`ContractError::PermissionDenied`] (causing a nonzero exit code) on
/// unapproved, expired, production, disallowed-environment, or external-write manifests.
pub fn cmd_experiment_run(
    manifest_path: &Path,
    now_utc: Option<&str>,
) -> Result<ExperimentRunOutput, ContractError> {
    let manifest = load_experiment_manifest(manifest_path)?;
    let manifest_hash = sha256_hex(&canonical_json_bytes(&manifest)?);
    let policy = EnvironmentPolicy::default();
    let checked_at_utc = now_utc.map_or_else(current_utc_rfc3339, ToOwned::to_owned);

    authorize_manifest(&manifest, &policy, &checked_at_utc)?;

    Ok(ExperimentRunOutput {
        schema_version: SCHEMA_VERSION_V1.to_owned(),
        experiment_id: manifest.experiment_id,
        manifest_hash,
        target: manifest.target,
        action: manifest.action,
        environment: manifest.environment,
        checked_at_utc,
        authorized: true,
        status: "authorized_dry_run".to_owned(),
        evidence_class: EvidenceClass::Experimental,
    })
}

fn load_experiment_manifest(path: &Path) -> Result<ExperimentManifest, ContractError> {
    let raw = read_bounded_bundle(path, DEFAULT_MAX_PAYLOAD_BYTES)?;
    serde_json::from_slice(&raw).map_err(|err| {
        ContractError::Serialization(format!(
            "failed to parse ExperimentManifest JSON '{}': {err}",
            path.display()
        ))
    })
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

fn resolve_rate_limit(
    rps: Option<u64>,
    burst: Option<u64>,
) -> Result<Option<RateLimitConfig>, ContractError> {
    match (rps, burst) {
        (None, None) => Ok(None),
        (Some(rps), Some(burst)) => Ok(Some(RateLimitConfig { rps, burst })),
        (Some(rps), None) => Ok(Some(RateLimitConfig { rps, burst: rps })),
        (None, Some(_)) => Err(ContractError::Validation(
            "--rate-limit-burst requires --rate-limit-rps".to_owned(),
        )),
    }
}

/// Starts the localhost-only HTTP v1 API and live OTLP/HTTP receiver server.
///
/// Fails closed with [`ContractError::PermissionDenied`] if `bind` is non-loopback and
/// `allow_non_loopback` is `false` (or if `allow_non_loopback` is `true` without auth).
pub fn cmd_serve(
    bind: &str,
    store_dir: &Path,
    allow_non_loopback: bool,
) -> Result<(), ContractError> {
    let bind_addr: SocketAddr = bind.parse().map_err(|err| {
        ContractError::Validation(format!("invalid --bind socket address '{bind}': {err}"))
    })?;

    let config = ServerConfig {
        bind_addr,
        store_root: store_dir.to_path_buf(),
        allow_non_loopback,
        ..ServerConfig::default()
    };
    cmd_serve_with_config(config)
}

/// Starts the HTTP v1 API and live OTLP/HTTP receiver server with an explicit [`ServerConfig`].
///
/// Enforces [`validate_server_config`] (fail-closed bind, auth, and rate-limit checks) before
/// initializing the Tokio runtime.
pub fn cmd_serve_with_config(config: ServerConfig) -> Result<(), ContractError> {
    validate_server_config(&config)?;

    let runtime = tokio::runtime::Runtime::new().map_err(|err| {
        ContractError::Validation(format!("failed to initialize Tokio runtime: {err}"))
    })?;
    runtime.block_on(serve_http(config))
}

/// Runs the pull-based telemetry ingest worker consuming from an event broker into a run store.
pub fn cmd_worker(config: WorkerConfig) -> Result<WorkerSummary, ContractError> {
    let runtime = tokio::runtime::Runtime::new().map_err(|err| {
        ContractError::Validation(format!("failed to initialize Tokio runtime: {err}"))
    })?;
    runtime.block_on(run_worker(config))
}

fn to_canonical_json_string<T: Serialize>(value: &T) -> Result<String, ContractError> {
    let bytes = canonical_json_bytes(value)?;
    String::from_utf8(bytes).map_err(|err| {
        ContractError::Serialization(format!("canonical JSON was not valid UTF-8: {err}"))
    })
}
