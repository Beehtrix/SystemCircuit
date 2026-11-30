---
title: HTTP API reference
description: Every HTTP v1 route served by sc serve, with auth, headers, request and response shapes, status codes, and the OpenAPI contract.
---

`sc serve` exposes a versioned JSON API under `/v1`. This page is built from the router in [`crates/server/src/lib.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/src/lib.rs) (`build_router_with_router_options`) and the contract in [`schemas/openapi.v1.yaml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/schemas/openapi.v1.yaml). The two describe the same behaviour.

Default base URL: `http://127.0.0.1:8090`.

## Routes

| Method | Path | Purpose | Success |
| --- | --- | --- | --- |
| GET | `/v1/health` | Liveness and schema version (no auth) | `200` |
| GET | `/v1/runs` | List run IDs for the caller's tenant | `200` |
| GET | `/v1/runs/{run_id}/manifest` | Run manifest with artifact digests | `200` |
| GET | `/v1/runs/{run_id}/graphs/{trace_id}` | Graph, critical path, and attribution for one trace | `200` |
| GET | `/v1/evidence/{run_id}` | Re-hash every artifact and return the manifest | `200` |
| POST | `/v1/comparisons` | Compare two runs | `200` |
| POST | `/v1/simulations` | Fixed-graph what-if simulation | `200` |
| POST | `/v1/traces` | OTLP/HTTP receiver, synchronous import | `200` |
| POST | `/v1/imports` | Asynchronous import of any supported format | `202` |
| POST | `/v1/events/cloudevents` | Asynchronous import from a CloudEvents envelope | `202` |
| GET | `/v1/jobs/{job_id}` | Import job status | `200` |
| GET | `/v1/plugins` | Registered adapters, storage schemes, brokers | `200` |
| POST | `/v1/experiments/plans` | Evaluate an experiment manifest | `200` |
| POST | `/v1/experiments/{experiment_id}/execute` | Authorize an experiment (dry run) | `200` |

Every route except `/v1/health` passes through the same middleware, in this order: authentication, tenant checks, scope check (if `--require-scopes`), rate limit (if configured).

## Authentication and tenancy

Send `Authorization: Bearer <token>`. The token is an API key (`--auth bearer`) or a JWT (`--auth oidc`). With `--auth none`, the header is ignored and every request belongs to tenant `local`.

Each authenticated principal belongs to one tenant. All runs, manifests, graphs, evidence, jobs, and idempotency keys are partitioned by tenant; another tenant's run returns `404`, not `403`. The tenant ID `local` is reserved for `--auth none`; an API key or token that maps to `local` is rejected with `401`.

## Common responses

### Error envelope

All errors produced by SystemCircuit use one JSON shape:

```json
{ "error": "run 'nope' not found", "code": "RUN_NOT_FOUND" }
```

### 401 Unauthorized

Returned for a missing, malformed, unknown, or expired credential, an invalid tenant claim, or a principal using tenant `local`. The body never says which check failed; details go to the server log.

```http
HTTP/1.1 401 Unauthorized
content-type: application/json
www-authenticate: Bearer

{"error":"missing or invalid credentials","code":"UNAUTHORIZED"}
```

### 403 Forbidden

With `--require-scopes`, GET and HEAD need `runs:read` and POST needs `runs:write` (`runs:*` or `*` grant both):

```http
HTTP/1.1 403 Forbidden
content-type: application/json

{"error":"this operation requires the 'runs:write' scope","code":"INSUFFICIENT_SCOPE"}
```

`403` with code `PERMISSION_DENIED` is also returned when an experiment manifest is denied by policy, and `403 TENANT_MISMATCH` when a CloudEvent's `systemcircuittenantid` names a tenant other than the authenticated one.

### 429 Too Many Requests

```http
HTTP/1.1 429 Too Many Requests
content-type: application/json
retry-after: 1

{"error":"rate limit exceeded for tenant 'acme' (max_tokens=50, refill_per_sec=1)","code":"RATE_LIMITED"}
```

`Retry-After` is always `1`.

### Status codes by error code

