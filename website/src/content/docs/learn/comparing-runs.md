---
title: Comparing runs
description: How sc compare aligns operations across releases or languages, keeps unmatched work visible, and separates successes from failures.
---

`sc compare` compares a baseline run with a candidate run: two releases of the same service, or the same service before and after a rewrite in another language. This page explains how it decides which operations correspond, what it measures, and the safeguards that stop a comparison from flattering a change. For step-by-step usage, see [Compare releases](/SystemCircuit/guides/compare-releases/) and [Language migration](/SystemCircuit/guides/language-migration/).

## Why span trees do not line up

Two versions of a service rarely produce the same spans. A rewrite renames spans, adds or removes middleware layers, and splits or merges steps. The C# order service in the repository's fixtures emits `Payment.Authorize`; the Rust port emits `payment.authorize` with a `payment.limit_check` child. Comparing span names or tree shapes directly would report most of the work as added or removed.

SystemCircuit compares **canonical operations** instead: stable business-level IDs such as `order.payment` that both versions can be mapped to.

## Canonical operation IDs

A node's canonical operation ID comes from its `systemcircuit.operation.id` span attribute. `sc compare` assigns each node to an operation like this:

1. If the node has a `systemcircuit.operation.id` value, and that value is a canonical ID in the mapping file, it is used directly.
2. If the value instead matches a span name listed for this side (baseline or candidate) in the mapping file, the mapped canonical ID is used.
3. If neither matches, the value is used as is.
4. A node with no `systemcircuit.operation.id` falls back to its node ID, which in practice leaves it unmatched.

In the quickstart fixtures, both the C# and the Rust services already emit the canonical IDs (`order.payment` and so on), so step 1 applies to every node. The Rust service emits `order.payment` on two spans, which is what makes that operation 1:N.

:::caution
OTLP span names are not kept as node attributes at import. The span-name lists in a mapping file are matched against `systemcircuit.operation.id` values (and, for pre-built graphs, node IDs), not against OTLP span names. Set `systemcircuit.operation.id` on every span you want compared; the [helper SDKs](/SystemCircuit/guides/instrument-with-sdks/) do this for you.
:::

## Mapping files

Pass a mapping with `--mapping <file>`. The repository's [`operation-mapping.v1.json`](https://github.com/Manish0Jha/SystemCircuit/blob/main/fixtures/migration/operation-mapping.v1.json) uses this shape:

```json
{
  "schema_version": "1.0.0",
  "mappings": [
    {
      "operation_id": "order.validate",
      "cardinality": "1:1",
      "csharp_spans": ["Order.Validate"],
      "rust_spans": ["order.validate"]
    },
    {
      "operation_id": "order.payment",
      "cardinality": "1:N",
      "csharp_spans": ["Payment.Authorize"],
      "rust_spans": ["payment.authorize", "payment.limit_check"]
    }
  ]
}
```

For the span lists, `baseline_span_names` and `candidate_span_names` (or `baseline_spans` and `candidate_spans`) are accepted as well as `csharp_spans` and `rust_spans`. The file can also be a plain JSON array of objects with `canonical_operation_id`, `baseline_span_names`, `candidate_span_names`, and optional `mapping_notes`. The `cardinality` value is recorded in the report's notes; the actual shape comes from the span lists.

| Shape | Span lists | Example |
| :--- | :--- | :--- |
| 1:1 | One baseline span, one candidate span | `Order.Validate` to `order.validate` |
| 1:N | One baseline span, several candidate spans | `Payment.Authorize` to `payment.authorize` + `payment.limit_check` |
| N:1 | Several baseline spans, one candidate span | Two C# validation steps merged into one Rust function |
| Renamed | Different names on each side | `Inventory.Check` to `inventory.check` |
| Removed | Baseline spans listed, candidate list empty | A legacy audit hook the rewrite dropped |

When several spans map to one operation, their exclusive times are added within each trace. Because exclusive time never double-counts, a parent and its child under the same operation sum to the time actually spent.

## What is measured

Each trace in a run is one sample. For every trace, SystemCircuit computes its critical path and then records:

- the trace's wall-clock duration, for the run-level distributions;
- for each operation, the sum of its nodes' exclusive time and the part of that time on the critical path.

Distributions report `sample_count`, `min_ns`, `p50_ns`, `p95_ns`, `p99_ns`, and `max_ns`, computed with the nearest-rank method over per-trace values. Percentiles are always computed over whole samples and never summed across operations or services.

For each operation, `operation_comparisons` contains the baseline and candidate exclusive-time distributions, the median (p50) critical-path time on each side (`baseline_critical_path_ns`, `candidate_critical_path_ns`), and `delta_p50_ns` and `delta_p95_ns`. Deltas are candidate minus baseline, so a negative value means the candidate is faster.

