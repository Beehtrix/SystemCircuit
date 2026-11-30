# 5-Minute Getting Started Guide (Zero-to-Hero)

Go from a fresh clone of SystemCircuit to inspecting critical paths, diffing C# vs. Rust migrations, running counterfactual what-if simulations, launching both local visual explorers, and importing vendor telemetry exports — **100% locally and offline**, with zero cloud accounts and zero AI dependencies.

> **Prerequisites**
> - Rust `1.89+` (`cargo --version`); building with the `sqs` feature (included in the Docker image's `event-buses` set) requires Rust `1.94+`
> - Optional for Step 6B (live React explorer): Node.js `20+` (`npm --version`)

---

## Step 1: Build the `sc` CLI

Compile the release binary for `systemcircuit-cli`:

**Bash (Linux / macOS)**
```bash
cargo build --release -p systemcircuit-cli
export SC=./target/release/sc
$SC version
```

**PowerShell (Windows)**
```powershell
cargo build --release -p systemcircuit-cli
$SC = ".\target\release\sc.exe"
& $SC version
```

All `sc` commands emit deterministic, versioned JSON to `stdout`, diagnostic errors to `stderr`, and exit nonzero on validation or integrity failures.

---

## Step 2: Import the Worked Example & C#/Rust OTLP Trace Bundles

Import three checked-in synthetic fixtures into the local content-addressed run store (`.systemcircuit/runs` by default):

1. `fixtures/synthetic/worked_example.json` — the 100 ms parallel fan-out/join teaching DAG (`root_setup` → `branch_a` & `branch_b` → `root_join_final`).
2. `fixtures/migration/traces/csharp-order-gold.otlp.json` — baseline C# ASP.NET Core Order API OTLP/JSON trace.
3. `fixtures/migration/traces/rust-order-gold.otlp.json` — candidate Rust Axum Order API OTLP/JSON trace.

**Bash**
```bash
$SC import ./fixtures/synthetic/worked_example.json \
  --run worked-example \
  --source-revision demo-v1 \
  --workload-id worked-example-v1

$SC import ./fixtures/migration/traces/csharp-order-gold.otlp.json \
  --run order-csharp-baseline \
  --source-revision csharp-v1 \
  --workload-id synthetic-order-v1

$SC import ./fixtures/migration/traces/rust-order-gold.otlp.json \
  --run order-rust-candidate \
  --source-revision rust-v1 \
  --workload-id synthetic-order-v1
```

**PowerShell**
```powershell
& $SC import ./fixtures/synthetic/worked_example.json `
  --run worked-example `
  --source-revision demo-v1 `
  --workload-id worked-example-v1

& $SC import ./fixtures/migration/traces/csharp-order-gold.otlp.json `
  --run order-csharp-baseline `
  --source-revision csharp-v1 `
  --workload-id synthetic-order-v1

& $SC import ./fixtures/migration/traces/rust-order-gold.otlp.json `
  --run order-rust-candidate `
  --source-revision rust-v1 `
  --workload-id synthetic-order-v1
```

Each import redacts sensitive attribute keys in the stored artifacts, builds a validated cycle-free `GraphSnapshot` DAG, records SHA-256 digests in `manifest.json`, and surfaces any non-fatal warnings in the JSON output.

---

## Step 3: Inspect the Critical Path & Slack (`sc graph`)

Run `sc graph` on `worked-example` to see the exact topological critical path, per-node slack, and zero-double-counting operation attribution:

**Bash**
```bash
$SC graph --run worked-example
```

**PowerShell**
```powershell
& $SC graph --run worked-example
```

What to look for in the JSON output:
- `critical_path.critical_path_duration_ns`: `100000000` (`100 ms`)
- `critical_path.critical_path_node_ids`: `["root_setup", "branch_a", "root_join_final"]`
- `critical_path.node_timings.<node_id>.slack_ns` (each entry also carries `earliest_start_ns`, `latest_start_ns`, `is_critical`, …):
  - `root_setup`: `0` (on critical path)
  - `branch_a`: `0` (on critical path — `70 ms`)
  - `branch_b`: `30000000` (`30 ms` of slack — runs in parallel with `branch_a` for `40 ms`)
  - `root_join_final`: `0` (on critical path — `20 ms`)

---

## Step 4: Compare Baseline C# vs. Candidate Rust (`sc compare`)

Align the C# ASP.NET Core baseline against the Rust Axum candidate using the checked-in cross-language operation mapping (`fixtures/migration/operation-mapping.v1.json`), which includes both `1:1` and `1:N` span mappings:

**Bash**
```bash
$SC compare \
  --baseline order-csharp-baseline \
  --candidate order-rust-candidate \
  --mapping ./fixtures/migration/operation-mapping.v1.json \
  > comparison.json
```

**PowerShell**
```powershell
& $SC compare `
  --baseline order-csharp-baseline `
  --candidate order-rust-candidate `
  --mapping ./fixtures/migration/operation-mapping.v1.json `
  | Set-Content -Encoding utf8NoBOM comparison.json
```

> PowerShell 7+ is required for `-Encoding utf8NoBOM`. Windows PowerShell 5.1's `Out-File -Encoding utf8` writes a UTF-8 BOM, which `sc` rejects when the file is read back (e.g. by `sc view`). On 5.1 use `[IO.File]::WriteAllText("$PWD\comparison.json", ((& $SC compare ...) -join "`n"), [Text.UTF8Encoding]::new($false))`.

`comparison.json` contains:
- `operation_comparisons`: one entry per canonical operation ID (`order.create`, `order.inventory`, `order.payment`, `order.persist`, `order.validate`) with `baseline_exclusive_ns` / `candidate_exclusive_ns` distributions (`p50_ns`, `p95_ns`, `p99_ns`, `min_ns`, `max_ns`, `sample_count`), `delta_p50_ns`, `delta_p95_ns`, `status`, and `confidence`, all in integer nanoseconds.
- Whole-request distributions (`all_outcomes_baseline`, `all_outcomes_candidate`, `matched_success_baseline`, `matched_success_candidate`).
- Explicit warnings for any unmatched operations, workload mismatches, clock skew, or candidate error-rate increases (never silently dropped).

---

## Step 5: Run Counterfactual What-If Simulations (`sc simulate`)

Use `worked-example` (`100 ms` total) to see why optimizing an off-critical-path node wastes engineering effort while optimizing a critical-path node can trigger a **bottleneck shift**:

### 5A. Speed up `branch_b` (`40 ms` → `10 ms`) — Saves `0 ms`!

**Bash**
```bash
$SC simulate --run worked-example --node branch_b --duration-ms 10
```

**PowerShell**
```powershell
& $SC simulate --run worked-example --node branch_b --duration-ms 10
```

Result: `baseline_critical_path_ns = 100000000`, `simulated_critical_path_ns = 100000000`, `predicted_savings_ns = 0`, `path_switched = false`. Because `branch_b` had `30 ms` of slack, making it 4x faster saves **zero** end-to-end latency.

### 5B. Speed up `branch_a` (`70 ms` → `30 ms`) — Drops to `70 ms` & Switches Bottleneck!

**Bash**
```bash
$SC simulate --run worked-example --node branch_a --duration-ms 30 > simulation.json
cat simulation.json
```

**PowerShell**
```powershell
& $SC simulate --run worked-example --node branch_a --duration-ms 30 | Set-Content -Encoding utf8NoBOM simulation.json
Get-Content simulation.json
```

Result:
- `baseline_critical_path_ns`: `100000000` (`100 ms`)
- `simulated_critical_path_ns`: `70000000` (`70 ms` — **not** `60 ms`, because `branch_b` at `40 ms` is now the bottleneck!)
- `predicted_savings_ns`: `30000000` (`30 ms` saved)
- `path_switched`: `true` (`simulated_critical_nodes` shifts from `branch_a` to `branch_b`, with a `SIMULATION_PATH_SWITCHED` warning)
- `provenance`: `"SIMULATED"` with explicit fixed-DAG modeling assumptions (topology, load, and contention held constant).

---

## Step 6: Launch the Visual Explorers

SystemCircuit gives you **two** zero-cloud local explorers:

### 6A. Standalone Zero-CDN HTML Explorer (`sc view`)

Generate a single self-contained, XSS-safe HTML+SVG file that works offline and can be attached to PRs or incident reports:

**Bash**
```bash
$SC view \
  --run worked-example \
  --simulation ./simulation.json \
  --out ./worked-example-explorer.html
```

**PowerShell**
```powershell
& $SC view `
  --run worked-example `
  --simulation ./simulation.json `
  --out ./worked-example-explorer.html
```

Open `./worked-example-explorer.html` in any browser. You can also embed a C# vs. Rust diff with `--run order-csharp-baseline --compare ./comparison.json`.

### 6B. Live Interactive React `@xyflow/react` Explorer (`sc serve` + `ui/`)

Start the loopback-only (`127.0.0.1:8090`) HTTP v1 API and OTLP/HTTP receiver in Terminal 1:

**Bash (Terminal 1)**
```bash
$SC serve
```

**PowerShell (Terminal 1)**
```powershell
& $SC serve
```

Launch the Vite + React `@xyflow/react` explorer in Terminal 2:

**Bash (Terminal 2)**
```bash
cd ui
npm ci
npm run dev
```

**PowerShell (Terminal 2)**
```powershell
Set-Location ui
npm ci
npm run dev
```

Open the local Vite URL printed in Terminal 2 (typically `http://127.0.0.1:5173`). From the UI you can interactively switch runs, inspect DAG nodes and critical-path slack, compare C# vs. Rust runs, run live what-if simulations, and jump to external vendor log deep-links.

---

## Step 7: Import Vendor Exports & Inspect Registered Plugins

SystemCircuit ships built-in adapters for **OTLP** plus **7 major observability/SIEM vendors** (`datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`) with checked-in synthetic fixtures under `fixtures/synthetic/vendors/`.

### List Registered Plugins (`sc plugins`)

**Bash**
```bash
$SC plugins
```

**PowerShell**
```powershell
& $SC plugins
```

### Import Vendor Trace Exports (`sc import --format ...`)

**Bash**
```bash
$SC import ./fixtures/synthetic/vendors/datadog.json --format datadog --run vendor-datadog-demo
$SC import ./fixtures/synthetic/vendors/kusto.json   --format kusto   --run vendor-kusto-demo
$SC import ./fixtures/synthetic/vendors/splunk.json  --format splunk  --run vendor-splunk-demo
$SC graph --run vendor-datadog-demo
```

**PowerShell**
```powershell
& $SC import ./fixtures/synthetic/vendors/datadog.json --format datadog --run vendor-datadog-demo
& $SC import ./fixtures/synthetic/vendors/kusto.json   --format kusto   --run vendor-kusto-demo
& $SC import ./fixtures/synthetic/vendors/splunk.json  --format splunk  --run vendor-splunk-demo
& $SC graph --run vendor-datadog-demo
```

All 9 `--format` values (`auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`) normalize into the exact same validated `GraphSnapshot` v1 model.

---

## Next Steps

- **Understand the math & invariants**: Read [CONCEPTS-AND-LEARNING.md](CONCEPTS-AND-LEARNING.md).
- **Apply to production teams**: Read [USE-CASES.md](USE-CASES.md).
- **Run the live C# & Rust reference apps**: Follow [PUBLIC-DEMO.md](PUBLIC-DEMO.md).
