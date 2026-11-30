---
title: Troubleshooting
description: Common SystemCircuit errors grouped by symptom, with the exact message, the cause, and the fix.
---

Error text on this page is copied from the code. CLI errors print as `error: <category>: <message>` on stderr and exit with code `1`; HTTP errors return `{"error": "...", "code": "..."}`. Messages with `<...>` contain values from your input.

## Install and build

### Build fails compiling `aws-lc-sys`

**Cause.** The `cloud-*`, `oidc`, `eventgrid`, `pubsub`, `sqs`, and `event-buses` features pull in `aws-lc-sys`, which compiles C code.

**Fix.** Install a C compiler and CMake. On Debian or Ubuntu: `apt-get install cmake clang`. Or build without those features; the default build needs no C toolchain.

### Build with `sqs` or `event-buses` fails on the Rust version

**Cause.** The locked `aws-sdk-sqs` and `aws-smithy-*` crates need rustc 1.94 or newer. The workspace MSRV (1.89) applies only to builds without `sqs`.

**Fix.** `rustup update stable`, or leave out `sqs` (for example `--features "cloud-storage,oidc,nats,kafka"`).

### A cloud URI or broker says the feature is disabled

```text
error: unsupported operation: aws-s3 storage backend is disabled in this build; recompile with Cargo feature 'cloud-aws' (or 'cloud-storage')
error: unsupported operation: NATS JetStream event bus support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)
error: unsupported operation: OIDC auth requires Cargo feature `oidc`
```

**Cause.** The binary was built without that feature. The default release archives and `cargo build` without `--features` include none.

**Fix.** Use the `sc-linux-x86_64-cloud` release, the Docker image, or rebuild with the feature named in the message. See [Cargo features](/SystemCircuit/reference/cargo-features/). Note that `sc plugins` lists every scheme regardless of what was compiled in.

## Importing traces

### `unable to auto-detect telemetry format from JSON payload`

