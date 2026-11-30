# SystemCircuit — Pluggable Architecture & Cloud Deployment Guide

SystemCircuit is a **cloud-agnostic, zero-AI, deterministic causal observability engine** (`#![forbid(unsafe_code)]`). It runs identically on a single developer workstation (`127.0.0.1:8090`, local disk, offline default build) and scales out via opt-in Cargo features to multi-tenant Kubernetes clusters behind an OpenTelemetry Collector gateway (**100,000 RPS untested design target**).

> **Honest verification status (`v0.1.0-alpha.0`)**:
> - **Verified locally by automated tests**: OTLP + 7 vendor trace-export importers, local filesystem and in-memory stores, `object_store` adapter against in-memory and local-FS backends, persistent `ImportJob` records surviving server restarts, tenant-partitioned storage, `sc serve` fail-closed auth & non-loopback guards, SHA-256 hashed Bearer API-key auth (`--auth bearer`), OIDC/JWT RS256/ES256 auth (`--auth oidc`, tested against a local Axum JWKS server with key rotation), per-tenant token-bucket rate limiting (`429` + `Retry-After`), in-memory lifecycle CloudEvents, and Azure Event Grid HTTP push (tested against a local Axum mock HTTP server).
> - **Implemented behind opt-in Cargo features; verified against local emulators (`cloud_object_store_it`, `event_buses_it`, gated by `SC_IT_*`; see CLOUD-BUILD-REPORT section 0) but NOT against the real cloud services**: AWS S3 / S3-compatible (LocalStack S3), Azure Blob (Azurite), GCS (`tustvold/fake-gcs-server`), NATS JetStream, Kafka/Redpanda (`rskafka` pure-Rust), AWS SQS (LocalStack), and GCP Pub/Sub (emulator). Azure Event Hubs (Kafka protocol via `rskafka`) is exercised only over plaintext against Redpanda; its TLS + SASL/PLAIN path to real Event Hubs is untested.
> - **Deployment & scale status**: `deploy/helm/systemcircuit/` contains complete Kubernetes templates with fail-closed rendering verified by CI (`helm-lint` job; not yet run locally on `kind`). `deploy/otel-collector/multi-vendor-100k-rps.yaml` is an **untested design target** — 100,000 RPS has not been load-tested.
> - See [docs/dev/CLOUD-BUILD-REPORT.md](dev/CLOUD-BUILD-REPORT.md) for the full feature-to-test matrix, dependency license audit, and local emulator commands.

---

## 1. Pluggable Extension Points

Every external integration boundary in SystemCircuit is isolated behind a narrow, deterministic contract so teams can swap storage, event buses, authentication, and vendor log links without modifying the core graph or critical-path engine. Rows 1–4 are Rust SPI traits (`TelemetryAdapter`, `ArtifactStore`/`MetadataIndex`, `EventPublisher`/`JobQueue`, `TenantAuthProvider`); rows 5–6 are concrete components, not pluggable traits.

