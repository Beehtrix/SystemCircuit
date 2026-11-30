---
title: FAQ
description: "Answers to common evaluation questions about SystemCircuit: tracing backends, agents, languages, privacy, platforms, license, and maturity."
---

## Does SystemCircuit replace Jaeger, Tempo, or my APM?

No. It is not a trace store, search UI, or alerting system. It takes traces you already have, builds an execution graph per trace, and answers narrower questions: which operations set end-to-end latency (the critical path), how much slack the others have, what changed between two runs, and what a faster operation would do to total latency. Keep your tracing backend for collection, retention, and search. See [Alternatives](/SystemCircuit/compare/alternatives/) and [Why SystemCircuit](/SystemCircuit/compare/why-systemcircuit/).

## Do I need to install an agent?

No. There is no agent or sidecar. You can:

- import exported trace files with `sc import`,
- send OTLP/HTTP to `POST /v1/traces` on `sc serve` (for example from an OpenTelemetry Collector `otlphttp` exporter), or
- feed messages from a broker to `sc worker`.

See [Import traces](/SystemCircuit/guides/import-traces/).

## Which telemetry formats are supported?

OpenTelemetry OTLP (JSON, and Protobuf over HTTP, optionally gzip-compressed), plus JSON exports from Datadog APM, Elastic APM, Grafana Tempo (OTLP JSON), New Relic, Azure Kusto / Application Insights, Splunk, and Google Chronicle (UDM). The vendor importers read exported files; they do not call vendor APIs. OTLP over gRPC is not served directly; put a Collector in front. See [Vendor imports](/SystemCircuit/guides/vendor-imports/).

## Which languages can I trace?

Any language with OpenTelemetry instrumentation; SystemCircuit reads standard OTLP, so no SDK is required. Optional helper SDKs add canonical `systemcircuit.*` attributes (for matching operations across languages) and drop sensitive keys at the source:

| Language | Location | Status |
| --- | --- | --- |
| Rust | `crates/sdk` | tested locally |
| C# / .NET | `sdk/dotnet` | tested locally |
| TypeScript / Node.js | `sdk/node` | tested locally |
| Python | `sdk/python` | tested locally |
| Go, Java, C++17 | `sdk/go`, `sdk/java`, `sdk/cpp` | built and tested in CI only |

See [Instrument with SDKs](/SystemCircuit/guides/instrument-with-sdks/).

## Does my trace data leave my machine?

Not unless you configure it to. The default build has no network client code at all; `sc import` and the other offline commands only read and write local files, and `sc serve` listens on `127.0.0.1` by default. Data goes elsewhere only when you choose a cloud storage URI, an event broker, or OIDC, all of which are opt-in Cargo features. There are no AI, LLM, or telemetry-reporting dependencies.

## What is stored, and is it redacted?

Each run stores the normalized trace (`traces/normalized.json`), the graphs, and the analysis results, plus a SHA-256 manifest. The raw input file is not stored; the normalized trace records `input_sha256`, the SHA-256 of the exact bytes you submitted, so you can still show which file a run came from. Everything stored keeps only allowlisted attributes and drops keys containing tokens such as `password`, `token`, `secret`, `cookie`, `authorization`, `user_id`, `body`, and `payload`. Span names and timings remain, so still restrict access to the run store. Details are in [Security](/SystemCircuit/operate/security/).

## Does it run on Windows?

Yes. `sc` is a single native binary. Release builds are produced for Windows x86-64, Linux x86-64, and macOS (Apple silicon and Intel). The project's own development and local test runs are done on Windows. The cloud-feature release build (`sc-linux-x86_64-cloud`) and the Docker image are Linux only; on other platforms, build from source with the features you need. See [Installation](/SystemCircuit/start/installation/).

## Do I need Rust to use it?

Only to build from source. A default build needs Rust 1.89 or newer; builds with the `sqs` feature need Rust 1.94 and a C toolchain. See [Cargo features](/SystemCircuit/reference/cargo-features/).

## Is there a web UI?

Two. `sc view` writes a single HTML file with an SVG graph that works offline. The `ui/` directory has a React explorer you run with `npm run dev`. `sc serve` serves the API only, not the UI. See [Web explorer](/SystemCircuit/guides/web-explorer/).

## Does it use AI or machine learning to find bottlenecks?

No. Critical path, slack, attribution, comparison, and simulation are deterministic graph algorithms over integer nanoseconds. The same input gives the same output. Results carry provenance (`OBSERVED`, `DERIVED`, `SIMULATED`, `EXPERIMENTAL`) so a prediction is never presented as a measurement.

## Can it change my services?

No. SystemCircuit only reads telemetry. The experiment commands evaluate a manifest against a deny-by-default policy and record the decision; they do not deploy, restart, or send load to anything. See [Experiments](/SystemCircuit/learn/experiments/).

## How large a trace can it handle?

Per payload: 10 MiB, 1,000 traces, 50,000 spans in total, 10,000 spans per trace. Per graph: 10,000 nodes and 50,000 edges. Larger inputs are rejected with an explicit `limit exceeded` error rather than truncated. Split bigger exports into several runs.

## Is it production-ready?

Not yet. `v0.1.0-alpha.0` is an early alpha for local evaluation, CI regression checks, and staging. The core engine and local server are tested; cloud storage and most event buses are tested only against local emulators; real AWS, Azure, and GCP services and a real Kubernetes install have not been tested. JSON contracts and the HTTP API may change before `v1.0.0`. See [Status](/SystemCircuit/operate/status/).

## Can several teams share one server?

Yes. With `--auth bearer` or `--auth oidc`, each API key or token maps to a tenant, and all data is partitioned by tenant. Per-tenant rate limits and optional scopes (`runs:read`, `runs:write`) are available. See [Secure the server](/SystemCircuit/guides/secure-the-server/).

## Can I run it in Kubernetes?

There is a Dockerfile and a Helm chart with fail-closed checks for unsafe settings. The chart passes `helm lint` and `helm template` in CI but has not yet been installed on a real cluster. See [Kubernetes with Helm](/SystemCircuit/guides/kubernetes-helm/).

## What is the license?

Apache License 2.0. Third-party notices are in [`NOTICE`](https://github.com/Manish0Jha/SystemCircuit/blob/main/NOTICE). The dependency license audit is in [ADR-0006](https://github.com/Manish0Jha/SystemCircuit/blob/main/docs/adr/ADR-0006-license-and-oss-reuse.md), and `cargo deny` runs in CI.

## How do I report a bug or a security issue?

Bugs: open an issue on [GitHub](https://github.com/Manish0Jha/SystemCircuit/issues). Security issues: use GitHub private vulnerability reporting, as described in [Security](/SystemCircuit/operate/security/#reporting-a-vulnerability). To contribute, start with [Contributing](/SystemCircuit/contribute/overview/).
