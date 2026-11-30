---
title: Controlled experiments
description: How SystemCircuit gates experiments with a deny-by-default policy, a behavioral parity check, interleaved repeats, and bootstrap confidence intervals.
---

A critical path is observational and a simulation is a prediction. To show that a change actually made a service faster, you need a controlled experiment. SystemCircuit's experiment support is built to make it hard to fool yourself and hard to run something unsafe:

- **Deny by default.** Nothing runs unless an approved, unexpired manifest targets an allowed environment.
- **Parity first.** The candidate must return the same responses as the baseline before any timing is taken.
- **Interleaved repeats.** Baseline and candidate runs alternate in a seeded random order.
- **Honest statistics.** Confidence intervals are bootstrapped over independent runs, and a change is promoted only if the whole interval shows a practical improvement.

Only results produced this way are labelled `EXPERIMENTAL`.

:::caution[What the CLI does today]
In `v0.1.0-alpha.0`, `sc experiment plan` and `sc experiment run` check a manifest against the policy. They do not start services, generate load, or measure anything. `sc experiment run` is a dry run: it checks policy, approval, and expiry, then exits. It exits nonzero if the manifest is denied, and prints an authorization summary with `"status": "authorized_dry_run"` if it is allowed. The parity gate, interleaved scheduling, and bootstrap decision are a Rust library API in the `systemcircuit-experiments` crate (`run_interleaved_experiment`), which you call from your own benchmark harness. The `sc experiment run` output keeps `evidence_class: EXPERIMENTAL`; the `status` field is what tells you that nothing was executed.
:::

## The stages

```text
Stage A  manifest + policy check   -> denied: stop, nonzero exit
Stage B  behavioral parity gate    -> any mismatch: RollbackParityFailed, no benchmark runs
Stage C  interleaved A/B repeats   -> candidate error rate over limit: RollbackAbortThresholdExceeded
Stage D  bootstrap 95% CIs over independent runs
Stage E  decision: Promote or RejectNoPracticalImprovement
```

## Stage A: manifest and policy

