import { useMemo, useState, type ChangeEvent } from "react";
import {
  DEFAULT_SERVER_URL,
  WORKED_EXAMPLE_SNAPSHOT,
  analyzeSnapshotOffline,
  extractTraceIdsFromManifest,
  fetchGraphDetail,
  fetchHealth,
  fetchRunManifest,
  fetchRuns,
  formatMs,
} from "./api";
import { CompareView } from "./components/CompareView";
import { DagCanvas } from "./components/DagCanvas";
import { SimulatePanel } from "./components/SimulatePanel";
import { WaterfallView } from "./components/WaterfallView";
import {
  LOG_PLATFORMS,
  buildExternalLogUrl,
  getLogPlatformSpec,
  type LogPlatformId,
} from "./logLinks";
import type {
  GraphDetailResponse,
  GraphSnapshot,
  GraphWarning,
} from "./types";

type ActiveTab = "dag" | "waterfall" | "compare" | "simulate";

function isGraphDetailResponse(value: unknown): value is GraphDetailResponse {
  if (!value || typeof value !== "object") return false;
  const obj = value as Record<string, unknown>;
  return (
    typeof obj.graph === "object" &&
    obj.graph !== null &&
    typeof obj.critical_path === "object" &&
    obj.critical_path !== null &&
    typeof obj.attribution === "object" &&
    obj.attribution !== null
  );
}

function isGraphSnapshot(value: unknown): value is GraphSnapshot {
  if (!value || typeof value !== "object") return false;
  const obj = value as Record<string, unknown>;
  return (
    typeof obj.trace_id === "string" &&
    Array.isArray(obj.nodes) &&
    Array.isArray(obj.edges)
  );
}

