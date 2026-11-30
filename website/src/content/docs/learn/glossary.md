---
title: Glossary
description: Short definitions of the terms used across the SystemCircuit documentation, each linked to the page that explains it in depth.
---

**Alignment (1:1, 1:N, N:1)**: How operations in two runs are matched. One span can map to one span (1:1), one span to several (1:N), or several to one (N:1). See [Comparing runs](/SystemCircuit/learn/comparing-runs/#mapping-files).

**Attribution**: The split of a trace's exclusive time by canonical operation into time on and off the critical path. The parts always add up to the total. See [Critical path and slack](/SystemCircuit/learn/critical-path/#attribution-without-double-counting).

**`awaits` edge**: A blocking edge meaning the target could not continue until the source finished, such as a join. See [Core concepts](/SystemCircuit/learn/concepts/#from-span-tree-to-execution-graph).

**Blocking edge**: An edge used to compute the critical path: `follows_from`, `awaits`, or `resource_dependency`. `message` and `inferred` edges do not block. `parent_of` edges do not block by themselves, but the analysis derives containment-completion and sibling-sequencing dependencies from them. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Bootstrap confidence interval**: A 95% interval for the difference between candidate and baseline, computed by resampling independent run means 2,000 times with a recorded seed. See [Controlled experiments](/SystemCircuit/learn/experiments/#stage-d-bootstrap-confidence-intervals).

**Canonical operation ID**: A stable, business-level name for what a span does, such as `order.payment`, taken from the `systemcircuit.operation.id` attribute. Attribution and comparison group by it. See [Comparing runs](/SystemCircuit/learn/comparing-runs/#canonical-operation-ids).

**`CAUSALITY_CONFLICT`**: A critical-path warning raised when an explicit blocking edge is ignored because its target started before its source finished. Confidence is capped at `medium`. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Clipped-interval exclusive time**: Exclusive time computed by clipping each child to its parent's interval and subtracting the union of the clipped intervals, so overlapping children are counted once. See [Core concepts](/SystemCircuit/learn/concepts/#clipped-interval-exclusive-time).

**Clock quality**: A graph field recording how trustworthy its timestamps are: `monotonic_local`, `synchronized_utc`, `unsynchronized_skew_suspected`, or `unknown`. See [Core concepts](/SystemCircuit/learn/concepts/#clock-quality).

**Clock skew**: Disagreement between host clocks, detected when a child span starts before or ends after its parent. Raises `CLOCK_SKEW_DETECTED` and makes the critical path a lower bound. See [Core concepts](/SystemCircuit/learn/concepts/#imperfect-telemetry).

**Completeness**: A graph field recording whether data is missing: `complete`, `partial_missing_spans`, `sampled`, or `incomplete_unknown_gap`. See [Core concepts](/SystemCircuit/learn/concepts/#completeness).

**Containment completion**: A dependency derived from timestamps: a child span that starts and ends inside its parent's interval must finish before the parent can finish. Children that outlive their parent are detached and get no dependency. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Content addressing**: Identifying each stored artifact by its SHA-256 digest, recorded in the run's `manifest.json` and re-checked on every read, so any change is detectable. See [Architecture](/SystemCircuit/learn/architecture/#the-content-addressed-store).

**Critical path**: The longest chain of blocking work through a trace, weighted by exclusive time. Its length is the latency the telemetry can explain. See [Critical path and slack](/SystemCircuit/learn/critical-path/).

**Critical share**: An operation's share of the critical-path length, in basis points (`critical_share_bps`, where 10000 is 100%). See [Critical path and slack](/SystemCircuit/learn/critical-path/#attribution-without-double-counting).

**DAG (directed acyclic graph)**: A graph whose edges have a direction and contain no cycles. Each trace becomes a DAG; a trace graph with a cycle is rejected. See [Core concepts](/SystemCircuit/learn/concepts/#from-span-tree-to-execution-graph).

**Deny-by-default policy**: The rule that an experiment manifest is refused unless it is approved, unexpired, targets an allowed non-production environment, and stays within limits. See [Controlled experiments](/SystemCircuit/learn/experiments/#stage-a-manifest-and-policy).

**`DERIVED`**: The evidence class for results computed deterministically from observed data, such as critical paths, attribution, and comparisons. See [Core concepts](/SystemCircuit/learn/concepts/#evidence-and-provenance).

**Earliest finish (EF) and latest finish (LF)**: The earliest time a node can finish given its predecessors, and the latest it can finish without delaying the request. Slack is LF minus EF. See [Critical path and slack](/SystemCircuit/learn/critical-path/#how-the-critical-path-is-computed).

**Evidence class**: A label on every artifact saying how it was produced: `OBSERVED`, `DERIVED`, `HYPOTHESIS`, `SIMULATED`, or `EXPERIMENTAL`. Also called provenance. See [Core concepts](/SystemCircuit/learn/concepts/#evidence-and-provenance).

**Exclusive time**: The part of a span's duration not covered by any child span (`exclusive_duration_ns`). Summing it never double-counts. See [Core concepts](/SystemCircuit/learn/concepts/#inclusive-and-exclusive-time).

**Experiment manifest**: A JSON file describing an experiment: target, environment, limits, expiry, owner, rollback plan, and hypothesis. Checked by `sc experiment plan` and `sc experiment run`. See [Controlled experiments](/SystemCircuit/learn/experiments/#stage-a-manifest-and-policy).

**`EXPERIMENTAL`**: The evidence class for results measured in a controlled, parity-gated experiment. The only class that supports a promotion decision. See [Controlled experiments](/SystemCircuit/learn/experiments/).

**Fixed-DAG simulation**: A what-if prediction that changes one node's duration and recomputes the critical path while holding the graph, load, and contention constant. See [What-if simulation](/SystemCircuit/learn/simulation/).

**`follows_from` edge**: A blocking edge meaning the target started after the source finished. The default type for span links. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**`GraphSnapshot`**: The versioned v1 data structure for one trace's execution graph: nodes, typed edges, warnings, clock quality, and completeness. See [Data contracts](/SystemCircuit/reference/data-contracts/).

**`HYPOTHESIS`**: The evidence class for heuristic or untested claims, such as inferred edges. See [Core concepts](/SystemCircuit/learn/concepts/#evidence-and-provenance).

**Inclusive time**: A span's full wall-clock duration, including its children (`duration_ns`). Summing it across nested spans double-counts. See [Core concepts](/SystemCircuit/learn/concepts/#inclusive-and-exclusive-time).

**`INFERRED_SIBLING_ORDER`**: A critical-path warning raised when sibling ordering was inferred from timestamps. Confidence is capped at `high`. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Interleaved repeats**: Running baseline and candidate repeats in seeded random pairs (AB or BA) so time-based drift affects both arms equally. See [Controlled experiments](/SystemCircuit/learn/experiments/#stage-c-interleaved-repeats).

**Lower bound**: A critical-path length marked `is_lower_bound_only: true` because the graph is incomplete or clocks are skewed. The true value is at least this large. See [Critical path and slack](/SystemCircuit/learn/critical-path/#gaps-partial-traces-and-lower-bounds).

**Mapping file**: A JSON file that assigns baseline and candidate span names to canonical operation IDs for `sc compare --mapping`. See [Comparing runs](/SystemCircuit/learn/comparing-runs/#mapping-files).

**`message` edge**: A non-blocking edge for asynchronous, fire-and-forget delivery. See [Critical path and slack](/SystemCircuit/learn/critical-path/#fire-and-forget-work).

**Missing parent**: A span whose parent ID is not in the trace. Raises `MISSING_PARENT_SPAN` and marks the graph `partial_missing_spans`. See [Core concepts](/SystemCircuit/learn/concepts/#imperfect-telemetry).

**`OBSERVED`**: The evidence class for sanitized telemetry as recorded. See [Core concepts](/SystemCircuit/learn/concepts/#evidence-and-provenance).

**Outcome stratification**: Keeping successful traces and all traces in separate distributions so a candidate that fails fast does not look like a speedup. See [Comparing runs](/SystemCircuit/learn/comparing-runs/#outcome-stratification).

**`parent_of` edge**: A containment edge from a parent span to its child. It does not block by itself; the analysis derives containment-completion and sibling-sequencing dependencies from it and from timestamps. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Parity gate**: A check that the candidate returns the same responses as the baseline on a suite of golden vectors. If it fails, no benchmark runs. See [Controlled experiments](/SystemCircuit/learn/experiments/#stage-b-behavioral-parity).

**`path_switched`**: A simulation field that is `true` when the critical path after the change is a different set of nodes. It signals that the bottleneck moved. See [What-if simulation](/SystemCircuit/learn/simulation/#two-simulations-on-the-worked-example).

**Predicted savings**: Baseline minus simulated critical-path length (`predicted_savings_ns`). Positive means faster. See [What-if simulation](/SystemCircuit/learn/simulation/#reading-the-result).

**Provenance**: See evidence class.

**Pruning**: A display-only view that collapses low-impact, non-critical nodes. It never changes the critical path or attribution totals. See [Critical path and slack](/SystemCircuit/learn/critical-path/#pruning-for-display).

**`resource_dependency` edge**: A blocking edge meaning the target depended on a resource, such as a lock or pool slot, that the source held. See [Core concepts](/SystemCircuit/learn/concepts/#from-span-tree-to-execution-graph).

**Run**: One import stored under a run ID, holding one or more traces and a manifest. See [Core concepts](/SystemCircuit/learn/concepts/#runs-traces-and-operations).

**Run store**: The directory where runs are kept, `.systemcircuit/runs` by default. See [Architecture](/SystemCircuit/learn/architecture/#the-content-addressed-store).

**Scenario ID**: The scenario a trace belongs to, from the `systemcircuit.scenario.id` attribute or the run's workload ID. Used to pair runs in a comparison. See [Comparing runs](/SystemCircuit/learn/comparing-runs/#workload-and-scenario-pairing).

**Sibling sequencing**: A dependency derived from timestamps: under the same parent, a child that starts after a sibling ended is treated as waiting for it. Raises `INFERRED_SIBLING_ORDER`. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**`SIMULATED`**: The evidence class for fixed-DAG predictions. A prioritization aid, not proof. See [What-if simulation](/SystemCircuit/learn/simulation/).

**Slack**: How much later a node could finish without delaying the request (`slack_ns`). Nodes with zero slack are on the critical path. See [Critical path and slack](/SystemCircuit/learn/critical-path/).

**Span link**: An OpenTelemetry reference from one span to another. SystemCircuit turns links into explicit blocking or message edges, typed by the `systemcircuit.edge.kind` attribute, on top of the dependencies it derives from parent/child spans. See [Core concepts](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

**Tie**: Two or more critical paths of equal length. Reported with `has_critical_path_ties` and `is_tie_critical`. See [Critical path and slack](/SystemCircuit/learn/critical-path/#ties).

**Trace**: One request, identified by its trace ID, analyzed as its own graph. See [Core concepts](/SystemCircuit/learn/concepts/#runs-traces-and-operations).

**Unexplained gap**: Wall-clock time in a trace that the blocking chain does not account for (`unexplained_gap_ns`). It is reported even when no `UNKNOWN_TIME_GAP` import warning was raised. See [Critical path and slack](/SystemCircuit/learn/critical-path/#gaps-partial-traces-and-lower-bounds).

**Workload ID**: A label for the load a run was captured under, set with `sc import --workload-id`. Comparisons warn when it differs between runs. See [Comparing runs](/SystemCircuit/learn/comparing-runs/#workload-and-scenario-pairing).
