---
title: Data contracts
description: Fields and meanings of the v1 JSON contracts (GraphSnapshot, ComparisonReport, EvidenceRecord, ExperimentManifest) and how they are generated and versioned.
---

SystemCircuit's inputs and outputs are versioned JSON documents. The Rust types live in the [`systemcircuit-contracts`](https://github.com/Manish0Jha/SystemCircuit/tree/main/crates/contracts) crate, and JSON Schemas generated from them are checked in under [`schemas/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/schemas):

| Schema file | Rust type | Produced by |
| --- | --- | --- |
| `graph-snapshot.v1.schema.json` | `GraphSnapshot` | `sc import`, `POST /v1/traces`, import jobs, the worker |
| `comparison-report.v1.schema.json` | `ComparisonReport` | `sc compare`, `POST /v1/comparisons` |
| `evidence-record.v1.schema.json` | `EvidenceRecord` | Embedded in analysis results (`PathResult.evidence`, `AttributionReport.evidence`) |
| `experiment-manifest.v1.schema.json` | `ExperimentManifest` | Written by you; read by `sc experiment plan/run` and the experiment endpoints |

All v1 documents carry `schema_version: "1.0.0"` (`SCHEMA_VERSION_V1`). Schemas are generated with `schemars`, and the test `checked_in_json_schemas_match_generated_v1_contracts` fails if the checked-in files drift from the Rust types. To regenerate:

```bash
cargo run -p systemcircuit-contracts --example generate_schemas
```

:::caution[Alpha]
The v1 contracts may still change before `v1.0.0`.
:::

## Conventions

- Times are integers in nanoseconds (`*_ns`). Absolute times are UTC nanoseconds since the Unix epoch (`int64`); durations are `uint64`.
- Maps (`attributes`, `artifact_hashes`, `metadata`) are serialized with keys in sorted order. Hashes use SHA-256 over canonical JSON bytes.
- Basis points (`*_bps`) range from `0` to `10000`.
- Optional fields are present with `null` when unset.

## Shared enums

| Enum | Values |
| --- | --- |
| `EvidenceClass` | `OBSERVED` (direct telemetry), `DERIVED` (deterministic computation from observed inputs), `HYPOTHESIS` (suspected, not verified), `SIMULATED` (counterfactual under fixed-graph assumptions), `EXPERIMENTAL` (measured in an authorized controlled experiment) |
| `ConfidenceClass` | `exact`, `high`, `medium`, `low`, `unknown` |
| `CompletenessStatus` | `complete`, `partial_missing_spans` (for example dangling parent references), `sampled` (collected under a sampling policy), `incomplete_unknown_gap` (unexplained gaps) |
| `ClockQuality` | `monotonic_local`, `synchronized_utc`, `unsynchronized_skew_suspected`, `unknown` |
| `NodeStatus` | `ok`, `error` (error or timeout), `unset` (instrumentation set no status), `unknown` |
| `EdgeType` | `parent_of` (containment; not by itself happens-before, but the critical-path analysis derives containment-completion and sibling-sequencing dependencies from it and from timestamps), `follows_from` (explicit happens-before), `awaits` (target blocks on source), `message` (async producer to consumer), `resource_dependency`, `inferred` (heuristic; lower confidence) |

Note that `EvidenceClass` is upper case and every other enum is lower snake case.

## GraphSnapshot

One trace from one run, as a directed graph. See [Concepts](/SystemCircuit/learn/concepts/) and [Critical path](/SystemCircuit/learn/critical-path/).

| Field | Type | Meaning |
| --- | --- | --- |
| `schema_version` | string | `"1.0.0"`. |
| `run_id` | string | Run the trace belongs to. |
| `trace_id` | string | Trace ID. |
| `source_revision` | string | Build revision (for example a Git SHA); `unknown` if not supplied. |
| `instrumentation_version` | string | SDK or instrumentation version. |
| `workload_id` | string | Workload the trace was captured under. |
| `clock_quality` | `ClockQuality` | How trustworthy the timestamps are. |
| `completeness` | `CompletenessStatus` | Whether spans or edges are missing. |
| `sampling_policy` | string | Sampling policy, for example `always_on`. |
| `nodes` | `GraphNode[]` | Spans or span segments. |
| `edges` | `GraphEdge[]` | Directed relationships between nodes. |
| `warnings` | `GraphWarning[]` | Non-fatal diagnostics. |
| `artifact_hashes` | map of string to string | Artifact name to SHA-256 hex. |

