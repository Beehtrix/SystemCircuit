import { useMemo } from "react";
import {
  Background,
  Controls,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { formatMs, isBlockingEdge } from "../api";
import {
  buildExternalLogUrl,
  getLogPlatformSpec,
  type LogPlatformId,
} from "../logLinks";
import type {
  EdgeType,
  GraphDetailResponse,
  GraphNode,
  NodeTiming,
} from "../types";

interface DagNodeData extends Record<string, unknown> {
  graphNode: GraphNode;
  timing?: NodeTiming;
  isSelected: boolean;
}

type DagFlowNode = Node<DagNodeData, "scNode">;

function ScNodeCard({ data }: NodeProps<DagFlowNode>) {
  const { graphNode, timing, isSelected } = data;
  const isCritical = timing?.is_critical ?? false;
  const slackNs = timing?.slack_ns ?? 0;
  const exclNs =
    timing?.exclusive_duration_ns ??
    graphNode.exclusive_duration_ns ??
    graphNode.duration_ns;
  const inclNs = graphNode.duration_ns;

  const classNames = [
    "sc-node",
    isCritical ? "sc-node--critical" : "sc-node--normal",
    graphNode.status === "error" ? "sc-node--error" : "",
    isSelected ? "sc-node--selected" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={classNames}>
      <Handle type="target" position={Position.Left} className="sc-handle" />
      <div className="sc-node__header">
        <span className="sc-node__op">
          {graphNode.canonical_operation_id ?? graphNode.id}
        </span>
        <span
          className={`badge ${isCritical ? "badge--critical" : "badge--slack"}`}
        >
          {isCritical ? "CRITICAL" : `+${formatMs(slackNs)} slack`}
        </span>
      </div>
      <div className="sc-node__sub">
        <span>{graphNode.service}</span>
        <span className="sc-node__dot">•</span>
        <span>{graphNode.kind}</span>
      </div>
      <div className="sc-node__metrics">
        <div>
          <span className="metric-label">Excl</span>
          <span className="metric-value">{formatMs(exclNs)}</span>
        </div>
        <div>
          <span className="metric-label">Incl</span>
          <span className="metric-value">{formatMs(inclNs)}</span>
        </div>
      </div>
      <div className="sc-node__footer">
        <span className="pill">{graphNode.provenance}</span>
        <span className={`pill pill--status-${graphNode.status}`}>
          {graphNode.status}
        </span>
      </div>
      <Handle type="source" position={Position.Right} className="sc-handle" />
    </div>
  );
}

const nodeTypes = { scNode: ScNodeCard };

function edgeStrokeStyle(
  edgeType: EdgeType,
  isOnCriticalPath: boolean
): { stroke: string; strokeWidth: number; strokeDasharray?: string } {
  if (isOnCriticalPath && isBlockingEdge(edgeType)) {
    return { stroke: "#ef4444", strokeWidth: 3 };
  }
  switch (edgeType) {
    case "awaits":
      return { stroke: "#f59e0b", strokeWidth: 2 };
    case "follows_from":
      return { stroke: "#60a5fa", strokeWidth: 2 };
    case "resource_dependency":
      return { stroke: "#c084fc", strokeWidth: 2 };
    case "parent_of":
      return { stroke: "#64748b", strokeWidth: 1.5, strokeDasharray: "5 4" };
    case "message":
      return { stroke: "#2dd4bf", strokeWidth: 1.5, strokeDasharray: "6 3" };
    case "inferred":
      return { stroke: "#94a3b8", strokeWidth: 1.5, strokeDasharray: "2 4" };
  }
}

function computeLayeredPositions(
  detail: GraphDetailResponse
): Map<string, { x: number; y: number }> {
  const { graph } = detail;
  const nodeIds = graph.nodes.map((n) => n.id).sort();
  const preds = new Map<string, string[]>();
  const depth = new Map<string, number>();

  for (const id of nodeIds) {
    preds.set(id, []);
    depth.set(id, 0);
  }
  for (const e of graph.edges) {
    if (preds.has(e.target) && preds.has(e.source) && e.source !== e.target) {
      preds.get(e.target)!.push(e.source);
    }
  }

  // Relax longest-hop depth deterministically (capped to V iterations for safety)
  for (let iter = 0; iter < nodeIds.length; iter++) {
    let changed = false;
    for (const id of nodeIds) {
      const pList = preds.get(id) ?? [];
      for (const p of pList) {
        const candidate = (depth.get(p) ?? 0) + 1;
        if (candidate > (depth.get(id) ?? 0)) {
          depth.set(id, candidate);
          changed = true;
        }
      }
    }
    if (!changed) break;
  }

  const layers = new Map<number, string[]>();
  for (const id of nodeIds) {
    const d = depth.get(id) ?? 0;
    const list = layers.get(d) ?? [];
    list.push(id);
    layers.set(d, list);
  }

  const positions = new Map<string, { x: number; y: number }>();
  const colWidth = 300;
  const rowHeight = 165;

  for (const [col, ids] of [...layers.entries()].sort((a, b) => a[0] - b[0])) {
    ids.sort();
    const totalHeight = (ids.length - 1) * rowHeight;
    ids.forEach((id, idx) => {
      positions.set(id, {
        x: col * colWidth + 40,
        y: idx * rowHeight - totalHeight / 2 + 180,
      });
    });
  }

  return positions;
}

export interface DagCanvasProps {
  detail: GraphDetailResponse;
  selectedNodeId: string | null;
  onSelectNode: (nodeId: string | null) => void;
  logPlatform?: LogPlatformId;
  logBaseUrl?: string;
}

export function DagCanvas({
  detail,
  selectedNodeId,
  onSelectNode,
  logPlatform = "datadog",
  logBaseUrl,
}: DagCanvasProps) {
  const { graph, critical_path } = detail;
  const platformSpec = getLogPlatformSpec(logPlatform);
  const effectiveBaseUrl = logBaseUrl ?? platformSpec.defaultBaseUrl;

  const criticalEdgeKeys = useMemo(() => {
    const set = new Set<string>();
    const ids = critical_path.critical_path_node_ids;
    for (let i = 0; i < ids.length - 1; i++) {
      set.add(`${ids[i]}->${ids[i + 1]}`);
    }
    return set;
  }, [critical_path.critical_path_node_ids]);

  const { nodes, edges } = useMemo(() => {
    const positions = computeLayeredPositions(detail);

    const flowNodes: DagFlowNode[] = graph.nodes.map((n) => ({
      id: n.id,
      type: "scNode",
      position: positions.get(n.id) ?? { x: 0, y: 0 },
      data: {
        graphNode: n,
        timing: critical_path.node_timings[n.id],
        isSelected: selectedNodeId === n.id,
      },
    }));

    const flowEdges: Edge[] = graph.edges.map((e, index) => {
      const isCrit = criticalEdgeKeys.has(`${e.source}->${e.target}`);
      const style = edgeStrokeStyle(e.edge_type, isCrit);
      return {
        id: `e-${index}-${e.source}-${e.target}-${e.edge_type}`,
        source: e.source,
        target: e.target,
        label: e.edge_type,
        animated: isCrit && isBlockingEdge(e.edge_type),
        style,
        labelStyle: {
          fill: isCrit ? "#fca5a5" : "#cbd5e1",
          fontSize: 11,
          fontWeight: 600,
        },
        labelBgStyle: {
          fill: "#0f172a",
          fillOpacity: 0.9,
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: style.stroke,
        },
      };
    });

    return { nodes: flowNodes, edges: flowEdges };
  }, [detail, graph, critical_path, selectedNodeId, criticalEdgeKeys]);

  const selectedNode = useMemo(
    () => graph.nodes.find((n) => n.id === selectedNodeId) ?? null,
    [graph.nodes, selectedNodeId]
  );

  const selectedTiming = selectedNode
    ? critical_path.node_timings[selectedNode.id]
    : undefined;

  const connectedEdges = useMemo(() => {
    if (!selectedNode) return [];
    return graph.edges.filter(
      (e) => e.source === selectedNode.id || e.target === selectedNode.id
    );
  }, [graph.edges, selectedNode]);

  const traceLogLink = useMemo(
    () => buildExternalLogUrl(logPlatform, effectiveBaseUrl, graph.trace_id),
    [logPlatform, effectiveBaseUrl, graph.trace_id]
  );

  const spanLogLink = useMemo(() => {
    if (!selectedNode) return null;
    return buildExternalLogUrl(
      logPlatform,
      effectiveBaseUrl,
      graph.trace_id,
      selectedNode.span_id
    );
  }, [logPlatform, effectiveBaseUrl, graph.trace_id, selectedNode]);

  return (
    <div className="dag-layout">
      <div className="dag-canvas-wrap">
        <div className="dag-legend">
          <span className="legend-item">
            <span className="legend-swatch legend-swatch--critical" />
            Critical Path ({formatMs(critical_path.critical_path_duration_ns)})
          </span>
          <span className="legend-item">
            <span className="legend-swatch legend-swatch--awaits" />
            awaits
          </span>
          <span className="legend-item">
            <span className="legend-swatch legend-swatch--follows" />
            follows_from
          </span>
          <span className="legend-item">
            <span className="legend-swatch legend-swatch--nonblocking" />
            parent_of / message (non-blocking)
          </span>
        </div>

        <div className="dag-reactflow">
          <ReactFlow
            nodes={nodes}
            edges={edges}
            nodeTypes={nodeTypes}
            fitView
            fitViewOptions={{ padding: 0.2 }}
            onNodeClick={(_event, node) => onSelectNode(node.id)}
            onPaneClick={() => onSelectNode(null)}
            proOptions={{ hideAttribution: false }}
          >
            <Background color="#1e293b" gap={20} />
            <Controls />
            <MiniMap
              nodeColor={(node) => {
                const data = node.data as DagNodeData | undefined;
                return data?.timing?.is_critical ? "#ef4444" : "#38bdf8";
              }}
              maskColor="rgba(15, 23, 42, 0.75)"
            />
          </ReactFlow>
        </div>
      </div>

      <aside className="inspector-panel" aria-label="Evidence and Attributes Inspector">
        <div className="inspector-panel__header">
          <h3>Evidence &amp; Attributes Inspector</h3>
          {selectedNode && (
            <button
              type="button"
              className="btn btn--ghost btn--sm"
              onClick={() => onSelectNode(null)}
            >
              Close
            </button>
          )}
        </div>

        {!selectedNode ? (
          <div className="inspector-empty">
            <p>Click any node on the DAG canvas to inspect its timing schedule, sanitized attributes, edge evidence references, and epistemic provenance.</p>
            <div className="evidence-box">
              <h4>Trace Critical-Path Evidence</h4>
              <p className="evidence-claim">{critical_path.evidence.claim}</p>
              <dl className="kv-list">
                <dt>Evidence Class</dt>
                <dd>{critical_path.evidence.evidence_class}</dd>
                <dt>Confidence</dt>
                <dd>{critical_path.evidence.confidence}</dd>
                <dt>Algorithm</dt>
                <dd>{critical_path.evidence.algorithm_version}</dd>
                <dt>Source Ref</dt>
                <dd className="mono">{critical_path.evidence.source_ref}</dd>
              </dl>
              <div className="inspector-log-actions">
                {traceLogLink.url ? (
                  <a
                    href={traceLogLink.url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="btn btn--secondary btn--sm log-link-btn"
                  >
                    Open trace in {platformSpec.shortName} ↗
                  </a>
                ) : (
                  <span className="pill pill--warn">
                    {traceLogLink.error ?? "Invalid external log URL"}
                  </span>
                )}
              </div>
              {critical_path.evidence.limitations.length > 0 && (
                <div className="limitations-block">
                  <h5>Limitations</h5>
                  <ul>
                    {critical_path.evidence.limitations.map((lim, i) => (
                      <li key={i}>{lim}</li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          </div>
        ) : (
          <div className="inspector-content">
            <div className="inspector-section">
              <h4>Node Identity</h4>
              <dl className="kv-list">
                <dt>Node ID</dt>
                <dd className="mono">{selectedNode.id}</dd>
                <dt>Operation</dt>
                <dd className="mono">
                  {selectedNode.canonical_operation_id ?? "(none)"}
                </dd>
                <dt>Service</dt>
                <dd>{selectedNode.service}</dd>
                <dt>Kind</dt>
                <dd>{selectedNode.kind}</dd>
                <dt>Span ID</dt>
                <dd className="mono">{selectedNode.span_id}</dd>
                <dt>Host</dt>
                <dd>{selectedNode.host ?? "(unset)"}</dd>
                <dt>Status</dt>
                <dd>{selectedNode.status}</dd>
                <dt>Provenance</dt>
                <dd>{selectedNode.provenance}</dd>
              </dl>
              <div className="inspector-log-actions">
                {spanLogLink?.url ? (
                  <a
                    href={spanLogLink.url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="btn btn--secondary btn--sm log-link-btn"
                  >
                    Open span in {platformSpec.shortName} ↗
                  </a>
                ) : (
                  <span className="pill pill--warn">
                    {spanLogLink?.error ?? "Invalid external log URL"}
                  </span>
                )}
                {traceLogLink.url && (
                  <a
                    href={traceLogLink.url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="btn btn--ghost btn--sm log-link-btn"
                  >
                    Open trace in {platformSpec.shortName} ↗
                  </a>
                )}
              </div>
            </div>

            {selectedTiming && (
              <div className="inspector-section">
                <h4>Schedule &amp; Slack</h4>
                <dl className="kv-list">
                  <dt>Critical</dt>
                  <dd>
                    {selectedTiming.is_critical
                      ? selectedTiming.is_tie_critical
                        ? "YES (tie)"
                        : "YES"
                      : "No"}
                  </dd>
                  <dt>Exclusive</dt>
                  <dd className="mono">
                    {formatMs(selectedTiming.exclusive_duration_ns)}
                  </dd>
                  <dt>Inclusive</dt>
                  <dd className="mono">{formatMs(selectedTiming.duration_ns)}</dd>
                  <dt>Slack</dt>
                  <dd className="mono">{formatMs(selectedTiming.slack_ns)}</dd>
                  <dt>Earliest (ES → EF)</dt>
                  <dd className="mono">
                    {formatMs(selectedTiming.earliest_start_ns)} →{" "}
                    {formatMs(selectedTiming.earliest_finish_ns)}
                  </dd>
                  <dt>Latest (LS → LF)</dt>
                  <dd className="mono">
                    {formatMs(selectedTiming.latest_start_ns)} →{" "}
                    {formatMs(selectedTiming.latest_finish_ns)}
                  </dd>
                </dl>
              </div>
            )}

            <div className="inspector-section">
              <h4>Sanitized Attributes</h4>
              {Object.keys(selectedNode.attributes).length === 0 ? (
                <p className="muted">No attributes recorded.</p>
              ) : (
                <dl className="kv-list">
                  {Object.entries(selectedNode.attributes)
                    .sort(([a], [b]) => a.localeCompare(b))
                    .map(([k, v]) => (
                      <div key={k} className="kv-pair">
                        <dt className="mono">{k}</dt>
                        <dd className="mono">{v}</dd>
                      </div>
                    ))}
                </dl>
              )}
            </div>

            <div className="inspector-section">
              <h4>Connected Edges &amp; Evidence ({connectedEdges.length})</h4>
              {connectedEdges.length === 0 ? (
                <p className="muted">No connected edges.</p>
              ) : (
                <ul className="edge-list">
                  {connectedEdges.map((edge, idx) => (
                    <li key={`${edge.source}-${edge.target}-${idx}`}>
                      <div className="mono">
                        {edge.source} → {edge.target}
                      </div>
                      <div className="edge-meta">
                        <span className="pill">{edge.edge_type}</span>
                        <span className="pill">{edge.confidence}</span>
                        {edge.evidence_ref && (
                          <span className="mono muted">{edge.evidence_ref}</span>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        )}
      </aside>
    </div>
  );
}
