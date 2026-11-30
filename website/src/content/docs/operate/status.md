---
title: Status
description: Maturity of each SystemCircuit component in v0.1.0-alpha.0, by how it has been verified, plus known limitations.
---

SystemCircuit is at **`v0.1.0-alpha.0`**: an early alpha suitable for local evaluation, CI trace analysis, and synthetic or staging experiments. It is not yet recommended for production use. Public JSON and HTTP v1 contracts and the plugin traits may change before `v1.0.0`.

This page sorts every component into one of three levels:

| Level | Meaning |
| --- | --- |
| **Tested locally** | Covered by automated tests that run in a normal `cargo test` (or the language's test runner) on a developer machine, with no external services. |
| **Tested against emulators** | Covered by opt-in integration tests (`SC_IT_*`) against local emulators such as LocalStack, Azurite, Redpanda, NATS, and the Pub/Sub emulator. Not tested against the real cloud service. |
| **Implemented, not tested** | Code or configuration exists and passes static checks, but no test exercises it end to end. |

Sources: [`STATUS.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/STATUS.md) and section 0 of [`docs/dev/CLOUD-BUILD-REPORT.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/docs/dev/CLOUD-BUILD-REPORT.md). Where that report's older sections disagree with section 0, section 0 is used.

## Core engine

| Component | Level | Notes |
| --- | --- | --- |
| Contracts and JSON Schemas (`systemcircuit-contracts`) | Tested locally | Schema drift test keeps `schemas/*.json` in sync with the Rust types. |
| OTLP ingest: JSON, Protobuf, gzip (`systemcircuit-ingest`) | Tested locally | Includes limit, redaction, and malformed-input fixtures; fuzz targets in `fuzz/`. |
| Vendor importers: Datadog, Elastic, Grafana Tempo, New Relic, Kusto, Splunk, Chronicle | Tested locally | Against synthetic fixtures in `fixtures/synthetic/vendors/`. |
| Graph construction (`systemcircuit-graph`) | Tested locally | Property tests over 64 seeds; skew, gap, and cycle detection. |
| Critical path, slack, attribution (`systemcircuit-analysis`) | Tested locally | Plain parent/child traces get a complete path from timestamp-derived containment and sibling dependencies; contradictory explicit edges are ignored with `CAUSALITY_CONFLICT`. |
| Run comparison and operation mapping | Tested locally | 1:1, 1:N, N:1, removed, and unmatched operations. |
| Fixed-graph simulation and pruning (`systemcircuit-simulation`) | Tested locally | Includes an 80-trial monotonicity test. |
| Local run store with SHA-256 manifests (`systemcircuit-store`) | Tested locally | Every manifest-backed read re-checks its digest, on the CLI and over HTTP (`409 INTEGRITY_FAILED`). Stores the normalized, redacted trace, not the raw input. |
| Experiment policy and runner (`systemcircuit-experiments`) | Tested locally | Deny-by-default policy, parity gate, bootstrap intervals. Demonstrated on a synthetic C# and Rust service only. |
| `sc` CLI and `sc view` HTML explorer | Tested locally | |

## Server

| Component | Level | Notes |
| --- | --- | --- |
| HTTP v1 API and OTLP/HTTP receiver | Tested locally | In-process router tests. |
| Loopback-only default and fail-closed auth rules | Tested locally | |
| Bearer API keys (hashed, constant-time) | Tested locally | |
| OIDC/JWT auth (feature `oidc`) | Tested locally | Against a local discovery and JWKS server, including key rotation, forged signatures, future `nbf`, missing `exp`, and random-`kid` bursts. Not tested against a hosted identity provider. |
| Per-tenant rate limiting (`429` with `Retry-After`) | Tested locally | |
| Tenant isolation of runs, jobs, and idempotency keys | Tested locally | |
| Scope enforcement (`--require-scopes`) | Tested locally | |
| Persistent import jobs across restarts | Tested locally | |
| In-memory lifecycle CloudEvents | Tested locally | |
| Lifecycle-event rejection on `/v1/events/cloudevents` | Tested locally | |

## Cloud storage (opt-in features)

| Component | Level | Notes |
| --- | --- | --- |
| `object_store` adapter | Tested locally | Against in-memory and local-filesystem backends. |
| Storage URI parsing and credential rejection | Tested locally | |
| `s3://` (feature `cloud-aws`) | Tested against emulators | LocalStack S3. MinIO images could no longer be pulled. |
| `azblob://` (feature `cloud-azure`) | Tested against emulators | Azurite. |
| `gcs://` (feature `cloud-gcp`) | Tested against emulators | `tustvold/fake-gcs-server`. |
| Real AWS S3, Azure Blob, Google Cloud Storage | Not tested | |

## Event buses and worker (opt-in features)

| Component | Level | Notes |
| --- | --- | --- |
| NATS JetStream publisher and worker (`nats`) | Tested against emulators | Full scenario: import, lifecycle skip, duplicate redelivery, no re-read after ack, separate events destination. |
| Kafka publisher and worker (`kafka`) | Tested against emulators | Redpanda. Includes no re-read after restart. |
| AWS SQS publisher and worker (`sqs`) | Tested against emulators | LocalStack. |
| GCP Pub/Sub publisher and worker (`pubsub`) | Tested against emulators | Pub/Sub emulator, no authentication. |
| Azure Event Hubs (`eventhubs`) | Tested against emulators (partly) | Code path tested against Redpanda over plaintext only. |
| Azure Event Grid publisher (`eventgrid`) | Tested locally | Against a local mock HTTP server, with the access key. |
| Event Hubs TLS and SASL against a real namespace | Implemented, not tested | |
| Pub/Sub metadata-server tokens (GKE workload identity) | Implemented, not tested | |
| Event Grid Entra ID tokens | Implemented, not tested | |

## Deployment

| Component | Level | Notes |
| --- | --- | --- |
| Helm chart | Implemented, not tested | `helm lint` and a `helm template` matrix with negative checks run in CI. Never installed on a cluster. |
| Dockerfile | Implemented, not tested | Multi-stage, non-root; default features `cloud-storage,oidc,event-buses`. |
| Release workflow (Linux, macOS, Windows archives; GHCR image) | Implemented, not tested | Runs on `v*` tags. |
| OpenTelemetry Collector config for 100k requests per second | Implemented, not tested | An untested design target; no load test was run. |

## SDKs and UI

| Component | Level | Notes |
| --- | --- | --- |
| Rust SDK (`crates/sdk`) | Tested locally | |
| .NET SDK (`sdk/dotnet`) | Tested locally | 18 xUnit tests. |
| Node.js SDK (`sdk/node`) | Tested locally | 8 tests. |
| Python SDK (`sdk/python`) | Tested locally | 7 tests. |
| Go, Java, C++ SDKs | Implemented, not tested locally | Built and tested only in CI on Ubuntu. |
| React web explorer (`ui/`) | Implemented, not tested | Type-checks and builds locally (`tsc --noEmit`, `vite build`); no automated UI tests are reported. |

## Known limitations

- **No real cloud testing.** Cloud storage and event buses are tested only against emulators.
- **Offline commands are local only.** `sc import`, `sc graph`, `sc compare`, `sc simulate`, `sc prune`, `sc export`, and `sc view` accept a local directory, not a cloud storage URI. Only `sc serve` and `sc worker` take storage URIs.
- **Kafka and Event Hubs workers do not coordinate.** Offsets are stored by SystemCircuit per group, with no rebalancing. Run one worker per group.
- **Rate limits are per process.** With several server replicas, each enforces its own bucket.
- **Lifecycle events are best effort.** The server queue holds 1,024 events; overflow and broker errors are logged and dropped, not retried.
- **Static tokens expire.** `SYSTEMCIRCUIT_EVENTGRID_TOKEN` and `GOOGLE_OAUTH_ACCESS_TOKEN` are not refreshed.
- **No OTLP gRPC.** `sc serve` accepts OTLP over HTTP only.
- **No TLS in the server.** Terminate TLS in front of `sc serve`.
- **`openapi.v1.yaml` lags the code** in several schemas and error codes. See the list at the end of the [HTTP API reference](/SystemCircuit/reference/http-api/).
- **Experiments are authorization only from the CLI and API.** `sc experiment run` is a dry run that reports `"status": "authorized_dry_run"`; it does not execute workloads.
- **Sibling order in plain traces is inferred.** Without span links, the order of sibling spans comes from their timestamps (`INFERRED_SIBLING_ORDER`, confidence at most `high`). Waits between spans in different subtrees still need span links.
- **Contracts may change.** v1 JSON contracts and plugin traits are not frozen until `v1.0.0`.

## Supply chain

| Check | Result |
| --- | --- |
| `#![forbid(unsafe_code)]` | All crates |
| AI, LLM, or ML crates | None |
| Network, TLS, or cloud crates in the default build | None (checked in CI) |
| `cargo deny check` with all features | Passes |
| Copyleft-only dependencies | None |
