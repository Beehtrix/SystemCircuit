import { useEffect, useState } from "react";
import { formatMs, formatSignedMs, nsToMs, postSimulation, simulateOffline } from "../api";
import type {
  GraphDetailResponse,
  NodeDurationOverride,
  SimulationResult,
} from "../types";

export interface SimulatePanelProps {
  mode: "live" | "offline";
  serverUrl: string;
  detail: GraphDetailResponse;
}

export function SimulatePanel({ mode, serverUrl, detail }: SimulatePanelProps) {
  const { graph, critical_path } = detail;

  const defaultNodeId =
    critical_path.critical_path_node_ids[1] ??
    critical_path.critical_path_node_ids[0] ??
    graph.nodes[0]?.id ??
    "";

  const [selectedNodeId, setSelectedNodeId] = useState(defaultNodeId);
  const [targetMs, setTargetMs] = useState<string>("20");
  const [overrides, setOverrides] = useState<NodeDurationOverride[]>([]);
  const [result, setResult] = useState<SimulationResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const first =
      critical_path.critical_path_node_ids[1] ??
      critical_path.critical_path_node_ids[0] ??
      graph.nodes[0]?.id ??
      "";
    setSelectedNodeId(first);
    setOverrides([]);
    setResult(null);
    setError(null);
  }, [graph.run_id, graph.trace_id, critical_path.critical_path_node_ids, graph.nodes]);

  const currentNode = graph.nodes.find((n) => n.id === selectedNodeId);
  const currentDurationNs =
    currentNode?.exclusive_duration_ns ?? currentNode?.duration_ns ?? 0;

  function buildActiveOverrides(): NodeDurationOverride[] {
    const parsedMs = Number(targetMs);
    if (!Number.isFinite(parsedMs) || parsedMs < 0) {
      throw new Error("Target duration (ms) must be a non-negative number.");
    }
    const targetNs = Math.round(parsedMs * 1_000_000);
    const next = overrides.filter((o) => o.node_id !== selectedNodeId);
    if (selectedNodeId) {
      next.push({ node_id: selectedNodeId, target_duration_ns: targetNs });
    }
    return next;
  }

  function handleAddOverride() {
    setError(null);
    try {
      const next = buildActiveOverrides();
      setOverrides(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  function handleRemoveOverride(nodeId: string) {
    setOverrides((prev) => prev.filter((o) => o.node_id !== nodeId));
  }

  async function handleRunSimulation() {
    setError(null);
    let activeOverrides: NodeDurationOverride[];
    try {
      activeOverrides = buildActiveOverrides();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return;
    }

    if (activeOverrides.length === 0) {
      setError("Select at least one node override to simulate.");
      return;
    }

    setLoading(true);
    try {
      if (mode === "live") {
        const res = await postSimulation(serverUrl, {
          run_id: graph.run_id,
          trace_id: graph.trace_id,
          request: {
            schema_version: "1.0.0",
            request_id: `ui-sim-${Date.now()}`,
            run_id: graph.run_id,
            trace_id: graph.trace_id,
            outcome_id: critical_path.outcome_node_id ?? null,
            overrides: activeOverrides,
          },
        });
        setResult(res);
      } else {
        const res = simulateOffline(graph, activeOverrides);
        setResult(res);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }

  return (
    <div className="simulate-page">
      <div className="caveat-banner" role="alert">
        <strong>
          SIMULATED — Fixed-DAG Conditional Estimate (Not a Causal Guarantee)
        </strong>
        <p>
          Counterfactual simulations hold graph topology, arrival rates,
          downstream contention, and error outcomes fixed. Always validate
          predicted speedups with an authorized controlled experiment.
        </p>
      </div>

      <section className="card">
        <div className="card__header">
          <div>
            <h3>Interactive What-If Simulation</h3>
            <p className="muted">
              Trace: <span className="mono">{graph.trace_id}</span> | Baseline
              Critical Path:{" "}
              <strong>{formatMs(critical_path.critical_path_duration_ns)}</strong>
            </p>
          </div>
          <span className="pill">
            {mode === "live"
              ? "Live POST /v1/simulations"
              : "Offline Fixed-DAG Engine"}
          </span>
        </div>

        <div className="sim-form">
          <label>
            Target Node
            <select
              value={selectedNodeId}
              onChange={(e) => setSelectedNodeId(e.target.value)}
            >
              {graph.nodes.map((node) => {
                const excl = node.exclusive_duration_ns ?? node.duration_ns;
                const isCrit =
                  critical_path.node_timings[node.id]?.is_critical ?? false;
                return (
                  <option key={node.id} value={node.id}>
                    {node.canonical_operation_id ?? node.id} ({node.id}) —{" "}
                    {nsToMs(excl).toFixed(2)} ms{isCrit ? " [CRITICAL]" : ""}
                  </option>
                );
              })}
            </select>
          </label>

          <label>
            Hypothetical Target Duration (ms)
            <input
              type="number"
              min="0"
              step="1"
              value={targetMs}
              onChange={(e) => setTargetMs(e.target.value)}
            />
          </label>

          <div className="sim-form__actions">
            <button
              type="button"
              className="btn btn--secondary"
              onClick={handleAddOverride}
            >
              Stage Override
            </button>
            <button
              type="button"
              className="btn btn--primary"
              disabled={loading}
              onClick={() => void handleRunSimulation()}
            >
              {loading ? "Simulating..." : "Run What-If Simulation"}
            </button>
          </div>
        </div>

        {currentNode && (
          <p className="muted small">
            Current exclusive duration for{" "}
            <span className="mono">{currentNode.id}</span>:{" "}
            <strong>{formatMs(currentDurationNs)}</strong>
          </p>
        )}

        {overrides.length > 0 && (
          <div className="staged-overrides">
            <h4>Staged Overrides ({overrides.length})</h4>
            <ul>
              {overrides.map((ov) => (
                <li key={ov.node_id}>
                  <span className="mono">{ov.node_id}</span> →{" "}
                  <strong>{formatMs(ov.target_duration_ns)}</strong>
                  <button
                    type="button"
                    className="btn btn--ghost btn--sm"
                    onClick={() => handleRemoveOverride(ov.node_id)}
                  >
                    Remove
                  </button>
                </li>
              ))}
            </ul>
          </div>
        )}

        {error && <div className="alert alert--error">{error}</div>}
      </section>

      {result && (
        <section className="card">
          <div className="card__header">
            <h3>Simulation Result</h3>
            <div className="toolbar-actions">
              <span className="badge badge--simulated">
                PROVENANCE: {String(result.provenance).toUpperCase()}
              </span>
              {result.path_switched && (
                <span className="badge badge--warning">
                  CRITICAL PATH SWITCHED
                </span>
              )}
            </div>
          </div>

          <div className="sim-metrics-grid">
            <div className="metric-box">
              <span className="metric-label">Baseline Critical Path</span>
              <span className="metric-big mono">
                {formatMs(result.baseline_critical_path_ns)}
              </span>
            </div>
            <div className="metric-box">
              <span className="metric-label">Simulated Critical Path</span>
              <span className="metric-big mono">
                {formatMs(result.simulated_critical_path_ns)}
              </span>
            </div>
            <div className="metric-box">
              <span className="metric-label">Predicted Savings</span>
              <span
                className={`metric-big mono ${
                  result.predicted_savings_ns > 0
                    ? "delta-improvement"
                    : result.predicted_savings_ns < 0
                      ? "delta-regression"
                      : ""
                }`}
              >
                {formatSignedMs(result.predicted_savings_ns)}
              </span>
            </div>
          </div>

          <div className="sim-paths">
            <div>
              <h4>Baseline Critical Nodes</h4>
              <div className="path-chain mono">
                {result.baseline_critical_nodes.join(" → ")}
              </div>
            </div>
            <div>
              <h4>Simulated Critical Nodes</h4>
              <div className="path-chain mono">
                {result.simulated_critical_nodes.join(" → ")}
              </div>
            </div>
          </div>

          <div className="assumptions-box">
            <h4>Explicit Modeling Assumptions ({result.assumptions.length})</h4>
            <ul>
              {result.assumptions.map((assumption, idx) => (
                <li key={idx}>{assumption}</li>
              ))}
            </ul>
          </div>

          {result.warnings.length > 0 && (
            <div className="alert alert--warning">
              <strong>Simulation Warnings ({result.warnings.length})</strong>
              <ul>
                {result.warnings.map((w, idx) => (
                  <li key={`${w.code}-${idx}`}>
                    <span className="mono">[{w.code}]</span> {w.message}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </section>
      )}
    </div>
  );
}
