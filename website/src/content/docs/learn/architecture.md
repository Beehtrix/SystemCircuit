---
title: Architecture
description: The SystemCircuit crates and what each is responsible for, how data flows from trace to report, the plugin interfaces, and the content-addressed store.
---

SystemCircuit is a single Cargo workspace. A small set of pure, deterministic crates does all the analysis; separate crates handle storage, the HTTP server, and the CLI. This page explains how they fit together. For the design decisions behind it, see the [architecture decision records](https://github.com/Manish0Jha/SystemCircuit/tree/main/docs/adr).

## Design principles

- **Pure core.** The `contracts`, `graph`, `analysis`, and `simulation` crates have no Tokio, HTTP, or UI dependencies. They take data in and return data out.
- **Integer time.** Timestamps are `i64` nanoseconds and durations are `u64` nanoseconds, with checked arithmetic. Overflow and negative durations are errors, not silent wraparound.
- **Determinism.** Maps are ordered (`BTreeMap`) and output JSON is canonically sorted, so the same input gives the same output on every platform.
- **No unsafe code.** Every crate uses `#![forbid(unsafe_code)]`.
- **No AI or LLM dependencies.** All results come from graph algorithms and arithmetic.
- **Offline by default.** The default build of `sc` includes no cloud SDK, HTTP client, or TLS crates. Cloud backends are opt-in [Cargo features](/SystemCircuit/reference/cargo-features/).

## Crates

| Crate | Responsibility | Depends on (workspace crates) |
| :--- | :--- | :--- |
| `contracts` | Versioned v1 data types: `GraphSnapshot`, evidence records, comparison reports, simulation requests and results, experiment manifests. Checked time arithmetic, hashing, and the sensitive-attribute filter. | none |
| `ingest` | Parses OTLP (JSON or protobuf, raw or gzip) and vendor exports through telemetry adapters. Enforces size and decompression limits, redacts attributes, and deduplicates spans. | `contracts` |
| `graph` | Builds a `GraphSnapshot` per trace: typed edges, clipped-interval exclusive time, and detection of clock skew, missing parents, gaps, duplicates, multiple roots, and cycles. | `contracts`, `ingest` |
| `analysis` | Critical path, slack, tie detection, per-operation attribution, and cross-run comparison. | `contracts`, `graph`, `ingest` |
| `simulation` | Fixed-DAG what-if simulation and display-only pruning. | `contracts`, `graph`, `analysis`, `ingest` |
| `store` | Content-addressed run store on the local filesystem, storage interfaces, tenant isolation, and opt-in cloud object storage. | `contracts` |
| `experiments` | Manifest policy, parity gate, interleaved scheduling, bootstrap statistics, folded-stack profile import, and evidence bundles. | `contracts`, `store` |
| `server` | The `sc serve` HTTP v1 API and OTLP/HTTP receiver, authentication, rate limiting, lifecycle CloudEvents, event-bus publishers, and the `sc worker` ingest consumer. | all of the above |
| `cli` | The `sc` binary and the self-contained HTML explorer. | all of the above |
| `sdk` | Optional Rust helpers for annotating `tracing` spans with canonical operation IDs. Not used by the CLI. | `contracts` |

Helper SDKs for .NET, Node.js, Python, Go, Java, and C++ live under [`sdk/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/sdk), and the React explorer under [`ui/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/ui).

## Data flow

```text
 OTLP JSON / protobuf / gzip          vendor JSON exports          pre-built GraphSnapshot
 (file, POST /v1/traces, worker)      (Datadog, Elastic, ...)      JSON
              \                               |                         /
               v                              v                        v
          ingest: TelemetryAdapter -> limits -> redaction -> dedupe -> normalized spans
                                              |
                                              v
          graph: GraphSnapshot per trace (typed edges, exclusive time, warnings,
                 clock_quality, completeness); cycles rejected
                                              |
                                              v
          analysis: critical path + slack + ties  ->  attribution by operation
                                              |
                                              v
          store: traces/normalized.json, graphs/<trace>.json,
                 analysis/<trace>.path.json, analysis/<trace>.attribution.json,
                 manifest.json (SHA-256 of every artifact)
                                              |
            +------------------+--------------+---------------+-------------------+
            v                  v                              v                   v
       sc graph           sc compare                    sc simulate           sc view / UI
       (read)             (analysis::compare)           (simulation)          (HTML, React)
```

Import does the expensive work once. The critical path and attribution are computed at import and stored next to the graph. `sc graph` verifies each artifact's hash as it reads it back rather than recomputing it.

## Interfaces you can extend

Each external boundary sits behind a narrow Rust trait, so storage, transport, and auth can change without touching the analysis code.

| Trait | Crate | Purpose | Built-in implementations |
| :--- | :--- | :--- | :--- |
| `TelemetryAdapter` | `ingest` | Normalize a telemetry payload into spans. | OTLP, Datadog, Elastic APM, Grafana Tempo, New Relic, Kusto / Application Insights, Splunk, Chronicle |
| `ArtifactStore` | `store` | Put, get, list, and delete immutable artifacts by key, returning SHA-256 hashes. | Local filesystem, in-memory, and `object_store` for S3, Azure Blob, and GCS (opt-in) |
| `MetadataIndex` | `store` | Store and list run manifests per tenant. | Local, in-memory, `object_store` |
| `EventPublisher` | `server` | Publish lifecycle CloudEvents v1.0. | In-memory, plus NATS, Kafka, Event Hubs, Event Grid, SQS, Pub/Sub (opt-in) |
| `JobQueue` | `server` | Track server import jobs. | In-memory queue; the server also persists job records so they survive restarts |
| `TenantAuthProvider` | `server` | Authenticate a request and resolve its tenant. | No auth (loopback only), bearer API keys, OIDC/JWT (opt-in) |

The server also has a per-tenant token-bucket rate limiter, and the React explorer builds deep links back to seven vendors' trace views. `sc plugins` prints the adapters, storage backends, and event brokers compiled into your binary.

Adding a backend means implementing the trait and registering it. Using a backend URI whose Cargo feature is not compiled in fails with an error that names the feature to enable. See [Storage URIs](/SystemCircuit/reference/storage-uris/) and [Event bus URIs](/SystemCircuit/reference/event-bus-uris/).

## The content-addressed store

A store is a directory of runs (`.systemcircuit/runs` by default). Each run is a directory named by its run ID:

```text
.systemcircuit/runs/
  order-csharp-baseline/
    manifest.json
    traces/normalized.json
    graphs/9575f068b38234b07c60574fd7144489.json
    analysis/9575f068b38234b07c60574fd7144489.path.json
    analysis/9575f068b38234b07c60574fd7144489.attribution.json
```

- `traces/normalized.json` is the normalized, redacted trace: spans with only allowlisted attributes, plus `input_sha256`, the SHA-256 of the exact bytes you submitted. The raw input file is not stored. A run imported from a pre-built `GraphSnapshot` has no `traces/` entry; only the graph and analysis are stored.
- `manifest.json` records the run ID, source revision, workload ID, creation time, and the SHA-256 digest of every artifact. Every read of an artifact, by the CLI or the HTTP API, re-checks its digest and fails on a mismatch (`409 INTEGRITY_FAILED` over HTTP).
- Runs are immutable. Importing to an existing run ID fails.
- Run, trace, and tenant IDs must match `[A-Za-z0-9._-]+`, which prevents path traversal.
- `sc export --run <id> --out <dir>` verifies every digest before copying the run, so tampering or corruption is detected.

The server wraps storage in a tenant-scoped layer: every key is partitioned by tenant, so one tenant cannot read another's runs, manifests, graphs, evidence, or jobs. With the cloud features, `sc serve --store` and `sc worker --store` accept `s3://`, `azblob://`, and `gcs://` URIs. The other CLI commands (`import`, `graph`, `compare`, `simulate`, `view`) work on a local store directory only.

## Server and worker

`sc serve` exposes the HTTP v1 API and an OTLP/HTTP receiver on `127.0.0.1:8090` by default. It refuses to bind to a non-loopback address without authentication unless you pass an explicit insecure override. `sc worker` pulls telemetry from an event bus, imports it into a store, and publishes lifecycle events to a separate destination. See [Run the server](/SystemCircuit/guides/run-the-server/) and [Worker and event buses](/SystemCircuit/guides/worker-and-event-buses/).

:::note
Cloud storage and event buses are verified against local emulators only, not against real AWS, Azure, or GCP services. The Helm chart has not been installed on a real cluster. See [Project status](/SystemCircuit/operate/status/).
:::

## Next steps

- [Data contracts](/SystemCircuit/reference/data-contracts/)
- [HTTP API](/SystemCircuit/reference/http-api/)
- [Security](/SystemCircuit/operate/security/)
