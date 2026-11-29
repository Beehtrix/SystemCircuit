# SystemCircuit

Open-source, Rust-first causal observability, execution-graph attribution, and performance optimization platform for distributed software — with zero mandatory AI/LLM runtime dependencies.

## Principles
- **Build on OpenTelemetry**: Ingest OTLP traces rather than replacing existing telemetry stacks.
- **Evidence Discipline**: Never confuse correlation or fixed-DAG simulation with proven causality. Every claim is tagged (`OBSERVED`, `DERIVED`, `HYPOTHESIS`, `SIMULATED`, `EXPERIMENTAL`) and linked to content-addressed evidence.
- **Correctness First**: Behavioral parity is a hard gate; never sacrifice functional correctness for performance.
- **Reuse Aggressively**: Integrate audited open-source crates and tools at pinned revisions.

## Monorepo Layout
- `crates/` — Core Rust workspace (`contracts`, `ingest`, `graph`, `analysis`, `simulation`, `store`, `cli`, `server`, `experiments`, `sdk`)
- `sdk/dotnet/` — .NET OpenTelemetry / `ActivitySource` helpers (deferred to M1+)
- `ui/` — Local web explorer (deferred to M2+)
- `schemas/` — Checked-in JSON Schema contracts
- `fixtures/` — Deterministic synthetic graph fixtures and migration contract fixtures
- `examples/` — Paired synthetic C# (ASP.NET Core) and Rust (Axum) reference applications
- `benchmarks/` — Benchmark methodology and load/experiment specifications
- `docs/adr/` — Architecture Decision Records
- `upstream/` — Audited OSS dependency inventory and provenance
- `tests/` — Cross-crate integration and independent QA oracle tests
- `runs/` — Local evidence artifacts (git-ignored / private by default)

## Status
See [STATUS.md](STATUS.md) for current milestone status, test evidence, and open decisions.
