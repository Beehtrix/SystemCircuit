---
title: Security
description: Reporting vulnerabilities, threat model, safe defaults, authentication, tenancy, limits, redaction, integrity, and experiment guardrails.
---

This page summarizes the security model of `v0.1.0-alpha.0`. The source documents are [`SECURITY.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/SECURITY.md) and [`docs/SECURITY-AND-LIMITS.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/docs/SECURITY-AND-LIMITS.md); values below were checked against the code.

## Reporting a vulnerability

Do not open a public GitHub issue for a security problem.

1. Use GitHub private vulnerability reporting: on the [repository](https://github.com/Manish0Jha/SystemCircuit), open the **Security** tab and choose **Report a vulnerability**.
2. Include the affected crate, SDK, endpoint, or CLI command; steps to reproduce or a minimal payload; and the impact you expect.

| Stage | Target |
| --- | --- |
| Acknowledgement | within 3 business days |
| Triage and severity assessment | within 7 business days |
| Disclosure | coordinated with the reporter once a fix is ready |

Supported version: `0.1.0-alpha.0` on `main`.

## Threat model

SystemCircuit reads telemetry, which is untrusted input, and serves analysis results. It does not call back into instrumented services, and it does not send telemetry to external AI or LLM providers (the workspace has no such dependencies).

| Boundary | Threat | Control |
| --- | --- | --- |
| Ingest (`systemcircuit-ingest`) | Malformed JSON, oversized or gzip-bomb payloads, huge span or attribute counts, secrets in attributes | Hard `IngestLimits` checked before and during parsing; bounded gzip decompression; sensitive-key blocklist and attribute allowlist |
| Graph construction (`systemcircuit-graph`) | Cycles, clock-skew inversions, node or edge explosion | `GraphPolicy` caps, cycle detection, checked integer arithmetic, explicit warnings |
| Run store (`systemcircuit-store`) | Path traversal in IDs, credentials in URIs, tampered artifacts | `[A-Za-z0-9._-]` allowlist for IDs and path segments, credential query parameters rejected, tenant-partitioned keys, SHA-256 manifest |
| HTTP server (`systemcircuit-server`) | Accidental exposure, unauthenticated access, cross-tenant reads, request floods | Loopback-only default, fail-closed auth rules, hashed API keys or OIDC, tenant isolation, per-tenant rate limits |
| HTML explorer (`sc view`) | Script injection through span names or attributes | Strict escaping, no inline code from telemetry, no external CDNs or network calls |
| Experiment runner (`systemcircuit-experiments`) | Unauthorized or runaway production changes | Deny-by-default policy, environment allowlist, expiry, parity gate, abort thresholds |
| Memory safety | Undefined behavior | `#![forbid(unsafe_code)]` in every crate |

## Safe defaults

| Setting | Default |
| --- | --- |
| Bind address | `127.0.0.1:8090`; non-loopback needs `--allow-non-loopback` |
| Non-loopback without auth | refused unless `--insecure-no-auth` is also passed |
| Helm chart | refuses to render `auth.provider=none` |
| Docker image | runs as UID/GID `10001`; default command binds `127.0.0.1:8090` |
| Default build | no network, TLS, or cloud crates |
| Experiments | denied unless the manifest is approved, unexpired, and targets an allowed environment |

See [Server configuration](/SystemCircuit/reference/server-configuration/) for the exact fail-closed messages.

## Authentication

| Mode | How it works |
| --- | --- |
| `--auth none` | Every request is tenant `local` with scope `*`. Only for loopback use. |
| `--auth bearer` | The keys file stores lowercase SHA-256 hex digests only; plaintext keys are rejected when the file loads. A presented key is hashed and compared against every stored digest in constant time, without early exit. |
| `--auth oidc` (feature `oidc`) | OIDC discovery and JWKS. RS256 and ES256 only (`none` and `HS*` rejected). Validates `iss`, `aud`, `exp` (required) and `nbf`, with 60 seconds leeway. Issuer and `jwks_uri` must be `https://` (plain `http://` only for loopback). No redirects; responses capped at 1 MiB; 10-second timeout. JWKS fetches are single-flight, and unknown `kid` values trigger at most one refetch per 30 seconds, so random `kid` values cannot flood the identity provider. |

All authentication failures return the same body, `{"error":"missing or invalid credentials","code":"UNAUTHORIZED"}`, with `WWW-Authenticate: Bearer`. The reason (including identity-provider URLs and upstream errors) is written only to the server's stderr.

### Scopes

Scopes come from the API key entry or the token's scopes claim. They are enforced only with `--require-scopes`: `runs:read` for GET and HEAD, `runs:write` for POST, `runs:*` or `*` for both. Without the flag, every authenticated principal has full access to its own tenant. The Helm chart does not set `--require-scopes`.

## Tenancy

- Every run, manifest, graph, evidence check, import job, and idempotency key is partitioned by `tenant_id`. A run in another tenant returns `404`.
- Local layout: tenant `local` is the store root; other tenants live in `<store>/tenants/<tenant_id>/`. Cloud layout: `<prefix>/tenants/<tenant_id>/...`.
- `local` is reserved for `--auth none`. An API key or token mapping to `local` is rejected.
- `sc worker` imports into its `--tenant` only and rejects messages whose `systemcircuittenantid` names another tenant. `POST /v1/events/cloudevents` applies the same rule against the authenticated tenant and returns `403 TENANT_MISMATCH`.

## Resource limits

### IngestLimits

From [`crates/ingest/src/policy.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/ingest/src/policy.rs). Applied to the CLI, the HTTP server, and the worker.

| Limit | Default |
| --- | --- |
| `max_payload_bytes` | 10 MiB (10,485,760 bytes) |
| `max_traces` | 1,000 per payload |
| `max_spans_per_trace` | 10,000 |
| `max_total_spans` | 50,000 per payload |
| `max_attributes_per_span` | 64 (per span, resource, or link) |
| `max_attr_value_len` | 1,024 bytes |
| `max_links_per_span` | 64 |
| `max_decompress_ratio` | 20 (gzip output is capped at the smaller of `max_payload_bytes` and 20 times the compressed size) |

### GraphPolicy

From [`crates/graph/src/builder.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/graph/src/builder.rs).

| Limit | Default | Effect |
| --- | --- | --- |
| `max_nodes` | 10,000 | Nodes per graph |
| `max_edges` | 50,000 | Edges per graph |
| `unknown_gap_threshold_ns` | 1,000,000 (1 ms) | Gaps longer than this raise `UNKNOWN_TIME_GAP` |
| `clock_skew_tolerance_ns` | 0 | Any parent/child timestamp inversion raises `CLOCK_SKEW_DETECTED` |

### Server limits

| Limit | Value |
| --- | --- |
| API keys file | 10 MiB |
| `Idempotency-Key` | 256 bytes |
| Job records kept in memory | 10,000 (older jobs remain readable from the store) |
| Lifecycle event queue | 1,024 events; overflow is dropped and logged |
| Broker operation timeout | 15 seconds |
| Rate limit | per tenant, per process, only when `--rate-limit-rps` is set |

Exceeding an ingest or graph limit returns `limit exceeded` (`413 LIMIT_EXCEEDED` over HTTP, exit code `1` on the CLI).

## Redaction

Every attribute passes through `sanitize_attributes` before it is stored or exported.

- **Blocked keys**, always removed even if allowlisted. A key is blocked when it contains any of these tokens, case-insensitively: `authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`.
- **Allowlist**: only these keys are kept:
  - `systemcircuit.operation.id`, `systemcircuit.scenario.id`, `systemcircuit.experiment.arm`, `systemcircuit.edge.kind`, `systemcircuit.clock.quality`, `systemcircuit.sampling.policy`
  - `service.name`, `telemetry.sdk.language`, `http.request.method`, `http.route`, `http.response.status_code`, `db.system`, `db.operation.name`, `rpc.service`, `rpc.method`, `messaging.system`, `messaging.operation`, `retry.attempt`

The helper SDKs reject blocked keys at instrumentation time as well. See [Instrument with SDKs](/SystemCircuit/guides/instrument-with-sdks/).

:::note
The raw payload is never stored. Each run imported from telemetry, by `sc import` or by the server, keeps `traces/normalized.json`: the normalized trace after redaction, with only allowlisted attributes, plus `input_sha256`, the SHA-256 of the exact bytes that were submitted. You can prove which input a run came from by hashing your copy of the file, without the store holding that file. A run imported from a pre-built `GraphSnapshot` stores only the graph and its analysis. Span and service names, timestamps, and hosts are still kept, so restrict access to the run store.
:::

## Integrity

Each run has a `manifest.json` that maps every artifact path to its SHA-256 digest.

| Operation | Verifies digests |
| --- | --- |
| `sc graph`, `sc view`, `sc compare`, `sc simulate`, `sc prune` | yes, whole run before reading, and each artifact again as it is read |
| `sc export` | yes, before copying |
| `GET /v1/evidence/{run_id}` | yes, every artifact in the run; `409 INTEGRITY_FAILED` on mismatch |
| Other HTTP reads (manifest, graph detail, comparisons, simulations) | yes, each manifest-backed artifact they read; `409 INTEGRITY_FAILED` on mismatch |

Every read of a manifest-backed artifact re-checks the SHA-256 recorded in the run manifest, so a changed file is never served or analyzed. Runs are immutable: importing to an existing run ID fails with `run already exists`.

## Experiment guardrails

From `EnvironmentPolicy::default()` in [`crates/experiments/src/runner.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/experiments/src/runner.rs) and the manifest checks in `systemcircuit-contracts`:

| Check | Rule |
| --- | --- |
| Approval | `approved` must be `true` (default `false`) |
| Environment | `local`, `ci`, or `staging-isolated`; `production` and `prod` always denied |
| External writes | `allow_external_writes: true` denied |
| Duration | `max_duration_secs` between 1 and 3,600 |
| Error budget | `max_error_rate_bps` at most 10,000 |
| Expiry | `expires_at_utc` must be after the check time |
| Ownership | `owner` and `rollback_plan` must not be empty |
| Parity gate | required before candidate arms run |
| Repeats | at least 5 per arm, randomized interleaving, 2,000 bootstrap resamples |

`sc experiment run` and `POST /v1/experiments/{id}/execute` only authorize; they do not run workloads. See [Experiments](/SystemCircuit/learn/experiments/).

## Hardening checklist

- Keep the default loopback bind unless the server must be reachable; then use `--auth bearer` or `--auth oidc`, never `--insecure-no-auth`.
- Terminate TLS in front of `sc serve` (ingress, service mesh, or reverse proxy). The server speaks plain HTTP.
- Turn on `--require-scopes` and give CI keys `runs:write` and dashboards `runs:read`.
- Set `--rate-limit-rps` and `--rate-limit-burst`.
- Use workload identity (IRSA, Azure workload identity, GKE workload identity) instead of static cloud keys.
- Restrict access to the run store. It holds redacted, normalized traces rather than raw payloads, but span names, timings, and allowlisted attributes still describe your system.

See [Secure the server](/SystemCircuit/guides/secure-the-server/) for a walkthrough.
