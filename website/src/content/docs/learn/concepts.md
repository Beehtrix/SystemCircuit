---
title: Core concepts
description: How SystemCircuit models a trace as a causal graph, measures exclusive time, handles imperfect telemetry, and labels the evidence behind every number.
---

This page introduces the model behind every SystemCircuit result: runs and traces, the execution graph, exclusive time, how imperfect telemetry is reported, and the evidence labels attached to each output. Later pages build on it.

## Runs, traces, and operations

- A **run** is one import stored under a run ID you choose with `sc import --run`. A run can hold one trace or many.
- A **trace** is one request, identified by its trace ID. SystemCircuit analyzes each trace separately.
- A **node** is one span (or one activity in a pre-built graph).
- An **operation** is what a node does in business terms, identified by a canonical operation ID such as `order.payment`. The ID comes from the `systemcircuit.operation.id` span attribute when present. Attribution and comparison group nodes by operation, so two services that name their spans differently can still be compared.

Every run also records a `source_revision` and a `workload_id`, which you can set at import time. Comparisons use them to warn when two runs did not run the same workload.

## From span tree to execution graph

An OpenTelemetry trace is a tree: each span has at most one parent. A tree records containment ("this span happened inside that one"), not ordering. It cannot say whether two children ran one after another, in parallel, or whether the parent waited for them.

SystemCircuit converts each trace into a `GraphSnapshot`: a directed acyclic graph (DAG) of nodes connected by typed edges.

| Edge type | Blocks the critical path | Meaning |
| :--- | :---: | :--- |
| `parent_of` | No | Containment only. Does not prove that anything waited. |
| `follows_from` | Yes | The target started after the source finished. |
| `awaits` | Yes | The target could not continue until the source finished (a join). |
| `resource_dependency` | Yes | The target depended on a resource the source held. |
| `message` | No | Asynchronous, fire-and-forget delivery. |
| `inferred` | No | A heuristic link, labelled as a hypothesis rather than an observation. |

Only `follows_from`, `awaits`, and `resource_dependency` edges are used to compute the critical path. Containment and fire-and-forget messages are never treated as waiting.

### Where blocking edges come from

From OTLP and vendor exports, parent and child spans become `parent_of` edges. Blocking edges come from **span links**: a link on span X that points to span Y creates an edge from Y to X. The link's `systemcircuit.edge.kind` attribute sets the edge type (`awaits`, `message`, or `resource_dependency`); without it, the edge is `follows_from`. You can also import a pre-built `GraphSnapshot` JSON file that lists edges directly, as the worked example does.

:::caution
A plain span tree with no links has no blocking edges. In that case the critical path is the single node with the most exclusive time, and the rest of the wall-clock time is reported as an unexplained gap. Add span links (for example with the [helper SDKs](/SystemCircuit/guides/instrument-with-sdks/)) when you need ordering between sibling spans.
:::

The graph is validated on import. A cycle in a trace graph is rejected with `cycle detected in execution graph` and a nonzero exit code.

## Inclusive and exclusive time

- **Inclusive time** (`duration_ns`) is a span's wall-clock duration from start to end, including everything that happened inside it.
- **Exclusive time** (`exclusive_duration_ns`) is the part of that duration not covered by any child span.

Summing inclusive time double-counts. A 100 ms parent with a 70 ms child and a 40 ms child adds up to 210 ms. Exclusive time partitions the time instead, so totals add up.

### Clipped-interval exclusive time

Children can overlap each other, and a child can extend past its parent (usually because of clock skew between hosts). SystemCircuit handles both:

1. Clip each child interval to the parent's interval.
2. Take the union of the clipped intervals, so overlapping children are counted once.
3. Subtract the union's length from the parent's duration.

Example, with times in milliseconds:

```text
parent   [0 ................................ 100]
child_a       [10 ............ 60]
child_b                 [40 ......................... 120]

child_b clipped to parent:  [40, 100]
union of children:          [10, 100]  = 90 ms
parent exclusive time:      100 - 90   = 10 ms
```

Importing this trace gives `parent` an exclusive time of 10 ms, `child_a` 50 ms, and `child_b` 80 ms, and raises a `CLOCK_SKEW_DETECTED` warning because `child_b` ends after its parent. Raw timestamps are kept as recorded.

All durations are integer nanoseconds with checked arithmetic, so results are exact and identical on every platform. A span that ends before it starts is rejected.

