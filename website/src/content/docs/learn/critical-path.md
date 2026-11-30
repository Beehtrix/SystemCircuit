---
title: Critical path and slack
description: How sc graph computes the critical path, per-node slack, ties, and per-operation attribution that adds up without double counting.
---

The critical path is the longest chain of blocking work through a request. Its length is the request's latency, as far as the recorded telemetry can explain it. Speeding up anything on it can reduce latency. Speeding up anything off it cannot, until it becomes the longest chain.

`sc graph --run <run>` prints three things for a trace: the `graph`, the `critical_path` result, and the `attribution` report. This page explains the last two. It assumes you have read [Core concepts](/SystemCircuit/learn/concepts/).

## How the critical path is computed

SystemCircuit keeps only the blocking dependencies, weights each node by its **exclusive time**, and runs two passes over the graph in topological order. Blocking dependencies are the explicit `follows_from`, `awaits`, and `resource_dependency` edges, plus the containment-completion and sibling-sequencing dependencies derived from parent/child spans and their timestamps (see [Where blocking edges come from](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from)). Explicit edges that contradict their own timestamps are ignored with a `CAUSALITY_CONFLICT` warning.

1. **Forward pass.** For each node, the earliest start (ES) is the latest earliest finish of its blocking predecessors, or 0 if it has none. Earliest finish is EF = ES + exclusive time. The largest EF is the critical-path length.
2. **Backward pass.** Starting from the critical-path length, each node's latest finish (LF) is the smallest latest start of its successors. Latest start is LS = LF - exclusive time.
3. **Slack** is LF - EF: how much later a node could finish without delaying the end of the request.

Nodes with zero slack are on the critical path.

When the trace has a parent/child hierarchy with exactly one root span and no outcome is requested, the analysis is scoped to that root: the critical path measures the request's own latency, ending when the root span finishes. `outcome_node_id` in the result is set to the root's node ID, and work that outlives the root is excluded.

The algorithm runs in O(V + E) time with checked integer nanosecond arithmetic, so the result is exact and the same on every machine.

## Worked example

