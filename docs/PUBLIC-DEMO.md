# SystemCircuit Public Synthetic Demo Guide

This guide walks through a complete, reproducible, offline-safe SystemCircuit workflow using only **100% synthetic telemetry and reference apps** (zero private data, zero external cloud services, zero AI/LLM dependencies).

## Prerequisites

- Rust toolchain `1.89` or newer (the workspace `rust-version`; `1.94+` only if you enable the `sqs` feature) with `cargo`
- .NET 10 SDK (`dotnet --version` -> `10.0.x`) for the C# synthetic Order API and .NET SDK

Build the SystemCircuit CLI (`sc`):

```powershell
cargo build -p systemcircuit-cli --release
```

On Windows PowerShell, the binary is at `.\target\release\sc.exe` (or run via `cargo run -p systemcircuit-cli -- <args>`).

---

## Step 1: Verify the Synthetic Reference Order APIs (C# & Rust)

SystemCircuit ships two behaviorally equivalent synthetic Order APIs that emit canonical `systemcircuit.operation.id` telemetry:

- **C# reference app**: `examples/synthetic-order-csharp/`
- **Rust reference app**: `examples/synthetic-order-rust/`

Run their deterministic contract and parity tests:

```powershell
# C# synthetic Order API
dotnet build examples/synthetic-order-csharp/SyntheticOrderCSharp.sln --configuration Release
dotnet test examples/synthetic-order-csharp/SyntheticOrderCSharp.sln --configuration Release --no-build

# Rust synthetic Order API (includes R1 parity & R3 dogfood optimization tests)
cargo test -p synthetic-order-rust
```

---

## Step 2: Import Synthetic OTLP Trace Bundles (`sc import`)

Prepare two synthetic OTLP/JSON trace bundles (for example, `baseline-otlp.json` and `candidate-otlp.json` exported from the C# and Rust synthetic Order APIs, or any OTLP/JSON bundle with `resourceSpans`).

Import both into a local content-addressed run store (`.systemcircuit/runs` by default):

```powershell
sc import ./baseline-otlp.json `
  --run order-csharp-baseline `
  --source-revision csharp-v1 `
  --workload-id synthetic-order-v1

sc import ./candidate-otlp.json `
  --run order-rust-candidate `
  --source-revision rust-v1 `
  --workload-id synthetic-order-v1
```

Each `sc import` command:
- Enforces `IngestLimits` and redacts sensitive attribute keys in the stored artifacts.
- Builds deterministic `GraphSnapshot` DAGs and computes SHA-256 digests in `manifest.json`.
- Emits versioned JSON to `stdout` (including all non-fatal warnings; never hides caveats).

---

## Step 3: Inspect the Execution Graph, Critical Path, and Attribution (`sc graph`)

Inspect a stored trace's `GraphSnapshot`, topological critical-path `PathResult`, and zero-double-counting `AttributionReport`:

```powershell
sc graph --run order-csharp-baseline
# Or specify a specific trace ID:
sc graph --run order-csharp-baseline --trace <trace_id>
```

---

## Step 4: Compare Baseline vs. Candidate (`sc compare`)

Compare the baseline run against the candidate run (optionally passing `--mapping operation-mapping.json` when operation names differ across languages):

```powershell
sc compare `
  --baseline order-csharp-baseline `
  --candidate order-rust-candidate `
  > comparison.json
```

The output `ComparisonReport` JSON includes:
- Per-operation `operation_comparisons` with `baseline_exclusive_ns` / `candidate_exclusive_ns` distributions (`p50_ns`, `p95_ns`, `p99_ns`, `min_ns`, `max_ns`, `sample_count`) plus `delta_p50_ns` / `delta_p95_ns`, and whole-request distributions (`all_outcomes_*`, `matched_success_*`), all in integer nanoseconds.
- Explicit flags for unmatched operations, workload/scenario mismatches, incomplete data, clock skew, and candidate error-rate increases.

---

## Step 5: Run a Fixed-DAG Counterfactual Simulation (`sc simulate`)

Predict the conditional impact of speeding up a bottleneck node (holding topology, load, and resources fixed):

```powershell
sc simulate `
  --run order-csharp-baseline `
  --node <bottleneck_node_id> `
  --duration-ms 15 `
  > simulation.json
```

`SimulationResult` explicitly stamps `"provenance": "SIMULATED"`, lists all modeling `assumptions`, reports `baseline_critical_path_ns`, `simulated_critical_path_ns`, and `predicted_savings_ns`, and reports whether the critical path switched (`path_switched: true/false`, plus `baseline_critical_nodes` / `simulated_critical_nodes`).

---

## Step 6: Prune Low-Impact Noise for Display (`sc prune`)

Collapse non-critical nodes below a basis-point exclusive-duration share (display-only; never mutates the stored run):

```powershell
sc prune --run order-csharp-baseline --min-share-bps 250
```

---

## Step 7: Generate the Standalone Local HTML Explorer (`sc view`)

Render a self-contained, zero-CDN, XSS-safe HTML+SVG explorer embedding the trace, critical path, attribution, optional comparison, and optional simulation:

```powershell
sc view `
  --run order-csharp-baseline `
  --compare comparison.json `
  --simulation simulation.json `
  --out ./demo-explorer.html
```

Open `./demo-explorer.html` directly in any local browser. All untrusted trace attributes are HTML/JS-escaped and no external network requests are made.

---

## Step 8: Export & Verify SHA-256 Integrity (`sc export`)

Verify every artifact digest in `manifest.json` and export a portable, verified run bundle:

```powershell
sc export --run order-csharp-baseline --out ./verified-export
```

If any artifact has been modified or tampered with on disk, `sc export` fails with a nonzero exit code and an integrity error on `stderr`.

---

## Step 9: Policy-Gated Controlled Experiments (`sc experiment plan` & `run`)

SystemCircuit experiments are **deny-by-default**: production environments, expired manifests, missing rollback plans, or insufficient repeats are rejected automatically.

1. Validate an experiment manifest without executing:

```powershell
sc experiment plan ./experiment-manifest.json --now-utc 2026-11-29T12:00:00Z
```

2. Execute only if the manifest passes `EnvironmentPolicy` authorization (exits nonzero if denied):

```powershell
sc experiment run ./experiment-manifest.json --now-utc 2026-11-29T12:00:00Z
```

---

## Step 10: Optional Instrumenting with the Rust & .NET SDKs

- **Rust SDK (`crates/sdk/`)**: Use `OperationAnnotation::new("order.inventory")` and `operation_span(...)` alongside `tracing` + `tracing-opentelemetry`. Sensitive keys (`authorization`, `password`, `token`, `cookie`, `secret`, etc.) are rejected by `try_add_tag`.
- **.NET SDK (`sdk/dotnet/`)**: Use `SystemCircuitActivitySource.StartOperation(...)` and `SystemCircuitActivitySource.TrySetSafeTag(...)` alongside `System.Diagnostics.ActivitySource` + OpenTelemetry .NET.

Verify both SDKs locally:

```powershell
cargo test -p systemcircuit-sdk
dotnet test sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release
```