Example from the quickstart (one trace per side, so p50 and p95 are the same value):

| Operation | Baseline (C#) | Candidate (Rust) | `delta_p50_ns` |
| :--- | ---: | ---: | ---: |
| `order.inventory` | 24.17 ms | 20.99 ms | -3,180,700 |
| `order.payment` | 23.37 ms | 20.97 ms | -2,393,800 |
| `order.validate` | 3.3 µs | 15.6 µs | +12,300 |

`order.payment` got 2.4 ms faster, but it runs in parallel with the slower `order.inventory` and has no critical-path time on either side, so the gain does not shorten the request. `order.validate` is on the critical path on both sides, so its 12.3 µs regression does add to latency. Always read deltas together with the critical-path columns.

:::note
A single trace per side is enough to try the tool, not to draw conclusions. For a real comparison, import many traces per run under the same workload and look at the distributions. To prove that a change caused an improvement, run a controlled [experiment](/SystemCircuit/learn/experiments/).
:::

## Unmatched work is never dropped

An operation that appears on only one side gets status `baseline_only` or `candidate_only`, confidence `low`, and a warning. Its ID is listed in `unmatched_baseline_operations` or `unmatched_candidate_operations`.

| Warning | Raised when |
| :--- | :--- |
| `UNMATCHED_BASELINE_OPERATION` | A baseline operation has no candidate counterpart. |
| `UNMATCHED_CANDIDATE_OPERATION` | A candidate operation has no baseline counterpart. |
| `OPERATION_REMOVED` | A baseline-only operation is marked as removed in the mapping (candidate list empty). |

If a large share of the candidate's time is unmatched, the matched deltas are not the whole story. Fix the mapping before you trust the comparison.

## Outcome stratification

A broken candidate can look fast. If the candidate fails with HTTP 500 after 2 ms where the baseline succeeded after 45 ms, a combined p95 celebrates a large speedup that is really a bug.

SystemCircuit treats a trace as a success unless any of its nodes has status `error`, and keeps two sets of run-level distributions:

- `matched_success_baseline` and `matched_success_candidate`: successful traces only.
- `all_outcomes_baseline` and `all_outcomes_candidate`: every trace, including failures.

Per-operation distributions use only successful traces whenever a side has at least one. When there are errors on either side, the report warns:

| Warning | Raised when |
| :--- | :--- |
| `OUTCOME_STRATIFICATION_ERRORS` | Either side has error traces. The message gives success and error counts for both sides. |
| `CANDIDATE_ERROR_RATE_INCREASED` | The candidate has more error traces than the baseline. |

Look into a `CANDIDATE_ERROR_RATE_INCREASED` warning before you attribute any latency change to an optimization.

## Workload and scenario pairing

Runs are paired by workload and scenario, never by trace ID. The scenario comes from the `systemcircuit.scenario.id` span attribute, or from the run's `workload_id` if no span sets one.

| Warning | Raised when |
| :--- | :--- |
| `COMPARISON_WORKLOAD_MISMATCH` | The runs have different `workload_id` values. |
| `COMPARISON_SCENARIO_MISMATCH` | The runs cover different scenarios. |
| `COMPARISON_INCOMPLETE_DATA` | Either side has a graph that is not `complete`. Results are caveated. |
| `COMPARISON_CLOCK_SKEW_SUSPECTED` | Either side has suspected clock skew. |

Set the same `--workload-id` when you import both runs if they ran the same load.

## Confidence

Each matched operation gets a confidence level:

| Confidence | When |
| :--- | :--- |
| `low` | Either side is incomplete, has clock skew, or has no successful traces. |
| `medium` | Either side has error traces or unexplained wall-clock gaps. |
| `high` | The operation maps to more than one span on either side (1:N or N:1). |
| `exact` | None of the above. |

The quickstart comparison reports `exact` for most operations and `high` for `order.payment`, which maps one C# span to two Rust spans (1:N). Both traces are plain span trees, so the comparison also carries the `INFERRED_SIBLING_ORDER` warning (see [Plain span trees](/SystemCircuit/learn/critical-path/#plain-span-trees)).

## Provenance

A comparison report is `DERIVED` evidence. It records the SHA-256 hash of every input graph and of the mapping file, so you can trace each number back to the exact data it came from.

## Next steps

- [Compare releases](/SystemCircuit/guides/compare-releases/)
- [Language migration](/SystemCircuit/guides/language-migration/)
- [CI regression gate](/SystemCircuit/guides/ci-regression-gate/)
