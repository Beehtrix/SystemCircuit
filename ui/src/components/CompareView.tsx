import { useState, type ChangeEvent } from "react";
import {
  OFFLINE_SAMPLE_COMPARISON,
  formatMs,
  formatSignedMs,
  postComparison,
} from "../api";
import type { ComparisonReport, LatencyDistributionNs } from "../types";

export interface CompareViewProps {
  mode: "live" | "offline";
  serverUrl: string;
  availableRuns: string[];
}

function DistCard({
  title,
  dist,
}: {
  title: string;
  dist?: LatencyDistributionNs | null;
}) {
  return (
    <div className="dist-card">
      <h4>{title}</h4>
      {!dist ? (
        <p className="muted">No samples available</p>
      ) : (
        <dl className="kv-list">
          <dt>Samples</dt>
          <dd className="mono">{dist.sample_count}</dd>
          <dt>p50</dt>
          <dd className="mono">{formatMs(dist.p50_ns)}</dd>
          <dt>p95</dt>
          <dd className="mono">{formatMs(dist.p95_ns)}</dd>
          <dt>p99</dt>
          <dd className="mono">{formatMs(dist.p99_ns)}</dd>
          <dt>Min / Max</dt>
          <dd className="mono">
            {formatMs(dist.min_ns)} / {formatMs(dist.max_ns)}
          </dd>
        </dl>
      )}
    </div>
  );
}

