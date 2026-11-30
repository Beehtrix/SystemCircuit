# SystemCircuit Documentation Hub

Welcome to the **SystemCircuit** documentation. SystemCircuit is an open-source, Rust-first, deterministic causal observability, execution-graph attribution, and performance optimization platform — built with `#![forbid(unsafe_code)]` and **zero AI/LLM runtime dependencies**.

Whether you are evaluating SystemCircuit on a laptop in 5 minutes, migrating a latency-sensitive service to Rust, or configuring a multi-tenant Kubernetes deployment (100,000 RPS untested design target), use the learning paths below to jump straight to what you need.

---

## Learning Path

| Step | Guide | Time | What You Will Learn |
| :---: | :--- | :---: | :--- |
| **1** | **[5-Minute Getting Started](GETTING-STARTED.md)** | 5 min | Build `sc`, import synthetic & C#/Rust traces, inspect critical paths, run `sc compare` & `sc simulate`, open the standalone HTML and live React explorers, and import vendor exports. |
| **2** | **[Concepts & Deep-Dive Learning](CONCEPTS-AND-LEARNING.md)** | 15 min | Visual Mermaid lessons on why waterfalls & summing p95s mislead, temporal activity DAGs, clipped-interval exclusive time, critical path & slack shifts, evidence taxonomy, cross-language alignment, and parity-gated A/B experiments. |
| **3** | **[Production Use Cases & Playbooks](USE-CASES.md)** | 15 min | 5 concrete engineering playbooks: C#/Python/Node → Rust migration, hunting p95 regressions alongside 7 telemetry vendors, pre-release counterfactual capacity planning, GitHub Actions CI gates, and a reference cloud deployment design. |
| **4** | **[Public Synthetic Demo Walkthrough](PUBLIC-DEMO.md)** | 10 min | Reproducible offline end-to-end walkthrough running the paired C# ASP.NET Core and Rust Axum reference Order APIs with `sc export` integrity verification and policy-gated experiments. |
| **5** | **[Pluggable Architecture & Cloud Deployment](PLUGINS-AND-CLOUD-SCALE.md)** | 10 min | The pluggable extension points (4 Rust SPI traits plus the experiment runner and UI log deep-links), opt-in Cargo features, CLI flags, env vars, CloudEvents lifecycle types, honest verification status for cloud storage/event buses/OIDC/Helm, and the reference tail-sampling OTel Collector gateway (100k RPS untested design target). |
| **6** | **[Security Model, Privacy & Resource Limits](SECURITY-AND-LIMITS.md)** | 10 min | Threat model, loopback-only default binding (`127.0.0.1:8090`), PII/sensitive-key scrubbing, `IngestLimits` / `GraphPolicy` caps, SHA-256 tamper detection, and deny-by-default experiment guardrails. |

---

## Architecture Decisions & API Contracts

| Resource | Path | Description |
| :--- | :--- | :--- |
| **ADR-0001** | [`docs/adr/ADR-0001-monorepo-and-architecture.md`](adr/ADR-0001-monorepo-and-architecture.md) | Monorepo workspace layout, crate boundaries, and zero-AI architecture |
| **ADR-0002** | [`docs/adr/ADR-0002-graph-semantics.md`](adr/ADR-0002-graph-semantics.md) | Outcome-scoped activity DAGs, typed edge taxonomy, and critical-path math |
| **ADR-0003** | [`docs/adr/ADR-0003-clock-and-completeness.md`](adr/ADR-0003-clock-and-completeness.md) | Clock-skew handling, missing parents, sampling policies, and unexplained gaps |
| **ADR-0004** | [`docs/adr/ADR-0004-cross-version-alignment.md`](adr/ADR-0004-cross-version-alignment.md) | Cross-language canonical operation IDs, 1:1 / 1:N / N:1 alignment, and outcome stratification |
| **ADR-0005** | [`docs/adr/ADR-0005-storage-strategy.md`](adr/ADR-0005-storage-strategy.md) | SHA-256 content-addressed run store and pluggable object-storage SPI |
| **ADR-0006** | [`docs/adr/ADR-0006-license-and-oss-reuse.md`](adr/ADR-0006-license-and-oss-reuse.md) | Apache-2.0 licensing, dependency hygiene, and open-source reuse rules |
| **OpenAPI v1** | [`schemas/openapi.v1.yaml`](../schemas/openapi.v1.yaml) | HTTP v1 REST API and `/v1/traces` OTLP/HTTP receiver contract |
| **JSON Schemas** | [`schemas/`](../schemas/) | Versioned v1 JSON Schemas (`graph-snapshot`, `comparison-report`, `evidence-record`, `experiment-manifest`) |

---

## 7-Language OpenTelemetry SDKs

All 7 SDKs layer directly onto standard OpenTelemetry instrumentation, emit canonical `systemcircuit.operation.id` attributes, and block sensitive PII keys at instrumentation time.

| Language | Directory | OpenTelemetry Foundation |
| :--- | :--- | :--- |
| **Rust** | [`crates/sdk/`](../crates/sdk/) | `tracing` + `tracing-opentelemetry` / `opentelemetry` |
| **C# / .NET** | [`sdk/dotnet/`](../sdk/dotnet/) | `System.Diagnostics.ActivitySource` / OpenTelemetry .NET |
| **TypeScript / Node.js** | [`sdk/node/`](../sdk/node/) | `@opentelemetry/api` |
| **Python** | [`sdk/python/`](../sdk/python/) | `opentelemetry-api` |
| **Go** | [`sdk/go/`](../sdk/go/) | `go.opentelemetry.io/otel` |
| **Java** | [`sdk/java/`](../sdk/java/) | `io.opentelemetry:opentelemetry-api` |
| **C++17** | [`sdk/cpp/`](../sdk/cpp/) | `opentelemetry-cpp` |

---

## Quick Navigation by Role

```mermaid
flowchart LR
    Start["New to SystemCircuit?"] --> Eval["Evaluate in 5 min"]
    Start --> Learn["Understand the Math"]
    Start --> Migrate["Migrate a Service"]
    Start --> Platform["Deploy at Scale"]

    Eval --> GS["GETTING-STARTED.md"]
    Learn --> CL["CONCEPTS-AND-LEARNING.md"]
    Migrate --> UC["USE-CASES.md"]
    Migrate --> PD["PUBLIC-DEMO.md"]
    Platform --> PC["PLUGINS-AND-CLOUD-SCALE.md"]
    Platform --> SL["SECURITY-AND-LIMITS.md"]
```

- **Backend / Performance Engineer**: Start with [GETTING-STARTED.md](GETTING-STARTED.md), then read [CONCEPTS-AND-LEARNING.md](CONCEPTS-AND-LEARNING.md) and Playbooks 1–3 in [USE-CASES.md](USE-CASES.md).
- **Platform / SRE / DevOps**: Read [PLUGINS-AND-CLOUD-SCALE.md](PLUGINS-AND-CLOUD-SCALE.md), [SECURITY-AND-LIMITS.md](SECURITY-AND-LIMITS.md), and Playbooks 4–5 in [USE-CASES.md](USE-CASES.md).
- **Contributor / Reviewer**: Read [CONTRIBUTING.md](../CONTRIBUTING.md), the [ADRs](adr/), and [`schemas/openapi.v1.yaml`](../schemas/openapi.v1.yaml).
