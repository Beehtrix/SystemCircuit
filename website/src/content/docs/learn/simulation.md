---
title: What-if simulation
description: How sc simulate predicts the effect of changing one operation's duration on a fixed graph, what path_switched means, and what the prediction cannot tell you.
---

`sc simulate` answers "what happens to end-to-end latency if this operation takes N milliseconds instead?" before you write any optimization code. It changes one node's duration, recomputes the critical path on the same graph, and reports the difference. The answer is a `SIMULATED` prediction, not a measurement.

For a step-by-step guide, see [What-if simulation](/SystemCircuit/guides/what-if-simulation/).

## How it works

```bash
sc simulate --run <run> --node <node-id> --duration-ms <ms>
```

1. Copy the trace's graph.
2. Set the chosen node's duration to the value you gave. The topology and every edge stay exactly as recorded. Dependencies derived from parent/child spans and timestamps are taken from the observed trace too, so a shorter or longer duration never adds or removes a dependency.
3. Compute the critical path on the original graph and on the modified copy.
4. Report both lengths, the predicted savings, and whether the critical path moved.

`--node` takes a node ID as it appears in `sc graph` output (`critical_path.node_timings` keys). `--trace` selects a trace when the run has more than one; by default the first trace in sorted order is used. You can set a longer duration as well as a shorter one, to see how much a regression would cost.

## Reading the result

| Field | Meaning |
| :--- | :--- |
| `baseline_critical_path_ns` | Critical-path length of the recorded graph. |
| `simulated_critical_path_ns` | Critical-path length after the change. |
| `predicted_savings_ns` | Baseline minus simulated. Positive means faster; negative means slower. |
| `baseline_critical_nodes`, `simulated_critical_nodes` | The critical path before and after. |
| `path_switched` | `true` if the critical path is a different set of nodes after the change. |
| `assumptions` | The modelling assumptions this prediction depends on. |
| `warnings` | Conditions that limit or qualify the prediction. |
| `provenance` | Always `SIMULATED`. |
| `artifact_hashes` | SHA-256 hashes of the source graph, the request, the simulated graph, and the algorithm version. |

## Two simulations on the worked example

The [worked example](/SystemCircuit/learn/critical-path/#worked-example) is 100 ms: setup (10 ms), then `branch_a` (70 ms) and `branch_b` (40 ms) in parallel, then a join (20 ms).

**Speed up the branch with slack.** Cut `branch_b` from 40 ms to 10 ms:

```text
total = 10 + max(70, 10) + 20 = 100 ms     savings = 0     path_switched = false
```

`sc simulate` reports `predicted_savings_ns: 0` with a `SIMULATION_ZERO_SAVINGS` warning. `branch_b` had 30 ms of slack, so making it four times faster changes nothing.

**Speed up the critical branch.** Cut `branch_a` from 70 ms to 30 ms:

```text
total = 10 + max(30, 40) + 20 = 70 ms      savings = 30 ms     path_switched = true

before:  root_setup -> branch_a -> root_join_final
after:   root_setup -> branch_b -> root_join_final
```

You removed 40 ms of work but saved only 30 ms. Once `branch_a` drops below 40 ms, `branch_b` becomes the bottleneck. This is the ceiling effect: savings on one branch are capped by the next-longest branch. `sc simulate` reports `path_switched: true` and a `SIMULATION_PATH_SWITCHED` warning, which tells you that further work on `branch_a` will have diminishing returns and the next target is `branch_b`.

## Warnings

| Warning | Raised when |
| :--- | :--- |
| `SIMULATION_ZERO_SAVINGS` | The change saved nothing, because the node had slack or stayed off the critical path. |
| `SIMULATION_PATH_SWITCHED` | The critical path moved to a different chain of nodes. |
| `SIMULATION_CRITICAL_PATH_TIE` | The result has more than one critical path of equal length. |
| `SIMULATION_INCOMPLETE_GRAPH` | The source graph is not `complete`, so the prediction is a lower-bound or uncertain estimate. |
| `SIMULATION_CLOCK_SKEW` | The source graph has suspected clock skew, so the prediction is uncertain. |

## What a fixed-DAG simulation assumes

Every result lists its assumptions explicitly. They are:

- **The graph does not change.** Dependencies and edge types stay the same. No retries are added or removed.
- **Nothing else reacts.** No queueing, lock contention, thread-pool saturation, retry, or backpressure model is applied. Changing one node's duration does not change any other node.
- **The workload does not change.** Arrival rate, concurrency, payload mix, and success and error outcomes stay constant.

Real systems break these assumptions. Speeding up `branch_a` might put more pressure on a database pool that `branch_b` also uses, and slow `branch_b` down. A faster service might also receive more traffic. The simulation cannot see either effect.

:::caution
Treat a simulation as a way to choose what to try next, not as proof of a speedup. A prediction becomes evidence only after a controlled, parity-gated [experiment](/SystemCircuit/learn/experiments/) measures it.
:::

## What a simulation is good for

- **Ruling out work.** If a node has slack, a simulation shows that optimizing it alone saves nothing.
- **Finding the ceiling.** It shows how much you can save on one node before another branch takes over.
- **Choosing the next target.** `simulated_critical_nodes` tells you what the bottleneck will be after the change.
- **Pricing a regression.** A longer `--duration-ms` shows how much a slowdown would cost end to end.

## Limits of the CLI

- `sc simulate` changes one node per call. The underlying library accepts several overrides in one request, but the CLI does not expose that.
- The CLI uses the same scope as `sc graph`: a trace with a single root span is analyzed up to that root's completion, and in other traces fire-and-forget work can form the longest chain. See [Fire-and-forget work](/SystemCircuit/learn/critical-path/#fire-and-forget-work).
- Simulation results are computed on one trace, not on a distribution. Run it on several representative traces before drawing conclusions.

## Embedding a simulation in the HTML explorer

Save the output to a file and pass it to `sc view`:

```bash
sc simulate --run worked-example --node branch_a --duration-ms 30 > simulation.json
sc view --run worked-example --simulation ./simulation.json --out ./worked-example-explorer.html
```

On Windows, use PowerShell 7 or later and save with `Out-File -Encoding utf8NoBOM`, as shown in the [Quickstart](/SystemCircuit/start/quickstart/). Windows PowerShell 5.1 writes files with a byte-order mark or in UTF-16, which `sc` cannot read.

## Next steps

- [Controlled experiments](/SystemCircuit/learn/experiments/)
- [What-if simulation guide](/SystemCircuit/guides/what-if-simulation/)