| # | Extension point | Purpose | Providers & Verification Status |
|---|---|---|---|
| 1 | `TelemetryAdapter` | Normalizes incoming telemetry into canonical `SpanRecord` / `GraphSnapshot` v1 with deterministic PII scrubbing and clock-quality tracking. | **Verified locally**: OTLP/HTTP Protobuf + Gzip (`/v1/traces`), OTLP/JSON, and JSON trace-export importers for Datadog, Elastic, Grafana Tempo, Chronicle, New Relic, Kusto, and Splunk. |
| 2 | `ArtifactStore` & `MetadataIndex` | Content-addressed, SHA-256 verified persistence for raw run artifacts, `GraphSnapshot`s, and run manifests partitioned by tenant and safe `run_id`. | **Verified locally**: `local` (filesystem), `in_memory`, `object_store` in-memory/local-FS. **Opt-in Cargo features, verified against emulators** (`cloud_object_store_it`): `aws_s3` / `s3_compatible` (LocalStack S3), `azure_blob` (Azurite), `gcp_gcs` (fake-gcs-server, `tustvold/` fork). Not yet run against the real AWS / Azure / GCP services. |
| 3 | `EventPublisher`, `JobQueue` & CloudEvents v1.0 | Publishes lifecycle CloudEvents v1.0, persists `ImportJob` records across restarts, and decouples ingestion via `sc worker`. | **Verified locally**: `in_memory`, persistent `ImportJob` store, `azure_event_grid` (local Axum mock HTTP server). **Opt-in Cargo features, verified against emulators** (`event_buses_it`: import, lifecycle-event skip, duplicate redelivery, no re-read after ack, separate events destination): `nats` (NATS JetStream), `kafka` (Redpanda), `aws_sqs` (LocalStack), `gcp_pubsub` (Pub/Sub emulator). `azure_event_hubs`: code path verified against Redpanda over plaintext; the TLS + SASL/PLAIN connection to real Azure Event Hubs is implemented but **not yet tested**. |
| 4 | `TenantAuthProvider` trait + concrete `TokenBucketRateLimiter` | Authenticates callers, resolves tenant isolation scopes, and enforces per-tenant RPS / burst quotas before payload decoding. | **Verified locally**: `none` (`LoopbackNoAuth`, local dev only), `bearer` (`BearerApiKeyAuth`, SHA-256 constant-time), `oidc` (`OidcJwtAuth`, RS256/ES256 JWKS discovery & rotation against local Axum JWKS server), and `TokenBucketRateLimiter`. |
| 5 | Experiment runner (concrete functions `authorize_manifest` / `run_interleaved_experiment` + `EnvironmentPolicy` in `crates/experiments`; not a trait) | Policy-gated controlled experiment planner and executor with explicit blast-radius budgets, expiry timestamps, and deterministic rollback triggers. | **Verified locally**: Local dry-run / canary manifest runner (`crates/experiments`). |
| 6 | External log deep-links (UI feature in `ui/src/logLinks.ts`; not a Rust trait) | Correlates any SystemCircuit trace or critical-path span directly to raw logs in the team's existing observability/SIEM platform without duplicating log storage. | **Verified locally**: `datadog`, `elastic` (Kibana), `grafana`, `chronicle`, `newrelic`, `kusto` (ADX), `splunk` (`ui/src/logLinks.ts`). |

### Security Invariants Across All Extension Points
- **Path-traversal & ID hygiene**: All `tenant_id`, `run_id`, and `trace_id` values are validated against strict allowlists (`^[A-Za-z0-9._-]+$`) before touching storage paths or object keys.
- **Loopback-first & fail-closed defaults**: `sc serve` binds `127.0.0.1:8090` by default. Passing `--allow-non-loopback` with `--auth none` **refuses to start** unless `--insecure-no-auth` is explicitly passed (which emits a loud warning).
- **No credentials in URIs**: `StorageBackendConfig::from_uri` rejects credentials in URI query strings; cloud clients use standard environment/instance-identity chains (EKS IRSA, Azure Workload Identity, GKE Workload Identity, or env vars).
- **Safe external deep-links**: the UI's log-link builder (`buildExternalLogUrl` / `sanitizeBaseUrl`) strictly enforces `https:` or `http:` base URLs (rejecting `javascript:`, `data:`, `file:`, and embedded credentials) and encodes all trace/span IDs with `encodeURIComponent`, opening links with `target="_blank" rel="noopener noreferrer"`.
- **Epistemic transparency**: Sampling policy, graph completeness (`complete` vs. `partial`), clock quality, ties, and unexplained gaps are always preserved end-to-end and never hidden in CLI, API, or UI outputs.

---

## 2. Opt-In Cargo Features

The default build (`cargo build -p systemcircuit-cli`) stays **100% offline** with **zero** cloud SDK, HTTP client (`reqwest`), TLS, or native C dependencies. Enable cloud providers selectively at build time:

| Cargo Feature | Crate(s) | Underlying Pure-Rust Client(s) | Purpose |
|---|---|---|---|
| `cloud-aws` | `store`, `server`, `cli` | `object_store` (`aws`) | AWS S3 and S3-compatible (MinIO, Ceph RGW, Cloudflare R2) |
| `cloud-azure` | `store`, `server`, `cli` | `object_store` (`azure`) | Azure Blob Storage (`azblob://`) |
| `cloud-gcp` | `store`, `server`, `cli` | `object_store` (`gcp`) | Google Cloud Storage (`gcs://`) |
| `cloud-storage` | `store`, `server`, `cli` | Umbrella: `cloud-aws`, `cloud-azure`, `cloud-gcp` | All cloud object storage backends |
| `nats` | `server`, `cli` | `async-nats` (`ring`), `futures-util` | NATS / JetStream publisher & `sc worker` consumer |
| `kafka` | `server`, `cli` | `rskafka` (`transport-tls`, pure-Rust) | Apache Kafka / Redpanda publisher & `sc worker` consumer |
| `eventhubs` | `server`, `cli` | Reuses `kafka` (`rskafka`) | Azure Event Hubs Kafka-compatible endpoint |
| `eventgrid` | `server`, `cli` | `reqwest` 0.13 (`rustls`) | Azure Event Grid CloudEvents v1.0 HTTPS push publisher |
| `sqs` | `server`, `cli` | `aws-config`, `aws-sdk-sqs` | AWS SQS publisher & `sc worker` consumer |
| `pubsub` | `server`, `cli` | `reqwest` 0.13 (`rustls`), `base64` | GCP Pub/Sub REST publisher & `sc worker` consumer |
| `event-buses` | `server`, `cli` | Umbrella: `nats`, `kafka`, `eventhubs`, `eventgrid`, `sqs`, `pubsub` | All cloud event bus backends |
| `oidc` | `server`, `cli` | `jsonwebtoken`, `reqwest` 0.13 (`rustls`) | OIDC Discovery + JWKS RS256/ES256 JWT authentication |

Attempting to use a backend URI whose Cargo feature was not compiled in fails cleanly with an explicit `Unsupported` error naming the exact feature to enable.

---

## 3. CLI Flags Reference (`sc serve` & `sc worker`)

### `sc serve`
| Flag | Default | Description |
|---|---|---|
| `--bind <ADDR>` | `127.0.0.1:8090` | Listener socket address (loopback-only by default). |
| `--allow-non-loopback` | `false` | Required opt-in to bind outside loopback (`127.0.0.1` / `::1`). |
| `--store <URI-or-PATH>` | `.systemcircuit/runs` | Local directory path or storage URI (`file://`, `s3://`, `azblob://`, `gcs://`). |
| `--events <URI>` | `memory://` | Event broker URI for lifecycle CloudEvents (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `eventgrid://`, `sqs://`, `pubsub://`). |
| `--auth <MODE>` | `none` | Authentication provider: `none`, `bearer`, or `oidc`. |
| `--api-keys-file <PATH>` | *(none)* | JSON file mapping SHA-256 API key hashes to `{ tenant_id, subject, scopes }` (required when `--auth bearer`). |
| `--oidc-issuer <URL>` | *(none)* | OIDC issuer base URL for `.well-known/openid-configuration` discovery (required when `--auth oidc`). |
| `--oidc-audience <AUD>` | *(none)* | Expected JWT `aud` claim (required when `--auth oidc`). |
| `--oidc-tenant-claim <NAME>` | `tenant_id` | JWT claim carrying the SystemCircuit tenant identifier. |
| `--oidc-scopes-claim <NAME>` | `scope` | JWT claim carrying authorization scopes (space-delimited string or JSON array). |
| `--rate-limit-rps <U64>` | *(unlimited)* | Per-tenant steady-state token-bucket rate limit in requests/second. |
| `--rate-limit-burst <U64>` | `= rps` | Per-tenant token-bucket burst capacity (defaults to `--rate-limit-rps` if omitted). |
| `--require-scopes` | `false` | Enforce `runs:read` (GET) / `runs:write` (POST) scopes; `runs:*` or `*` grant both. Off by default: any authenticated principal has full access to its own tenant. |
| `--insecure-no-auth` | `false` | Explicit override permitting `--allow-non-loopback` with `--auth none` (logs a loud security warning). |

