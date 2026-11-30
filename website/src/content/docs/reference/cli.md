---
title: CLI reference
description: Every sc subcommand and flag, with types, defaults, output, and exit codes, taken from the v0.1.0-alpha.0 binary.
---

This page lists every `sc` subcommand and flag in `v0.1.0-alpha.0`. It was generated from `sc --help` and `sc <subcommand> --help`, and checked against [`crates/cli/src/lib.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/cli/src/lib.rs).

```text
Usage: sc <COMMAND>

Commands:
  version     Print CLI and contract schema version metadata as deterministic JSON
  import      Import a telemetry trace bundle (OTLP, Datadog, Elastic, Grafana, New Relic, Kusto, Splunk, Chronicle) or pre-built GraphSnapshot into the local run store
  plugins     Print registered telemetry adapters, storage backends, and event brokers as deterministic JSON
  graph       Print the stored GraphSnapshot, critical-path PathResult, and AttributionReport as JSON
  export      Verify SHA-256 run integrity and export the verified bundle to a destination directory
  view        Generate a standalone, zero-CDN, XSS-safe HTML+SVG local explorer for a stored trace
  compare     Compare a baseline run against a candidate run using optional canonical operation mappings
  simulate    Run a bounded deterministic fixed-DAG counterfactual simulation on a stored trace
  prune       Compute a display-only pruned graph view collapsing low-impact non-critical nodes
  experiment  Plan or execute a policy-gated controlled experiment from a manifest JSON file
  serve       Start the localhost-only HTTP v1 API and live OTLP/HTTP receiver server
  worker      Run the pull-based telemetry ingest worker consuming from an event broker into a run store
  help        Print this message or the help of the given subcommand(s)
```

Global options: `-h, --help` prints help; `-V, --version` prints `sc 0.1.0-alpha.0`.

## Output and exit codes

| Situation | stdout | stderr | Exit code |
| --- | --- | --- | --- |
| Command succeeds | One line of canonical JSON (keys sorted) | Empty | `0` |
| Command fails (validation, limits, integrity, policy denial) | Empty | `error: <category>: <message>` | `1` |
| Bad arguments (missing required flag, unknown flag) | Empty | clap usage error | `2` |
| `--help` or `--version` | Help or version text | Empty | `0` |

The `<category>` prefix comes from the error type: `validation error`, `unsupported operation`, `limit exceeded`, `serialization error`, `permission denied`, or `arithmetic overflow`. For example:

```text
error: permission denied: refusing to bind to non-loopback address '0.0.0.0:8090'; localhost-only binding is enforced by default (set allow_non_loopback = true only after threat-model review)
```

:::note
All commands that take `--store` on this page, except `serve` and `worker`, read and write a local directory only. Cloud storage URIs (`s3://`, `azblob://`, `gcs://`) are accepted by `sc serve --store` and `sc worker --store`. See [Storage URIs](/SystemCircuit/reference/storage-uris/).
:::

### Identifier rules

Run, trace, tenant, and experiment identifiers must match `[A-Za-z0-9._-]+`. They must not be empty, contain `..`, be `.`, contain `/` or `\`, or use a Windows reserved device name (such as `CON` or `NUL`) as the part before the first dot.

## sc version

Prints the CLI version and the contract schema version. Takes no flags.

```bash
sc version
# {"cli_version":"0.1.0-alpha.0","schema_version":"1.0.0"}
```

## sc import

Imports a telemetry file into the local run store, builds a graph per trace, and stores the critical-path and attribution results.

```text
Usage: sc import [OPTIONS] --run <RUN> <BUNDLE>
```

| Argument or flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `<BUNDLE>` | path | required | Telemetry bundle or `GraphSnapshot` JSON file. Files larger than 10 MiB (10,485,760 bytes) are rejected. |
| `--run <RUN>` | identifier | required | New run identifier. Fails with `run already exists: <RUN>` if it is already in the store. |
| `--format <FORMAT>` | string | `auto` | Adapter: `auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. Created if missing. |
| `--source-revision <REV>` | string | `unknown` | Source revision (for example a Git commit SHA) recorded in the manifest. |
| `--workload-id <ID>` | string | `unknown` | Workload identifier recorded in the manifest. |

With `--format auto`, a JSON object that has `nodes`, `edges`, and `trace_id` keys is treated as a pre-built `GraphSnapshot`; anything else goes through format auto-detection.

Output: `schema_version`, `run_id`, `source_revision`, `workload_id`, `trace_ids`, `manifest_artifacts` (path to SHA-256), and `warnings`.

The run directory contains `manifest.json`, `traces/normalized.json` (the normalized, redacted trace with only allowlisted attributes, plus `input_sha256`, the SHA-256 of the exact input bytes), `graphs/<trace_id>.json`, `analysis/<trace_id>.path.json`, and `analysis/<trace_id>.attribution.json`. The raw input file is not stored. A pre-built `GraphSnapshot` import stores only the graph and its analysis, with no `traces/` entry.

Import warnings include the critical-path warnings `INFERRED_SIBLING_ORDER` (sibling ordering inferred from timestamps) and `CAUSALITY_CONFLICT` (an explicit blocking edge ignored because its timestamps contradict it). See [Core concepts](/SystemCircuit/learn/concepts/#warnings).

```bash
sc import fixtures/synthetic/otlp/valid_order_trace.otlp.json --run baseline-v1 --source-revision 4f5aaad
```

## sc plugins

Lists the telemetry adapters, storage backend schemes, and event broker schemes registered in the binary. Takes no flags. The list is the same in every build; it does not show which Cargo features were compiled in.

```bash
sc plugins
# {"event_brokers":["memory","kafka","eventhubs","eventgrid","sqs","pubsub","nats"],"schema_version":"1.0.0","storage_backends":["file","s3","azblob","gcs"],"telemetry_adapters":["chronicle","datadog","elastic","grafana","kusto","newrelic","otlp","splunk"]}
```

S3-compatible stores (MinIO, LocalStack, R2) use the `s3` backend with `s3://<bucket>?endpoint=<url>`.

## sc graph

Prints the stored graph, critical path, and attribution for one trace. Each artifact is checked against its SHA-256 digest in the run manifest as it is read; a mismatch fails with `artifact integrity check failed`.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--run <RUN>` | identifier | required | Run to read. |
| `--trace <TRACE>` | identifier | first trace | Trace to print. Defaults to the first trace ID in sorted order. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc graph --run baseline-v1
```

## sc export

Verifies every artifact against `manifest.json` and copies the verified run (manifest plus artifacts) to a directory. Prints the verified manifest.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--run <RUN>` | identifier | required | Run to export. |
| `--out <OUT>` | directory | required | Destination directory. Created if missing. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc export --run baseline-v1 --out ./evidence/baseline-v1
```

## sc view

Writes a self-contained HTML file with an SVG graph of one trace. The file loads nothing from the network. Verifies run integrity first.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--run <RUN>` | identifier | required | Run to render. |
| `--trace <TRACE>` | identifier | first trace | Trace to render. |
| `--out <OUT>` | file path | required | Output HTML file. |
| `--compare <PATH>` | file path | none | `ComparisonReport` JSON (output of `sc compare`) to embed as a comparison panel. |
| `--simulation <PATH>` | file path | none | `SimulationResult` JSON (output of `sc simulate`) to embed as a what-if panel. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc compare --baseline baseline-v1 --candidate candidate-v2 > report.json
sc view --run candidate-v2 --out candidate.html --compare report.json
```

## sc compare

Compares every trace in a baseline run with every trace in a candidate run and prints a `ComparisonReport`. Verifies both runs first.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--baseline <RUN>` | identifier | required | Baseline run. |
| `--candidate <RUN>` | identifier | required | Candidate run. |
| `--mapping <PATH>` | file path | none | Operation mapping JSON: either an array of `OperationMapping` objects, or an object with a `mappings` array (see `fixtures/migration/operation-mapping.v1.json`). |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc compare --baseline csharp-v1 --candidate rust-v1 --mapping fixtures/migration/operation-mapping.v1.json
```

See [Comparing runs](/SystemCircuit/learn/comparing-runs/) and [Data contracts](/SystemCircuit/reference/data-contracts/).

## sc simulate

Overrides one node's duration on a fixed graph and recomputes the critical path. The dependencies, including those derived from parent/child spans and timestamps, come from the observed trace; only the duration changes. Prints a `SimulationResult` with `provenance: "SIMULATED"`. Verifies run integrity first.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--run <RUN>` | identifier | required | Run containing the trace. |
| `--trace <TRACE>` | identifier | first trace | Trace to simulate. |
| `--node <NODE>` | string | required | Node `id` to override (a span ID from the graph). |
| `--duration-ms <MS>` | unsigned integer | required | New duration in milliseconds. Converted to nanoseconds; overflow is an error. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc simulate --run baseline-v1 --node 00f067aa0ba902b7 --duration-ms 40
```

See [Simulation](/SystemCircuit/learn/simulation/).

## sc prune

Computes a display-only view that collapses non-critical nodes whose share of exclusive time is below a threshold. The stored graph is not changed. Verifies run integrity first.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--run <RUN>` | identifier | required | Run containing the trace. |
| `--trace <TRACE>` | identifier | first trace | Trace to prune. |
| `--min-share-bps <BPS>` | unsigned integer | required | Minimum exclusive-duration share, in basis points (`0` to `10000`), a node needs to stay visible. |
| `--store <STORE>` | directory | `.systemcircuit/runs` | Local run store root. |

```bash
sc prune --run baseline-v1 --min-share-bps 100
```

## sc experiment plan

Parses an `ExperimentManifest`, evaluates the default environment policy, and prints the decision without running anything. Exits `0` whether the manifest is authorized or denied; check `authorized` and `denial_reason` in the output.

| Argument or flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `<MANIFEST>` | file path | required | `ExperimentManifest` JSON file. |
| `--now-utc <TS>` | `YYYY-MM-DDTHH:MM:SSZ` | current time | Time used for the expiration check. |

Output: `schema_version`, `experiment_id`, `manifest_hash` (SHA-256 of the canonical manifest), `target`, `action`, `environment`, `approved`, `expires_at_utc`, `checked_at_utc`, `authorized`, `denial_reason`, and `policy` (the effective `EnvironmentPolicy`).

```bash
sc experiment plan manifest.json --now-utc 2026-11-29T12:00:00Z
```

## sc experiment run

Authorizes a manifest for execution as a dry run: it applies the same policy, approval, and expiry checks as `plan`, then exits without running the experiment. It fails closed: a denied manifest prints the reason on stderr and exits `1`. On success it prints `schema_version`, `experiment_id`, `manifest_hash`, `target`, `action`, `environment`, `checked_at_utc`, `authorized: true`, `status: "authorized_dry_run"`, and `evidence_class: "EXPERIMENTAL"`.

| Argument or flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `<MANIFEST>` | file path | required | `ExperimentManifest` JSON file. |
| `--now-utc <TS>` | `YYYY-MM-DDTHH:MM:SSZ` | current time | Time used for the expiration check. |

:::note
`sc experiment run` only authorizes the manifest. It does not start load generators, modify a service, or measure anything; `status: "authorized_dry_run"` says so even though `evidence_class` is `EXPERIMENTAL`. The A/B runner lives in the `systemcircuit-experiments` crate. See [Experiments](/SystemCircuit/learn/experiments/).
:::

```bash
sc experiment run manifest.json || echo "denied"
```

## sc serve

Starts the HTTP v1 API and the OTLP/HTTP receiver. Runs until stopped. Configuration is validated before the store is opened or the port is bound; any violation exits `1`.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--bind <ADDR>` | socket address | `127.0.0.1:8090` | Listener address. Non-loopback needs `--allow-non-loopback`. |
| `--store <STORE>` | path or URI | `.systemcircuit/runs` | Local directory, or `file://`, `s3://`, `azblob://`, `gcs://` URI. |
| `--allow-non-loopback` | switch | off | Allow binding a non-loopback address. |
| `--auth <MODE>` | `none`, `bearer`, `oidc` | `none` | Authentication mode. |
| `--api-keys-file <PATH>` | file path | none | Hashed API keys JSON. Required with `--auth bearer`. |
| `--oidc-issuer <URL>` | URL | none | OIDC issuer. Required with `--auth oidc`. |
| `--oidc-audience <AUD>` | string | none | Expected `aud` claim. Required with `--auth oidc`. |
| `--oidc-tenant-claim <NAME>` | string | `tenant_id` | JWT claim holding the tenant ID. |
| `--oidc-scopes-claim <NAME>` | string | `scope` | JWT claim holding scopes. |
| `--rate-limit-rps <N>` | unsigned integer | none (unlimited) | Per-tenant refill rate, requests per second. |
| `--rate-limit-burst <N>` | unsigned integer | value of `--rate-limit-rps` | Per-tenant bucket capacity. Requires `--rate-limit-rps`. |
| `--insecure-no-auth` | switch | off | Allow `--allow-non-loopback` with `--auth none`. Prints a warning. |
| `--require-scopes` | switch | off | Enforce `runs:read` on GET and `runs:write` on POST. |
| `--events <URI>` | URI | `memory://` | Where lifecycle CloudEvents are published. |

The server prints nothing on successful startup. Flag rules, fail-closed checks, and examples are in [Server configuration](/SystemCircuit/reference/server-configuration/).

```bash
sc serve --store ./runs --rate-limit-rps 50
```

## sc worker

Consumes telemetry from an event broker and imports each message as a run. Runs until the source closes or `--max-messages` is reached, then prints a summary and exits `0`.

| Flag | Type | Default | Meaning |
| --- | --- | --- | --- |
| `--from <URI>` | URI | required | Source broker: `memory://`, `nats://`, `kafka://`, `eventhubs://`, `sqs://`, `pubsub://`. `eventgrid://` is rejected (push-only). |
| `--store <STORE>` | path or URI | `.systemcircuit/runs` | Destination run store, local path or storage URI. |
| `--tenant <ID>` | identifier | `local` | Tenant that every message is imported into. Messages naming another tenant are rejected. |
| `--format <FORMAT>` | string | `auto` | Adapter used when a message does not set `systemcircuitformat`. |
| `--events <URI>` | URI | `memory://` | Where `run.imported` and `import.failed` events go. Must not be the same topic, queue, or subject as `--from`. `memory://` means not published. |
| `--max-messages <N>` | unsigned integer | none | Stop after handling this many messages. |

Summary fields: `schema_version`, `broker`, `tenant_id`, `messages_processed`, `runs_imported`, `messages_failed`, `messages_skipped`, `messages_duplicate`, `messages_retried`.

```bash
sc worker --from "kafka://kafka-0:9092/traces?group_id=sc" --events kafka://kafka-0:9092/sc-events --store s3://my-bucket/runs
```

With `--from memory://` the worker exits immediately with an empty summary. Every other source needs the matching Cargo feature; see [Cargo features](/SystemCircuit/reference/cargo-features/) and [Worker and event buses](/SystemCircuit/guides/worker-and-event-buses/).
