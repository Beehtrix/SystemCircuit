---
title: Introduction
description: What SystemCircuit is, the latency questions it answers from your existing OpenTelemetry traces, who it is for, and how mature it is today.
---

SystemCircuit is an open-source Rust tool that turns OpenTelemetry traces into causal execution graphs and tells you which operations actually set your request latency. It runs locally as a single CLI binary, `sc`, and works on traces you already collect.

## The problem

A trace waterfall shows every span. It does not tell you which spans you can speed up to make the request faster.

Take a 100 ms request with a 10 ms setup step, two parallel calls (inventory at 70 ms and payment at 40 ms), and a 20 ms finalize step that waits for both:

```text
time (ms)   0    10                        80        100
setup       [====]
inventory        [=========================]
payment          [==============]
finalize                                   [=========]
```

Three things go wrong when you read this from a waterfall or a span table:

- **Summing spans double-counts.** A parent span of 100 ms that wraps a 70 ms child and a 40 ms child adds up to 210 ms for a 100 ms request.
- **Parallel work hides behind the slowest branch.** Payment looks expensive at 40 ms, but cutting it to 10 ms saves nothing. Inventory is what the finalize step waits on.
- **Summed percentiles are not a percentile.** The p95 of a request is not the sum of the p95s of its spans. Tail spikes in different spans rarely land on the same request, and parallel branches combine as a maximum, not a sum.

What sets latency is the **critical path**: the longest chain of blocking work from start to finish. Here that is setup, inventory, finalize: 10 + 70 + 20 = 100 ms. Payment has 30 ms of **slack**, so it can get 30 ms slower before anyone notices, and making it faster gains nothing.

## What SystemCircuit does

- **Builds a causal graph.** Imports OTLP (JSON or protobuf, optionally gzip) and JSON trace exports from Datadog, Elastic APM, Grafana Tempo, New Relic, Azure Kusto / Application Insights, Splunk, and Google Chronicle, and turns each trace into a validated, cycle-free graph with typed edges.
- **Computes the critical path and slack.** Uses topological dynamic programming in integer nanoseconds, flags ties, and reports per-node slack.
- **Attributes time without double counting.** Uses clipped-interval exclusive time so each nanosecond belongs to exactly one operation.
- **Compares runs.** Aligns operations across releases or across a language migration (for example C# to Rust) using canonical operation IDs, with 1:1, 1:N, and N:1 mappings, and warns about unmatched operations, workload mismatches, and error-rate increases.
- **Simulates what-ifs.** Re-computes the critical path with one operation's duration changed, on a fixed graph, and tells you when the bottleneck moves to another branch.
- **Gates experiments.** Enforces a deny-by-default policy on experiment manifests, and provides a library runner with a behavioral parity gate, randomized interleaved repeats, and bootstrap confidence intervals.
- **Labels its evidence.** Every result says whether it is observed, derived, a hypothesis, simulated, or experimental, and states when a number is only a lower bound.

All analysis is deterministic. There are no AI or LLM dependencies, the workspace forbids `unsafe` code, and stored artifacts are content-addressed with SHA-256.

## Who it is for

- **Backend engineers** deciding which code to optimize, and checking whether an optimization can pay off before writing it.
- **Performance engineers** comparing releases, or a service before and after a rewrite, without being misled by different span structures.
- **SREs** who want a repeatable, offline analysis they can run in CI or attach to an incident report.

## What it is not

- **Not a trace store or an APM replacement.** SystemCircuit reads traces and trace exports you already have. It does not replace your collector, backend, dashboards, or alerting.
- **Not a vendor API client.** The vendor importers read exported JSON files. They do not query vendor APIs.
- **Not proof on its own.** A critical path is observational, and a simulation is a prediction on a fixed graph. Only a controlled experiment counts as evidence that a change made things faster.

## Maturity

SystemCircuit is at `v0.1.0-alpha.0`, an early alpha suitable for local evaluation, CI trace analysis, and synthetic or staging experiments.

- **Verified locally:** the core engine (ingest, graph, analysis, simulation, store, CLI, server, experiments), OTLP and vendor-export import, the content-addressed store, `sc serve` bearer and OIDC auth, rate limiting, and the Rust, .NET, Node.js, and Python helper SDKs.
- **Verified against local emulators only:** cloud object storage (S3, Azure Blob, GCS) and the event buses used by `sc worker` (NATS JetStream, Kafka, SQS, Pub/Sub). None of these have been run against real AWS, Azure, or GCP services.
- **Not yet verified:** the Helm chart has passed `helm lint` and `helm template` but has not been installed on a cluster. The Go, Java, and C++ SDKs are built and tested in CI only. The 100k requests-per-second collector configuration is an untested design target.
- **May change:** the JSON and HTTP v1 schemas and the plugin interfaces can still change before `v1.0.0`.

See [Project status](/SystemCircuit/operate/status/) for details.

## Next steps

- [Quickstart](/SystemCircuit/start/quickstart/): import a trace and find its critical path in a few minutes.
- [Installation](/SystemCircuit/start/installation/): download a release binary or build from source.
- [Core concepts](/SystemCircuit/learn/concepts/): the graph model behind the numbers.