**Cause.** With `--format auto`, the JSON did not match any known shape (for example OTLP's `resourceSpans`, Elastic's `hits.hits`, Kusto's `rows`, Splunk's `results`, Chronicle's `events`, or a `spans` array).

**Fix.** Pass `--format` explicitly (`otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`). See [Vendor imports](/SystemCircuit/guides/vendor-imports/).

### `bundle produced zero traces` or `telemetry payload produced zero traces`

**Cause.** The file parsed but contained no spans, for example an OTLP export with an empty `resourceSpans` array.

**Fix.** Check that the exporter actually wrote spans, and that you exported the right time range.

### `run already exists: <run_id>`

**Cause.** Runs are immutable. The run ID is already in the store. Over HTTP this is `400 VALIDATION_ERROR`.

**Fix.** Use a new `--run` (or `X-SystemCircuit-Run-Id`). To replace a local run, delete its directory under the store first.

### `identifier must not contain path separators: <id>` and similar

Related messages: `identifier contains disallowed characters (allowed: [A-Za-z0-9._-]): <id>`, `identifier must not contain parent/current directory traversal: <id>`, `identifier uses Windows reserved device name: <id>`.

**Cause.** Run, trace, tenant, and experiment IDs must match `[A-Za-z0-9._-]+` with no `..`.

**Fix.** Replace spaces, slashes, and colons, for example `release-2026.11.29` instead of `release 2026/11/29`.

### `bundle '<path>' size (<n> bytes) exceeds maximum allowed (10485760 bytes)`

**Cause.** Input files are capped at 10 MiB.

**Fix.** Split the export into smaller files, one run each. Related limits produce messages such as `total spans (<n>) exceeds max_total_spans (50000)`, `trace count exceeds max_traces (1000)`, and `trace '<id>' span count exceeds max_spans_per_trace (10000)`. Limits are listed in [Security](/SystemCircuit/operate/security/).

### `invalid OTLP JSON payload: ...` or `span '<span>' in trace '<trace>' is missing startTimeUnixNano`

**Cause.** The OTLP JSON is malformed or spans lack required fields.

**Fix.** Export with a standard OpenTelemetry exporter (OTLP JSON file exporter or the Collector `file` exporter). Timestamps must be present and the end must not be before the start.

### `failed to read manifest for run '<run_id>': ...`

**Cause.** The run does not exist in the `--store` you passed. The default store is `.systemcircuit/runs` relative to the current directory.

**Fix.** Run the command from the same directory you imported from, or pass the same `--store`.

### `artifact integrity check failed for '<path>' in run '<run_id>': expected sha256 <a>, got <b>`

**Cause.** A stored file was edited, truncated, or replaced after import. Every read of a stored artifact re-checks its digest, so any command or request that touches the file fails. Over HTTP this is `409 INTEGRITY_FAILED` from the manifest, graph, evidence, comparison, and simulation endpoints.

**Fix.** Treat the run as untrusted. Re-import it from the original telemetry under a new run ID.

### The critical path has a `CAUSALITY_CONFLICT` warning

**Cause.** A span link (or an edge in a pre-built graph) says span B waited for span A, but B started before A finished, beyond the clock tolerance (0 for `monotonic_local` clocks, 1 ms otherwise). The edge was ignored, and confidence was capped at `medium`. The warning's `node_ids` names the source and target.

**Fix.** Check the instrumentation that records the link: it may point the wrong way, or link to a span that ran concurrently rather than one that was awaited. Clock skew between hosts can cause it too.

### The critical path has an `INFERRED_SIBLING_ORDER` warning

**Cause.** The trace has only parent/child spans, so the order of some sibling spans was inferred from their timestamps: a child that started after a sibling ended is treated as waiting for it. Confidence is capped at `high`.

**Fix.** Nothing, if the inference is right. To record the dependency explicitly, add span links between the siblings, typed with `systemcircuit.edge.kind` where needed. See [Where blocking edges come from](/SystemCircuit/learn/concepts/#where-blocking-edges-come-from).

## The server will not start

### `refusing to bind to non-loopback address '<addr>'; localhost-only binding is enforced by default ...`

**Cause.** `--bind` is not a loopback address (for example `0.0.0.0:8090`).

**Fix.** Add `--allow-non-loopback`, together with authentication (next entry).

### `refusing non-loopback bind with --auth none; configure --auth bearer|oidc or pass --insecure-no-auth explicitly`

**Cause.** A network-reachable server without authentication is refused.

**Fix.** Use `--auth bearer --api-keys-file <path>` or `--auth oidc`. Only for isolated test networks, add `--insecure-no-auth`. See [Secure the server](/SystemCircuit/guides/secure-the-server/).

### `--api-keys-file is required when --auth bearer is configured`

**Fix.** Pass `--api-keys-file`. See [Server configuration](/SystemCircuit/reference/server-configuration/) for the file format.

### `API key entry must be a 64-character hex SHA-256 digest (never store plaintext keys); got length <n>`

**Cause.** The keys file contains a plaintext key, or a digest with extra characters (such as the `  -` that `sha256sum` prints after the hash).

**Fix.** Store only the 64 hex characters: `printf %s "$KEY" | sha256sum | cut -d' ' -f1`.

### `--oidc-issuer must use https:// (plain http:// is only accepted for loopback hosts): '<url>'`

**Fix.** Use the issuer's `https://` URL. Plain `http://` is accepted only for `localhost`, `127.x.x.x`, or `[::1]`.

### `rate limit rps and burst must both be >= 1` or `--rate-limit-burst requires --rate-limit-rps`

**Fix.** Omit both flags for no limit, or set `--rate-limit-rps` to at least 1.

### `unsupported query parameter '<key>' in <scheme>:// URI`

**Cause.** A typo or unsupported option in `--store` or `--events`, for example `kafka://b:9092/t?group=x` instead of `group_id`.

**Fix.** Check the allowed parameters in [Storage URIs](/SystemCircuit/reference/storage-uris/) and [Event bus URIs](/SystemCircuit/reference/event-bus-uris/).

### `credential query parameter '<key>' is forbidden in <scheme>:// URI; ...`

**Fix.** Remove credentials from the URI and supply them through environment variables or workload identity. See [Environment variables](/SystemCircuit/reference/environment-variables/).

### `failed to bind HTTP listener on '<addr>': ...`

**Cause.** The port is in use or not permitted.

**Fix.** Stop the other process or pick another port with `--bind`.

### The server starts but prints nothing

This is expected. `sc serve` does not log a startup line. Check it with `curl http://127.0.0.1:8090/v1/health`.

## HTTP 401, 403, and 429

### `401 {"error":"missing or invalid credentials","code":"UNAUTHORIZED"}`

The body is the same for every cause. Look at the server's stderr for a line starting `systemcircuit: authentication failed (...)`. Common causes:

| Server log detail | Fix |
| --- | --- |
| `missing Authorization header` | Send `Authorization: Bearer <key>`. |
| `Authorization header must use 'Bearer <token>' scheme` | The prefix must be exactly `Bearer ` (capital B, one space). |
| `invalid or unknown Bearer API key` | The key's SHA-256 is not in the keys file. Re-hash without a trailing newline (`printf %s`, not `echo`). |
| `JWT validation failed: ...` | Check `iss` matches `--oidc-issuer` exactly, `aud` matches `--oidc-audience`, and the token is not expired. |
| `unsupported JWT algorithm ...; only RS256 and ES256 are allowed` | Configure the identity provider to sign with RS256 or ES256. |
| `missing or invalid tenant claim` | The token lacks the `--oidc-tenant-claim` claim (default `tenant_id`), or its value is not `[A-Za-z0-9._-]+`. |
| `signing key (kid) not found in OIDC JWKS` | Key rotation in progress or wrong issuer. Unknown `kid` refetches are limited to one per 30 seconds. |
| `failed to fetch OIDC discovery document ...` | The server cannot reach the issuer. OIDC discovery happens on the first request, not at startup. |
| `rejected authenticated principal using reserved tenant_id 'local'` | Give the key or token a tenant other than `local`. |

### `403 {"code":"INSUFFICIENT_SCOPE"}`

**Cause.** The server runs with `--require-scopes` and the key or token lacks `runs:read` (GET) or `runs:write` (POST).

**Fix.** Add the scope to the key entry or token, or use `runs:*`.

### `403 {"code":"TENANT_MISMATCH"}` on `/v1/events/cloudevents`

**Cause.** The CloudEvent's `systemcircuittenantid` names a tenant other than the one your credential belongs to.

**Fix.** Remove the attribute, or send the event with a credential for that tenant. The tenant always comes from the credential.

### `403 {"code":"PERMISSION_DENIED"}` on an experiment

**Cause.** The manifest was denied: `experiment manifest is not approved (approved=false)`, `experiments targeting production are denied by default`, `environment '<env>' is not in policy.allowed_environments`, `external writes are denied by default unless separately authorized`, or `experiment manifest expired`.

**Fix.** Use `POST /v1/experiments/plans` or `sc experiment plan` to see the reason without failing, then fix the manifest.

### `429 {"code":"RATE_LIMITED"}`

**Cause.** The tenant's token bucket is empty. The message shows the configured `max_tokens` (burst) and `refill_per_sec`.

**Fix.** Wait for `Retry-After` (1 second) and retry with backoff, or raise `--rate-limit-rps` and `--rate-limit-burst`. Limits are per server process.

### `415`, `400`, or `422` with a plain-text body

**Cause.** The request was rejected by the web framework before SystemCircuit handled it: a missing `Content-Type: application/json` on a JSON route, malformed JSON, or a missing required field (for example ``Failed to deserialize the JSON body into the target type: missing field `data` ``).

**Fix.** Send `Content-Type: application/json` and check the body against the [HTTP API reference](/SystemCircuit/reference/http-api/).

### `400 {"code":"LIFECYCLE_EVENT_NOT_INGESTIBLE"}`

**Cause.** A SystemCircuit lifecycle event (`io.systemcircuit.run.imported` and so on) was posted to `/v1/events/cloudevents`, usually by an Event Grid subscription that routes SystemCircuit's own events back to it.

**Fix.** Filter the subscription to telemetry event types, and send telemetry as `io.systemcircuit.trace.ingest`.

### An import job shows `"status":"failed"`

`POST /v1/imports` returns `202` before the payload is parsed. Read the `error` field of `GET /v1/jobs/{job_id}` for the import error.

## Worker

### `--events '<uri>' points at the same topic/queue/subject as --from '<uri>'; the worker would consume its own lifecycle events. ...`

**Fix.** Use a separate topic, queue, subject, or event hub for `--events`.

### ``Azure Event Grid is push-only and cannot be consumed by `sc worker`; ...``

**Fix.** Create an Event Grid subscription that pushes to `POST /v1/events/cloudevents` on `sc serve`, and do not run a worker for Event Grid.

### `failed to connect to NATS '<url>': ...`

**Cause.** The NATS server is unreachable, or requires credentials or TLS.

**Fix.** Check the address, set `SYSTEMCIRCUIT_NATS_TOKEN` or user and password, and `SYSTEMCIRCUIT_NATS_TLS=1` if required. The server must run with JetStream (`nats-server -js`).

### `Azure Event Hubs requires SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING ...`

**Fix.** Set the variable to a namespace or event hub connection string.

### `event bus operation timed out after 15s`

**Cause.** The broker did not answer within 15 seconds (network, DNS, wrong port, or missing TLS setting).

**Fix.** Check connectivity from the pod or host, and the broker's TLS and SASL settings.

### Messages are counted as `messages_failed`

The worker log shows `systemcircuit worker: rejected message for run '<run_id>': <error>`. These are permanent failures (bad payload, over limits, wrong tenant such as `message targets tenant '<a>' but this worker only imports into tenant '<b>'`). The message is acknowledged and an `import.failed` event is published.

### Messages are counted as `messages_retried`

The log shows `transient failure importing run '<run_id>', leaving message for redelivery: <error>`. The store could not be written; the message is not acknowledged. Fix storage access. Configure a dead-letter queue or redrive policy to cap retries.

### Two Kafka or Event Hubs workers process the same messages

**Cause.** Offsets are stored by SystemCircuit per group, without broker-side rebalancing. Every replica reads every partition.

**Fix.** Run one worker per `group_id` or `consumer_group`.

## Cloud storage

### `failed to initialize <backend> object store for ...: ...`

**Cause.** The `object_store` builder could not find credentials or configuration.

**Fix.** Provide credentials through environment variables or workload identity. For S3, the region comes from `?region=` in the URI when present; otherwise from `AWS_REGION`, then `AWS_DEFAULT_REGION`, and finally `us-east-1`. For S3-compatible stores, add `?endpoint=http(s)://...`.

### `failed to list cloud objects: ...`

**Cause.** Credentials lack list or read permission on the bucket or container, or the bucket does not exist.

**Fix.** Grant list, read, write, and delete on the bucket prefix.

### `s3:// endpoint must start with http:// or https://: <value>`

**Fix.** Include the scheme in `?endpoint=`.

## Helm render errors

The chart refuses unsafe or broken values at render time. The most common:

| Message (start) | Fix |
| --- | --- |
| `auth.provider=bearer needs an API keys file.` | Set `auth.bearer.existingSecret` or `auth.bearer.keysJson`. The default values hit this. |
| `Refusing to render: auth.provider=none is not supported in Kubernetes.` | Use `bearer` or `oidc`. |
| `storage.provider=local is a single ReadWriteOnce volume; replicaCount=<n> is not supported.` | Use `replicaCount: 1` or a cloud storage provider. |
| `worker.enabled=true requires a cloud storage.provider` | Switch `storage.provider` to `aws_s3`, `s3_compatible`, `azure_blob`, or `gcp_gcs`. |
| `worker.enabled=true but eventBus.provider=in_memory has no pull-based ingest source.` | Choose a pull-based broker or set `worker.from`. |
| `Refusing to render: worker --from (...) and --events (...) resolve to the same destination` | Set distinct `ingest*` names, or `worker.from`. |
| `worker.replicaCount=<n> is not supported for Kafka / Event Hubs ingest` | Use `worker.replicaCount: 1`. |

The full list is in [Helm values](/SystemCircuit/reference/helm-values/).

## Docker

### The container runs but the port is not reachable

**Cause.** The image's default command is `serve --bind 127.0.0.1:8090 --store /data/runs`, which listens on loopback inside the container.

**Fix.** Override the command to bind all interfaces with authentication:

```bash
docker run -p 8090:8090 -v "$PWD/keys.json:/etc/systemcircuit/keys.json:ro" <image> \
  serve --bind 0.0.0.0:8090 --allow-non-loopback \
  --auth bearer --api-keys-file /etc/systemcircuit/keys.json --store /data/runs
```

### Permission denied writing `/data/runs`

**Cause.** The container runs as UID/GID `10001`. A bind-mounted host directory may not be writable by that user.

**Fix.** Use a named volume, or `chown 10001:10001` the host directory.

### `sc serve` does not serve the web UI

This is expected. The image contains a static UI build at `/usr/share/systemcircuit/ui`, but `sc serve` serves only the API. Host the UI separately. See [Docker](/SystemCircuit/guides/docker/) and [Web explorer](/SystemCircuit/guides/web-explorer/).

## Still stuck

Search or open an issue on [GitHub](https://github.com/Manish0Jha/SystemCircuit/issues) with the command, the full error line, and `sc version` output. For security problems, follow [Reporting a vulnerability](/SystemCircuit/operate/security/#reporting-a-vulnerability) instead.
