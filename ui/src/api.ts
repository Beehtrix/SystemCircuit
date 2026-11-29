import type {
  ApiErrorBody,
  AttributionReport,
  ComparisonApiRequest,
  ComparisonReport,
  EdgeType,
  GraphDetailResponse,
  GraphSnapshot,
  GraphWarning,
  HealthResponse,
  ListRunsResponse,
  NodeDurationOverride,
  NodeTiming,
  OperationAttribution,
  PathResult,
  RunManifest,
  SimulationApiRequest,
  SimulationResult,
} from "./types";

export const DEFAULT_SERVER_URL = "http://127.0.0.1:8090";

const SAFE_ID_PATTERN = /^[A-Za-z0-9._-]+$/;

export function assertSafeId(value: string, label: string): string {
  if (!value || !SAFE_ID_PATTERN.test(value) || value.includes("..")) {
    throw new Error(
      `Invalid ${label}: must match ^[A-Za-z0-9._-]+$ with no path traversal segments`
    );
  }
  return value;
}

export function normalizeBaseUrl(rawUrl: string): string {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (trimmed === "") {
    return "";
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error(`Invalid server URL: ${rawUrl}`);
  }
  const host = parsed.hostname.toLowerCase();
  const isLoopback =
    host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]";
  if (!isLoopback) {
    throw new Error(
      `Refusing non-loopback server URL "${rawUrl}". SystemCircuit UI enforces localhost-only API endpoints by default.`
    );
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error(`Unsupported protocol "${parsed.protocol}"`);
  }
  return trimmed;
}

async function requestJson<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await fetch(url, {
    ...init,
    headers: {
      Accept: "application/json",
      ...(init?.body ? { "Content-Type": "application/json" } : {}),
      ...(init?.headers ?? {}),
    },
  });

  if (!response.ok) {
    let detail = `${response.status} ${response.statusText}`;
    try {
      const body = (await response.json()) as Partial<ApiErrorBody>;
      if (body.code && body.error) {
        detail = `[${body.code}] ${body.error}`;
      }
    } catch {
      // Fallback to HTTP status text
    }
    throw new Error(detail);
  }

  return (await response.json()) as T;
}

export async function fetchHealth(baseUrl: string): Promise<HealthResponse> {
  const base = normalizeBaseUrl(baseUrl);
  return requestJson<HealthResponse>(`${base}/v1/health`);
}

export async function fetchRuns(baseUrl: string): Promise<ListRunsResponse> {
  const base = normalizeBaseUrl(baseUrl);
  return requestJson<ListRunsResponse>(`${base}/v1/runs`);
}

export async function fetchRunManifest(
  baseUrl: string,
  runId: string
): Promise<RunManifest> {
  const base = normalizeBaseUrl(baseUrl);
  const safeRun = assertSafeId(runId, "run_id");
  return requestJson<RunManifest>(
    `${base}/v1/runs/${encodeURIComponent(safeRun)}/manifest`
  );
}

export function extractTraceIdsFromManifest(manifest: RunManifest): string[] {
  const traceIds: string[] = [];
  for (const key of Object.keys(manifest.artifacts)) {
    const match = /^graphs\/([A-Za-z0-9._-]+)\.json$/.exec(key);
    if (match && match[1]) {
      traceIds.push(match[1]);
    }
  }
  return traceIds.sort();
}

export async function fetchGraphDetail(
  baseUrl: string,
  runId: string,
  traceId: string
): Promise<GraphDetailResponse> {
  const base = normalizeBaseUrl(baseUrl);
  const safeRun = assertSafeId(runId, "run_id");
  const safeTrace = assertSafeId(traceId, "trace_id");
  return requestJson<GraphDetailResponse>(
    `${base}/v1/runs/${encodeURIComponent(safeRun)}/graphs/${encodeURIComponent(safeTrace)}`
  );
}