An experiment starts with a manifest. The repository includes an example at [`examples/quickstart-cli/experiment-manifest.json`](https://github.com/Manish0Jha/SystemCircuit/blob/main/examples/quickstart-cli/experiment-manifest.json):

```json
{
  "schema_version": "1.0.0",
  "experiment_id": "exp-quickstart-order-ab",
  "approved": true,
  "target": "synthetic-order-rust",
  "action": "ab_benchmark_compare",
  "limits": {
    "max_duration_secs": 300,
    "max_cpu_millicores": 2000,
    "max_memory_bytes": 536870912,
    "max_error_rate_bps": 100,
    "allow_external_writes": false
  },
  "expires_at_utc": "2026-12-31T00:00:00Z",
  "rollback_plan": "Stop candidate process and revert traffic to baseline C# synthetic-order service.",
  "owner": "platform-perf-team",
  "environment": "local",
  "hypothesis": "Candidate Rust order service reduces end-to-end p95 latency by at least 20% with zero behavioral parity regressions.",
  "provenance": "EXPERIMENTAL",
  "artifact_hashes": {}
}
```

The default policy allows only the `local`, `ci`, and `staging-isolated` environments, caps `max_duration_secs` at 3600, requires the parity gate, and requires at least 5 repeats per arm. A manifest is denied if any of these is true:

| Check | Error |
| :--- | :--- |
| `approved` is `false` | Not approved |
| `environment` is `production` or `prod` | Production is denied by default |
| `environment` is not in the allowlist | Environment not authorized |
| `limits.allow_external_writes` is `true` | External writes denied |
| `expires_at_utc` is at or before the check time | Manifest expired |
| `limits.max_duration_secs` is 0, or over the policy cap | Invalid or over limit |
| `owner` or `rollback_plan` is empty | Required field missing |
| `limits.max_error_rate_bps` is over 10000 | Invalid limit |

Timestamps use the fixed format `YYYY-MM-DDTHH:MM:SSZ`. Check a manifest without running anything:

```bash
sc experiment plan examples/quickstart-cli/experiment-manifest.json --now-utc 2026-11-29T00:00:00Z
```

```json
{"action":"ab_benchmark_compare","approved":true,"authorized":true,"checked_at_utc":"2026-11-29T00:00:00Z","denial_reason":null,"environment":"local","experiment_id":"exp-quickstart-order-ab","expires_at_utc":"2026-12-31T00:00:00Z","manifest_hash":"1a3d6af5...","policy":{"allowed_environments":["local","ci","staging-isolated"],"max_allowed_duration_secs":3600,"min_repeats":5,"require_parity_gate":true},"schema_version":"1.0.0","target":"synthetic-order-rust"}
```

`--now-utc` is optional and defaults to the current time. `plan` always exits 0 and reports `authorized` and `denial_reason`. `run` authorizes the same manifest without executing it:

```bash
sc experiment run examples/quickstart-cli/experiment-manifest.json --now-utc 2026-11-29T00:00:00Z
```

```json
{"action":"ab_benchmark_compare","authorized":true,"checked_at_utc":"2026-11-29T00:00:00Z","environment":"local","evidence_class":"EXPERIMENTAL","experiment_id":"exp-quickstart-order-ab","manifest_hash":"1a3d6af5...","schema_version":"1.0.0","status":"authorized_dry_run","target":"synthetic-order-rust"}
```

`run` fails closed: the same manifest with `"environment": "production"` exits 1 with:

```text
error: permission denied: experiments targeting production are denied by default
```

## Stage B: behavioral parity

A faster candidate that returns different answers is not an optimization. Before any timing, the runner checks a parity report: the results of running a suite of golden test vectors against the candidate. The gate fails if any vector failed, or if the suite ran zero vectors. When the gate fails, the experiment ends with `RollbackParityFailed` and no benchmark arm runs.

The repository's synthetic order service ships a parity comparator that checks status codes and the fields of each order response (prices, totals, status, inventory and payment flags, items, and error messages). Approved nondeterminism, such as generated order IDs, can be canonicalized so it does not fail the gate.

## Stage C: interleaved repeats

Running all baseline repeats and then all candidate repeats mixes the change with everything else that drifts over time: CPU temperature, background load, cache state, noisy neighbours. The runner instead builds a schedule of pairs, each pair in a seeded random order:

```text
5 repeats per arm, one possible order (A = baseline, B = candidate):
A B | B A | B A | A B | B A
```

Each repeat is an independent run that reports its mean, p50, p95, and p99 latency, request count, failed requests, and error rate. If any candidate repeat exceeds `limits.max_error_rate_bps`, the experiment stops immediately with `RollbackAbortThresholdExceeded`. The schedule seed is recorded, so the order can be reproduced.

## Stage D: bootstrap confidence intervals

Requests within one run are correlated: they share the same warm caches, the same neighbours, the same moment in time. Treating thousands of requests from one burst as independent samples produces confidence intervals that are far too narrow.

The runner bootstraps over **independent run means** instead:

1. Resample the baseline run means and the candidate run means with replacement.
2. Compute mean(candidate) - mean(baseline) for the resample.
3. Repeat 2,000 times with a seeded generator, sort the differences, and take the 2.5th and 97.5th percentiles as the 95% interval.

It does the same for the per-run p95 values. Results include the observed difference, the interval in nanoseconds, and the interval as a percentage of the baseline mean.

For example, an interval of -16.85 ms to -16.63 ms (from the synthetic experiment below) means every plausible difference is a large improvement. An interval such as -2 ms to +1 ms crosses zero, so you cannot tell whether the change helped.

## Stage E: the decision

You supply a minimum practical improvement, in nanoseconds. The runner promotes the candidate only if the **upper end** of the 95% interval for the mean difference is below minus that threshold, so that even the least favourable plausible difference is a real improvement.

| Decision | Meaning |
| :--- | :--- |
| `promote` | The whole interval shows an improvement larger than the threshold. |
| `reject_no_practical_improvement` | The experiment ran cleanly but did not show a practical improvement. This is a valid, recorded result. |
| `rollback_parity_failed` | The parity gate failed; no timing was done. |
| `rollback_abort_threshold_exceeded` | A candidate repeat exceeded the error-rate limit. |
| `denied_by_policy` | The manifest was not authorized. |

Negative and inconclusive results are recorded the same way as positive ones. Re-running until you get a lucky result defeats the purpose.

## Evidence bundles

The library can write a content-addressed evidence bundle into a run store: the manifest, the parity report, the experiment result, an optional folded-stack profile summary, a hypothesis note, and a decision note. Every file is hashed with SHA-256 and the bundle's integrity is verified after writing, so the decision can be traced back to its inputs.

## A worked synthetic experiment

The repository's synthetic dogfood test, [`r3_dogfood_optimization.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/examples/synthetic-order-rust/tests/r3_dogfood_optimization.rs), runs the whole loop against the synthetic Rust order service: it changes sequential checks to parallel checks, runs the parity suite, takes 5 interleaved repeats per arm in release mode, validates on a separate holdout payload, and writes a verified evidence bundle. The recorded result was a mean change of -16.74 ms (-50.2%) with a 95% interval of -16.85 ms to -16.63 ms, and a holdout change of -50.7% with all 25 holdout parity checks passing. This is a synthetic service, not a production result.

## Next steps

- [Core concepts: evidence and provenance](/SystemCircuit/learn/concepts/#evidence-and-provenance)
- [CI regression gate](/SystemCircuit/guides/ci-regression-gate/)
- [CLI reference](/SystemCircuit/reference/cli/)
