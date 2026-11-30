# SystemCircuit CLI Quickstart Walkthrough

End-to-end runnable walkthrough of the `sc` CLI against an isolated temporary run store.

## What It Runs

1. `sc version` — prints CLI and contract schema version (`1.0.0`) as deterministic JSON.
2. `sc plugins` — lists registered telemetry adapters, storage backends, and event brokers.
3. `sc import` — imports five fixtures into the temporary store:
   - `fixtures/synthetic/worked_example.json` (`worked-example`)
   - `fixtures/migration/traces/csharp-order-gold.otlp.json` (`csharp-gold`, `--format otlp`)
   - `fixtures/migration/traces/rust-order-gold.otlp.json` (`rust-gold`, `--format otlp`)
   - `fixtures/synthetic/vendors/datadog.json` (`vendor-datadog`, `--format datadog`)
   - `fixtures/synthetic/vendors/kusto.json` (`vendor-kusto`, `--format kusto`)
4. `sc graph` — inspects the stored `GraphSnapshot`, critical path, and zero-double-counting attribution for `worked-example`.
5. `sc compare` — compares `csharp-gold` (baseline) vs `rust-gold` (candidate) using `fixtures/migration/operation-mapping.v1.json`.
6. `sc simulate` — demonstrates critical-path sensitivity on `worked-example`:
   - `branch_b -> 10ms` (non-critical branch): `0 ms` reduction in total critical-path latency.
   - `branch_a -> 30ms` (critical branch): reduces total critical-path latency and shifts the critical path to `branch_b`.
7. `sc prune` — computes a display-only pruned view (`--min-share-bps 1500`).
8. `sc view` — renders a standalone, zero-CDN, XSS-safe HTML+SVG explorer with the simulation panel embedded.
9. `sc experiment plan` — evaluates [`experiment-manifest.json`](./experiment-manifest.json) against policy without executing.

## Run

### Windows (PowerShell)

```powershell
pwsh -File examples/quickstart-cli/walkthrough.ps1
```

Pass `-KeepTemp` to preserve the generated HTML explorer and JSON outputs in the temporary directory:

```powershell
pwsh -File examples/quickstart-cli/walkthrough.ps1 -KeepTemp
```

### Linux / macOS (Bash)

```bash
bash examples/quickstart-cli/walkthrough.sh
```

Set `KEEP_TEMP=1` to preserve the generated HTML explorer and JSON outputs:

```bash
KEEP_TEMP=1 bash examples/quickstart-cli/walkthrough.sh
```
