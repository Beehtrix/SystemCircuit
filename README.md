# SystemCircuit

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Version](https://img.shields.io/badge/version-0.1.0--alpha.0-orange.svg)](Cargo.toml)
[![Rust](https://img.shields.io/badge/rust-1.80%2B-dea584.svg)](Cargo.toml)
[![Unsafe Code](https://img.shields.io/badge/unsafe__code-forbid-brightgreen.svg)](Cargo.toml)

**SystemCircuit** is an open-source, Rust-first, deterministic causal observability, execution-graph attribution, and performance optimization platform for distributed software — with **zero AI/LLM runtime dependencies** and `#![forbid(unsafe_code)]`.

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

## 7-Language SDK Support

All 7 language SDKs build directly on standard **OpenTelemetry** instrumentation, emit canonical `systemcircuit.*` attributes, and enforce sensitive-key PII guardrails at instrumentation time.

| Language | SDK Path | OpenTelemetry Base Library |
| :--- | :--- | :--- |
| **Rust** | [`crates/sdk/`](crates/sdk/) | `tracing` / OpenTelemetry (`opentelemetry`) |
| **C# / .NET** | [`sdk/dotnet/`](sdk/dotnet/) | `System.Diagnostics.ActivitySource` / OpenTelemetry .NET |
| **TypeScript / Node.js** | [`sdk/node/`](sdk/node/) | `@opentelemetry/api` |
| **Python** | [`sdk/python/`](sdk/python/) | `opentelemetry-api` |
| **Go** | [`sdk/go/`](sdk/go/) | `go.opentelemetry.io/otel` |
| **Java** | [`sdk/java/`](sdk/java/) | `io.opentelemetry:opentelemetry-api` |
| **C++17** | [`sdk/cpp/`](sdk/cpp/) | `opentelemetry-cpp` |

---

## 7-Vendor Telemetry & Multi-Cloud Pluggable Support

SystemCircuit is cloud-agnostic and plugs cleanly into existing observability pipelines without duplicating raw log storage (see [docs/PLUGINS-AND-CLOUD-SCALE.md](docs/PLUGINS-AND-CLOUD-SCALE.md)):

- **Telemetry Ingestion & Vendor Log Deep-Links**: Native OTLP/HTTP (Protobuf + Gzip, JSON) ingestion via `/v1/traces` and OTel Collector gateway fan-out (`deploy/otel-collector/multi-vendor-100k-rps.yaml`), with safe external trace/span deep-links to **Datadog**, **Elastic (Kibana)**, **Grafana**, **Google Chronicle**, **New Relic**, **Azure Data Explorer (Kusto)**, and **Splunk**.
- **Pluggable Object Storage (`ArtifactStore`)**: Local disk (`local`), **AWS S3** (`aws_s3`), **Azure Blob Storage** (`azure_blob`), **Google Cloud Storage** (`gcp_gcs`), and **S3-compatible** stores (MinIO, Ceph RGW, Cloudflare R2).
- **Pluggable Event Buses & Job Queues (`JobQueue` + CloudEvents v1.0)**: In-memory (`in_memory`), **Apache Kafka** (`kafka`), **Azure Event Hubs** (`azure_event_hubs`), **Azure Event Grid** (`azure_event_grid`), **AWS SQS** (`aws_sqs`), **GCP Pub/Sub** (`gcp_pubsub`), and **NATS JetStream** (`nats`).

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

- **Ready today**: Core Rust engine (`contracts`, `ingest`, `graph`, `analysis`, `simulation`, `store`, `cli`, `server`, `experiments`), 7-language OpenTelemetry SDKs, React `@xyflow/react` explorer, OTLP/HTTP Protobuf+Gzip & JSON ingestion, SHA-256 content-addressed local store, and Helm/OTel Collector reference configs.
- **Alpha boundaries**: Public JSON/HTTP v1 schemas and SPI traits may evolve before `v1.0.0`. Production multi-tenant deployments should explicitly configure authentication (`bearer_api_key` or `oidc_jwt`) and review [docs/SECURITY-AND-LIMITS.md](docs/SECURITY-AND-LIMITS.md).
- See [STATUS.md](STATUS.md) for detailed milestone status and test evidence.

---

## Community & Governance

- **License**: [Apache License 2.0](LICENSE) ([NOTICE](NOTICE))
- **Contributing**: [CONTRIBUTING.md](CONTRIBUTING.md)
- **Security Policy**: [SECURITY.md](SECURITY.md) & [docs/SECURITY-AND-LIMITS.md](docs/SECURITY-AND-LIMITS.md)
- **Code of Conduct**: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
