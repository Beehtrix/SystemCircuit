# ADR-0002: Execution Graph Semantics, Edge Taxonomy, and Critical-Path Model

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Graph Engineer (B03)

## Context
Distributed traces (OpenTelemetry spans) represent hierarchical parent-child containment trees, not causal execution graphs. Treating span trees directly as critical-path DAGs produces systematic attribution errors:
1. Summing inclusive parent and child span durations double-counts nested time.
2. Parent-child containment does not establish happens-before ordering among concurrent siblings or async fire-and-forget tasks.
3. Span links do not imply blocking wait/join semantics unless explicitly recorded.
4. Service-level dependency graphs may legitimately contain cycles (e.g., mutual RPCs or retries across services), whereas critical-path longest-path dynamic programming requires an acyclic event/activity DAG for a selected request outcome.

## Decision
1. **Event/Activity DAG per Outcome**:
   - SystemCircuit models each trace snapshot (`GraphSnapshot`, schema `1.0.0`) as a directed graph of activity/span nodes (`GraphNode`) and typed, provenance-bearing edges (`GraphEdge`).
   - Critical-path computation operates on an outcome-scoped activity DAG, splitting spans at known dependency boundaries (e.g., setup, parallel branch dispatch, join/finalization) rather than summing nested inclusive span durations.
   - Exclusive time for a node is defined as `duration_ns` minus the length of the union of contained child intervals (clipped to `[start_utc_ns, end_utc_ns]`). Unobserved waiting intervals are represented explicitly or flagged as incomplete.
2. **Typed Edge Taxonomy (`EdgeType`)**:
   - `parent_of`: Hierarchical containment only; does **not** by itself create a blocking happens-before constraint.
   - `follows_from`: Explicit sequential happens-before dependency.
   - `awaits`: Explicit blocking wait/join edge where `target` cannot proceed until `source` completes. Join edges are included in critical-path DP only when wait semantics are known.
   - `message`: Asynchronous producer-to-consumer delivery edge.
   - `resource_dependency`: Contention or external resource dependency.
   - `inferred`: Heuristic edge; must carry explicit provenance (`HYPOTHESIS` or reduced confidence) and never be misrepresented as observed telemetry.
3. **Critical-Path Algorithm and Counterfactuals**:
   - Compute longest weighted path via topological dynamic programming in `O(V + E)` using checked integer nanosecond arithmetic (`i64`/`u64`).
   - Compute forward distances, backward distances, and per-node slack (`slack_ns = 0` on critical paths). Ties are represented or explicitly flagged.
   - Cycles in an outcome DAG are rejected with a typed validation error (`ContractError::Validation`); service-level topology views may be cyclic and do not invoke the DAG solver.
   - Fixed-DAG counterfactual simulations (`EvidenceClass::Simulated`) recompute longest path under duration overrides on the fixed DAG and explicitly annotate assumptions (unchanged dependencies, load, resource limits, and success behavior).
4. **Display-Only Pruning**:
   - Graph pruning collapses low-impact subgraphs into aggregate display nodes while retaining root/outcome, critical paths, mandatory evidence, and anomaly nodes. Pruning never alters computed critical-path or attribution totals.
5. **Epistemic Provenance (`EvidenceClass`)**:
   - Every node, comparison, simulation, and evidence record carries an explicit `EvidenceClass`: `OBSERVED`, `DERIVED`, `HYPOTHESIS`, `SIMULATED`, or `EXPERIMENTAL`. Observational correlation is never labeled causal.

## Consequences
- Eliminates double-counting of nested spans and false critical-path attribution on non-blocking async work.
- Deterministic, integer-only DAG computation guarantees reproducible critical-path and counterfactual oracle results across platforms.
- Requires explicit wait/join edge modeling (or conservative `incomplete_unknown_gap` reporting when join semantics are absent).