The [worked example](https://github.com/Manish0Jha/SystemCircuit/blob/main/fixtures/synthetic/worked_example.json) from the [Quickstart](/SystemCircuit/start/quickstart/) has a setup step, two parallel branches, and a join:

```text
                   follows_from     awaits
                 +-------------> branch_a (70 ms) ---+
                 |                                   v
root_setup (10 ms)                               root_join_final (20 ms)
                 |                                   ^
                 +-------------> branch_b (40 ms) ---+
```

These are the values `sc graph` reports, converted to milliseconds:

| Node | Exclusive | ES | EF | LS | LF | Slack | Critical |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| `root_setup` | 10 | 0 | 10 | 0 | 10 | 0 | yes |
| `branch_a` | 70 | 10 | 80 | 10 | 80 | 0 | yes |
| `branch_b` | 40 | 10 | 50 | 40 | 80 | 30 | no |
| `root_join_final` | 20 | 80 | 100 | 80 | 100 | 0 | yes |

The critical path is `root_setup`, `branch_a`, `root_join_final`, at 10 + 70 + 20 = 100 ms. `branch_b` finishes at 50 ms but nothing needs it before 80 ms, so it has 30 ms of slack. In the JSON these fields are `earliest_start_ns`, `earliest_finish_ns`, `latest_start_ns`, `latest_finish_ns`, `slack_ns`, and `is_critical` under `critical_path.node_timings`.

Slack tells you two useful things:

- Making `branch_b` faster saves nothing. It is not what the join waits on.
- `branch_b` can get up to 30 ms slower before it affects latency. A 35 ms regression in it would add 5 ms to the request.

## Attribution without double counting

The `attribution` report groups nodes by canonical operation ID and splits each node's exclusive time into exactly one bucket:

- `critical_path_exclusive_ns`: exclusive time of nodes on the critical path.
- `noncritical_exclusive_ns`: exclusive time of all other nodes.
- `total_exclusive_ns`: the sum of the two.

Across all operations, the critical buckets plus the noncritical buckets always equal the total exclusive time. For the worked example:

| Operation | Total exclusive | On critical path | Off critical path | Critical share |
| :--- | ---: | ---: | ---: | ---: |
| `order.inventory` | 70 ms | 70 ms | 0 | 7000 bps (70%) |
| `order.finalize` | 20 ms | 20 ms | 0 | 2000 bps (20%) |
| `order.setup` | 10 ms | 10 ms | 0 | 1000 bps (10%) |
| `order.payment` | 40 ms | 0 | 40 ms | 0 |
| **Total** | **140 ms** | **100 ms** | **40 ms** | **10000 bps** |

The request took 100 ms of wall-clock time, and 140 ms of work was done because two branches ran in parallel. The critical-path column sums to exactly 100 ms. Compare that with summing inclusive span durations, which counts nested time once per level.

`critical_share_bps` is each operation's share of the critical path in basis points (1 bps = 0.01%). Operations are sorted by critical-path contribution, largest first.

:::caution
Attribution partitions observed span durations. It does not measure CPU time, memory, or contention for shared resources. Never add per-operation percentiles together to estimate a request's p95 or p99; compute the percentile over whole requests instead.
:::

## Ties

Sometimes two or more chains have the same length. If `branch_b` in the example also took 70 ms, both branches would end at 80 ms and both would have zero slack. `sc graph` then reports:

```json
{
  "has_critical_path_ties": true,
  "critical_path_node_ids": ["root_setup", "branch_a", "root_join_final"]
}
```

`critical_path_node_ids` lists one deterministic representative path. Every node that takes part in a tie has `is_tie_critical: true` in `node_timings`, and the evidence limitations say that multiple equal-length paths exist. When there is a tie, speeding up a node that lies on only one of the tied paths saves nothing: you have to shorten all of them.

## Gaps, partial traces, and lower bounds

The critical-path result compares its length with the trace's observed wall-clock duration (earliest start to latest end):

- `observed_wall_duration_ns`: the wall-clock span of all nodes.
- `unexplained_gap_ns`: wall-clock time the blocking chain does not account for.
- `is_lower_bound_only`: `true` when the graph is not `complete` or clock skew is suspected.

When `is_lower_bound_only` is `true`, read the critical-path length as "at least this long". The evidence confidence drops to `low`, and the limitations list names the reason, such as `completeness=IncompleteUnknownGap`.

### Plain span trees

A trace with only parent/child spans and no span links still gets a complete critical path. Each contained child blocks its parent's completion, and a child that starts after a sibling has ended waits for that sibling. The parent's own exclusive time sits at the end of the chain.

For example, the fixture [`plain_parent_child.otlp.json`](https://github.com/Manish0Jha/SystemCircuit/blob/main/fixtures/synthetic/otlp/plain_parent_child.otlp.json) is a 100 ms `GET /checkout` root span with two overlapping children, `db.query` (10 to 80 ms) and `cache.get` (10 to 30 ms):

| Node | Exclusive | Slack | Critical |
| :--- | ---: | ---: | :---: |
| `db.query` | 70 ms | 0 | yes |
| `cache.get` | 20 ms | 50 ms | no |
| `GET /checkout` | 30 ms | 0 | yes |

The critical path is 100 ms: `db.query` (70 ms) plus the root's own time (30 ms). `cache.get` finishes 50 ms before `db.query`, so it has 50 ms of slack, and `outcome_node_id` is the root span.

When any sibling ordering was inferred from timestamps, the result carries an `INFERRED_SIBLING_ORDER` warning and confidence is capped at `high`. Ordering that timing cannot show, such as a wait between spans in different subtrees, still needs span links, as described in [Where blocking edges come from](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from). Check `unexplained_gap_ns` and the evidence limitations for any time the chain does not cover.

### Fire-and-forget work

`message` edges never block, and a child span that ends after its parent is treated as detached. When the trace has a single root span, `sc graph` scopes the critical path to that root, so background work that outlives the request is left out of the path. In a trace with several roots or no parent/child hierarchy, a longer background chain can still be the one reported, so check `outcome_node_id`, `critical_path_node_ids`, and `unexplained_gap_ns` before you act on a result from a trace with asynchronous work.

### Contradictory edges

If a span link or a pre-built graph declares a blocking edge whose target started before its source finished (beyond the clock tolerance), the timestamps contradict the edge. The analysis ignores it, raises `CAUSALITY_CONFLICT` with both node IDs, and caps confidence at `medium`. Without this rule such an edge could produce a critical path longer than the observed wall time. For example, the fixture `valid_order_trace.otlp.json` has a 100 ms request and a contradictory link; its critical path is 100 ms. A declared cycle is still rejected with `cycle detected in execution graph`.

## Pruning for display

Large graphs are hard to read. `sc prune --run <run> --min-share-bps <n>` computes a display-only view that collapses non-critical nodes whose share of total exclusive time is below the threshold. It always keeps roots, critical-path and tie-critical nodes, nodes named in warnings, and error nodes, and it reports `retained_plus_collapsed_exclusive_ns` so you can check that the collapsed view still adds up to the original total. Pruning never changes the critical path or attribution.

## Next steps

- [What-if simulation](/SystemCircuit/learn/simulation/): predict what happens when you change a node on or off the critical path.
- [Comparing runs](/SystemCircuit/learn/comparing-runs/): critical-path contributions across two releases.
- [CLI reference](/SystemCircuit/reference/cli/): all `sc graph` and `sc prune` options.