| Status | Codes |
| --- | --- |
| `400` | `INVALID_RUN_ID`, `INVALID_TRACE_ID`, `INVALID_JOB_ID`, `INVALID_EXPERIMENT_ID`, `INVALID_HEADER`, `INVALID_IDEMPOTENCY_KEY`, `UNSUPPORTED_FORMAT`, `EXPERIMENT_ID_MISMATCH`, `LIFECYCLE_EVENT_NOT_INGESTIBLE`, `VALIDATION_ERROR`, `UNSUPPORTED`, `SERIALIZATION_ERROR` |
| `401` | `UNAUTHORIZED` |
| `403` | `INSUFFICIENT_SCOPE`, `PERMISSION_DENIED`, `TENANT_MISMATCH` |
| `404` | `RUN_NOT_FOUND`, `TRACE_NOT_FOUND`, `JOB_NOT_FOUND`, `NO_GRAPHS_FOUND` |
| `409` | `INTEGRITY_FAILED` |
| `413` | `LIMIT_EXCEEDED` |
| `422` | `ARITHMETIC_OVERFLOW` |
| `429` | `RATE_LIMITED` |
| `500` | `TASK_JOIN_ERROR` |

:::caution[Framework errors are plain text]
On the JSON routes (`/v1/comparisons`, `/v1/simulations`, `/v1/events/cloudevents`, and the two experiment routes), a body that is not valid JSON for the route, or a request without a JSON `Content-Type`, is rejected by the web framework before SystemCircuit sees it. These responses are `text/plain`, not the error envelope: `415` (``Expected request with `Content-Type: application/json` ``), `400` (malformed JSON), or `422` (`Failed to deserialize the JSON body into the target type: ...`). Bodies over the framework limit (10 MiB plus 1 KiB) also get a plain-text `413`.
:::

## Headers

| Header | Direction | Routes | Rules |
| --- | --- | --- | --- |
| `Authorization` | request | all except health | `Bearer <token>`. Must be ASCII. |
| `Idempotency-Key` | request | `POST /v1/imports`, `POST /v1/events/cloudevents` | Optional. At most 256 bytes; longer keys return `400 INVALID_IDEMPOTENCY_KEY`. Scoped per tenant. A repeated key returns the original job (with its current status) instead of creating a new one. |
| `X-SystemCircuit-Run-Id` | request | `POST /v1/traces`, `POST /v1/imports`, `POST /v1/events/cloudevents` | Optional run ID; must match `[A-Za-z0-9._-]+`. If omitted, the server generates one. |
| `x-systemcircuit-run-id` | response | `POST /v1/traces` | The run ID the batch was stored under. |
| `Content-Type` | request | `POST /v1/traces` | `application/json` or `application/x-protobuf`. Gzip bodies are detected by their magic bytes. |
| `WWW-Authenticate` | response | `401` responses | Always `Bearer`. |
| `Retry-After` | response | `429` responses | Always `1`. |

Generated run IDs: `otlp-<seq>-<12 hex>` for `/v1/traces`, `import-<seq>-<12 hex>` for `/v1/imports`, `ce-<seq>-<12 hex>` for CloudEvents, where the hex is a prefix of the payload's SHA-256. Job IDs are `job-<seq>`; the sequence is seeded from the clock at startup so IDs do not repeat across restarts.

## GET /v1/health

No authentication, no rate limit. Use it for liveness and readiness probes.

```json
{ "status": "ok", "schema_version": "1.0.0" }
```

## GET /v1/runs

```json
{ "runs": ["baseline-v1", "candidate-v2"] }
```

Run IDs for the caller's tenant, sorted.

## GET /v1/runs/{run_id}/manifest

Returns the `RunManifest`: `schema_version`, `run_id`, `source_revision`, `workload_id`, `created_at_utc`, and `artifacts` (relative path to lowercase SHA-256 hex).

Errors: `400 INVALID_RUN_ID`, `404 RUN_NOT_FOUND`, `409 INTEGRITY_FAILED`.

## GET /v1/runs/{run_id}/graphs/{trace_id}

```json
{ "graph": { "...": "GraphSnapshot" }, "critical_path": { "...": "PathResult" }, "attribution": { "...": "AttributionReport" } }
```

If the stored path or attribution artifact is missing, it is recomputed from the graph. Every artifact read is checked against the SHA-256 digest in the run manifest.

Errors: `400 INVALID_RUN_ID` or `INVALID_TRACE_ID`, `404 RUN_NOT_FOUND` or `TRACE_NOT_FOUND`, `409 INTEGRITY_FAILED`.

## GET /v1/evidence/{run_id}

Re-hashes every artifact listed in the manifest, and returns the verified manifest.

```json
{ "run_id": "baseline-v1", "integrity_verified": true, "manifest": { "...": "RunManifest" } }
```

A changed or missing artifact returns `409`:

```json
{ "error": "validation error: artifact integrity check failed for 'graphs/4bf9...json' in run 'demo-1': expected sha256 59b6..., got beb4...", "code": "INTEGRITY_FAILED" }
```

:::note
Every endpoint that reads stored artifacts verifies them against the manifest: the manifest, graph, evidence, comparison, and simulation endpoints all return `409 INTEGRITY_FAILED` on a mismatch. The difference is scope: the graph, comparison, and simulation endpoints verify the artifacts they read, while `/v1/evidence/{run_id}` verifies every artifact in the run.
:::

## POST /v1/comparisons

Request:

```json
{
  "baseline_run_id": "csharp-v1",
  "candidate_run_id": "rust-v1",
  "mapping": [
    {
      "canonical_operation_id": "order.inventory",
      "baseline_span_names": ["InventoryService.Reserve"],
      "candidate_span_names": ["inventory::reserve"],
      "mapping_notes": null
    }
  ]
}
```

`mapping` is optional (default `[]`). Response: a `ComparisonReport` ([Data contracts](/SystemCircuit/reference/data-contracts/)). Publishes `io.systemcircuit.comparison.completed`.

Errors: `400 INVALID_RUN_ID`, `404 RUN_NOT_FOUND` or `NO_GRAPHS_FOUND`, `409 INTEGRITY_FAILED`, `422 ARITHMETIC_OVERFLOW`.

## POST /v1/simulations

Request:

```json
{
  "run_id": "baseline-v1",
  "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
  "request": {
    "schema_version": "1.0.0",
    "request_id": "what-if-1",
    "run_id": "baseline-v1",
    "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
    "outcome_id": null,
    "overrides": [{ "node_id": "00f067aa0ba902b7", "target_duration_ns": 40000000 }]
  }
}
```

The simulation is fixed-DAG: dependencies come from the observed trace, and only the overridden durations change.

Response: a `SimulationResult` with `schema_version`, `request_id`, `provenance` (`"SIMULATED"`), `completeness`, `baseline_critical_path_ns`, `simulated_critical_path_ns`, `predicted_savings_ns` (signed), `baseline_critical_nodes`, `simulated_critical_nodes`, `path_switched`, `assumptions`, `warnings`, `artifact_hashes`. Publishes `io.systemcircuit.simulation.completed`.

Errors: `400 INVALID_RUN_ID`, `INVALID_TRACE_ID`, or `VALIDATION_ERROR`, `404 RUN_NOT_FOUND` or `TRACE_NOT_FOUND`, `409 INTEGRITY_FAILED`, `422 ARITHMETIC_OVERFLOW`.

## POST /v1/traces

OTLP/HTTP `ExportTraceServiceRequest` as JSON or Protobuf, optionally gzip-compressed. The import runs before the response is sent.

```bash
curl -sS -X POST http://127.0.0.1:8090/v1/traces \
  -H "Content-Type: application/json" \
  -H "X-SystemCircuit-Run-Id: checkout-2026-11-29" \
  --data-binary @trace.otlp.json
```

```http
HTTP/1.1 200 OK
content-type: application/json
x-systemcircuit-run-id: checkout-2026-11-29

{"partialSuccess":{}}
```

Each request creates one run, which stores the normalized, redacted trace (`traces/normalized.json`) rather than the request body; reusing a run ID returns `400` with `run already exists: <run_id>` (code `VALIDATION_ERROR`). Publishes `io.systemcircuit.run.imported`.

Errors: `400` (invalid header, malformed payload, existing run), `413 LIMIT_EXCEEDED` (payload or span limits).

:::tip
Point an OpenTelemetry Collector at this route with the `otlphttp` exporter. OTLP over gRPC is not served.
:::

## POST /v1/imports

Body: the raw telemetry file. Query: `format` (default `auto`; one of `auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`).

```bash
curl -sS -X POST "http://127.0.0.1:8090/v1/imports?format=datadog" \
  -H "Authorization: Bearer $KEY" -H "Idempotency-Key: dd-export-42" \
  --data-binary @datadog-export.json
```

```json
{ "job_id": "job-1796025014697529", "run_id": "import-1796025014697529-e1fda745cfb4", "status": "queued" }
```

`status` is `queued`, `succeeded`, or `failed`. Poll `GET /v1/jobs/{job_id}`. Publishes `io.systemcircuit.run.imported` or `io.systemcircuit.import.failed` when the job finishes.