### `sc worker` (Pull-Based Ingest Consumer)
Consumes telemetry payloads or CloudEvents from a pull-based broker (`memory://`, `nats://`, `kafka://`, `eventhubs://`, `sqs://`, `pubsub://`) and imports them through the bounded `ingest` pipeline with the same `IngestLimits` and sensitive-key redaction as `sc serve`.

**Delivery semantics**

- **Separate destinations**: the worker reads `--from` and publishes `run.imported` / `import.failed` to `--events`. It refuses to start if both point at the same topic, queue, or subject.
- **No feedback loop**: SystemCircuit lifecycle CloudEvents (`io.systemcircuit.run.imported`, `.comparison.completed`, `.simulation.completed`, `.import.failed`) found on `--from` are acknowledged and skipped, never ingested. `POST /v1/events/cloudevents` rejects them with `400 LIFECYCLE_EVENT_NOT_INGESTIBLE`. Send telemetry as `io.systemcircuit.trace.ingest` (or any non-SystemCircuit type), or as a raw payload.
- **Tenant**: every message is imported into `--tenant`. A message whose `systemcircuittenantid` names a different tenant is rejected.
- **Acknowledgement**: a message is acknowledged only after its run is stored, or when it is permanently invalid (an `import.failed` event is published). Storage failures are left unacknowledged for redelivery (SQS: visibility timeout; Pub/Sub: nack; JetStream: nak with delay; Kafka: the partition retries with 1s..60s backoff). Configure a DLQ / dead-letter topic / redrive policy to cap retries.
- **Duplicates**: without an explicit `systemcircuitrunid`, the run ID is derived from the payload's SHA-256, so redeliveries are detected and acknowledged as duplicates.
- **NATS** uses JetStream (server must run with `-js`): streams are created per subject and the worker uses a durable pull consumer `systemcircuit-worker-<subject>`.
- **Kafka / Event Hubs** read every partition. Offsets are stored by SystemCircuit in the run store (`.worker-state/` locally, `worker-state/` in object stores) keyed by `group_id` / `consumer_group`, not committed to the broker. **Run one worker replica per group.** The topic must already exist.

> **Azure Event Grid is push-only**: `sc worker --from eventgrid://...` rejects push-only Event Grid URIs with a clear message instructing operators to target `POST /v1/events/cloudevents` on `sc serve` instead.

| Flag | Default | Description |
|---|---|---|
| `--from <URI>` | *(required)* | Source pull-based event broker URI. |
| `--store <URI-or-PATH>` | `.systemcircuit/runs` | Destination run store path or cloud storage URI. |
| `--tenant <ID>` | `local` | Target tenant identifier (`^[A-Za-z0-9._-]+$`). |
| `--format <FMT>` | `auto` | Telemetry adapter format (`auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`). |
| `--events <URI>` | `memory://` | Where lifecycle CloudEvents are published. Must differ from `--from`. |
| `--max-messages <N>` | *(unbounded)* | Optional maximum message count to consume before exiting cleanly. |

---

## 4. Environment Variables Reference

