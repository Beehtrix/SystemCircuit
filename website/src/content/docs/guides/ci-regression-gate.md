---
title: Gate regressions in CI
description: Add a GitHub Actions job that compares pull-request traces with a baseline and fails the build on latency, error, or coverage regressions.
---

This guide adds a check to your pull requests: the job imports a baseline trace and a trace captured from the pull request, runs `sc compare`, and fails if the candidate has more errors, lost or gained operations, or a p95 above your budget. It also uploads an HTML report reviewers can open.

`sc compare` always exits with code 0 when the comparison itself succeeds, even if the report contains warnings. The gate is therefore a small script that reads the report and decides.

## Before you start

You need:

- A GitHub repository with Actions enabled.
- A way to produce an OTLP/JSON trace file from the code under test in CI, for example an integration test or load script that runs the service with an OTLP file exporter. More traces per file give more stable percentiles; a file can hold up to 1,000 traces.
- A baseline trace file captured from your main branch with the same workload, committed to the repository (the example uses `perf/baseline.otlp.json`), or produced by the same job from the main branch.
- Spans tagged with `systemcircuit.operation.id`, or a mapping file. See [Instrument with the SDKs](/SystemCircuit/guides/instrument-with-sdks/).

## Steps

1. **Add the gate script.**

   Save this as `.github/scripts/sc_gate.py`. It fails on the warning codes you treat as blocking and on a p95 regression above a budget (10% here):

   ```python
   import json
   import sys

   BLOCKING = {
       "CANDIDATE_ERROR_RATE_INCREASED",
       "COMPARISON_WORKLOAD_MISMATCH",
       "COMPARISON_SCENARIO_MISMATCH",
       "COMPARISON_INCOMPLETE_DATA",
       "UNMATCHED_BASELINE_OPERATION",
       "UNMATCHED_CANDIDATE_OPERATION",
   }
   BUDGET = 1.10  # candidate p95 may be at most 10% slower than baseline

   report = json.load(open(sys.argv[1], encoding="utf-8"))
   failures = [w for w in report["warnings"] if w["code"] in BLOCKING]
   for w in failures:
       print(f"{w['code']}: {w['message']}", file=sys.stderr)

   base = report["matched_success_baseline"]["p95_ns"]
   cand = report["matched_success_candidate"]["p95_ns"]
   print(f"p95 baseline={base} ns candidate={cand} ns")
   if cand > base * BUDGET:
       failures.append("p95 budget")
       print(f"p95 regression: {cand} ns > {BUDGET} x {base} ns", file=sys.stderr)

   if failures:
       sys.exit(1)
   print("SystemCircuit gate passed.")
   ```

   Adjust `BLOCKING` and `BUDGET` to your needs. The [comparison guide](/SystemCircuit/guides/compare-releases/#troubleshooting) lists every warning code.

2. **Add the workflow.**

   Save this as `.github/workflows/systemcircuit-gate.yml`. Replace the "Capture candidate traces" step with whatever produces your trace file. The job builds `sc` from source; pin `ref` to a release tag or commit so the gate does not change under you.

   ```yaml
   name: SystemCircuit gate

   on:
     pull_request:

   jobs:
     perf-gate:
       runs-on: ubuntu-latest
       env:
         SC: ${{ github.workspace }}/systemcircuit/target/release/sc
         SC_STORE: ${{ runner.temp }}/sc-runs
       steps:
         - uses: actions/checkout@v4

         - name: Check out SystemCircuit
           uses: actions/checkout@v4
           with:
             repository: Manish0Jha/SystemCircuit
             ref: main # pin to a tag or commit SHA
             path: systemcircuit

         - uses: dtolnay/rust-toolchain@stable

         - uses: Swatinem/rust-cache@v2
           with:
             workspaces: systemcircuit

         - name: Build sc
           run: cargo build --release --locked -p systemcircuit-cli --manifest-path systemcircuit/Cargo.toml

         - name: Capture candidate traces
           run: ./scripts/run-perf-workload.sh > candidate.otlp.json # your workload

         - name: Import baseline and candidate
           run: |
             "$SC" import perf/baseline.otlp.json --store "$SC_STORE" \
               --run baseline --source-revision main --workload-id ci-smoke
             "$SC" import candidate.otlp.json --store "$SC_STORE" \
               --run candidate --source-revision "${{ github.sha }}" --workload-id ci-smoke

         - name: Compare
           run: |
             "$SC" compare --store "$SC_STORE" \
               --baseline baseline --candidate candidate > comparison.json
             "$SC" view --store "$SC_STORE" \
               --run baseline --compare comparison.json --out systemcircuit-report.html

         - name: Enforce the gate
           run: python3 .github/scripts/sc_gate.py comparison.json

         - name: Upload report
           if: always()
           uses: actions/upload-artifact@v4
           with:
             name: systemcircuit-report
             path: |
               comparison.json
               systemcircuit-report.html
   ```

   If your services use different span names on each side, add `--mapping path/to/mapping.json` to the `compare` command. See [Plan a language migration](/SystemCircuit/guides/language-migration/).

3. **Try it locally first.**

   Run the same commands on your machine against two trace files, then run the script:

   ```bash
   python3 .github/scripts/sc_gate.py comparison.json
   ```

   With the repository's sample order traces as baseline (C#) and candidate (Rust), the script prints:

   ```text
   p95 baseline=25618600 ns candidate=21125100 ns
   SystemCircuit gate passed.
   ```

   When the workload IDs differ and operations do not line up, it prints each blocking warning, for example `COMPARISON_WORKLOAD_MISMATCH: Baseline workload_id 'worked-example-v1' differs from candidate workload_id 'synthetic-order-v1'.`, and exits with code 1.

4. **Make the check required.**

   After a few green runs, mark the `perf-gate` job as a required status check in your branch protection rules.

## Expected result

Every pull request gets a `perf-gate` check that passes or fails on the report, and a `systemcircuit-report` artifact with `comparison.json` and an HTML report that works offline.

## Troubleshooting

| Problem | Cause and fix |
| --- | --- |
| The gate is flaky | Percentiles from a few traces are noisy. Capture more traces per run, run the workload on a quiet runner, or widen `BUDGET`. Shared CI runners are not good benchmark machines; use the gate to catch large regressions, and use [experiments](/SystemCircuit/learn/experiments/) for fine-grained claims. |
| `COMPARISON_WORKLOAD_MISMATCH` on every run | The two `import` steps use different `--workload-id` values. |
| `UNMATCHED_CANDIDATE_OPERATION` after a deliberate change | The pull request added an operation. Update the baseline trace on main after merging, or remove that code from `BLOCKING` for the change. |
| `run already exists` | The store persisted between runs. Keep `SC_STORE` under `runner.temp`, which is empty for each job. |
| `KeyError: 'p95_ns'` in the script | `comparison.json` is not a comparison report, usually because `sc compare` failed. Check the step log for the error. |
| The build step is slow | The cache step keeps compiled dependencies between runs. Alternatively, download a prebuilt binary; see [Installation](/SystemCircuit/start/installation/). |

## Next

- [Compare two releases](/SystemCircuit/guides/compare-releases/)
- [Simulate a fix](/SystemCircuit/guides/what-if-simulation/)
- [CLI reference](/SystemCircuit/reference/cli/)
