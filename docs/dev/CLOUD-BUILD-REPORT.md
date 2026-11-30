# SystemCircuit Cloud Backends Build Report

- **Branch**: `feat/cloud-backends` (off `main`)
- **Workspace Version**: `v0.1.0-alpha.0` (MSRV 1.89, Edition 2021)
- **Invariant Checks**: `#![forbid(unsafe_code)]` preserved across all crates; **0** AI/LLM/ML crates; **0** new network/cloud/TLS crates in the default offline `sc` build; **0** modifications to `fixtures/`.

---


> **Review update.** A code review after the original build found defects that are now fixed on this branch.
> Sections 1–5 below are the original report, kept for history; where they conflict with this section, this
> section is correct.

## 0. Review Fixes & Verified Status

### Defects found in review, now fixed

| Area | Defect | Fix | Proving test |
|---|---|---|---|
| Worker | Consumed its own lifecycle events from the same topic, looping forever | Separate `--events` destination (refused if equal to `--from`); lifecycle CloudEvent types are skipped; `POST /v1/events/cloudevents` rejects them | `worker_refuses_events_destination_equal_to_ingest_source`, `http_cloudevents_endpoint_rejects_lifecycle_events`, `lifecycle_events_are_skipped_not_ingested`, emulator scenarios |
| Worker | Tenant taken from the message (`systemcircuittenantid`) | Messages naming another tenant are rejected | `message_cannot_choose_another_tenant` |
| Worker | SQS / Pub/Sub acknowledged messages even when the import failed | Ack only after the run is stored or the payload is permanently invalid; storage errors are left for redelivery; partial runs are cleaned up | `worker_ingest_classifies_imported_duplicate_and_permanent`, emulator scenarios |
| Kafka / Event Hubs | Offset always 0, partition 0 only | Reads every partition; offsets persisted in the run store per group; out-of-range offsets reset to earliest; per-partition retry backoff | `it_kafka_worker_scenario` (no re-read after restart) |
| NATS | Core NATS (no durability) labelled JetStream | JetStream streams + durable pull consumer with explicit ack / nak | `it_nats_jetstream_worker_scenario` |
| Event Hubs | No TLS or SASL, so real Azure was unreachable | TLS (OS roots, rustls 0.21 for rskafka) + SASL/PLAIN `$ConnectionString`; generic `kafka://` gets optional TLS/SASL | Code path via Redpanda only; **real Azure untested** |
| Pub/Sub | Only a static token that expires after ~1 hour | Metadata-server tokens (GCE / GKE Workload Identity) with refresh; static token still supported | Emulator scenario (no auth); **metadata path untested** |
| Server | Broker publishing blocked HTTP responses with no timeout | Bounded non-blocking `QueuedEventPublisher` for the server; every broker operation capped at 15s; HTTP clients have timeouts and no redirects; broker clients are reused | Unit / compile; emulator scenarios |
| OIDC | Random `kid` values forced unbounded JWKS fetches (DoS); `http://` issuers accepted | Single-flight fetch, unknown-`kid` refetch at most once per 30s; https required (http only for loopback); 1 MiB response cap; no redirects | `oidc_jwt_auth_covers_all_validation_and_rotation_cases` (random-kid burst, forged signature, future `nbf`, missing `exp`), `oidc_issuer_must_be_https_except_for_loopback` |
| Server | Idempotency race; unbounded job / key maps; job IDs reused after restart; 401 bodies leaked internals; `local` tenant aliasable; scopes never enforced | Atomic insert-or-get; 10,000-job cap, 256-byte keys; time-seeded job IDs; generic 401; `local` reserved; opt-in `--require-scopes` | `concurrent_requests_with_same_idempotency_key_create_one_job`, `reserved_local_tenant_and_generic_unauthorized_body`, `require_scopes_enforces_read_and_write` |
| Store | Every cloud read error reported as "not found"; delete order could orphan artifacts | `object_store::Error::NotFound` distinguished (`try_get_object`, `manifest_exists`); artifacts deleted before the manifest | Emulator round trips |
| Kafka | Did not compile with `--features kafka` alone (`chrono::Utc::now` needs `clock`) | Timestamp built from `SystemTime` | `cargo check` per feature |
| Helm | Default install couldn't run (RWO volume + 3 replicas, nonexistent image, missing Secret); worker fed by its own events | Separate ingest values, guards (local storage + scaling / worker, auth none, http OIDC issuer, Kafka worker replicas > 1), GHCR image + publish job, bearer Secret from `existingSecret` or `keysJson` | `helm lint` / `helm template` matrix |
| CI | Emulator jobs could never pass (MinIO and Pub/Sub couldn't start, no provisioning, upstream fake-gcs incompatible, NATS without JetStream); only ran on `main` | `docker run` + health waits + provisioning; LocalStack S3 for S3; `tustvold/fake-gcs-server`; `nats -js`; runs on `feat/**` and manual dispatch | Emulator steps reproduced locally |
| Supply chain | `deny.toml` invalid (`version = 2` at top level) | Moved into `[advisories]` / `[licenses]`; `CDLA-Permissive-2.0` allowed (webpki-roots) | `cargo deny check` (0.22.2) passes |

### Verified against local emulators (this machine)

- **Storage** (`cloud_object_store_it`): S3 via LocalStack S3, Azure Blob via Azurite, GCS via `tustvold/fake-gcs-server`. All pass. MinIO images can no longer be pulled, so S3 now runs against LocalStack.
- **Event buses** (`event_buses_it`): NATS JetStream, Kafka (Redpanda), SQS (LocalStack) and the Pub/Sub emulator pass the full scenario: import, lifecycle-event skip, duplicate redelivery, no re-read of acknowledged messages, and delivery to the separate events destination. The Event Hubs code path passes against Redpanda over plaintext.

### Corrections to the original report

- **Licenses (Section 2):** not every license was already allowed. `webpki-roots` is `CDLA-Permissive-2.0`, which is now explicitly allowed in `deny.toml`. The original `deny.toml` failed to parse, so the gate never actually ran.
- **Native code:** `aws-lc-sys` (C code; needs a C compiler — the Docker builder installs cmake and clang) is pulled by `sqs` (AWS SDK) and by `reqwest` 0.13's `rustls` provider (`eventgrid`, `pubsub`, `oidc`, cloud storage).
- **Advisories (found by the first GitHub CI run):** with all features enabled, `rskafka` 0.5 (rustls 0.21 / rustls-webpki 0.101), `async-nats` 0.38 (rustls-webpki 0.102) and `object_store` 0.11 (quick-xml 0.37) pulled crates with published vulnerabilities. Upgraded to `rskafka` 0.6, `async-nats` 0.53, `object_store` 0.14 and `reqwest` 0.13; `cargo deny --all-features` now passes. `deny.toml` scopes the `reqwest` ban to `systemcircuit-server` / `object_store` (CI separately asserts the default build has no network crates) and reports unmaintained crates only for direct dependencies (`chrono`, `humantime` arrive transitively). All emulator tests were re-run and pass on the upgraded crates.
- **MSRV:** the locked `aws-sdk-sqs` / `aws-smithy-*` crates need rustc 1.94+. `rust-version = "1.89"` holds for the default build only.
- **"tested-against-emulator" in Section 1** often meant in-process tests (an Axum router or in-memory `object_store`). The emulator results above replace those labels.
- **CI:** the integration and Helm jobs had never run; `ci.yml` triggered only on `main`.

### Still not verified

- Real AWS, Azure and GCP services (only emulators).
- Azure Event Hubs TLS + SASL against a real namespace.
- Pub/Sub metadata-server tokens (GKE Workload Identity) and Event Grid Entra ID tokens.
- A Helm install on a real cluster (`kind` or otherwise).
- The 100k RPS gateway config (untested design target).

---

## 1. Feature Status Matrix

Status legend per `CLOUD-BUILD-PROMPT.md`:
- **tested-against-emulator**: Exercised by automated tests against a real local server or emulator (e.g., local Axum JWKS server, local Axum mock HTTP server, local filesystem / in-memory `object_store`).
- **unit-tested-only**: Implemented behind opt-in Cargo features and verified by unit/mock tests locally. (Rows marked *emulator-verified* below were later run against local container emulators; see Section 0.)
- **implemented**: Authored and verified by static/CI gates (e.g., Helm templates wired into CI `helm-lint`, workflows, OpenAPI/docs).
- **not done**: Deferred with rationale (see Section 4).

| Phase | Feature | Status | Proving Test(s) / Verification |
|---|---|---|---|
| **1** | Axum auth & rate-limit middleware (`401`, `429` + `Retry-After`, `/v1/health` open) | **tested-against-emulator** (in-process Axum router) | `auth_and_tenancy::bearer_auth_enforces_401_and_keeps_health_open`, `auth_and_tenancy::rate_limiter_returns_429_with_retry_after_and_isolates_tenants` |
| **1** | SHA-256 hashed API-key file + constant-time comparison | **tested-against-emulator** (in-process Axum router) | `auth_and_tenancy::constant_time_eq_and_hashed_api_key_file_validation` |
| **1** | Fail-closed `--allow-non-loopback` + `--auth none` (requires `--insecure-no-auth`) | **tested-against-emulator** (CLI + server config) | `auth_and_tenancy::validate_server_config_enforces_fail_closed_auth_and_bind_policies`, `cli_e2e::serve_fail_closed_auth_and_rate_limit_flags` |
| **1** | Hard tenant-partitioned runs, manifests, graphs, evidence, jobs & idempotency keys | **tested-against-emulator** (in-process Axum router) | `auth_and_tenancy::cross_tenant_isolation_blocks_reads_manifests_graphs_and_evidence`, `auth_and_tenancy::cross_tenant_isolation_blocks_jobs_and_scopes_idempotency_keys` |
| **2** | `object_store` adapter (`ArtifactStore` + `MetadataIndex`, SHA-256 verify, Tokio-safe) | **tested-against-emulator** (`InMemory` & `LocalFileSystem` `object_store`) | `cloud_object_store::object_store_in_memory_without_prefix`, `cloud_object_store::object_store_in_memory_with_prefix`, `cloud_object_store::object_store_local_filesystem_with_prefix`, `cloud_object_store::object_store_callable_from_inside_tokio_runtime_without_panicking` |
| **2** | URI validation, no credentials in URI query strings, missing-feature errors | **unit-tested-only** | `cloud_spi::storage_backend_config_from_uri_parses_supported_schemes`, `cloud_spi::storage_backend_config_from_uri_rejects_credential_query_params`, `cloud_spi::open_cloud_store_reports_missing_feature_when_disabled`, `cli_e2e::serve_cloud_store_uri_validation_and_feature_gate` |
| **2** | AWS S3 / S3-compatible (R2/Ceph/MinIO-compatible endpoints) (`cloud-aws`) | **emulator-verified** against LocalStack S3 (the `SC_IT_MINIO*` env vars point at LocalStack; MinIO images could no longer be pulled) | `cloud_object_store_it::it_minio_round_trip` (env-gated) |
| **2** | Azure Blob Storage (`cloud-azure`) | **emulator-verified** against Azurite (`SC_IT_AZURITE=1`) | `cloud_object_store_it::it_azurite_round_trip` (env-gated) |
| **2** | Google Cloud Storage (`cloud-gcp`) | **emulator-verified** against `tustvold/fake-gcs-server` (`SC_IT_GCS=1`) | `cloud_object_store_it::it_gcs_round_trip` (env-gated) |
| **2** | `sc serve --store <URI-or-PATH>` | **unit-tested-only** | `cli_e2e::serve_cloud_store_uri_validation_and_feature_gate` |
| **2** | `--store <URI>` on `sc import` / `sc graph` / `sc compare` | **not done** (deferred follow-up) | See Section 4 |
| **3** | `EventPublisher` SPI + all 4 lifecycle CloudEvents (`urn:systemcircuit:server`) | **tested-against-emulator** (in-memory publisher + Axum router) | `event_buses::in_memory_publisher_emits_all_four_lifecycle_cloudevents`, `event_buses::disabled_broker_features_return_clear_unsupported_errors` |
| **3** | Persistent `ImportJob` records surviving server restarts | **tested-against-emulator** (filesystem-backed restart test) | `event_buses::persisted_import_job_survives_server_restart` |
| **3** | Azure Event Grid HTTPS CloudEvents push (`eventgrid`) | **tested-against-emulator** (local Axum mock HTTP server) | `event_buses::eventgrid_publisher_posts_cloudevent_with_sas_key_to_mock_http_server` |
| **3** | `sc worker --from` push-only Event Grid guard & `memory://` handling | **unit-tested-only** | `event_buses::worker_memory_and_eventgrid_push_only_behavior`, `cli_e2e::worker_eventgrid_push_only_and_serve_events_validation` |
| **3** | NATS publisher & `sc worker` consumer (`nats`) | **emulator-verified** against NATS JetStream (`SC_IT_NATS=1`) | `event_buses_it::it_nats_jetstream_worker_scenario` (env-gated) |
| **3** | Kafka / Redpanda publisher & `sc worker` consumer (`kafka`, pure-Rust `rskafka`) | **emulator-verified** against Redpanda (`SC_IT_KAFKA=1`) | `event_buses_it::it_kafka_worker_scenario` (env-gated) |
| **3** | Azure Event Hubs Kafka-protocol publisher & consumer (`eventhubs`) | **partially emulator-verified**: code path passes against Redpanda over plaintext; TLS + SASL/PLAIN to real Event Hubs untested | `event_buses_it::it_eventhubs_worker_scenario` (env-gated) |
| **3** | AWS SQS publisher & `sc worker` consumer (`sqs`) | **emulator-verified** against LocalStack (`SC_IT_SQS=1`) | `event_buses_it::it_sqs_worker_scenario` (env-gated) |
| **3** | GCP Pub/Sub REST publisher & `sc worker` consumer (`pubsub`) | **emulator-verified** against the Pub/Sub emulator (`SC_IT_PUBSUB=1`) | `event_buses_it::it_pubsub_worker_scenario` (env-gated) |
| **4** | OIDC / JWT (`oidc`): discovery, JWKS TTL cache, refresh-on-unknown-`kid`, RS256/ES256 only, `iss`/`aud`/`exp`/`nbf`, tenant/scope claims | **tested-against-emulator** (local Axum OIDC discovery + JWKS server with live key rotation) | `oidc_auth::oidc_jwt_auth_covers_all_validation_and_rotation_cases` |
| **5** | Helm chart `deploy/helm/systemcircuit/templates/` + fail-closed `allowNonLoopback` + worker Deployment | **implemented** (CI `helm-lint` matrix + negative assertion) | `.github/workflows/ci.yml` (`helm-lint` job; `helm` not installed locally) |
| **5** | `Dockerfile` `ARG CARGO_FEATURES="cloud-storage,oidc,event-buses"` (`event-buses` includes `kafka`/`eventhubs` via pure-Rust `rskafka`, plus `nats`, `eventgrid`, `sqs`, `pubsub`), non-root, loopback default `CMD` | **implemented** | `Dockerfile` |
| **6** | CI (`rust-all-features`, `cloud-integration`, `helm-lint`) & Release (`sc-linux-x86_64-cloud`) | **implemented** | `.github/workflows/ci.yml`, `.github/workflows/release.yml` |
| **6** | OpenAPI v1 (`securitySchemes`, `401`/`429`, `/v1/health` `security: []`) & Docs honesty pass | **implemented** | `schemas/openapi.v1.yaml`, `README.md`, `docs/*.md`, `STATUS.md` |

---

## 2. New Cargo Dependencies & License Audit

All licenses below were verified directly via `cargo metadata --all-features --format-version 1`. *(Corrected in Section 0: `webpki-roots` is `CDLA-Permissive-2.0`, and `aws-lc-sys` (C) is pulled by `sqs` and reqwest's TLS provider.)* No OpenSSL or copyleft crates were added.

| Crate | Resolved Version | Verified SPDX License | Scope / Cargo Feature(s) | Crate(s) |
|---|---|---|---|---|
| `object_store` | `0.11.2` | `MIT/Apache-2.0` | Optional: `cloud-object-store`, `cloud-aws`, `cloud-azure`, `cloud-gcp`, `cloud-storage` | `systemcircuit-store` |
| `futures-util` | `0.3.34` | `MIT OR Apache-2.0` | Optional: `cloud-object-store`, `nats` | `systemcircuit-store`, `systemcircuit-server` |
| `async-nats` | `0.38.0` | `Apache-2.0` | Optional: `nats`, `event-buses` | `systemcircuit-server` |
| `rskafka` | `0.5.0` | `MIT OR Apache-2.0` | Optional: `kafka`, `eventhubs`, `event-buses` | `systemcircuit-server` |
| `reqwest` | `0.12.28` | `MIT OR Apache-2.0` | Optional: `eventgrid`, `pubsub`, `oidc`, `event-buses` | `systemcircuit-server` |
| `aws-config` | `1.13.4` | `Apache-2.0` | Optional: `sqs`, `event-buses` | `systemcircuit-server` |
| `aws-sdk-sqs` | `1.123.0` | `Apache-2.0` | Optional: `sqs`, `event-buses` | `systemcircuit-server` |
| `base64` | `0.22.1` | `MIT OR Apache-2.0` | Optional: `pubsub`, `event-buses` (also dev-dep for OIDC tests) | `systemcircuit-server` |
| `jsonwebtoken` | `9.3.1` | `MIT` | Optional: `oidc` | `systemcircuit-server` |
| `ring` | `0.17.14` | `Apache-2.0 AND ISC` | `[dev-dependencies]` only (test keypair generation in `oidc_auth.rs`) | `systemcircuit-server` |

### Proof: Zero Default Build Dependency Growth

Running `cargo tree -e normal -p systemcircuit-cli --depth 2` with default features (`default = []` on `store`, `server`, `cli`) produces **zero** cloud SDKs, **zero** `reqwest`, **zero** TLS stacks, and **zero** native C libraries:

```text
systemcircuit-cli v0.1.0-alpha.0
├── clap v4.6.10
├── serde v1.0.229
├── serde_json v1.0.154
├── systemcircuit-analysis v0.1.0-alpha.0
├── systemcircuit-contracts v0.1.0-alpha.0
├── systemcircuit-experiments v0.1.0-alpha.0
├── systemcircuit-graph v0.1.0-alpha.0
├── systemcircuit-ingest v0.1.0-alpha.0
├── systemcircuit-server v0.1.0-alpha.0
│   ├── axum v0.8.9
│   ├── serde v1.0.229 (*)
│   ├── serde_json v1.0.154 (*)
│   └── tokio v1.54.1
├── systemcircuit-simulation v0.1.0-alpha.0
├── systemcircuit-store v0.1.0-alpha.0
└── tokio v1.54.1 (*)
```

---

## 3. SPI Trait Breaking Changes

**None.** All changes across Phases 1–5 are **100% additive**:
- `ArtifactStore`, `MetadataIndex`, `TenantAuthProvider`, and `JobQueue` preserved their exact synchronous signatures.
- `EventPublisher` was added as a new synchronous trait in `crates/server/src/spi.rs`.
- **Sync/async justification (Option b from `CLOUD-BUILD-PROMPT.md`)**: Keeping the storage, auth, job, and publisher SPIs synchronous preserves full backwards compatibility with `LocalRunStore`, `InMemoryArtifactStore`, `InMemoryMetadataIndex`, and all offline CLI callers without infecting pure graph/store libraries with async lifetimes. Inside `systemcircuit-server`, Axum handlers invoke blocking SPI calls through `tokio::task::spawn_blocking`, and async cloud adapters (`object_store`, `async-nats`, `rskafka`, `aws-sdk-sqs`, `reqwest`) execute async I/O on dedicated runtime handles (`std::thread` / dedicated Tokio runtime) so calling them from inside an active Tokio worker thread never panics with `Cannot start a runtime from within a runtime`. This invariant is directly tested by `cloud_object_store::object_store_callable_from_inside_tokio_runtime_without_panicking`.

---

## 4. Deviations, Skipped Items & Follow-Ups

1. **Pure-Rust `rskafka` instead of native `rdkafka` (`librdkafka`)**:
   - Chosen to avoid native C/C++ build dependencies (`librdkafka-dev`, `cmake`, `pkg-config`) and keep the entire workspace `#![forbid(unsafe_code)]` and portable across Windows, macOS, and Linux.
   - `kafka` and `eventhubs` remain opt-in features excluded from the default `cargo build`, but they are included (via `event-buses`) in the `Dockerfile` default `CARGO_FEATURES` and in the `-cloud` release artifact (`cloud-storage,oidc,event-buses` in `.github/workflows/release.yml`). The other release artifacts use the default offline feature set.
2. **`helm` / `kind` not executed locally** (the container emulators were later run locally; see Section 0):
   - `helm` and `kind` were not available on the build host.
   - The container emulators (LocalStack for S3 and SQS, Azurite, `tustvold/fake-gcs-server`, NATS JetStream, Redpanda, GCP Pub/Sub emulator) are wired into `.github/workflows/ci.yml` (`cloud-integration` job), and `helm lint` + 4 provider `helm template` renders + the fail-closed negative assertion are wired into the `helm-lint` job.
   - Event Hubs emulator has an env-gated integration test (`SC_IT_EVENTHUBS=1`), though it is not included in the GitHub Actions `services:` matrix because the Microsoft Event Hubs emulator requires a sidecar Azurite + EULA config.
3. **`--store <URI>` on `sc import` / `sc graph` / `sc compare` deferred**:
   - `sc serve --store <URI-or-PATH>` and `sc worker --store <URI-or-PATH>` both accept bare local paths and cloud URIs (`file://`, `s3://`, `azblob://`, `gcs://`).
   - Adding cloud URI support to the standalone offline CLI subcommands (`sc import`, `sc graph`, `sc compare`, `sc simulate`, `sc prune`, `sc export`, `sc view`) is tracked as a clean follow-up.
4. **`100,000 RPS` OTel Collector gateway config**:
   - Explicitly labeled across all documentation as an **untested design target** — no load test was executed.

---

## 5. Local Emulator Integration Test Commands

These are the commands used to verify the backends in Section 0 (bash; on PowerShell use `$env:K="V"`).

```bash
# Emulators
docker run -d --name sc-nats      -p 4222:4222 nats:2-alpine -js
docker run -d --name sc-redpanda  -p 9092:9092 redpandadata/redpanda:latest redpanda start \
  --overprovisioned --smp 1 --memory 1G --check=false \
  --kafka-addr PLAINTEXT://0.0.0.0:9092 --advertise-kafka-addr PLAINTEXT://127.0.0.1:9092
docker run -d --name sc-localstack -p 4566:4566 -e SERVICES=sqs,s3 localstack/localstack:4
docker run -d --name sc-pubsub    -p 8085:8085 gcr.io/google.com/cloudsdktool/google-cloud-cli:emulators \
  gcloud beta emulators pubsub start --host-port=0.0.0.0:8085 --project=sc-it-project
docker run -d --name sc-azurite   -p 10000:10000 mcr.microsoft.com/azure-storage/azurite \
  azurite-blob --blobHost 0.0.0.0 --loose
# object_store's GCS client needs this fork (upstream rejects its XML-API uploads)
docker run -d --name sc-gcs       -p 4443:4443 tustvold/fake-gcs-server \
  -scheme http -backend memory -public-host 127.0.0.1:4443

# Provisioning
docker exec sc-redpanda rpk topic create sc-it-traces sc-it-events -p 3
curl -s "http://127.0.0.1:4566/?Action=CreateQueue&QueueName=sc-it-traces"
curl -s "http://127.0.0.1:4566/?Action=CreateQueue&QueueName=sc-it-events"
curl -s -X PUT http://127.0.0.1:4566/systemcircuit-test                      # S3 bucket
PS=http://127.0.0.1:8085/v1/projects/sc-it-project
for pair in sc-it-traces:sc-it-sub sc-it-events:sc-it-events-sub; do
  t=${pair%%:*}; sub=${pair##*:}
  curl -s -X PUT "$PS/topics/$t"
  curl -s -X PUT "$PS/subscriptions/$sub" -H 'content-type: application/json' \
    -d "{\"topic\":\"projects/sc-it-project/topics/$t\"}"
done
curl -s -X POST http://127.0.0.1:4443/storage/v1/b -H 'content-type: application/json' \
  -d '{"name":"systemcircuit-test"}'
# Azurite container: `az storage container create --name systemcircuit-test` with the
# well-known devstoreaccount1 connection string (see .github/workflows/ci.yml).

# Event buses
SC_IT_NATS=1 SC_IT_NATS_URL=127.0.0.1:4222 \
SC_IT_KAFKA=1 SC_IT_KAFKA_BROKER=127.0.0.1:9092 \
SC_IT_SQS=1 AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
  AWS_DEFAULT_REGION=us-east-1 \
  SC_IT_SQS_URI=sqs://us-east-1/000000000000/sc-it-traces \
  SC_IT_SQS_EVENTS_URI=sqs://us-east-1/000000000000/sc-it-events \
SC_IT_PUBSUB=1 PUBSUB_EMULATOR_HOST=127.0.0.1:8085 \
  cargo test -p systemcircuit-server --features nats,kafka,sqs,pubsub --test event_buses_it -- --test-threads=1

# Event Hubs code path (plaintext against Redpanda)
SC_IT_EVENTHUBS=1 SYSTEMCIRCUIT_EVENTHUBS_BROKER=127.0.0.1:9092 \
  SC_IT_EVENTHUBS_URI=eventhubs://sc-it-ns/sc-it-traces \
  SC_IT_EVENTHUBS_EVENTS_URI=eventhubs://sc-it-ns/sc-it-events \
  cargo test -p systemcircuit-server --features eventhubs --test event_buses_it it_eventhubs

# Storage
SC_IT_MINIO=1 SC_IT_MINIO_ENDPOINT=http://127.0.0.1:4566 SC_IT_MINIO_BUCKET=systemcircuit-test \
  AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1 \
SC_IT_AZURITE=1 SC_IT_AZURITE_ENDPOINT=http://127.0.0.1:10000/devstoreaccount1 \
  SC_IT_AZURITE_CONTAINER=systemcircuit-test \
SC_IT_GCS=1 STORAGE_EMULATOR_HOST=http://127.0.0.1:4443 SC_IT_GCS_BUCKET=systemcircuit-test \
  cargo test -p systemcircuit-store --features cloud-storage --test cloud_object_store_it -- --test-threads=1
```