export async function postComparison(
  baseUrl: string,
  payload: ComparisonApiRequest
): Promise<ComparisonReport> {
  const base = normalizeBaseUrl(baseUrl);
  assertSafeId(payload.baseline_run_id, "baseline_run_id");
  assertSafeId(payload.candidate_run_id, "candidate_run_id");
  return requestJson<ComparisonReport>(`${base}/v1/comparisons`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

export async function postSimulation(
  baseUrl: string,
  payload: SimulationApiRequest
): Promise<SimulationResult> {
  const base = normalizeBaseUrl(baseUrl);
  assertSafeId(payload.run_id, "run_id");
  assertSafeId(payload.trace_id, "trace_id");
  return requestJson<SimulationResult>(`${base}/v1/simulations`, {
    method: "POST",
    body: JSON.stringify(payload),
  });
}

export function nsToMs(ns: number): number {
  return ns / 1_000_000;
}

export function formatMs(ns: number): string {
  return `${(ns / 1_000_000).toFixed(2)} ms`;
}

export function formatSignedMs(ns: number): string {
  const ms = ns / 1_000_000;
  const sign = ms > 0 ? "+" : "";
  return `${sign}${ms.toFixed(2)} ms`;
}

export function isBlockingEdge(edgeType: EdgeType): boolean {
  return (
    edgeType === "follows_from" ||
    edgeType === "awaits" ||
    edgeType === "resource_dependency"
  );
}

/**
 * Embedded worked example matching `fixtures/synthetic/worked_example.json`:
 * Root 100ms: setup 10ms, parallel A=70ms & B=40ms, join+final 20ms.
 */
export const WORKED_EXAMPLE_SNAPSHOT: GraphSnapshot = {
  schema_version: "1.0.0",
  run_id: "run-synthetic-worked-example",
  trace_id: "00000000000000000000000000000001",
  source_revision: "0000000000000000000000000000000000000001",
  instrumentation_version: "systemcircuit-synthetic/1.0.0",
  workload_id: "workload-worked-example",
  clock_quality: "monotonic_local",
  completeness: "complete",
  sampling_policy: "always_on",
  nodes: [
    {
      id: "root_setup",
      canonical_operation_id: "order.setup",
      service: "order-api",
      kind: "server",
      span_id: "0000000000000101",
      start_utc_ns: 1700000000000000000,
      end_utc_ns: 1700000000010000000,
      duration_ns: 10_000_000,
      exclusive_duration_ns: 10_000_000,
      host: "local-bench-01",
      attributes: {
        "http.request.method": "POST",
        "http.route": "/orders",
        "systemcircuit.operation.id": "order.setup",
      },
      status: "ok",
      provenance: "OBSERVED",
    },
    {
      id: "branch_a",
      canonical_operation_id: "order.inventory",
      service: "inventory-service",
      kind: "client",
      span_id: "0000000000000102",
      start_utc_ns: 1700000000010000000,
      end_utc_ns: 1700000000080000000,
      duration_ns: 70_000_000,
      exclusive_duration_ns: 70_000_000,
      host: "local-bench-01",
      attributes: {
        "systemcircuit.operation.id": "order.inventory",
      },
      status: "ok",
      provenance: "OBSERVED",
    },
    {
      id: "branch_b",
      canonical_operation_id: "order.payment",
      service: "payment-service",
      kind: "client",
      span_id: "0000000000000103",
      start_utc_ns: 1700000000010000000,
      end_utc_ns: 1700000000050000000,
      duration_ns: 40_000_000,
      exclusive_duration_ns: 40_000_000,
      host: "local-bench-01",
      attributes: {
        "systemcircuit.operation.id": "order.payment",
      },
      status: "ok",
      provenance: "OBSERVED",
    },
    {
      id: "root_join_final",
      canonical_operation_id: "order.finalize",
      service: "order-api",
      kind: "internal",
      span_id: "0000000000000104",
      start_utc_ns: 1700000000080000000,
      end_utc_ns: 1700000000100000000,
      duration_ns: 20_000_000,
      exclusive_duration_ns: 20_000_000,
      host: "local-bench-01",
      attributes: {
        "systemcircuit.operation.id": "order.finalize",
      },
      status: "ok",
      provenance: "OBSERVED",
    },
  ],
  edges: [
    {
      source: "root_setup",
      target: "branch_a",
      edge_type: "follows_from",
      evidence_ref: "otel:span:0000000000000102",
      confidence: "exact",
    },
    {
      source: "root_setup",
      target: "branch_b",
      edge_type: "follows_from",
      evidence_ref: "otel:span:0000000000000103",
      confidence: "exact",
    },
    {
      source: "branch_a",
      target: "root_join_final",
      edge_type: "awaits",
      evidence_ref: "join:order.finalize:branch_a",
      confidence: "exact",
    },
    {
      source: "branch_b",
      target: "root_join_final",
      edge_type: "awaits",
      evidence_ref: "join:order.finalize:branch_b",
      confidence: "exact",
    },
  ],
  warnings: [],
  artifact_hashes: {},
};

/**
 * Deterministic offline topological DP critical-path and attribution engine
 * mirroring `crates/analysis` so local JSON uploads and the embedded worked example
 * work identically without a running server.
 */
export function analyzeSnapshotOffline(
  snapshot: GraphSnapshot,
  durationOverrides?: Map<string, number>
): GraphDetailResponse {
  const nodeMap = new Map(snapshot.nodes.map((n) => [n.id, n]));
  const nodeIds = [...nodeMap.keys()].sort();

  const preds = new Map<string, string[]>();
  const succs = new Map<string, string[]>();
  const inDegree = new Map<string, number>();

  for (const id of nodeIds) {
    preds.set(id, []);
    succs.set(id, []);
    inDegree.set(id, 0);
  }

  for (const edge of snapshot.edges) {
    if (!isBlockingEdge(edge.edge_type)) continue;
    if (!nodeMap.has(edge.source) || !nodeMap.has(edge.target)) continue;
    if (edge.source === edge.target) continue;
    const sList = succs.get(edge.source)!;
    if (!sList.includes(edge.target)) {
      sList.push(edge.target);
      preds.get(edge.target)!.push(edge.source);
      inDegree.set(edge.target, (inDegree.get(edge.target) ?? 0) + 1);
    }
  }

  for (const id of nodeIds) {
    preds.get(id)!.sort();
    succs.get(id)!.sort();
  }

  // Kahn's topological sort (deterministic lexicographic tie-breaking)
  const queue = nodeIds.filter((id) => (inDegree.get(id) ?? 0) === 0);
  const topo: string[] = [];
  while (queue.length > 0) {
    queue.sort();
    const current = queue.shift()!;
    topo.push(current);
    for (const next of succs.get(current) ?? []) {
      const deg = (inDegree.get(next) ?? 0) - 1;
      inDegree.set(next, deg);
      if (deg === 0) {
        queue.push(next);
      }
    }
  }

  // Fallback for any nodes in a cycle (should not happen in valid DAGs)
  for (const id of nodeIds) {
    if (!topo.includes(id)) topo.push(id);
  }

  const weightOf = (id: string): number => {
    if (durationOverrides?.has(id)) {
      return Math.max(0, Math.round(durationOverrides.get(id)!));
    }
    const n = nodeMap.get(id)!;
    return n.exclusive_duration_ns ?? n.duration_ns;
  };

  const es = new Map<string, number>();
  const ef = new Map<string, number>();
  const bestPred = new Map<string, string | null>();
  const predTie = new Map<string, boolean>();

  for (const id of topo) {
    let maxPredEf = 0;
    let chosen: string | null = null;
    let tie = false;
    for (const p of preds.get(id) ?? []) {
      const pEf = ef.get(p) ?? 0;
      if (chosen === null || pEf > maxPredEf) {
        maxPredEf = pEf;
        chosen = p;
        tie = false;
      } else if (pEf === maxPredEf) {
        tie = true;
      }
    }
    const w = weightOf(id);
    es.set(id, maxPredEf);
    ef.set(id, maxPredEf + w);
    bestPred.set(id, chosen);
    predTie.set(id, tie);
  }

  let cpDuration = 0;
  let endNode: string | null = null;
  let endTie = false;
  for (const id of topo) {
    const val = ef.get(id) ?? 0;
    if (endNode === null || val > cpDuration) {
      cpDuration = val;
      endNode = id;
      endTie = false;
    } else if (val === cpDuration && val > 0) {
      endTie = true;
    }
  }

  const lf = new Map<string, number>();
  const ls = new Map<string, number>();
  for (let i = topo.length - 1; i >= 0; i--) {
    const id = topo[i]!;
    const sList = succs.get(id) ?? [];
    let minSuccLs = cpDuration;
    if (sList.length > 0) {
      minSuccLs = Math.min(...sList.map((s) => ls.get(s) ?? cpDuration));
    }
    const w = weightOf(id);
    lf.set(id, minSuccLs);
    ls.set(id, Math.max(0, minSuccLs - w));
  }

  const criticalPathNodeIds: string[] = [];
  let cursor = endNode;
  const visited = new Set<string>();
  while (cursor && !visited.has(cursor)) {
    visited.add(cursor);
    criticalPathNodeIds.push(cursor);
    cursor = bestPred.get(cursor) ?? null;
  }
  criticalPathNodeIds.reverse();

  const hasCriticalPathTies =
    endTie || criticalPathNodeIds.some((id) => predTie.get(id) === true);

  const nodeTimings: Record<string, NodeTiming> = {};
  for (const id of nodeIds) {
    const node = nodeMap.get(id)!;
    const w = weightOf(id);
    const earliestStart = es.get(id) ?? 0;
    const earliestFinish = ef.get(id) ?? w;
    const latestStart = ls.get(id) ?? earliestStart;
    const latestFinish = lf.get(id) ?? earliestFinish;
    const slack = Math.max(0, latestStart - earliestStart);
    const isCritical = slack === 0 && cpDuration > 0;
    nodeTimings[id] = {
      node_id: id,
      canonical_operation_id: node.canonical_operation_id ?? null,
      service: node.service,
      duration_ns: durationOverrides?.has(id) ? w : node.duration_ns,
      exclusive_duration_ns: w,
      earliest_start_ns: earliestStart,
      earliest_finish_ns: earliestFinish,
      latest_start_ns: latestStart,
      latest_finish_ns: latestFinish,
      slack_ns: slack,
      is_critical: isCritical,
      is_tie_critical: isCritical && hasCriticalPathTies,
    };
  }

  let observedWall = cpDuration;
  if (snapshot.nodes.length > 0 && !durationOverrides) {
    const minStart = Math.min(...snapshot.nodes.map((n) => n.start_utc_ns));
    const maxEnd = Math.max(...snapshot.nodes.map((n) => n.end_utc_ns));
    observedWall = Math.max(0, maxEnd - minStart);
  }
  const unexplainedGap = Math.max(0, observedWall - cpDuration);
  const isLowerBoundOnly =
    snapshot.completeness !== "complete" ||
    snapshot.clock_quality === "unsynchronized_skew_suspected" ||
    snapshot.clock_quality === "unknown";

  const warnings: GraphWarning[] = [...snapshot.warnings];
  if (isLowerBoundOnly) {
    warnings.push({
      code: "LOWER_BOUND_ONLY",
      message:
        "Graph completeness or clock quality is degraded; critical-path result is a lower bound only.",
      node_ids: [],
    });
  }
  if (hasCriticalPathTies) {
    warnings.push({
      code: "CRITICAL_PATH_TIE",
      message:
        "Multiple distinct critical paths of equal maximum length exist in this DAG.",
      node_ids: criticalPathNodeIds,
    });
  }

  const pathResult: PathResult = {
    trace_id: snapshot.trace_id,
    outcome_node_id: endNode,
    critical_path_duration_ns: cpDuration,
    observed_wall_duration_ns: observedWall,
    unexplained_gap_ns: unexplainedGap,
    is_lower_bound_only: isLowerBoundOnly,
    has_critical_path_ties: hasCriticalPathTies,
    critical_path_node_ids: criticalPathNodeIds,
    node_timings: nodeTimings,
    completeness: snapshot.completeness,
    clock_quality: snapshot.clock_quality,
    warnings,
    evidence: {
      schema_version: "1.0.0",
      evidence_id: `offline-cp-${snapshot.trace_id}`,
      evidence_class: "DERIVED",
      claim: `Deterministic topological DP critical path is ${formatMs(cpDuration)} across ${criticalPathNodeIds.length} nodes.`,
      source_ref: `run:${snapshot.run_id}/trace:${snapshot.trace_id}`,
      source_hash: { algorithm: "sha256", value: "0".repeat(64) },
      algorithm_version: "systemcircuit-ui-offline/1.0.0",
      created_at_utc_ns: Date.now() * 1_000_000,
      confidence: isLowerBoundOnly ? "medium" : "exact",
      coverage_bps: snapshot.completeness === "complete" ? 10_000 : null,
      uncertainty_ns: unexplainedGap > 0 ? unexplainedGap : 0,
      limitations: [
        "Offline browser computation mirrors systemcircuit-analysis blocking edge semantics.",
        "Critical-path analysis reflects observed dependencies only; verify causal changes experimentally.",
      ],
      metadata: {
        mode: "offline-browser",
      },
    },
  };

  // Zero-double-counting attribution
  const cpSet = new Set(criticalPathNodeIds);
  const opAcc = new Map<string, OperationAttribution>();
  let totalExclusiveNs = 0;

  for (const node of snapshot.nodes) {
    const opId = node.canonical_operation_id || node.id;
    const excl = weightOf(node.id);
    const incl = durationOverrides?.has(node.id) ? excl : node.duration_ns;
    totalExclusiveNs += excl;

    const existing = opAcc.get(opId) ?? {
      operation_id: opId,
      node_count: 0,
      total_inclusive_ns: 0,
      total_exclusive_ns: 0,
      critical_path_exclusive_ns: 0,
      noncritical_exclusive_ns: 0,
      critical_share_bps: 0,
    };
    existing.node_count += 1;
    existing.total_inclusive_ns += incl;
    existing.total_exclusive_ns += excl;
    if (cpSet.has(node.id)) {
      existing.critical_path_exclusive_ns += excl;
    } else {
      existing.noncritical_exclusive_ns += excl;
    }
    opAcc.set(opId, existing);
  }

  const operations = [...opAcc.values()]
    .map((op) => ({
      ...op,
      critical_share_bps:
        cpDuration > 0
          ? Math.round((op.critical_path_exclusive_ns * 10_000) / cpDuration)
          : 0,
    }))
    .sort((a, b) => {
      if (b.critical_path_exclusive_ns !== a.critical_path_exclusive_ns) {
        return b.critical_path_exclusive_ns - a.critical_path_exclusive_ns;
      }
      return a.operation_id.localeCompare(b.operation_id);
    });

  const attribution: AttributionReport = {
    trace_id: snapshot.trace_id,
    total_exclusive_ns: totalExclusiveNs,
    critical_path_duration_ns: cpDuration,
    operations,
    warnings,
    evidence: {
      schema_version: "1.0.0",
      evidence_id: `offline-attr-${snapshot.trace_id}`,
      evidence_class: "DERIVED",
      claim: `Zero-double-counting operation attribution across ${operations.length} operations (total exclusive ${formatMs(totalExclusiveNs)}).`,
      source_ref: `run:${snapshot.run_id}/trace:${snapshot.trace_id}`,
      source_hash: { algorithm: "sha256", value: "0".repeat(64) },
      algorithm_version: "systemcircuit-ui-offline/1.0.0",
      created_at_utc_ns: Date.now() * 1_000_000,
      confidence: isLowerBoundOnly ? "medium" : "exact",
      coverage_bps: snapshot.completeness === "complete" ? 10_000 : null,
      uncertainty_ns: 0,
      limitations: [
        "Sum of critical and non-critical exclusive durations equals total exclusive duration.",
      ],
      metadata: { mode: "offline-browser" },
    },
  };

  return {
    graph: snapshot,
    critical_path: pathResult,
    attribution,
  };
}

export function simulateOffline(
  snapshot: GraphSnapshot,
  overrides: NodeDurationOverride[]
): SimulationResult {
  const baseline = analyzeSnapshotOffline(snapshot).critical_path;
  const overrideMap = new Map<string, number>();
  for (const ov of overrides) {
    overrideMap.set(ov.node_id, ov.target_duration_ns);
  }
  const simulated = analyzeSnapshotOffline(snapshot, overrideMap).critical_path;

  const baselineNodes = baseline.critical_path_node_ids;
  const simNodes = simulated.critical_path_node_ids;
  const pathSwitched =
    baselineNodes.length !== simNodes.length ||
    baselineNodes.some((id, idx) => simNodes[idx] !== id);

  return {
    schema_version: "1.0.0",
    request_id: `offline-sim-${Date.now()}`,
    provenance: "SIMULATED",
    completeness: snapshot.completeness,
    baseline_critical_path_ns: baseline.critical_path_duration_ns,
    simulated_critical_path_ns: simulated.critical_path_duration_ns,
    predicted_savings_ns:
      baseline.critical_path_duration_ns - simulated.critical_path_duration_ns,
    baseline_critical_nodes: baselineNodes,
    simulated_critical_nodes: simNodes,
    path_switched: pathSwitched,
    assumptions: [
      "DAG topology and blocking dependency edges remain fixed (no structural re-routing).",
      "Workload arrival rate, concurrency level, and input distribution remain constant.",
      "Downstream shared resources (CPU, DB pools, locks, network) do not experience new contention.",
      "All simulated operations complete with the same outcome status (no new retries or failures).",
      "Conditional estimate only — validate with an authorized controlled A/B experiment before claiming causal gains.",
    ],
    warnings: simulated.warnings,
    artifact_hashes: snapshot.artifact_hashes,
  };
}

export const OFFLINE_SAMPLE_COMPARISON: ComparisonReport = {
  schema_version: "1.0.0",
  report_id: "cmp-offline-demo-csharp-vs-rust",
  baseline_run_id: "run-baseline-csharp-v1",
  candidate_run_id: "run-candidate-rust-v2",
  baseline_revision: "a1b2c3d4e5f6",
  candidate_revision: "f6e5d4c3b2a1",
  scenario_id: "order-checkout-parallel",
  workload_id: "workload-worked-example",
  provenance: "DERIVED",
  completeness: "complete",
  matched_success_baseline: {
    sample_count: 50,
    min_ns: 94_000_000,
    p50_ns: 100_000_000,
    p95_ns: 118_000_000,
    p99_ns: 132_000_000,
    max_ns: 141_000_000,
  },
  matched_success_candidate: {
    sample_count: 48,
    min_ns: 62_000_000,
    p50_ns: 70_000_000,
    p95_ns: 84_000_000,
    p99_ns: 95_000_000,
    max_ns: 102_000_000,
  },
  all_outcomes_baseline: {
    sample_count: 50,
    min_ns: 94_000_000,
    p50_ns: 100_000_000,
    p95_ns: 118_000_000,
    p99_ns: 132_000_000,
    max_ns: 141_000_000,
  },
  all_outcomes_candidate: {
    sample_count: 50,
    min_ns: 12_000_000,
    p50_ns: 70_000_000,
    p95_ns: 88_000_000,
    p99_ns: 190_000_000,
    max_ns: 210_000_000,
  },
  mappings: [
    {
      canonical_operation_id: "order.inventory",
      baseline_span_names: ["OrderController.CheckInventoryAsync"],
      candidate_span_names: ["inventory::reserve_batch"],
      mapping_notes: "Mapped C# inventory call to Rust async reservation span.",
    },
  ],
  operation_comparisons: [
    {
      canonical_operation_id: "order.setup",
      status: "matched",
      baseline_exclusive_ns: {
        sample_count: 50,
        min_ns: 9_000_000,
        p50_ns: 10_000_000,
        p95_ns: 12_000_000,
        p99_ns: 14_000_000,
        max_ns: 15_000_000,
      },
      candidate_exclusive_ns: {
        sample_count: 48,
        min_ns: 7_500_000,
        p50_ns: 8_000_000,
        p95_ns: 9_500_000,
        p99_ns: 11_000_000,
        max_ns: 12_000_000,
      },
      delta_p50_ns: -2_000_000,
      delta_p95_ns: -2_500_000,
      baseline_critical_path_ns: 10_000_000,
      candidate_critical_path_ns: 8_000_000,
      confidence: "exact",
    },
    {
      canonical_operation_id: "order.inventory",
      status: "matched",
      baseline_exclusive_ns: {
        sample_count: 50,
        min_ns: 65_000_000,
        p50_ns: 70_000_000,
        p95_ns: 82_000_000,
        p99_ns: 90_000_000,
        max_ns: 96_000_000,
      },
      candidate_exclusive_ns: {
        sample_count: 48,
        min_ns: 24_000_000,
        p50_ns: 28_000_000,
        p95_ns: 35_000_000,
        p99_ns: 41_000_000,
        max_ns: 45_000_000,
      },
      delta_p50_ns: -42_000_000,
      delta_p95_ns: -47_000_000,
      baseline_critical_path_ns: 70_000_000,
      candidate_critical_path_ns: 0,
      confidence: "high",
    },
    {
      canonical_operation_id: "order.payment",
      status: "matched",
      baseline_exclusive_ns: {
        sample_count: 50,
        min_ns: 38_000_000,
        p50_ns: 40_000_000,
        p95_ns: 46_000_000,
        p99_ns: 52_000_000,
        max_ns: 55_000_000,
      },
      candidate_exclusive_ns: {
        sample_count: 48,
        min_ns: 41_000_000,
        p50_ns: 44_000_000,
        p95_ns: 51_000_000,
        p99_ns: 58_000_000,
        max_ns: 61_000_000,
      },
      delta_p50_ns: 4_000_000,
      delta_p95_ns: 5_000_000,
      baseline_critical_path_ns: 0,
      candidate_critical_path_ns: 44_000_000,
      confidence: "high",
    },
    {
      canonical_operation_id: "order.finalize",
      status: "matched",
      baseline_exclusive_ns: {
        sample_count: 50,
        min_ns: 18_000_000,
        p50_ns: 20_000_000,
        p95_ns: 24_000_000,
        p99_ns: 28_000_000,
        max_ns: 31_000_000,
      },
      candidate_exclusive_ns: {
        sample_count: 48,
        min_ns: 16_000_000,
        p50_ns: 18_000_000,
        p95_ns: 21_000_000,
        p99_ns: 25_000_000,
        max_ns: 27_000_000,
      },
      delta_p50_ns: -2_000_000,
      delta_p95_ns: -3_000_000,
      baseline_critical_path_ns: 20_000_000,
      candidate_critical_path_ns: 18_000_000,
      confidence: "exact",
    },
    {
      canonical_operation_id: "order.audit_ledger",
      status: "candidate_only",
      baseline_exclusive_ns: null,
      candidate_exclusive_ns: {
        sample_count: 48,
        min_ns: 2_000_000,
        p50_ns: 3_500_000,
        p95_ns: 5_000_000,
        p99_ns: 7_000_000,
        max_ns: 8_000_000,
      },
      delta_p50_ns: null,
      delta_p95_ns: null,
      baseline_critical_path_ns: null,
      candidate_critical_path_ns: 0,
      confidence: "medium",
    },
  ],
  unmatched_baseline_operations: [],
  unmatched_candidate_operations: ["order.audit_ledger"],
  warnings: [
    {
      code: "CANDIDATE_ERROR_RATE_INCREASED",
      message:
        "Outcome stratification warning: candidate had 2 failed traces (4.0% error rate) vs 0 in baseline (0.0%). Do not judge speedup on matched_success alone.",
      node_ids: [],
    },
    {
      code: "UNMATCHED_CANDIDATE_OPERATION",
      message:
        "Candidate introduces unmapped operation 'order.audit_ledger' not present in baseline.",
      node_ids: [],
    },
  ],
  evidence_refs: ["evidence:offline-demo-cmp-001"],
  artifact_hashes: {},
};