Errors: `400 UNSUPPORTED_FORMAT`, `INVALID_IDEMPOTENCY_KEY`, `INVALID_RUN_ID`, or `INVALID_HEADER`, `413 LIMIT_EXCEEDED`. Payload errors found during the import appear in the job's `error` field, not in this response.

## POST /v1/events/cloudevents

Body: a CloudEvents 1.0 JSON envelope (`Content-Type: application/json` or `application/cloudevents+json`). The telemetry is in `data`. See [CloudEvents](/SystemCircuit/reference/cloudevents/).

```json
{ "event_id": "e2", "job_id": "job-1796025014697530", "run_id": "ce-1796025014697530-57bc3a530fb2", "status": "queued" }
```

The run ID is `systemcircuitrunid` if set, otherwise `X-SystemCircuit-Run-Id`, otherwise generated. The format is `systemcircuitformat` if set, otherwise `auto`. The tenant always comes from the credential. If `systemcircuittenantid` is set and differs from the authenticated tenant, the event is rejected with `403 TENANT_MISMATCH` (the same rule `sc worker` applies with `--tenant`).

SystemCircuit's own lifecycle types are refused to prevent feedback loops:

```json
{ "error": "CloudEvent type 'io.systemcircuit.run.imported' is a SystemCircuit lifecycle notification and cannot be ingested; send telemetry as 'io.systemcircuit.trace.ingest' (or any non-SystemCircuit type)", "code": "LIFECYCLE_EVENT_NOT_INGESTIBLE" }
```

Errors: `400 VALIDATION_ERROR` (bad `specversion`, empty `id`/`source`/`type`, unsafe extension values, empty `data`), `400 LIFECYCLE_EVENT_NOT_INGESTIBLE`, `400 UNSUPPORTED_FORMAT`, `400 INVALID_IDEMPOTENCY_KEY`, `403 TENANT_MISMATCH`, `413 LIMIT_EXCEEDED`.

## GET /v1/jobs/{job_id}

```json
{ "job_id": "job-1796025014697529", "run_id": "import-1796025014697529-e1fda745cfb4", "status": "succeeded", "trace_ids": ["4bf92f3577b34da6a3ce929d0e0e4736"], "error": null }
```

Jobs are persisted in the run store and survive restarts. Errors: `400 INVALID_JOB_ID`, `404 JOB_NOT_FOUND`.

## GET /v1/plugins

```json
{ "schema_version": "1.0.0", "telemetry_adapters": ["chronicle","datadog","elastic","grafana","kusto","newrelic","otlp","splunk"], "storage_backends": ["file","s3","azblob","gcs"], "event_brokers": ["memory","kafka","eventhubs","eventgrid","sqs","pubsub","nats"] }
```

The lists are fixed; they do not reflect which Cargo features the binary was built with. S3-compatible stores use the `s3` backend with `s3://<bucket>?endpoint=<url>`.

## POST /v1/experiments/plans

Body: an `ExperimentManifest`. Query: optional `now_utc` (`YYYY-MM-DDTHH:MM:SSZ`). Always `200` for a parseable manifest:

```json
{ "experiment_id": "exp-1", "manifest_hash": "<64 hex>", "authorized": false, "denial_reason": "permission denied: experiment manifest is not approved (approved=false)", "environment": "local" }
```

## POST /v1/experiments/{experiment_id}/execute

Body: an `ExperimentManifest` whose `experiment_id` equals the path segment. Query: optional `now_utc`. Nothing is executed; an authorized manifest returns:

```json
{ "experiment_id": "exp-1", "status": "authorized_dry_run", "manifest_hash": "<64 hex>", "evidence_class": "EXPERIMENTAL" }
```

Errors: `400 INVALID_EXPERIMENT_ID` or `EXPERIMENT_ID_MISMATCH`, `400 VALIDATION_ERROR` (bad timestamps or schema version), `403 PERMISSION_DENIED` (not approved, production, environment not allowed, external writes, expired), `413 LIMIT_EXCEEDED` (`max_duration_secs` over 3600).

## OpenAPI contract

[`schemas/openapi.v1.yaml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/schemas/openapi.v1.yaml) describes the same routes, schemas, status codes, and error codes as this page, and is linted in review. One thing it cannot express: the framework's own rejections of malformed JSON or a wrong content type are plain-text `400`/`415`/`422` responses, not the JSON error envelope. If you find any other difference between the spec and the server, [open an issue](https://github.com/Manish0Jha/SystemCircuit/issues).