export function CompareView({
  mode,
  serverUrl,
  availableRuns,
}: CompareViewProps) {
  const [baselineRunId, setBaselineRunId] = useState(availableRuns[0] ?? "");
  const [candidateRunId, setCandidateRunId] = useState(
    availableRuns[1] ?? availableRuns[0] ?? ""
  );
  const [report, setReport] = useState<ComparisonReport>(
    OFFLINE_SAMPLE_COMPARISON
  );
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function handleRunComparison() {
    setError(null);
    if (!baselineRunId || !candidateRunId) {
      setError("Select both baseline and candidate run IDs.");
      return;
    }
    setLoading(true);
    try {
      const result = await postComparison(serverUrl, {
        baseline_run_id: baselineRunId,
        candidate_run_id: candidateRunId,
        mapping: [],
      });
      setReport(result);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }

  function handleFileUpload(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) return;
    setError(null);
    const reader = new FileReader();
    reader.onload = () => {
      try {
        const parsed = JSON.parse(String(reader.result)) as ComparisonReport;
        if (
          !parsed ||
          typeof parsed !== "object" ||
          !Array.isArray(parsed.operation_comparisons)
        ) {
          throw new Error(
            "Uploaded file is not a valid ComparisonReport v1 JSON document."
          );
        }
        setReport(parsed);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    };
    reader.readAsText(file);
    event.target.value = "";
  }

  return (
    <div className="compare-page">
      <section className="card">
        <div className="card__header">
          <div>
            <h3>Side-by-Side Run Comparison</h3>
            <p className="muted">
              Compares baseline vs candidate operation latencies with explicit
              outcome stratification and unmatched operation visibility.
            </p>
          </div>
          <div className="toolbar-actions">
            <label className="btn btn--secondary btn--sm file-label">
              Upload Comparison JSON
              <input
                type="file"
                accept=".json,application/json"
                onChange={handleFileUpload}
              />
            </label>
            <button
              type="button"
              className="btn btn--ghost btn--sm"
              onClick={() => {
                setError(null);
                setReport(OFFLINE_SAMPLE_COMPARISON);
              }}
            >
              Load Demo Comparison
            </button>
          </div>
        </div>

        {mode === "live" && (
          <div className="compare-controls">
            <label>
              Baseline Run
              <select
                value={baselineRunId}
                onChange={(e) => setBaselineRunId(e.target.value)}
              >
                <option value="">-- select baseline --</option>
                {availableRuns.map((id) => (
                  <option key={id} value={id}>
                    {id}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Candidate Run
              <select
                value={candidateRunId}
                onChange={(e) => setCandidateRunId(e.target.value)}
              >
                <option value="">-- select candidate --</option>
                {availableRuns.map((id) => (
                  <option key={id} value={id}>
                    {id}
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              className="btn btn--primary"
              disabled={loading}
              onClick={() => void handleRunComparison()}
            >
              {loading ? "Comparing..." : "Compare via POST /v1/comparisons"}
            </button>
          </div>
        )}

        {error && <div className="alert alert--error">{error}</div>}

        <div className="compare-meta">
          <span>
            <strong>Baseline:</strong>{" "}
            <span className="mono">{report.baseline_run_id}</span> (
            {report.baseline_revision})
          </span>
          <span>
            <strong>Candidate:</strong>{" "}
            <span className="mono">{report.candidate_run_id}</span> (
            {report.candidate_revision})
          </span>
          <span>
            <strong>Completeness:</strong>{" "}
            <span className="pill">{report.completeness}</span>
          </span>
          <span>
            <strong>Provenance:</strong>{" "}
            <span className="pill">{report.provenance}</span>
          </span>
        </div>

        {report.warnings.length > 0 && (
          <div className="alert alert--warning">
            <strong>
              Outcome Stratification &amp; Alignment Warnings (
              {report.warnings.length})
            </strong>
            <ul>
              {report.warnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`}>
                  <span className="mono">[{w.code}]</span> {w.message}
                </li>
              ))}
            </ul>
          </div>
        )}

        <div className="dist-grid">
          <DistCard
            title="Matched Success — Baseline"
            dist={report.matched_success_baseline}
          />
          <DistCard
            title="Matched Success — Candidate"
            dist={report.matched_success_candidate}
          />
          <DistCard
            title="All Outcomes (Incl. Errors) — Baseline"
            dist={report.all_outcomes_baseline}
          />
          <DistCard
            title="All Outcomes (Incl. Errors) — Candidate"
            dist={report.all_outcomes_candidate}
          />
        </div>
      </section>

      {(report.unmatched_baseline_operations.length > 0 ||
        report.unmatched_candidate_operations.length > 0) && (
        <section className="card">
          <h3>Unmatched Operations (Never Hidden)</h3>
          <div className="unmatched-grid">
            <div>
              <h4>Baseline-Only Operations</h4>
              {report.unmatched_baseline_operations.length === 0 ? (
                <p className="muted">None</p>
              ) : (
                <ul>
                  {report.unmatched_baseline_operations.map((op) => (
                    <li key={op} className="mono">
                      {op}
                    </li>
                  ))}
                </ul>
              )}
            </div>
            <div>
              <h4>Candidate-Only Operations</h4>
              {report.unmatched_candidate_operations.length === 0 ? (
                <p className="muted">None</p>
              ) : (
                <ul>
                  {report.unmatched_candidate_operations.map((op) => (
                    <li key={op} className="mono">
                      {op}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        </section>
      )}

      <section className="card">
        <h3>Per-Operation Latency Deltas</h3>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Operation</th>
                <th>Status</th>
                <th>Baseline p50</th>
                <th>Candidate p50</th>
                <th>Delta p50</th>
                <th>Delta p95</th>
                <th>Confidence</th>
              </tr>
            </thead>
            <tbody>
              {report.operation_comparisons.map((op) => {
                const deltaP50Class =
                  op.delta_p50_ns == null
                    ? ""
                    : op.delta_p50_ns > 0
                      ? "delta-regression"
                      : op.delta_p50_ns < 0
                        ? "delta-improvement"
                        : "";
                const deltaP95Class =
                  op.delta_p95_ns == null
                    ? ""
                    : op.delta_p95_ns > 0
                      ? "delta-regression"
                      : op.delta_p95_ns < 0
                        ? "delta-improvement"
                        : "";

                return (
                  <tr key={op.canonical_operation_id}>
                    <td className="mono">{op.canonical_operation_id}</td>
                    <td>
                      <span className={`pill pill--match-${op.status}`}>
                        {op.status}
                      </span>
                    </td>
                    <td className="mono">
                      {op.baseline_exclusive_ns
                        ? formatMs(op.baseline_exclusive_ns.p50_ns)
                        : "—"}
                    </td>
                    <td className="mono">
                      {op.candidate_exclusive_ns
                        ? formatMs(op.candidate_exclusive_ns.p50_ns)
                        : "—"}
                    </td>
                    <td className={`mono ${deltaP50Class}`}>
                      {op.delta_p50_ns != null
                        ? formatSignedMs(op.delta_p50_ns)
                        : "—"}
                    </td>
                    <td className={`mono ${deltaP95Class}`}>
                      {op.delta_p95_ns != null
                        ? formatSignedMs(op.delta_p95_ns)
                        : "—"}
                    </td>
                    <td>{op.confidence}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}