| Variable | Used By | Purpose |
|---|---|---|
| `SYSTEMCIRCUIT_EVENTGRID_KEY` | `eventgrid` | Azure Event Grid topic SAS key sent as `aeg-sas-key` header. |
| `SYSTEMCIRCUIT_EVENTGRID_TOKEN` | `eventgrid` | Entra ID bearer token for Event Grid (alternative to `SYSTEMCIRCUIT_EVENTGRID_KEY`). Not refreshed: it stops working when it expires (~1 hour); prefer the access key. |
| `PUBSUB_EMULATOR_HOST` | `pubsub` | Base host:port for GCP Pub/Sub emulator (e.g. `127.0.0.1:8085`, uses HTTP without OAuth). |
| `GOOGLE_OAUTH_ACCESS_TOKEN` | `pubsub` | Static OAuth2 access token (expires after ~1 hour; not refreshed). When unset (and no emulator), tokens come from the GCE/GKE metadata server (Workload Identity) and are refreshed automatically. |
| `GCE_METADATA_HOST` | `pubsub` | Metadata server host override (default `metadata.google.internal`). |
| `AWS_ENDPOINT_URL` | `sqs` | Custom AWS endpoint URL (e.g. `http://127.0.0.1:4566` for LocalStack). |
| `SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING` | `eventhubs` | **Required** for real Azure Event Hubs: SASL/PLAIN password (username `$ConnectionString`) over TLS to `<namespace>.servicebus.windows.net:9093`. |
| `SYSTEMCIRCUIT_EVENTHUBS_BROKER` | `eventhubs` | Broker override for the Event Hubs emulator (plaintext unless `SYSTEMCIRCUIT_EVENTHUBS_TLS=1`). |
| `SYSTEMCIRCUIT_KAFKA_TLS`, `SYSTEMCIRCUIT_KAFKA_SASL_USERNAME`, `SYSTEMCIRCUIT_KAFKA_SASL_PASSWORD` | `kafka` | TLS (OS root store) and SASL/PLAIN for `kafka://` brokers. |
| `SYSTEMCIRCUIT_NATS_TOKEN`, or `SYSTEMCIRCUIT_NATS_USER` + `SYSTEMCIRCUIT_NATS_PASSWORD`, `SYSTEMCIRCUIT_NATS_TLS` | `nats` | NATS credentials and required TLS. |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION` | `cloud-aws`, `sqs` | Standard AWS credential chain (prefer EKS IRSA in Kubernetes). |
| `AZURE_STORAGE_ACCOUNT_NAME`, `AZURE_STORAGE_ACCOUNT_KEY` | `cloud-azure` | Standard Azure Blob credentials (prefer Azure Workload Identity). |
| `GOOGLE_SERVICE_ACCOUNT` (and the other `object_store` GCS env vars) | `cloud-gcp` | Standard GCS credentials (prefer GKE Workload Identity). `STORAGE_EMULATOR_HOST` is read only by the integration tests, not by `sc serve`. |
| `SC_IT_MINIO`, `SC_IT_AZURITE`, `SC_IT_GCS`, `SC_IT_NATS`, `SC_IT_KAFKA`, `SC_IT_SQS`, `SC_IT_PUBSUB`, `SC_IT_EVENTHUBS` | Integration tests | Set to `1` to enable live emulator tests in `cloud_object_store_it` and `event_buses_it` (all default to off). |

---

## 5. Lifecycle CloudEvents v1.0 Naming

When `sc serve --events <URI>` is configured, the server publishes CNCF CloudEvents v1.0 envelopes with:
- **`specversion`**: `"1.0"`
- **`source`**: `"urn:systemcircuit:server"`
- **Extension attributes**: `systemcircuittenantid`, `systemcircuitrunid` (when applicable)
- **Lifecycle `type` values**:
  - `io.systemcircuit.run.imported` — emitted after a run is imported and persisted (via `/v1/traces`, `/v1/imports`, or `/v1/events/cloudevents`).
  - `io.systemcircuit.comparison.completed` — emitted after `POST /v1/comparisons` succeeds.
  - `io.systemcircuit.simulation.completed` — emitted after `POST /v1/simulations` succeeds.
  - `io.systemcircuit.import.failed` — emitted when an asynchronous import job fails validation or ingestion.

---

## 6. Plugging In Cloud Storage, Event Buses & Auth via Helm

All cloud backends are configured declaratively in [`deploy/helm/systemcircuit/values.yaml`](../deploy/helm/systemcircuit/values.yaml) and rendered by [`deploy/helm/systemcircuit/templates/`](../deploy/helm/systemcircuit/templates/):

- **Object Storage (`storage.provider`)**: `local` (renders PVC), `aws_s3` (bucket/region/prefix, prefer EKS IRSA via `serviceAccount.annotations`), `s3_compatible` (MinIO/Ceph/R2 with `endpoint`), `azure_blob` (storageAccount/container/prefix, prefer Azure Workload Identity), or `gcp_gcs` (bucket/prefix, prefer GKE Workload Identity).
- **Event Bus (`eventBus.provider`)**: `in_memory`, `nats`, `kafka`, `azure_event_hubs`, `azure_event_grid` (push-only), `aws_sqs`, or `gcp_pubsub`. Setting `worker.enabled=true` with any pull-based broker renders a dedicated `sc worker` Deployment.
- **Multi-Tenant Authentication (`auth.provider`)**: `bearer` (mounts `existingSecret` at `/etc/systemcircuit/api-keys/keys.json`), `oidc` (`issuerUrl`, `audience`, `tenantClaim`, `scopesClaim`), or `none` (**strictly forbidden** when `server.allowNonLoopback=true` — Helm template rendering fails closed).
- **Hardened Pod Defaults**: Non-root UID/GID `10001`, `readOnlyRootFilesystem: true`, `capabilities.drop: [ALL]`, `seccompProfile: RuntimeDefault`, `/v1/health` probes, HPA, and PDB.

---

## 7. 100,000 RPS Reference Architecture (Untested Design Target)

> **Honesty notice**: The 100,000 RPS throughput figure below is an **untested design target** for the reference OpenTelemetry Collector gateway configuration (`deploy/otel-collector/multi-vendor-100k-rps.yaml`). It has **not** been load-tested.

```text
Application Fleet (100,000 RPS target, OTLP gRPC/HTTP)
        │
        ▼
