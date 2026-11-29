import { useMemo } from "react";
import { formatMs } from "../api";
import type { GraphDetailResponse } from "../types";

export interface WaterfallViewProps {
  detail: GraphDetailResponse;
  selectedNodeId: string | null;
  onSelectNode: (nodeId: string) => void;
}

export function WaterfallView({
  detail,
  selectedNodeId,
  onSelectNode,
}: WaterfallViewProps) {
  const { graph, critical_path, attribution } = detail;

  const totalScaleNs = Math.max(
    critical_path.critical_path_duration_ns,
    critical_path.observed_wall_duration_ns,
    1
  );

  const rows = useMemo(() => {
    return graph.nodes
      .map((node) => ({
        node,
        timing: critical_path.node_timings[node.id],
      }))
      .sort((a, b) => {
        const esA = a.timing?.earliest_start_ns ?? 0;
        const esB = b.timing?.earliest_start_ns ?? 0;
        if (esA !== esB) return esA - esB;
        return a.node.id.localeCompare(b.node.id);
      });
  }, [graph.nodes, critical_path.node_timings]);

  return (
    <div className="waterfall-page">
      <section className="card">
        <div className="card__header">
          <div>
            <h3>Execution Waterfall (Exclusive vs Inclusive &amp; Slack)</h3>
            <p className="muted">
              Critical Path: <strong>{formatMs(critical_path.critical_path_duration_ns)}</strong>{" "}
              | Observed Wall: <strong>{formatMs(critical_path.observed_wall_duration_ns)}</strong>{" "}
              | Unexplained Gap: <strong>{formatMs(critical_path.unexplained_gap_ns)}</strong>
            </p>
          </div>
          <div className="waterfall-legend">
            <span className="legend-item">
              <span className="legend-swatch legend-swatch--critical" />
              Critical Exclusive
            </span>
            <span className="legend-item">
              <span className="legend-swatch legend-swatch--follows" />
              Non-Critical Exclusive
            </span>
            <span className="legend-item">
              <span className="legend-swatch legend-swatch--inclusive" />
              Inclusive Envelope
            </span>
            <span className="legend-item">
              <span className="legend-swatch legend-swatch--slack" />
              Schedule Slack
            </span>
          </div>
        </div>

        <div className="waterfall-list">
          {rows.map(({ node, timing }) => {
            const es = timing?.earliest_start_ns ?? 0;
            const excl =
              timing?.exclusive_duration_ns ??
              node.exclusive_duration_ns ??
              node.duration_ns;
            const incl = node.duration_ns;
            const slack = timing?.slack_ns ?? 0;
            const isCritical = timing?.is_critical ?? false;

            const leftPct = (es / totalScaleNs) * 100;
            const exclPct = Math.max(0.8, (excl / totalScaleNs) * 100);
            const inclPct = Math.max(exclPct, (incl / totalScaleNs) * 100);
            const slackLeftPct = ((es + excl) / totalScaleNs) * 100;
            const slackPct = (slack / totalScaleNs) * 100;

            return (
              <div
                key={node.id}
                role="button"
                tabIndex={0}
                onClick={() => onSelectNode(node.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onSelectNode(node.id);
                  }
                }}
                className={`waterfall-row ${
                  selectedNodeId === node.id ? "waterfall-row--selected" : ""
                }`}
              >
                <div className="waterfall-row__label">
                  <div className="waterfall-row__title">
                    <span className="mono">
                      {node.canonical_operation_id ?? node.id}
                    </span>
                    {isCritical && (
                      <span className="badge badge--critical">CRIT</span>
                    )}
                  </div>
                  <div className="muted small">
                    {node.service} • excl {formatMs(excl)} / incl{" "}
                    {formatMs(incl)} / slack {formatMs(slack)}
                  </div>
                </div>
                <div className="waterfall-row__track">
                  <div
                    className="wf-bar wf-bar--inclusive"
                    style={{
                      left: `${Math.min(leftPct, 100)}%`,
                      width: `${Math.min(inclPct, 100 - leftPct)}%`,
                    }}
                    title={`Inclusive: ${formatMs(incl)}`}
                  />
                  <div
                    className={`wf-bar ${
                      isCritical ? "wf-bar--critical" : "wf-bar--exclusive"
                    }`}
                    style={{
                      left: `${Math.min(leftPct, 100)}%`,
                      width: `${Math.min(exclPct, 100 - leftPct)}%`,
                    }}
                    title={`Exclusive: ${formatMs(excl)}`}
                  />
                  {slack > 0 && (
                    <div
                      className="wf-bar wf-bar--slack"
                      style={{
                        left: `${Math.min(slackLeftPct, 100)}%`,
                        width: `${Math.min(slackPct, 100 - slackLeftPct)}%`,
                      }}
                      title={`Slack: ${formatMs(slack)}`}
                    />
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </section>

      <section className="card">
        <div className="card__header">
          <div>
            <h3>Zero-Double-Counting Operation Attribution</h3>
            <p className="muted">
              Total Exclusive:{" "}
              <strong>{formatMs(attribution.total_exclusive_ns)}</strong> |
              Critical Path:{" "}
              <strong>{formatMs(attribution.critical_path_duration_ns)}</strong>
            </p>
          </div>
        </div>

        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Canonical Operation</th>
                <th>Nodes</th>
                <th>Inclusive</th>
                <th>Total Exclusive</th>
                <th>Critical Exclusive</th>
                <th>Non-Critical Exclusive</th>
                <th>Critical Share</th>
              </tr>
            </thead>
            <tbody>
              {attribution.operations.map((op) => (
                <tr key={op.operation_id}>
                  <td className="mono">{op.operation_id}</td>
                  <td>{op.node_count}</td>
                  <td className="mono">{formatMs(op.total_inclusive_ns)}</td>
                  <td className="mono">{formatMs(op.total_exclusive_ns)}</td>
                  <td className="mono">
                    {formatMs(op.critical_path_exclusive_ns)}
                  </td>
                  <td className="mono">
                    {formatMs(op.noncritical_exclusive_ns)}
                  </td>
                  <td className="mono">
                    {(op.critical_share_bps / 100).toFixed(2)}%
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}
