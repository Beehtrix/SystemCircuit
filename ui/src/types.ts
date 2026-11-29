export type ClockQuality =
  | "monotonic_local"
  | "synchronized_utc"
  | "unsynchronized_skew_suspected"
  | "unknown";

export type CompletenessStatus =
  | "complete"
  | "partial_missing_spans"
  | "sampled"
  | "incomplete_unknown_gap";

export type ConfidenceClass = "exact" | "high" | "medium" | "low" | "unknown";

export type EdgeType =
  | "parent_of"
  | "follows_from"
  | "awaits"
  | "message"
  | "resource_dependency"
  | "inferred";

export type EvidenceClass =
  | "OBSERVED"
  | "DERIVED"
  | "HYPOTHESIS"
  | "SIMULATED"
  | "EXPERIMENTAL";

export type NodeStatus = "ok" | "error" | "unset" | "unknown";

export type ComparisonNodeStatus =
  | "matched"
  | "baseline_only"
  | "candidate_only"
  | "unmatched";

export interface ArtifactHash {
  algorithm: string;
  value: string;
}

export interface GraphWarning {
  code: string;
  message: string;
  node_ids: string[];
}

export interface GraphNode {
  id: string;
  canonical_operation_id?: string | null;
  service: string;
  kind: string;
  span_id: string;
  start_utc_ns: number;
  end_utc_ns: number;
  duration_ns: number;
  exclusive_duration_ns?: number | null;
  host?: string | null;
  attributes: Record<string, string>;
  status: NodeStatus;
  provenance: EvidenceClass;
}

export interface GraphEdge {
  source: string;
  target: string;
  edge_type: EdgeType;
  evidence_ref?: string | null;
  confidence: ConfidenceClass;
}

export interface GraphSnapshot {
  schema_version: string;
  run_id: string;
  trace_id: string;
  source_revision: string;
  instrumentation_version: string;
  workload_id: string;
  clock_quality: ClockQuality;
  completeness: CompletenessStatus;
  sampling_policy: string;
  nodes: GraphNode[];
  edges: GraphEdge[];
  warnings: GraphWarning[];
  artifact_hashes: Record<string, string>;
}

export interface EvidenceRecord {
  schema_version: string;
  evidence_id: string;
  evidence_class: EvidenceClass;
  claim: string;
  source_ref: string;
  source_hash: ArtifactHash;
  algorithm_version: string;
  created_at_utc_ns: number;
  confidence: ConfidenceClass;
  coverage_bps?: number | null;
  uncertainty_ns?: number | null;
  limitations: string[];
  metadata: Record<string, string>;
}

export interface NodeTiming {
  node_id: string;
  canonical_operation_id?: string | null;
  service: string;
  duration_ns: number;
  exclusive_duration_ns: number;
  earliest_start_ns: number;
  earliest_finish_ns: number;
  latest_start_ns: number;
  latest_finish_ns: number;
  slack_ns: number;
  is_critical: boolean;
  is_tie_critical: boolean;
}

export interface PathResult {
  trace_id: string;
  outcome_node_id?: string | null;
  critical_path_duration_ns: number;
  observed_wall_duration_ns: number;
  unexplained_gap_ns: number;
  is_lower_bound_only: boolean;
  has_critical_path_ties: boolean;
  critical_path_node_ids: string[];
  node_timings: Record<string, NodeTiming>;
  completeness: CompletenessStatus;
  clock_quality: ClockQuality;
  warnings: GraphWarning[];
  evidence: EvidenceRecord;
}

export interface OperationAttribution {
  operation_id: string;
  node_count: number;
  total_inclusive_ns: number;
  total_exclusive_ns: number;
  critical_path_exclusive_ns: number;
  noncritical_exclusive_ns: number;
  critical_share_bps: number;
}

export interface AttributionReport {
  trace_id: string;
  total_exclusive_ns: number;
  critical_path_duration_ns: number;
  operations: OperationAttribution[];
  warnings: GraphWarning[];
  evidence: EvidenceRecord;
}

export interface GraphDetailResponse {
  graph: GraphSnapshot;
  critical_path: PathResult;
  attribution: AttributionReport;
}

export interface LatencyDistributionNs {
  sample_count: number;
  min_ns: number;
  p50_ns: number;
  p95_ns: number;
  p99_ns: number;
  max_ns: number;
}

export interface OperationMapping {
  canonical_operation_id: string;
  baseline_span_names: string[];
  candidate_span_names: string[];
  mapping_notes?: string | null;
}

export interface OperationComparison {
  canonical_operation_id: string;
  status: ComparisonNodeStatus;
  baseline_exclusive_ns?: LatencyDistributionNs | null;
  candidate_exclusive_ns?: LatencyDistributionNs | null;
  delta_p50_ns?: number | null;
  delta_p95_ns?: number | null;
  baseline_critical_path_ns?: number | null;
  candidate_critical_path_ns?: number | null;
  confidence: ConfidenceClass;
}

export interface ComparisonReport {
  schema_version: string;
  report_id: string;
  baseline_run_id: string;
  candidate_run_id: string;
  baseline_revision: string;
  candidate_revision: string;
  scenario_id: string;
  workload_id: string;
  provenance: EvidenceClass;
  completeness: CompletenessStatus;
  matched_success_baseline?: LatencyDistributionNs | null;
  matched_success_candidate?: LatencyDistributionNs | null;
  all_outcomes_baseline?: LatencyDistributionNs | null;
  all_outcomes_candidate?: LatencyDistributionNs | null;
  mappings: OperationMapping[];
  operation_comparisons: OperationComparison[];
  unmatched_baseline_operations: string[];
  unmatched_candidate_operations: string[];
  warnings: GraphWarning[];
  evidence_refs: string[];
  artifact_hashes: Record<string, string>;
}

export interface NodeDurationOverride {
  node_id: string;
  target_duration_ns: number;
}

export interface SimulationRequest {
  schema_version: string;
  request_id: string;
  run_id: string;
  trace_id: string;
  outcome_id?: string | null;
  overrides: NodeDurationOverride[];
}

export interface SimulationApiRequest {
  run_id: string;
  trace_id: string;
  request: SimulationRequest;
}

export interface SimulationResult {
  schema_version: string;
  request_id: string;
  provenance: EvidenceClass | "simulated";
  completeness: CompletenessStatus | "incomplete" | "unknown";
  baseline_critical_path_ns: number;
  simulated_critical_path_ns: number;
  predicted_savings_ns: number;
  baseline_critical_nodes: string[];
  simulated_critical_nodes: string[];
  path_switched: boolean;
  assumptions: string[];
  warnings: GraphWarning[];
  artifact_hashes: Record<string, string>;
}

export interface HealthResponse {
  status: string;
  schema_version: string;
}

export interface ListRunsResponse {
  runs: string[];
}

export interface RunManifest {
  schema_version: string;
  run_id: string;
  source_revision: string;
  workload_id: string;
  created_at_utc: string;
  artifacts: Record<string, string>;
}

export interface ComparisonApiRequest {
  baseline_run_id: string;
  candidate_run_id: string;
  mapping?: OperationMapping[];
}

export interface ApiErrorBody {
  error: string;
  code: string;
}