[Tier 1] Trace-ID Load-Balancing OTel Collectors
        │  (consistent hash on trace_id so all spans of a trace
        │   reach the same Tier 2 tail-sampling replica)
        ▼
[Tier 2] OTel Collector Gateway (`deploy/otel-collector/multi-vendor-100k-rps.yaml`)
        ├─ 1. memory_limiter          (80% hard cap, 25% spike guard)
        ├─ 2. attributes/pii_scrub    (delete auth/cookies/SQL/PII before export)
        ├─ 3. tail_sampling           (100% errors, 100% >250ms, 100% canary/exp, 1% baseline)
        └─ 4. batch                   (4,096–8,192 spans / 500ms micro-batches)
        │
        ├──▶ SystemCircuit (`otlphttp/systemcircuit`, protobuf + gzip -> /v1/traces)
        │       └─ Authenticated + rate-limited HPA (3..40 replicas) -> Object Storage + Event Bus
        └──▶ Optional Fan-Out: Datadog / Elastic / Grafana Tempo / Chronicle / New Relic / Kusto / Splunk
```

---

## 8. Quickstart Commands

```bash
# Build the cloud-enabled container image (default CARGO_FEATURES="cloud-storage,oidc,event-buses";
# event-buses includes kafka/eventhubs via pure-Rust rskafka, plus nats, eventgrid, sqs, pubsub)
docker build -t systemcircuit:cloud .

# Build a minimal offline container image (zero cloud/network/TLS crates)
docker build --build-arg CARGO_FEATURES="" -t systemcircuit:offline .

# Run locally, published on host loopback only. The image's default CMD binds 127.0.0.1 *inside*
# the container, which is unreachable through -p, so override it: bind 0.0.0.0 inside the container
# (non-loopback binds require real auth) and mount a keys file of SHA-256 API-key digests, e.g.
# {"keys":[{"sha256":"<64-hex>","tenant_id":"acme","subject":"local","scopes":["runs:*"]}]}
docker run --rm -p 127.0.0.1:8090:8090 \
  -v "$PWD/keys.json:/etc/systemcircuit/api-keys/keys.json:ro" \
  systemcircuit:cloud \
  serve --bind 0.0.0.0:8090 --allow-non-loopback --auth bearer \
    --api-keys-file /etc/systemcircuit/api-keys/keys.json --store /data/runs

# Lint & render the Helm chart (example: AWS S3 + NATS + OIDC)
helm lint deploy/helm/systemcircuit
helm template sc deploy/helm/systemcircuit \
  --set storage.provider=aws_s3 \
  --set storage.aws_s3.bucket=my-runs-bucket \
  --set eventBus.provider=nats \
  --set worker.enabled=true \
  --set auth.provider=oidc \
  --set auth.oidc.issuerUrl=https://issuer.example.com \
  --set auth.oidc.audience=systemcircuit-api

# Deploy the reference OTel Collector gateway config alongside SystemCircuit (untested design target)
otelcol-contrib --config deploy/otel-collector/multi-vendor-100k-rps.yaml
```
