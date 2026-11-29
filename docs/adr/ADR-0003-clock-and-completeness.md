# ADR-0003: Clock Synchronization Quality, Completeness Semantics, and Safe Degradation

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: Graph Engineer (B03)

## Context
Real-world OpenTelemetry traces across processes and hosts frequently exhibit imperfections:
- Unsynchronized wall clocks producing negative apparent network transit times or child spans starting before their parent (`clock_skew`).
- Missing parent spans due to dropped batches, uninstrumented intermediaries, or partial propagation (`missing_parent`).
- Unexplained gaps between observed root wall duration and the sum of instrumented activity (`unknown_gap`).
- Head or tail sampling policies that bias population-level latency and attribution estimates (`sampled_trace`).
- Duplicate span IDs, multiple root spans, or malformed payloads.

Fabricating exact critical-path or attribution numbers in the presence of these defects misleads migration and optimization decisions.

## Decision
1. **Integer Nanosecond Representation & Checked Arithmetic**:
   - All timestamps (`start_utc_ns`, `end_utc_ns`) use `i64` nanoseconds; durations (`duration_ns`, `exclusive_duration_ns`) use `u64` nanoseconds.
   - All duration and distance computations use checked arithmetic (`checked_duration_ns`, `checked_add_ns`, `checked_sub_ns`). Negative node durations (`end_utc_ns < start_utc_ns`) and integer overflows are rejected with explicit `ContractError` values.
2. **Explicit Clock Quality (`ClockQuality`)**:
   - Every `GraphSnapshot` declares `clock_quality`:
     - `monotonic_local`: Single-host monotonic clock domain (highest timing fidelity).
     - `synchronized_utc`: Multi-host synchronized UTC clocks (bounded cross-host uncertainty).
     - `unsynchronized_skew_suspected`: Cross-span timestamp inversions or host skew detected.
     - `unknown`: Clock synchronization properties are unknown.
   - When cross-host skew is detected (e.g., child `start_utc_ns < parent.start_utc_ns`), SystemCircuit emits a structured `GraphWarning` (e.g., `CLOCK_SKEW_DETECTED`), marks `clock_quality = unsynchronized_skew_suspected`, and preserves raw observed timestamps without silent mutation.
3. **Explicit Completeness Status (`CompletenessStatus`)**:
   - Every `GraphSnapshot`, `ComparisonReport`, and `SimulationResult` declares `completeness`:
     - `complete`: All expected spans and dependency edges are present without detected gaps.
     - `partial_missing_spans`: Dangling parent references or dropped spans detected.
     - `sampled`: Captured under a non-100% sampling policy (`sampling_policy` recorded verbatim); population claims must disclose sampling bias.
     - `incomplete_unknown_gap`: Observed root wall duration exceeds explained activity/wait duration beyond clock uncertainty.
4. **Conditional Critical-Path Reporting (No Fabricated Exactness)**:
   - Critical-path length is always conditional on `completeness` and `clock_quality`, cross-checked against `observed_wall_duration_ns` within clock uncertainty.
   - When a graph is incomplete (`partial_missing_spans` or `incomplete_unknown_gap`), analysis reports an observed lower bound and/or explicit unknown gap rather than claiming exact end-to-end attribution.
5. **Anomaly Handling**:
   - **Duplicate spans**: Flagged with `DUPLICATE_SPAN_ID` warning; deduplication or rejection policy is explicit and deterministic.
   - **Multiple roots**: Flagged with `MULTIPLE_ROOTS` warning; outcome selection must explicitly specify the target root node.
   - **Malformed payloads**: Rejected at the ingestion/contract boundary with a non-zero exit code / typed `ContractError::Validation` or `ContractError::Serialization`.

## Consequences
- Downstream attribution, comparison, and simulation layers inherit honest uncertainty bounds and completeness metadata.
- Prevents silent corruption from clock skew, missing telemetry, or sampling bias during C#-to-Rust migration evaluations.
- Synthetic fixtures under `fixtures/synthetic/` exercise every degraded mode as first-class regression tests.
