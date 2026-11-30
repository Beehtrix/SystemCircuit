# SystemCircuit

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Version](https://img.shields.io/badge/version-0.1.0--alpha.0-orange.svg)](Cargo.toml)
[![Rust](https://img.shields.io/badge/rust-1.89%2B-dea584.svg)](Cargo.toml)
[![Unsafe Code](https://img.shields.io/badge/unsafe__code-forbid-brightgreen.svg)](Cargo.toml)

**SystemCircuit** is an open-source, Rust-first, deterministic causal observability, execution-graph attribution, and performance optimization platform for distributed software — with **zero AI/LLM runtime dependencies** and `#![forbid(unsafe_code)]`.

> **Website**: [manish0jha.github.io/SystemCircuit](https://manish0jha.github.io/SystemCircuit/) — guides, reference, troubleshooting, and comparisons (source in [`website/`](website/)).
>
> **Start Here**: [5-Minute Getting Started](docs/GETTING-STARTED.md) · [Concepts & Learning Guide (with Diagrams)](docs/CONCEPTS-AND-LEARNING.md) · [Production Use-Case Playbooks](docs/USE-CASES.md) · [Runnable Examples](examples/README.md) · [Full Documentation Hub](docs/README.md)

---

## What SystemCircuit Does

- **Causal Execution Graphs**: Ingests OpenTelemetry (OTLP/HTTP Protobuf + Gzip, OTLP/JSON) traces into validated, cycle-free `GraphSnapshot` DAGs with explicit clock-skew, missing-parent, and unexplained-gap detection.
- **Critical Path & Slack Attribution**: Computes exact topological critical paths, per-node slack, and zero-double-counting operation attribution in integer nanoseconds.
- **Cross-Version & Cross-Language Diffs**: Aligns operations across releases or language migrations (e.g., C# ASP.NET Core → Rust Axum) with explicit warnings for unmatched operations, workload mismatches, and error-rate regressions.
- **Counterfactual Simulation**: Runs fixed-DAG what-if latency simulations (`provenance: "simulated"`) that surface modeling assumptions and critical-path switches (`path_switched`).
- **Parity-Gated A/B Experiments**: Enforces deny-by-default environment allowlists, mandatory behavioral parity gates, randomized interleaved repeats, and deterministic bootstrap intervals before recommending any optimization.
- **Zero AI/LLM Dependencies**: 100% deterministic math and graph algorithms — auditable, offline-capable, and reproducible from versioned, SHA-256 content-addressed artifacts.

---

## Language SDK Helpers

SystemCircuit ingests standard OpenTelemetry traces, so **no SDK is required** — any OTel-instrumented service works. The optional helper SDKs are thin wrappers over each language's OpenTelemetry API that emit canonical `systemcircuit.*` attributes and drop sensitive keys at instrumentation time.

| Language | SDK Path | OpenTelemetry Base Library | Maturity |
| :--- | :--- | :--- | :--- |
| **Rust** | [`crates/sdk/`](crates/sdk/) | `tracing` | Alpha (tested) |
| **C# / .NET** | [`sdk/dotnet/`](sdk/dotnet/) | `System.Diagnostics.ActivitySource` | Alpha (tested) |
| **TypeScript / Node.js** | [`sdk/node/`](sdk/node/) | `@opentelemetry/api` | Alpha (tested) |
| **Python** | [`sdk/python/`](sdk/python/) | `opentelemetry-api` | Alpha (tested) |
| **Go** | [`sdk/go/`](sdk/go/) | `go.opentelemetry.io/otel` | Experimental (CI-only) |
| **Java** | [`sdk/java/`](sdk/java/) | `io.opentelemetry:opentelemetry-api` | Experimental (CI-only) |
| **C++17** | [`sdk/cpp/`](sdk/cpp/) | `opentelemetry-cpp` | Experimental (CI-only) |

---

## Telemetry Formats & Extension Points

SystemCircuit plugs into existing observability pipelines without duplicating raw log storage (see [docs/PLUGINS-AND-CLOUD-SCALE.md](docs/PLUGINS-AND-CLOUD-SCALE.md)).

**Verified locally by automated tests:**

- **OTLP ingestion**: OTLP/HTTP (Protobuf + Gzip, JSON) via `POST /v1/traces` and `sc import`.
- **Vendor trace-export importers** (`sc import --format <vendor>`): **Datadog APM**, **Elastic APM**, **Grafana Tempo** (OTLP/JSON), **New Relic**, **Azure Kusto / App Insights**, **Splunk**, and **Google Chronicle (UDM)** JSON exports. These read exported files; they do not query vendor APIs.
- **Trace deep-links** from the web explorer back to the same seven vendors' UIs.
- **Storage & persistent jobs**: local SHA-256 content-addressed run store, tenant-partitioned `TenantScopedStore`, persistent `ImportJob` records surviving restarts, plus `object_store` adapter verified against in-memory and local-FS backends.
- **Server auth, rate limiting & tenancy**: `sc serve` HTTP v1 API (including CloudEvents v1.0 ingest) with fail-closed non-loopback guards, SHA-256 hashed **Bearer API-key auth** (`--auth bearer`), **OIDC/JWT auth** (`--auth oidc`, feature `oidc`, RS256/ES256 JWKS discovery & rotation tested against a local Axum JWKS server), per-tenant **token-bucket rate limiting** (`429` + `Retry-After`), hard tenant isolation, and **Azure Event Grid** push publishing (tested against a local mock HTTP server).

**Implemented behind opt-in Cargo features (unit-tested locally; live emulator integration tests wired in CI via `SC_IT_*`, not yet executed locally):**

- **Cloud object storage** (`cloud-aws`, `cloud-azure`, `cloud-gcp`, umbrella `cloud-storage`): **AWS S3 / S3-compatible (MinIO/R2/Ceph)**, **Azure Blob**, and **GCS** via `object_store` (`sc serve --store <URI>` and `sc worker --store <URI>`).
- **Cloud event buses & ingest worker** (`nats`, `kafka`, `eventhubs`, `eventgrid`, `sqs`, `pubsub`, umbrella `event-buses`): `EventPublisher` SPI (`sc serve --events <URI>`) and pull-based ingest worker (`sc worker --from <URI> --events <URI> --store <URI>`). `kafka` and `eventhubs` use pure-Rust `rskafka` (no `librdkafka`). The `sqs`, `eventgrid`, `pubsub`, `oidc` and cloud-storage features use the `aws-lc-rs` TLS provider, which compiles C code (needs a C compiler); `sqs` also needs Rust 1.94+.
- **Deployment assets**: `deploy/helm/systemcircuit/` (full Kubernetes templates, fail-closed rendering enforced in CI `helm-lint` job — not yet verified on a local `kind` cluster), multi-stage `Dockerfile` (`CARGO_FEATURES` build arg), and an OTel Collector gateway config (`deploy/otel-collector/multi-vendor-100k-rps.yaml`). The **100k RPS** figure is an **untested design target**.
- **Default build remains offline**: `cargo build -p systemcircuit-cli` with default features adds **zero** cloud/network/TLS crates.

---

## Quickstart

### 1. Run the Rust Workspace Tests

```bash
cargo test --workspace
```

### 2. Core CLI Workflow (`sc`)

Build the CLI (`cargo build -p systemcircuit-cli --release`) or run via `cargo run -p systemcircuit-cli --`:

```bash
# Import an OTLP/JSON trace bundle into the content-addressed local run store
sc import ./fixtures/synthetic/otlp/valid_order_trace.otlp.json \
  --run demo-baseline \
  --source-revision v1 \
  --workload-id demo

# Inspect the causal execution graph, critical path, slack, and attribution
sc graph --run demo-baseline

# Compare two runs (cross-version or cross-language)
sc compare --baseline demo-baseline --candidate demo-candidate

# Run a fixed-DAG counterfactual simulation on a bottleneck node
sc simulate --run demo-baseline --node <node_id> --duration-ms 15

# Start the local loopback-only HTTP v1 server & OTLP receiver (127.0.0.1:8090)
sc serve
```

See [docs/PUBLIC-DEMO.md](docs/PUBLIC-DEMO.md) for a full end-to-end synthetic C# vs. Rust walkthrough.

### 3. Launch the Local Web Explorer UI

```bash
cd ui
npm ci
npm run dev
```

---

## Repository Layout

- `crates/` — Core Rust workspace (`contracts`, `ingest`, `graph`, `analysis`, `simulation`, `store`, `cli`, `server`, `experiments`, `sdk`)
- `sdk/` — Multi-language OpenTelemetry helper SDKs (`dotnet`, `node`, `python`, `go`, `java`, `cpp`)
- `ui/` — React + `@xyflow/react` local web explorer
- `schemas/` — Checked-in JSON Schema v1 contracts and `openapi.v1.yaml`
- `fixtures/` — Deterministic synthetic graph, OTLP, vendor, and migration contract fixtures
- `examples/` — Paired synthetic C# (ASP.NET Core) and Rust (Axum) reference applications
- `deploy/` — Kubernetes Helm chart and 100k RPS OTel Collector gateway config
- `docs/` — Architecture Decision Records (`docs/adr/`), security model, cloud-scale guide, and public demo
- `fuzz/` — Cargo-fuzz targets for OTLP ingestion and JSON contracts

---

## `v0.1.0-alpha.0` Scope & Status

SystemCircuit `v0.1.0-alpha.0` is an **early alpha release** suitable for local evaluation, CI trace analysis, and synthetic/staging experimentation:

- **Verified locally**: Core Rust engine (`contracts`, `ingest`, `graph`, `analysis`, `simulation`, `store`, `cli`, `server`, `experiments`), OTLP and vendor-export ingestion, SHA-256 content-addressed tenant-scoped store, `sc serve` Bearer auth, OIDC/JWT auth (against local JWKS server), per-tenant rate limiting, Event Grid push (against local mock HTTP server), persistent import jobs, React `@xyflow/react` explorer, and the Rust, .NET, Node, and Python helper SDKs.
- **Verified against local emulators (opt-in Cargo features)**: cloud object storage (`s3://` via LocalStack S3, `azblob://` via Azurite, `gcs://` via fake-gcs-server) and the `sc worker` event buses (NATS JetStream, Kafka via Redpanda, SQS via LocalStack, Pub/Sub emulator). None of these have been run against the real AWS / Azure / GCP services yet.
- **Implemented but not yet verified**: Azure Event Hubs TLS + SASL against real Azure (the code path is verified against Redpanda), Event Grid Entra ID tokens, and Pub/Sub Workload Identity tokens. The Helm chart passes `helm lint` / `helm template` checks but has not been installed on a cluster. Go/Java/C++ helper SDKs are CI-only. The OTel Collector 100k RPS config is an **untested design target**.
- **Alpha boundaries**: Public JSON/HTTP v1 schemas and SPI traits may evolve before `v1.0.0`. `sc serve` fails closed on non-loopback binds without `--auth bearer` or `--auth oidc` (unless explicitly overridden with `--insecure-no-auth`); review [docs/SECURITY-AND-LIMITS.md](docs/SECURITY-AND-LIMITS.md) and [docs/dev/CLOUD-BUILD-REPORT.md](docs/dev/CLOUD-BUILD-REPORT.md).
- See [STATUS.md](STATUS.md) for detailed milestone status and test evidence.

---

## Community & Governance

- **License**: [Apache License 2.0](LICENSE) ([NOTICE](NOTICE))
- **Contributing**: [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security Policy**: [SECURITY.md](SECURITY.md) & [docs/SECURITY-AND-LIMITS.md](docs/SECURITY-AND-LIMITS.md)
- **Code of Conduct**: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