### GraphNode

| Field | Type | Meaning |
| --- | --- | --- |
| `id` | string | Node ID, unique in the snapshot (normally the span ID). Use it with `sc simulate --node`. |
| `span_id` | string | Raw span ID from the telemetry. |
| `canonical_operation_id` | string or null | Language-neutral operation ID, from the `systemcircuit.operation.id` attribute. |
| `service` | string | Service name. |
| `kind` | string | `server`, `client`, `internal`, `producer`, or `consumer`. |
| `start_utc_ns` | int64 | Start time. |
| `end_utc_ns` | int64 | End time. |
| `duration_ns` | uint64 | `end_utc_ns - start_utc_ns`. A pre-built snapshot whose durations do not match is rejected on import. |
| `exclusive_duration_ns` | uint64 or null | Time not covered by child spans (union of child intervals subtracted). |
| `status` | `NodeStatus` | Outcome. |
| `provenance` | `EvidenceClass` | Usually `OBSERVED`. |
| `host` | string or null | Host or instance. |
| `attributes` | map of string to string | Attributes left after redaction and allowlisting. See [Security](/SystemCircuit/operate/security/). |

### GraphEdge

| Field | Type | Meaning |
| --- | --- | --- |
| `source` | string | Source node ID. |
| `target` | string | Target node ID. |
| `edge_type` | `EdgeType` | Relationship. |
| `confidence` | `ConfidenceClass` | How sure the relationship is. |
| `evidence_ref` | string or null | Reference to supporting evidence. |

### GraphWarning

| Field | Type | Meaning |
| --- | --- | --- |
| `code` | string | Stable code, for example `CLOCK_SKEW_DETECTED` or `UNKNOWN_TIME_GAP`. |
| `message` | string | Explanation. |
| `node_ids` | string[] | Affected nodes. |

## ComparisonReport

Baseline run versus candidate run. See [Comparing runs](/SystemCircuit/learn/comparing-runs/).

| Field | Type | Meaning |
| --- | --- | --- |
| `schema_version` | string | `"1.0.0"`. |
| `report_id` | string | Report ID. |
| `baseline_run_id`, `candidate_run_id` | string | The two runs. |
| `baseline_revision`, `candidate_revision` | string | Their source revisions. |
| `scenario_id` | string | Scenario paired across the runs. |
| `workload_id` | string | Shared workload. |
| `provenance` | `EvidenceClass` | Provenance of the report. |
| `completeness` | `CompletenessStatus` | Completeness of the underlying graphs. |
| `mappings` | `OperationMapping[]` | Mappings applied. |
| `operation_comparisons` | `OperationComparison[]` | Per-operation results. |
| `unmatched_baseline_operations` | string[] | Baseline operations with no candidate match. |
| `unmatched_candidate_operations` | string[] | Candidate operations with no baseline match. |
| `matched_success_baseline`, `matched_success_candidate` | `LatencyDistributionNs` or null | End-to-end latency for matched successful requests. |
| `all_outcomes_baseline`, `all_outcomes_candidate` | `LatencyDistributionNs` or null | End-to-end latency across all outcomes, including errors and timeouts. |
| `warnings` | `GraphWarning[]` | Alignment and comparison warnings. |
| `evidence_refs` | string[] | Supporting evidence record IDs. |
| `artifact_hashes` | map | Input and output artifact digests. |

### OperationMapping

The format of `sc compare --mapping` entries and of the `mapping` array in `POST /v1/comparisons`.

| Field | Type | Meaning |
| --- | --- | --- |
| `canonical_operation_id` | string | Shared name, for example `order.inventory`. Must not be empty. |
| `baseline_span_names` | string[] | Baseline span names or node IDs (one or more). |
| `candidate_span_names` | string[] | Candidate span names or node IDs (one or more). |
| `mapping_notes` | string or null | Free-text notes. |

### OperationComparison

| Field | Type | Meaning |
| --- | --- | --- |
| `canonical_operation_id` | string | Operation. |
| `status` | string | `matched`, `baseline_only` (removed or renamed without mapping), `candidate_only` (new or unmapped), `unmatched`. |
| `baseline_exclusive_ns`, `candidate_exclusive_ns` | `LatencyDistributionNs` or null | Exclusive-time distributions. |
| `delta_p50_ns`, `delta_p95_ns` | int64 or null | `candidate - baseline`; negative means the candidate is faster. |
| `baseline_critical_path_ns`, `candidate_critical_path_ns` | uint64 or null | Representative critical-path contribution. |
| `confidence` | `ConfidenceClass` | Confidence of the comparison. |

