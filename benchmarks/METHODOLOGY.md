# SystemCircuit Benchmark, Validation, and Experiment Methodology

This document formalizes the M0 benchmark methodology derived from `BENCHMARKS.md` and `MIGRATION-DOGFOOD.md`.

## 1. Pre-Registration Requirements
Before running any performance comparison or optimization experiment, the run manifest (`runs/<run-id>/manifest.json`) MUST pre-register:
- Target workload, endpoints, request mix, and deterministic PRNG seed(s).
- Baseline and candidate exact git commits, compiler/runtime versions (`rustc`, `dotnet`), build profile (`Release`), allocator, and dependency lockfile hashes (`Cargo.lock`, `packages.lock.json`).
- Primary metric (e.g., p95 latency, CPU-seconds/request), minimum practical effect size, non-inferiority bounds (p99, error rate, RSS, allocations), and experiment budget (time/iterations).
- Hardware and environment controls: OS, CPU model, core count, CPU affinity (where applicable), memory limits, warmup duration, external dependency stub settings, and instrumentation policy.

## 2. Execution Controls
- **Release builds only** for performance claims; record cold-start measurements separately from warmed runs.
- **Multiple offered loads**: Test at low, target, and saturation load levels. Document the load model (open-loop vs closed-loop) and generator saturation to avoid coordinated omission.
- **Randomized interleaved A/B trials**: Interleave baseline (A) and candidate (B) runs in randomized order (e.g., `ABBA`, `BAAB`, or seeded random permutation) to neutralize thermal drift and background noise.
- **Independent repeats**: Start with >= 5 independent repeats per arm; increase based on observed variance and statistical power.
- **Outcome stratification**: Report matched successes AND all outcomes (including errors and timeouts) separately. Never count faster failures as speedups.

## 3. Statistical Reporting
- Report raw per-run distributions and bootstrap confidence intervals over **independent runs** (never treat millions of correlated requests within one run as independent samples).
- Never sum span p95s across services to estimate end-to-end p95.
- Explicitly label every figure with its evidence class: `OBSERVED`, `DERIVED`, `HYPOTHESIS`, `SIMULATED`, or `EXPERIMENTAL`.
- Retain and publish negative results and limitations alongside positive findings.

## 4. Instrumentation Overhead Protocol (R1 Gate)
- Measure the synthetic reference workload with OpenTelemetry/SystemCircuit instrumentation **disabled** vs **enabled** using the same randomized interleaved protocol.
- Provisional target: <= 5% overhead on primary latency/CPU metric; report actual measured result with confidence interval even if target is not met.

## 5. Evidence Bundle Layout
Every run writes an immutable, content-addressed bundle under `runs/<run-id>/` (git-ignored):
```text
runs/<run-id>/
  manifest.json      # Pre-registered config, commits, seeds, environment, SHA-256 hashes
  parity.json        # Black-box behavioral parity test results (hard gate)
  traces/            # Raw OTLP trace bundles (redacted via allowlist)
  profiles/          # Optional CPU/allocation profiles
  metrics.json       # Raw per-repeat latency, throughput, error, CPU, RSS metrics
  graph.json         # Versioned GraphSnapshot(s)
  comparison.json    # Cross-version ComparisonReport
  hypothesis.md      # Pre-registered optimization hypothesis (Stage E)
  experiment.json    # Randomized A/B trial results and bootstrap CIs
  decision.md        # Promote / reject / rollback decision with caveats
```
