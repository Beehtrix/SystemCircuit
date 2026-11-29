# ADR-0004: Cross-Version and Cross-Language Alignment Strategy

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Lead Architect (B01)

## Context
Comparing a baseline C# (ASP.NET Core) application against a candidate Rust (Axum) migration requires aligning execution graphs whose internal call stacks, frameworks, and span topologies differ.

## Decision
1. **Scenario and seed pairing**: Pair baseline and candidate runs by `scenario_id` and workload seed, never by `trace_id`.
2. **Canonical business operation IDs**: Annotate equivalent business operations with `systemcircuit.operation.id` (e.g., `order.create`, `order.validate`, `order.inventory`, `order.payment`, `order.persist`) via existing OpenTelemetry emitters (`ActivitySource` in .NET, `tracing` in Rust).
3. **Flexible mapping (`OperationMapping`)**: Support 1:1, 1:N, N:1, renamed, and removed operation mappings in versioned JSON (`fixtures/migration/operation-mapping.v1.json`). Do not require equal internal span topology.
4. **Unmatched path preservation**: Preserve unmatched baseline or candidate spans explicitly as unmatched nodes with coverage metrics; never silently drop them.
5. **Outcome stratification**: Analyze matched successes and all outcomes (including errors/timeouts) separately to prevent "faster failures" from appearing as performance improvements.
6. **Population statistics**: Never sum span p95s across services to estimate end-to-end p95. Report per-scenario distributions and bootstrap intervals over independent runs.

## Consequences
- Enables fair C#-to-Rust comparison without forcing idiomatic Rust code to mirror .NET internal class/method hierarchies.
- Prevents misleading regression or speedup claims when spans are unmapped or requests fail early.