### LatencyDistributionNs

`sample_count`, `min_ns`, `p50_ns`, `p95_ns`, `p99_ns`, `max_ns`, all unsigned integers. Percentiles are computed per distribution and are not additive across operations.

## EvidenceRecord

A claim with its provenance and limits.

| Field | Type | Meaning |
| --- | --- | --- |
| `schema_version` | string | `"1.0.0"`. |
| `evidence_id` | string | Record ID. |
| `evidence_class` | `EvidenceClass` | What kind of claim this is. |
| `claim` | string | The claim, in one sentence. |
| `confidence` | `ConfidenceClass` | Confidence in the claim. |
| `source_ref` | string | Source artifact or bundle. |
| `source_hash` | object | `{ "algorithm": "sha256", "value": "<lowercase hex>" }`. |
| `algorithm_version` | string | Version of the algorithm or harness. |
| `created_at_utc_ns` | int64 | Creation time. |
| `coverage_bps` | uint32 or null | Telemetry coverage in basis points. |
| `uncertainty_ns` | uint64 or null | Timing uncertainty bound. |
| `limitations` | string[] | Caveats and non-goals. |
| `metadata` | map | Extra sanitized metadata. |

## ExperimentManifest

The governance document for a controlled experiment. Execution is denied unless every check passes. See [Experiments](/SystemCircuit/learn/experiments/).

| Field | Type | Meaning |
| --- | --- | --- |
| `schema_version` | string | Must be `"1.0.0"`. |
| `experiment_id` | string | Experiment ID. Must match the path in `/v1/experiments/{experiment_id}/execute`. |
| `hypothesis` | string | Falsifiable hypothesis and expected effect. |
| `owner` | string | Accountable owner. Must not be empty. |
| `target` | string | Service, binary, or branch under test. |
| `action` | string | Bounded action, for example `ab_benchmark_compare`. |
| `environment` | string | Must be in the allowlist: `local`, `ci`, or `staging-isolated`. `production` and `prod` are always denied. |
| `approved` | boolean | Defaults to `false`; must be `true`. |
| `expires_at_utc` | string | `YYYY-MM-DDTHH:MM:SSZ`. Must be later than the check time. |
| `rollback_plan` | string | Must not be empty. |
| `limits` | `ExperimentLimits` | See below. |
| `provenance` | `EvidenceClass` | Provenance of the manifest. |
| `artifact_hashes` | map | Input and output artifact digests. |

### ExperimentLimits

| Field | Type | Meaning |
| --- | --- | --- |
| `max_duration_secs` | uint64 | Must be greater than `0` and at most `3600`. |
| `max_error_rate_bps` | uint32 | Abort threshold, at most `10000`. |
| `max_cpu_millicores` | uint32 or null | Optional CPU cap. |
| `max_memory_bytes` | uint64 or null | Optional memory cap. |
| `allow_external_writes` | boolean | Defaults to `false`; `true` is denied. |

## Other contract types

These have Rust types in `systemcircuit-contracts` and appear in API responses, but no checked-in JSON Schema:

| Type | Where it appears |
| --- | --- |
| `SimulationRequest`, `NodeDurationOverride` | Body of `POST /v1/simulations` |
| `SimulationResult` | Output of `sc simulate` and `POST /v1/simulations` |
| `RunManifest` (in `systemcircuit-store`) | `manifest.json`, `GET /v1/runs/{run_id}/manifest` |
| `PathResult`, `AttributionReport` (in `systemcircuit-analysis`) | `sc graph`, `GET /v1/runs/{run_id}/graphs/{trace_id}` |
| Normalized trace | `traces/normalized.json` in each run imported from telemetry: the normalized, redacted spans (allowlisted attributes only) and `input_sha256`, the SHA-256 of the exact submitted bytes |

`PathResult` includes `outcome_node_id`: the node the critical path ends at. When no outcome is requested and the trace has a parent/child hierarchy with exactly one root, it is that root span. Its `warnings` can include `INFERRED_SIBLING_ORDER` (confidence capped at `high`) and `CAUSALITY_CONFLICT` (an explicit blocking edge contradicted by timestamps was ignored; confidence capped at `medium`). See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

Their fields are listed in the [HTTP API reference](/SystemCircuit/reference/http-api/) and in `schemas/openapi.v1.yaml` (which has some known differences from the code, listed on that page).
