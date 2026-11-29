# ADR-0001: Monorepo Layout and Rust-First Core Architecture

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Lead Architect (B01)

## Context
SystemCircuit is a standalone, open-source, non-AI causal observability, graph attribution, and performance optimization platform. Its first flagship dogfood is migrating an existing C# application to Rust, verifying behavioral parity, comparing execution graphs, and validating Rust optimizations via controlled experiments.

## Decision
1. **Rust-first core**: Implement all core contracts, OTLP ingestion, temporal DAG construction, critical-path analysis, counterfactual simulation, local storage, CLI, server, and experiment policy enforcement in a single Cargo workspace (`crates/*`).
2. **Core purity**: Keep `contracts`, `graph`, `analysis`, and `simulation` independent of Tokio, HTTP, and UI. Use integer nanoseconds (`i64`/`u64`) with explicit checked arithmetic and deterministic sorted serialization (`BTreeMap` / canonical ordering). Forbid `unsafe_code` workspace-wide.
3. **Zero mandatory AI/LLM runtime dependencies**: No model inference, LLM SDKs, or neural libraries in runtime crates.
4. **OpenTelemetry native**: Build on existing OTLP / `tracing` / `.NET ActivitySource` wire formats rather than inventing a new telemetry protocol or mandatory native FFI between .NET and Rust.
5. **Monorepo layout**:
   - `crates/{contracts,ingest,graph,analysis,simulation,store,cli,server,experiments,sdk}`
   - `sdk/dotnet`, `ui`, `schemas`, `fixtures/{synthetic,migration}`, `examples`, `benchmarks`, `docs/adr`, `upstream`, `tests`, `runs/` (git-ignored).
6. **Incremental releases**: Define full architectural contracts upfront in M0, then implement R1 (Observe & Compare), R2 (Explain & Simulate), R3 (Experiment & Optimize), and R4 (Generalize) incrementally behind independent QA gates.

## Consequences
- Clean separation of pure deterministic domain logic from I/O, HTTP, and UI layers.
- Fast local verification (`cargo fmt`, `cargo clippy -- -D warnings`, `cargo test`) with zero external services required for M0–R2.