export function App() {
  const [mode, setMode] = useState<"offline" | "live">("offline");
  const [serverUrl, setServerUrl] = useState(DEFAULT_SERVER_URL);
  const [serverStatus, setServerStatus] = useState<string>("Offline Demo Mode");
  const [availableRuns, setAvailableRuns] = useState<string[]>([]);
  const [selectedRunId, setSelectedRunId] = useState<string>("");
  const [availableTraces, setAvailableTraces] = useState<string[]>([]);
  const [selectedTraceId, setSelectedTraceId] = useState<string>("");
  const [loading, setLoading] = useState(false);
  const [globalError, setGlobalError] = useState<string | null>(null);

  const [detail, setDetail] = useState<GraphDetailResponse>(() =>
    analyzeSnapshotOffline(WORKED_EXAMPLE_SNAPSHOT)
  );
  const [activeTab, setActiveTab] = useState<ActiveTab>("dag");
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [logPlatform, setLogPlatform] = useState<LogPlatformId>("datadog");
  const [logBaseUrl, setLogBaseUrl] = useState<string>(
    () => getLogPlatformSpec("datadog").defaultBaseUrl
  );

  const activeLogSpec = useMemo(
    () => getLogPlatformSpec(logPlatform),
    [logPlatform]
  );

  const traceLogLink = useMemo(
    () => buildExternalLogUrl(logPlatform, logBaseUrl, detail.graph.trace_id),
    [logPlatform, logBaseUrl, detail.graph.trace_id]
  );

  function handleSelectLogPlatform(nextPlatform: LogPlatformId) {
    setLogPlatform(nextPlatform);
    setLogBaseUrl(getLogPlatformSpec(nextPlatform).defaultBaseUrl);
  }

  const combinedWarnings = useMemo(() => {
    const seen = new Set<string>();
    const list: GraphWarning[] = [];
    for (const w of [
      ...detail.graph.warnings,
      ...detail.critical_path.warnings,
    ]) {
      const key = `${w.code}:${w.message}`;
      if (!seen.has(key)) {
        seen.add(key);
        list.push(w);
      }
    }
    return list;
  }, [detail.graph.warnings, detail.critical_path.warnings]);

  const hasCautionState =
    detail.critical_path.is_lower_bound_only ||
    detail.graph.completeness !== "complete" ||
    detail.graph.clock_quality === "unsynchronized_skew_suspected" ||
    detail.graph.clock_quality === "unknown" ||
    detail.critical_path.has_critical_path_ties ||
    detail.critical_path.unexplained_gap_ns > 0 ||
    combinedWarnings.length > 0;

  async function handleConnectLive() {
    setGlobalError(null);
    setLoading(true);
    try {
      const health = await fetchHealth(serverUrl);
      const runsRes = await fetchRuns(serverUrl);
      setMode("live");
      setAvailableRuns(runsRes.runs);
      setServerStatus(
        `Connected (${health.status}, schema v${health.schema_version}) — ${runsRes.runs.length} runs`
      );

      if (runsRes.runs.length > 0) {
        const firstRun = runsRes.runs[0]!;
        setSelectedRunId(firstRun);
        await loadTracesForRun(firstRun);
      } else {
        setSelectedRunId("");
        setAvailableTraces([]);
        setSelectedTraceId("");
      }
    } catch (err) {
      setGlobalError(
        `Could not connect to ${serverUrl}: ${
          err instanceof Error ? err.message : String(err)
        }`
      );
      setMode("offline");
      setServerStatus("Offline Demo Mode (server unreachable)");
    } finally {
      setLoading(false);
    }
  }

  async function loadTracesForRun(runId: string) {
    if (!runId) {
      setAvailableTraces([]);
      setSelectedTraceId("");
      return;
    }
    try {
      const manifest = await fetchRunManifest(serverUrl, runId);
      const traces = extractTraceIdsFromManifest(manifest);
      setAvailableTraces(traces);
      if (traces.length > 0) {
        const firstTrace = traces[0]!;
        setSelectedTraceId(firstTrace);
        const loaded = await fetchGraphDetail(serverUrl, runId, firstTrace);
        setDetail(loaded);
        setSelectedNodeId(null);
      } else {
        setSelectedTraceId("");
      }
    } catch (err) {
      setGlobalError(err instanceof Error ? err.message : String(err));
    }
  }

  async function handleSelectRun(runId: string) {
    setGlobalError(null);
    setSelectedRunId(runId);
    setLoading(true);
    try {
      await loadTracesForRun(runId);
    } finally {
      setLoading(false);
    }
  }

  async function handleLoadGraph(runId: string, traceId: string) {
    if (!runId || !traceId) return;
    setGlobalError(null);
    setLoading(true);
    try {
      const loaded = await fetchGraphDetail(serverUrl, runId, traceId);
      setDetail(loaded);
      setSelectedNodeId(null);
    } catch (err) {
      setGlobalError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }

  function handleSwitchOffline() {
    setGlobalError(null);
    setMode("offline");
    setServerStatus("Offline Demo Mode");
    setDetail(analyzeSnapshotOffline(WORKED_EXAMPLE_SNAPSHOT));
    setSelectedNodeId(null);
  }

  function handleGraphFileUpload(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) return;
    setGlobalError(null);
    const reader = new FileReader();
    reader.onload = () => {
      try {
        const parsed: unknown = JSON.parse(String(reader.result));
        if (isGraphDetailResponse(parsed)) {
          setMode("offline");
          setServerStatus(`Offline File: ${file.name}`);
          setDetail(parsed);
          setSelectedNodeId(null);
        } else if (isGraphSnapshot(parsed)) {
          setMode("offline");
          setServerStatus(`Offline Snapshot: ${file.name}`);
          setDetail(analyzeSnapshotOffline(parsed));
          setSelectedNodeId(null);
        } else {
          throw new Error(
            "Uploaded JSON must be a GraphSnapshot v1 or GraphDetailResponse."
          );
        }
      } catch (err) {
        setGlobalError(err instanceof Error ? err.message : String(err));
      }
    };
    reader.readAsText(file);
    event.target.value = "";
  }

  return (
    <div className="app-shell">
      <header className="app-header">
        <div className="brand">
          <h1>SystemCircuit</h1>
          <span className="pill pill--accent">Local Explorer v1</span>
          <span
            className={`pill ${
              mode === "live" ? "pill--live" : "pill--offline"
            }`}
          >
            {serverStatus}
          </span>
        </div>

        <div className="header-controls">
          <input
            type="text"
            aria-label="Localhost Server URL"
            className="server-input mono"
            value={serverUrl}
            onChange={(e) => setServerUrl(e.target.value)}
            placeholder="http://127.0.0.1:8090"
          />
          <button
            type="button"
            className="btn btn--primary btn--sm"
            disabled={loading}
            onClick={() => void handleConnectLive()}
          >
            {loading ? "Loading..." : "Connect Live"}
          </button>
          <button
            type="button"
            className="btn btn--secondary btn--sm"
            onClick={handleSwitchOffline}
          >
            Offline Worked Example
          </button>
          <label className="btn btn--secondary btn--sm file-label">
            Upload Graph JSON
            <input
              type="file"
              accept=".json,application/json"
              onChange={handleGraphFileUpload}
            />
          </label>
        </div>
      </header>

      {mode === "live" && (
        <div className="live-selector-bar">
          <label>
            Run
            <select
              value={selectedRunId}
              onChange={(e) => void handleSelectRun(e.target.value)}
            >
              <option value="">-- select run --</option>
              {availableRuns.map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
          </label>
          <label>
            Trace
            <select
              value={selectedTraceId}
              onChange={(e) => {
                setSelectedTraceId(e.target.value);
                void handleLoadGraph(selectedRunId, e.target.value);
              }}
            >
              <option value="">-- select trace --</option>
              {availableTraces.map((t) => (
                <option key={t} value={t}>
                  {t}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            className="btn btn--ghost btn--sm"
            disabled={!selectedRunId || !selectedTraceId || loading}
            onClick={() => void handleLoadGraph(selectedRunId, selectedTraceId)}
          >
            Reload Trace
          </button>
        </div>
      )}

      {globalError && <div className="alert alert--error">{globalError}</div>}

      <div
        className="log-links-bar"
        aria-label="External Log Platform Correlation"
      >
        <label className="log-links-bar__field">
          <span>External Log Platform</span>
          <select
            aria-label="External Log Platform"
            value={logPlatform}
            onChange={(e) =>
              handleSelectLogPlatform(e.target.value as LogPlatformId)
            }
          >
            {LOG_PLATFORMS.map((p) => (
              <option key={p.id} value={p.id}>
                {p.label}
              </option>
            ))}
          </select>
        </label>
        <label className="log-links-bar__field log-links-bar__field--grow">
          <span>Base URL</span>
          <input
            type="url"
            aria-label="External Log Platform Base URL"
            className="log-url-input mono"
            value={logBaseUrl}
            onChange={(e) => setLogBaseUrl(e.target.value)}
            placeholder={activeLogSpec.placeholder}
          />
        </label>
        {traceLogLink.url ? (
          <a
            href={traceLogLink.url}
            target="_blank"
            rel="noopener noreferrer"
            className="btn btn--secondary btn--sm log-link-btn"
          >
            Open trace in {activeLogSpec.shortName} ↗
          </a>
        ) : (
          <span className="pill pill--warn" role="alert">
            {traceLogLink.error ?? "Invalid external log URL"}
          </span>
        )}
      </div>

      <section
        className={`warnings-banner ${
          hasCautionState
            ? "warnings-banner--caution"
            : "warnings-banner--ok"
        }`}
        aria-label="Graph Completeness, Clock Quality, and Warnings"
      >
        <div className="warnings-banner__summary">
          <span>
            <strong>Run:</strong>{" "}
            <span className="mono">{detail.graph.run_id}</span>
          </span>
          <span>
            <strong>Trace:</strong>{" "}
            <span className="mono">{detail.graph.trace_id}</span>
          </span>
          <span>
            <strong>Completeness:</strong>{" "}
            <span
              className={`pill ${
                detail.graph.completeness === "complete"
                  ? "pill--ok"
                  : "pill--warn"
              }`}
            >
              {detail.graph.completeness}
            </span>
          </span>
          <span>
            <strong>Clock Quality:</strong>{" "}
            <span
              className={`pill ${
                detail.graph.clock_quality === "monotonic_local" ||
                detail.graph.clock_quality === "synchronized_utc"
                  ? "pill--ok"
                  : "pill--warn"
              }`}
            >
              {detail.graph.clock_quality}
            </span>
          </span>
          <span>
            <strong>Sampling:</strong>{" "}
            <span className="mono">{detail.graph.sampling_policy}</span>
          </span>
          <span>
            <strong>Critical Path:</strong>{" "}
            <span className="mono">
              {formatMs(detail.critical_path.critical_path_duration_ns)}
            </span>
          </span>
          {detail.critical_path.is_lower_bound_only && (
            <span className="badge badge--warning">
              LOWER BOUND ONLY (Incomplete / Clock Skew)
            </span>
          )}
          {detail.critical_path.has_critical_path_ties && (
            <span className="badge badge--warning">CRITICAL PATH TIE</span>
          )}
          {detail.critical_path.unexplained_gap_ns > 0 && (
            <span className="badge badge--warning">
              UNEXPLAINED GAP: {formatMs(detail.critical_path.unexplained_gap_ns)}
            </span>
          )}
        </div>

        {combinedWarnings.length > 0 && (
          <ul className="warnings-banner__list">
            {combinedWarnings.map((w, idx) => (
              <li key={`${w.code}-${idx}`}>
                <span className="mono">[{w.code}]</span> {w.message}
                {w.node_ids.length > 0 && (
                  <span className="muted">
                    {" "}
                    (nodes: {w.node_ids.join(", ")})
                  </span>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      <nav className="tab-bar" aria-label="Explorer Views">
        <button
          type="button"
          className={`tab ${activeTab === "dag" ? "tab--active" : ""}`}
          onClick={() => setActiveTab("dag")}
        >
          DAG Explorer ({detail.graph.nodes.length} nodes)
        </button>
        <button
          type="button"
          className={`tab ${activeTab === "waterfall" ? "tab--active" : ""}`}
          onClick={() => setActiveTab("waterfall")}
        >
          Waterfall &amp; Attribution
        </button>
        <button
          type="button"
          className={`tab ${activeTab === "compare" ? "tab--active" : ""}`}
          onClick={() => setActiveTab("compare")}
        >
          Compare Runs
        </button>
        <button
          type="button"
          className={`tab ${activeTab === "simulate" ? "tab--active" : ""}`}
          onClick={() => setActiveTab("simulate")}
        >
          What-If Simulation
        </button>
      </nav>

      <main className="main-content">
        {activeTab === "dag" && (
          <DagCanvas
            detail={detail}
            selectedNodeId={selectedNodeId}
            onSelectNode={setSelectedNodeId}
            logPlatform={logPlatform}
            logBaseUrl={logBaseUrl}
          />
        )}
        {activeTab === "waterfall" && (
          <WaterfallView
            detail={detail}
            selectedNodeId={selectedNodeId}
            onSelectNode={(id) => {
              setSelectedNodeId(id);
              setActiveTab("dag");
            }}
          />
        )}
        {activeTab === "compare" && (
          <CompareView
            mode={mode}
            serverUrl={serverUrl}
            availableRuns={availableRuns}
          />
        )}
        {activeTab === "simulate" && (
          <SimulatePanel mode={mode} serverUrl={serverUrl} detail={detail} />
        )}
      </main>
    </div>
  );
}
