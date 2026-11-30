# SystemCircuit Security Model, Privacy Controls & Resource Limits

SystemCircuit is designed as a **read-only-by-default**, **offline-capable**, **deterministic** causal observability and migration-analysis toolkit. This document summarizes the security boundaries, privacy redaction rules, resource limits, and governance guarantees enforced across the workspace.

---

## 1. Threat Model & Trust Boundaries

| Boundary | Untrusted Input / Threat | Control Implemented |
| :--- | :--- | :--- |
| **OTLP Ingestion (`systemcircuit-ingest`)** | Malformed JSON, OOM/zip-bomb payloads, extreme span/attribute cardinality, PII/credentials in span tags | Hard `IngestLimits` enforced before and during parsing; mandatory sensitive-key blocklist + attribute allowlist via `sanitize_attributes` |
| **Graph Construction (`systemcircuit-graph`)** | Cyclic parent references, clock-skew inversions, unbounded node/edge explosion | `GraphPolicy` node/edge caps, cycle detection, checked integer nanosecond arithmetic (`checked_add_ns` / `checked_sub_ns` / `checked_duration_ns`), explicit warnings |
| **Run Store (`systemcircuit-store`)** | Path traversal (`../`, `\`, NUL bytes) in `tenant_id`/`run_id`/`trace_id`, credential leaks in URIs, silent artifact tampering | Strict ASCII allowlist `[A-Za-z0-9._-]` via `validate_safe_id` & `validate_safe_rel_path`; URI query credentials rejected; tenant-partitioned keys; SHA-256 digest verification on manifest, graph, and evidence reads (HTTP `409 INTEGRITY_FAILED` on mismatch) and on export |
| **HTTP v1 Server (`systemcircuit-server`)** | Accidental network exposure, unauthenticated access, cross-tenant data leakage, request flooding | Loopback-only binding (`127.0.0.1:8090` / `::1`) by default; fail-closed refusal of `--allow-non-loopback` + `--auth none` (unless `--insecure-no-auth`); SHA-256 hashed Bearer API keys (constant-time) and opt-in OIDC/JWT (RS256/ES256); per-tenant token-bucket rate limiting (`429` + `Retry-After`); hard tenant isolation on runs/jobs/idempotency keys |
| **HTML Explorer (`systemcircuit-cli::explorer`)** | Stored XSS or script injection via attacker-controlled span names/attributes | Strict HTML/JS escaping, zero inline executable code from graph attributes, zero external CDNs or network calls |
| **Experiment Runner (`systemcircuit-experiments`)** | Unauthorized production interventions, runaway load tests, unverified regressions | Deny-by-default `EnvironmentPolicy`, production environment denylist, expiration checks, behavioral parity gate, abort thresholds, and rollback semantics |
| **Memory & Language Safety** | Undefined behavior, buffer overflows | `#![forbid(unsafe_code)]` enforced at workspace lint level (`Cargo.toml`) across all Rust crates |

---

## 2. Localhost-Only Default Binding, Auth & Per-Tenant Rate Limiting

`systemcircuit-server` binds exclusively to `127.0.0.1:8090` by default (`ServerConfig::default()`).

- **Loopback Guard**: `validate_bind_addr` rejects any non-loopback IP address with `ContractError::PermissionDenied` unless `--allow-non-loopback` is explicitly configured.
- **Fail-Closed Non-Loopback Auth**: Starting `sc serve` with `--allow-non-loopback` and `--auth none` is **refused** unless `--insecure-no-auth` is explicitly passed (which logs a loud security warning). The Helm chart (`deploy/helm/systemcircuit/`) enforces the same rule at template-render time.
- **Bearer API-Key Auth (`--auth bearer --api-keys-file <PATH>`)**: API key files store **only lowercase SHA-256 hex digests** (never plaintext keys) and are verified in constant time to resolve `TenantContext { tenant_id, subject, scopes }`.
- **OIDC / JWT Auth (`--auth oidc`, Cargo feature `oidc`)**: Performs OIDC discovery (`.well-known/openid-configuration`) and JWKS fetching with TTL caching + refresh-on-unknown-`kid`. Accepts **RS256 and ES256 only** (rejects `none` and `HS*` symmetric algorithms), validates `iss`, `aud`, `exp`, and `nbf`, and maps configurable tenant/scope claims (`--oidc-tenant-claim`, `--oidc-scopes-claim`). The issuer and discovered `jwks_uri` must be `https://` (plain `http://` only for loopback hosts); redirects are not followed and responses are capped at 1 MiB. JWKS fetches are single-flight, and refetches triggered by an unknown `kid` happen at most once per 30 seconds, so random `kid` values cannot make the server flood the identity provider.
- **Per-Tenant Rate Limiting (`--rate-limit-rps`, `--rate-limit-burst`)**: Enforces an isolated token bucket per `tenant_id` on all protected routes, returning `429 Too Many Requests` (`RATE_LIMITED`) with a `Retry-After` header when exceeded.
- **Authentication failures** return a generic `401 missing or invalid credentials` body; details (identity-provider URLs, upstream errors) go only to the server log.
- **Reserved tenant**: `local` is the store-root tenant of unauthenticated mode; authenticated principals (API keys, OIDC) may not use it.
- **Scopes** are parsed from API keys and tokens but only enforced with `--require-scopes` (`runs:read` for GET, `runs:write` for POST, `runs:*` / `*` for both). Without it, any authenticated principal has full access to its own tenant.
- **Idempotency**: `Idempotency-Key` deduplication is atomic, keys are capped at 256 bytes, and at most 10,000 job records are kept in memory (older ones remain readable from the store). Job IDs are unique across restarts.
- **Health Endpoint**: `GET /v1/health` is explicitly unauthenticated (`security: []` in `schemas/openapi.v1.yaml`) for Kubernetes liveness/readiness probes.
- **Hard Tenant Partitioning**: Every run, manifest, graph, evidence check, import job, and `Idempotency-Key` is strictly partitioned by `tenant_id` (`none` auth maps to tenant `local`). Cross-tenant reads return `404`.
- **No Credentials in Storage URIs**: `StorageBackendConfig::from_uri` rejects credentials passed in URI query parameters; cloud backends rely on standard environment/workload-identity chains.
- See [`schemas/openapi.v1.yaml`](../schemas/openapi.v1.yaml) for the full HTTP v1 contract (`401`/`429` responses and `bearerAuth`/`oidcAuth` security schemes).

---

## 3. Attribute Allowlist & Sensitive-Key Redaction

All telemetry is sanitized before persistence or export using `systemcircuit_contracts::sanitize_attributes` and `is_sensitive_key`:

- **Blocked Sensitive Key Tokens** (case-insensitive exact or substring match; unconditionally stripped even if listed in an allowlist):
  - `authorization`
  - `cookie`
  - `password`
  - `token`
  - `secret`
  - `connection_string`
  - `user_id`
  - `body`
  - `payload`
- **Default Attribute Allowlist**: Only canonical `systemcircuit.*` metadata (`systemcircuit.operation.id`, `systemcircuit.scenario.id`, `systemcircuit.experiment.arm`, `systemcircuit.edge.kind`, `systemcircuit.clock.quality`, `systemcircuit.sampling.policy`) and safe low-cardinality OpenTelemetry semantic conventions (`service.name`, `telemetry.sdk.language`, `http.request.method`, `http.route`, `http.response.status_code`, `db.system`, `db.operation.name`, `rpc.service`, `rpc.method`, `messaging.system`, `messaging.operation`, `retry.attempt`) are retained.
- **SDK Guardrails**: Both the Rust SDK (`OperationAnnotation::try_add_tag`) and the .NET SDK (`SystemCircuitActivitySource.TrySetSafeTag`) reject blocked sensitive keys at instrumentation time.

---

## 4. Resource & Complexity Limits

### `IngestLimits` (`crates/ingest/src/policy.rs`)

| Limit | Default Value | Purpose |
| :--- | ---: | :--- |
| `max_payload_bytes` | `10 MiB` (`10,485,760`) | Prevents oversized OTLP/JSON payloads from exhausting memory |
| `max_traces` | `1,000` | Caps distinct trace count per bundle |
| `max_spans_per_trace` | `10,000` | Caps span count (including duplicates) per trace |
| `max_total_spans` | `50,000` | Caps total spans across an entire bundle |
| `max_attributes_per_span` | `64` | Caps attribute count per span, resource, or link |
| `max_attr_value_len` | `1,024` bytes | Caps individual attribute value length |
| `max_links_per_span` | `64` | Caps span links per span |

### `GraphPolicy` (`crates/graph/src/builder.rs`)

| Limit / Threshold | Default Value | Purpose |
| :--- | ---: | :--- |
| `max_nodes` | `10,000` | Caps nodes per `GraphSnapshot` |
| `max_edges` | `50,000` | Caps directed edges per `GraphSnapshot` |
| `unknown_gap_threshold_ns` | `1,000,000` ns (`1 ms`) | Flags unexplained wall-clock gaps with `UNKNOWN_TIME_GAP` |
| `clock_skew_tolerance_ns` | `0` ns | Flags any parent/child timestamp inversion with `CLOCK_SKEW_DETECTED` |

Exceeding resource limits returns an explicit `ContractError::LimitExceeded` (HTTP `413` / CLI nonzero exit).

---

## 5. Deny-by-Default Experiment Policy

`systemcircuit-experiments` (`crates/experiments/src/runner.rs`) enforces strict guardrails before any experiment executes:

- **Allowed Environments (`EnvironmentPolicy::default()`)**: `["local", "ci", "staging-isolated"]` only. Any production or unlisted environment is denied.
- **Duration Cap**: `max_allowed_duration_secs = 3600` (1 hour maximum).
- **Expiration Check**: Manifests must include a valid RFC 3339 UTC `expires_at_utc` timestamp and are rejected if expired.
- **Parity Gate**: `require_parity_gate = true` — behavioral parity must pass before candidate benchmark arms execute (`ExperimentDecision::RollbackParityFailed`).
- **Statistical Rigor**: `min_repeats = 5` independent repeats per arm, randomized interleaved scheduling, and `2,000` bootstrap resamples (`DEFAULT_BOOTSTRAP_RESAMPLES`). Negative or inconclusive results are preserved honestly (`RejectNoPracticalImprovement`).

---

## 6. SHA-256 Content Addressing & Tamper Detection

Every run stored by `LocalRunStore` (`crates/store/src/lib.rs`) records a `manifest.json` mapping each artifact's relative path to its lowercase SHA-256 hex digest computed over canonical JSON bytes (`canonical_json_bytes`).

- On every `read_json_artifact`, `verify_run`, `sc graph`, `sc export`, and HTTP v1 read, the artifact's SHA-256 digest is recomputed and compared against `manifest.json`.
- Any byte-level modification, truncation, or missing artifact is rejected immediately with a validation error.

---

## 7. Zero-AI / Zero-LLM Runtime Guarantee

SystemCircuit has **zero AI, LLM, or external inference dependencies** in its Cargo workspace, .NET SDK, CLI, or HTTP server:

- Every graph construction, critical-path calculation, operation attribution, cross-version comparison, counterfactual simulation, and statistical bootstrap interval is 100% deterministic and reproducible from versioned inputs.
- Provenance (`observed`, `inferred`, `simulated`, `experimentally_validated`) and warnings are never hidden or fabricated.