## Imperfect telemetry

Real traces have gaps, skew, and missing spans. SystemCircuit does not hide these or invent causality to fill them. Each graph records two quality fields, and import emits warnings that name the affected nodes.

### Clock quality

| `clock_quality` | Meaning |
| :--- | :--- |
| `monotonic_local` | All spans come from one host's monotonic clock. Highest fidelity. |
| `synchronized_utc` | Multiple hosts with synchronized clocks. |
| `unsynchronized_skew_suspected` | A child starts before or ends after its parent, so host clocks probably disagree. |
| `unknown` | Nothing is known about the clocks. |

### Completeness

| `completeness` | Meaning |
| :--- | :--- |
| `complete` | No missing spans or unexplained gaps were detected. |
| `partial_missing_spans` | A span references a parent that is not in the trace. |
| `sampled` | The trace was captured under a sampling policy other than 100%. |
| `incomplete_unknown_gap` | There is wall-clock time that no recorded span explains. |

### Warnings

| Warning code | Raised when |
| :--- | :--- |
| `CLOCK_SKEW_DETECTED` | A child span falls outside its parent's interval. |
| `MISSING_PARENT_SPAN` | A span's parent ID does not match any span in the trace. |
| `UNKNOWN_TIME_GAP` | A `follows_from`, `awaits`, or `message` edge has a gap of more than 1 ms that no enclosing span covers, a span carries an explicit unknown-gap attribute, or a parent span of unspecified kind or unknown status has more than 1 ms of unexplained exclusive time. |
| `SAMPLED_TRACE_BIAS` | The trace records a sampling policy, so population estimates are biased. |
| `DUPLICATE_SPAN_ID` | Two spans share a span ID. |
| `MULTIPLE_ROOTS` | A trace has more than one root span. |

For example, the `unknown_gap` fixture has a 10 ms span, then 50 ms of nothing, then a 20 ms span. Import warns `UNKNOWN_TIME_GAP`, marks the graph `incomplete_unknown_gap`, and the critical-path result sets `is_lower_bound_only: true`.

### Lower bounds

When a graph is not `complete`, or when clock skew is suspected, the critical-path length is reported as a **lower bound** (`is_lower_bound_only: true`) and its confidence is lowered. The true value can only be the same or larger. Comparisons and simulations built on such a graph carry the same caveat.

## Evidence and provenance

Every artifact carries an evidence class that says how much you can trust it. SystemCircuit never upgrades a class without the work that justifies it.

| Evidence class | What it means | Produced by |
| :--- | :--- | :--- |
| `OBSERVED` | Sanitized telemetry as recorded. | Imported spans and nodes |
| `DERIVED` | Computed deterministically from observed data. | Critical path, slack, attribution, comparisons |
| `HYPOTHESIS` | A heuristic or correlation, not yet tested. | Inferred edges |
| `SIMULATED` | A prediction on a fixed graph. | `sc simulate` |
| `EXPERIMENTAL` | Measured in a controlled, parity-gated experiment. | The experiment runner |

Derived results also include an evidence record with the algorithm version, a confidence level (`exact`, `high`, `medium`, `low`), a list of limitations in plain language, and the SHA-256 hash of the graph they were computed from. A critical path is observational: it says where time went, not what would happen if you changed something. A simulation is a prediction. Only an experiment is evidence that a change caused an improvement.

## Determinism and content addressing

- Analysis is deterministic. The same graph always produces the same critical path, attribution, comparison, and simulation. JSON keys are sorted, and randomized steps (such as experiment scheduling and bootstrap resampling) use a recorded seed. Only metadata such as a manifest's creation time varies between runs.
- Each stored artifact is hashed with SHA-256. The hashes are recorded in the run's `manifest.json`, and `sc export` verifies them before copying a run.
- Sensitive attributes (credentials, cookies, user IDs, request bodies) are stripped from the graph at import, and only an allowlist of attribute keys is kept. `sc import` also stores a byte-for-byte copy of the input file in the run, which is not redacted.

## Next steps

- [Critical path and slack](/SystemCircuit/learn/critical-path/)
- [Comparing runs](/SystemCircuit/learn/comparing-runs/)
- [What-if simulation](/SystemCircuit/learn/simulation/)
- [Glossary](/SystemCircuit/learn/glossary/)
