---
title: Why SystemCircuit
description: The situations where SystemCircuit helps, the feature behind each one, when not to use it, and how mature it is today.
---

Tracing tools show you what happened in a request. SystemCircuit answers a narrower question: which operations actually set end-to-end latency, how that changed between two runs, and what a change would do before you make it. It does this with deterministic graph algorithms on traces you already collect.

This page lists the situations where that helps, the feature behind each one, and where to read more.

## Find what actually sets your p95

A slow span is not always a span worth optimizing. If it runs in parallel with something slower, making it faster changes nothing.

SystemCircuit turns each trace into a causal execution graph, computes the exact critical path and per-operation slack, and attributes time to operations without double counting overlapping work. Operations with zero slack are the ones that move end-to-end latency. Plain OpenTelemetry traces work as they are: dependencies are derived from parent/child spans and their timestamps, and span links add explicit ones. Clock skew, missing parents, and unexplained gaps are reported as warnings, not hidden.

- Read [critical path](/SystemCircuit/learn/critical-path/) and [concepts](/SystemCircuit/learn/concepts/).
- Try it with the [quickstart](/SystemCircuit/start/quickstart/).

## Triage a regression between releases

When p95 rises after a deploy, you need to know which operations moved and whether the comparison is fair.

`sc compare` aligns operations between a baseline run and a candidate run and reports the changes. It warns about unmatched operations, workload mismatches, and error-rate regressions instead of producing a clean-looking number from mismatched inputs. Percentiles are reported per operation and are not summed.

- Read [comparing runs](/SystemCircuit/learn/comparing-runs/).
- Follow [compare releases](/SystemCircuit/guides/compare-releases/).

## Check a language migration

Rewriting a service, for example from C# ASP.NET Core to Rust Axum, changes span names and structure, so a naive diff is useless.

An operation mapping file tells SystemCircuit which operations correspond (one to one, one to many, or many to one). The comparison then lines up the old and new implementations of the same workload and lists anything it could not match. The experiment runner adds a behaviour-parity gate, so a faster candidate that returns different answers fails.

- Follow [language migration](/SystemCircuit/guides/language-migration/).

## Plan capacity with what-if simulation

Before you spend a sprint on a cache or a faster query, you can ask what end-to-end latency would be if one operation took less time.

`sc simulate` replays the trace on the same graph with the new duration. The result is labelled `provenance: "simulated"`, lists its modelling assumptions, and reports `path_switched` when the critical path moves to a different chain of operations. It does not model new contention, retries, or changed concurrency, so treat it as a ranking tool, not a forecast.

- Read [simulation](/SystemCircuit/learn/simulation/).
- Follow [what-if simulation](/SystemCircuit/guides/what-if-simulation/).

## Run optimization experiments safely

A simulation tells you what might help. An experiment tells you whether it did.

The experiment runner in the `systemcircuit-experiments` library executes baseline and candidate arms with randomized, interleaved repeats and reports deterministic bootstrap confidence intervals. From the CLI, `sc experiment plan` checks a manifest and `sc experiment run` authorizes it as a dry run (`"status": "authorized_dry_run"`); neither executes the arms. Experiments are deny-by-default: they run only in allowlisted environments (`local`, `ci`, `staging-isolated`), refuse expired or over-long manifests, abort when the parity gate fails, and roll back on error-rate increases. Results are written to SHA-256 content-addressed evidence bundles.

- Read [experiments](/SystemCircuit/learn/experiments/).

## Gate pull requests in CI

The default `sc` build is a single offline binary, so it fits in a CI job. Import traces from a baseline and from the pull request's build, run `sc compare`, and fail the job from a short script that reads the comparison JSON (for example, on an error-rate warning or a latency budget). `sc view` writes a standalone HTML report you can upload as a build artifact.

`sc compare` does not set a failing exit code for regressions by itself; the pass or fail rule is yours.

- Follow [CI regression gate](/SystemCircuit/guides/ci-regression-gate/).

## Keep analysis private, offline, and auditable

- **Deterministic.** The same inputs give the same outputs. There are no AI, LLM, or ML dependencies, and `deny.toml` bans them.
- **Offline by default.** The default build contains no network, cloud, or TLS crates; CI checks this. Cloud storage, event buses, and OIDC are opt-in [Cargo features](/SystemCircuit/reference/cargo-features/).
- **Local first.** `sc serve` binds to `127.0.0.1:8090` and refuses non-loopback binds without authentication.
- **Redaction.** Sensitive attribute keys (for example `authorization`, `cookie`, `password`, `token`) are dropped before anything is stored.
- **Tamper evident.** Every stored artifact is SHA-256 content-addressed and verified on read and export.
- **Memory safe.** The workspace uses `#![forbid(unsafe_code)]`.

Read [security](/SystemCircuit/operate/security/) and [secure the server](/SystemCircuit/guides/secure-the-server/).

## Use the tools you already have

SystemCircuit reads OTLP and exported files from Datadog APM, Elastic APM, Grafana Tempo, New Relic, Azure Kusto / Application Insights, Splunk, and Google Chronicle. The web explorer links each trace back to the same vendors' UIs. You do not need to change your instrumentation; the [helper SDKs](/SystemCircuit/guides/instrument-with-sdks/) are optional.

See [vendor imports](/SystemCircuit/guides/vendor-imports/) and [alternatives](/SystemCircuit/compare/alternatives/).

## When not to use it

- **You need a trace store, search, dashboards, or alerting.** Use a tracing backend or APM. SystemCircuit does not retain all your traffic or alert on it.
- **You need logs, metrics, or profiles.** SystemCircuit works on traces only.
- **You have no traces.** It needs OpenTelemetry or vendor trace data. It does not auto-instrument.
- **The slow part is inside one operation.** A profiler will tell you more than a span graph.
- **Traces are huge.** A single graph is capped at 10,000 nodes and 50,000 edges, and ingest payloads at 10 MiB.
- **You need production-grade guarantees today.** See the next section.

## Current maturity

SystemCircuit is `v0.1.0-alpha.0`. It is suitable for local evaluation, CI trace analysis, and synthetic or staging experiments.

- **Verified locally:** the core engine (ingest, graph, analysis, simulation, store, CLI, server, experiments), OTLP and vendor-export import, bearer and OIDC auth, rate limiting, the web explorer, and the Rust, .NET, Node, and Python SDKs.
- **Verified against local emulators only:** S3 (LocalStack), Azure Blob (Azurite), GCS (fake-gcs-server), NATS JetStream, Kafka (Redpanda), SQS (LocalStack), and the Pub/Sub emulator. None has run against real AWS, Azure, or GCP.
- **Not yet verified:** Azure Event Hubs TLS and SASL against a real namespace, Event Grid Entra ID tokens, Pub/Sub Workload Identity tokens, and a Helm install on a real cluster. The Go, Java, and C++ SDKs are tested in CI only. The 100k RPS collector config is an untested design target.
- Public JSON and HTTP v1 schemas may change before `v1.0.0`.

See [status](/SystemCircuit/operate/status/) for details.
