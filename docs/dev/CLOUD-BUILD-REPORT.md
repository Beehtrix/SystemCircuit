# SystemCircuit Cloud Backends Build Report

- **Branch**: `feat/cloud-backends` (off `main`)
- **Workspace Version**: `v0.1.0-alpha.0` (MSRV 1.89, Edition 2021)
- **Invariant Checks**: `#![forbid(unsafe_code)]` preserved across all crates; **0** AI/LLM/ML crates; **0** new network/cloud/TLS crates in the default offline `sc` build; **0** modifications to `fixtures/`.

---

## 1. Feature Status Matrix

Status legend per `CLOUD-BUILD-PROMPT.md`:
- **tested-against-emulator**: Exercised by automated tests against a real local server or emulator (e.g., local Axum JWKS server, local Axum mock HTTP server, local filesystem / in-memory `object_store`).
- **unit-tested-only**: Implemented behind opt-in Cargo features and verified by unit/mock tests locally; live container emulator tests (`SC_IT_*`) are implemented and wired into CI (`.github/workflows/ci.yml`), not yet executed locally.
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
| **2** | AWS S3 / S3-compatible (MinIO/R2/Ceph) (`cloud-aws`) | **unit-tested-only** (CI `SC_IT_MINIO=1` wired) | `cloud_object_store_it::it_minio_round_trip` (env-gated) |
| **2** | Azure Blob Storage (`cloud-azure`) | **unit-tested-only** (CI `SC_IT_AZURITE=1` wired) | `cloud_object_store_it::it_azurite_round_trip` (env-gated) |
| **2** | Google Cloud Storage (`cloud-gcp`) | **unit-tested-only** (CI `SC_IT_GCS=1` wired) | `cloud_object_store_it::it_gcs_round_trip` (env-gated) |
| **2** | `sc serve --store <URI-or-PATH>` | **unit-tested-only** | `cli_e2e::serve_cloud_store_uri_validation_and_feature_gate` |
| **2** | `--store <URI>` on `sc import` / `sc graph` / `sc compare` | **not done** (deferred follow-up) | See Section 4 |
| **3** | `EventPublisher` SPI + all 4 lifecycle CloudEvents (`urn:systemcircuit:server`) | **tested-against-emulator** (in-memory publisher + Axum router) | `event_buses::in_memory_publisher_emits_all_four_lifecycle_cloudevents`, `event_buses::disabled_broker_features_return_clear_unsupported_errors` |
| **3** | Persistent `ImportJob` records surviving server restarts | **tested-against-emulator** (filesystem-backed restart test) | `event_buses::persisted_import_job_survives_server_restart` |
| **3** | Azure Event Grid HTTPS CloudEvents push (`eventgrid`) | **tested-against-emulator** (local Axum mock HTTP server) | `event_buses::eventgrid_publisher_posts_cloudevent_with_sas_key_to_mock_http_server` |
| **3** | `sc worker --from` push-only Event Grid guard & `memory://` handling | **unit-tested-only** | `event_buses::worker_memory_and_eventgrid_push_only_behavior`, `cli_e2e::worker_eventgrid_push_only_and_serve_events_validation` |
| **3** | NATS publisher & `sc worker` consumer (`nats`) | **unit-tested-only** (CI `SC_IT_NATS=1` wired) | `event_buses_it::it_nats_publish_and_worker_consume` (env-gated) |
| **3** | Kafka / Redpanda publisher & `sc worker` consumer (`kafka`, pure-Rust `rskafka`) | **unit-tested-only** (CI `SC_IT_KAFKA=1` wired) | `event_buses_it::it_kafka_publish_and_worker_consume` (env-gated) |
| **3** | Azure Event Hubs Kafka-protocol publisher & consumer (`eventhubs`) | **unit-tested-only** (env-gated `SC_IT_EVENTHUBS=1`) | `event_buses_it::it_eventhubs_publish_and_worker_consume` (env-gated) |
| **3** | AWS SQS publisher & `sc worker` consumer (`sqs`) | **unit-tested-only** (CI `SC_IT_SQS=1` wired) | `event_buses_it::it_sqs_publish_and_worker_consume` (env-gated) |
| **3** | GCP Pub/Sub REST publisher & `sc worker` consumer (`pubsub`) | **unit-tested-only** (CI `SC_IT_PUBSUB=1` wired) | `event_buses_it::it_pubsub_publish_and_worker_consume` (env-gated) |
| **4** | OIDC / JWT (`oidc`): discovery, JWKS TTL cache, refresh-on-unknown-`kid`, RS256/ES256 only, `iss`/`aud`/`exp`/`nbf`, tenant/scope claims | **tested-against-emulator** (local Axum OIDC discovery + JWKS server with live key rotation) | `oidc_auth::oidc_jwt_auth_covers_all_validation_and_rotation_cases` |
| **5** | Helm chart `deploy/helm/systemcircuit/templates/` + fail-closed `allowNonLoopback` + worker Deployment | **implemented** (CI `helm-lint` matrix + negative assertion) | `.github/workflows/ci.yml` (`helm-lint` job; `helm` not installed locally) |
| **5** | `Dockerfile` `ARG CARGO_FEATURES="cloud-storage,oidc,nats"` (excludes `kafka`), non-root, safe default `CMD` | **implemented** | `Dockerfile` |
| **6** | CI (`rust-all-features`, `cloud-integration`, `helm-lint`) & Release (`sc-linux-x86_64-cloud`) | **implemented** | `.github/workflows/ci.yml`, `.github/workflows/release.yml` |
| **6** | OpenAPI v1 (`securitySchemes`, `401`/`429`, `/v1/health` `security: []`) & Docs honesty pass | **implemented** | `schemas/openapi.v1.yaml`, `README.md`, `docs/*.md`, `STATUS.md` |

---

## 2. New Cargo Dependencies & License Audit

All licenses below were verified directly via `cargo metadata --all-features --format-version 1`. Every license is already permitted by `deny.toml` (`Apache-2.0`, `MIT`, `ISC`). **No OpenSSL or copyleft crates were added.**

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
   - `kafka` and `eventhubs` remain opt-in features excluded from the default build, `Dockerfile` default `CARGO_FEATURES`, and all default release artifacts.
2. **Local Docker emulators and `helm` / `kind` not executed on this Windows workstation**:
   - Docker Desktop, `helm`, and `kind` were not available/running on the build host.
   - All 7 container emulators (MinIO, Azurite, fake-gcs-server, NATS, Redpanda, LocalStack, GCP Pub/Sub emulator) are wired into `.github/workflows/ci.yml` (`cloud-integration` job), and `helm lint` + 4 provider `helm template` renders + the fail-closed negative assertion are wired into the `helm-lint` job.
   - Event Hubs emulator has an env-gated integration test (`SC_IT_EVENTHUBS=1`), though it is not included in the GitHub Actions `services:` matrix because the Microsoft Event Hubs emulator requires a sidecar Azurite + EULA config.
3. **`--store <URI>` on `sc import` / `sc graph` / `sc compare` deferred**:
   - `sc serve --store <URI-or-PATH>` and `sc worker --store <URI-or-PATH>` both accept bare local paths and cloud URIs (`file://`, `s3://`, `azblob://`, `gcs://`).
   - Adding cloud URI support to the standalone offline CLI subcommands (`sc import`, `sc graph`, `sc compare`, `sc simulate`, `sc prune`, `sc export`, `sc view`) is tracked as a clean follow-up.
4. **`100,000 RPS` OTel Collector gateway config**:
   - Explicitly labeled across all documentation as an **untested design target** — no load test was executed.

---

## 5. Local Emulator Integration Test Commands

All emulator integration tests are gated by `SC_IT_*` environment variables and no-op cleanly when unset. Copy-paste the commands below (Linux/macOS bash; on Windows PowerShell, replace `export K=V` with `$env:K="V"`).

### MinIO (AWS S3 / S3-Compatible)
```bash
docker run -d --name sc-minio -p 9000:9000 -p 9001:9001 \
  -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
  minio/minio server /data --console-address ":9001"
# Create bucket `systemcircuit-test` (via mc or MinIO console at http://127.0.0.1:9001)
SC_IT_MINIO=1 SC_IT_MINIO_ENDPOINT=http://127.0.0.1:9000 SC_IT_MINIO_BUCKET=systemcircuit-test \
  AWS_ACCESS_KEY_ID=minioadmin AWS_SECRET_ACCESS_KEY=minioadmin \
  cargo test -p systemcircuit-store --features cloud-aws --test cloud_object_store_it it_minio_round_trip -- --nocapture
```

### Azurite (Azure Blob Storage)
```bash
docker run -d --name sc-azurite -p 10000:10000 mcr.microsoft.com/azure-storage/azurite
# Create container `systemcircuit-test` on devstoreaccount1
SC_IT_AZURITE=1 SC_IT_AZURITE_ENDPOINT=http://127.0.0.1:10000/devstoreaccount1 SC_IT_AZURITE_CONTAINER=systemcircuit-test \
  cargo test -p systemcircuit-store --features cloud-azure --test cloud_object_store_it it_azurite_round_trip -- --nocapture
```

### fake-gcs-server (Google Cloud Storage)
```bash
docker run -d --name sc-gcs -p 4443:4443 fsouza/fake-gcs-server -scheme http -port 4443
curl -sf -X POST http://127.0.0.1:4443/storage/v1/b -H "Content-Type: application/json" -d '{"name":"systemcircuit-test"}'
SC_IT_GCS=1 STORAGE_EMULATOR_HOST=http://127.0.0.1:4443 SC_IT_GCS_BUCKET=systemcircuit-test \
  cargo test -p systemcircuit-store --features cloud-gcp --test cloud_object_store_it it_gcs_round_trip -- --nocapture
```

### NATS
```bash
docker run -d --name sc-nats -p 4222:4222 nats:2-alpine
SC_IT_NATS=1 SC_IT_NATS_URL=127.0.0.1:4222 \
  cargo test -p systemcircuit-server --features nats --test event_buses_it it_nats_publish_and_worker_consume -- --nocapture
```

### Redpanda (Kafka API)
```bash
docker run -d --name sc-redpanda -p 9092:9092 \
  redpandadata/redpanda redpanda start --overprovisioned --smp 1 --memory 1G --kafka-addr 0.0.0.0:9092 --advertise-kafka-addr 127.0.0.1:9092
SC_IT_KAFKA=1 SC_IT_KAFKA_BROKER=127.0.0.1:9092 \
  cargo test -p systemcircuit-server --features kafka --test event_buses_it it_kafka_publish_and_worker_consume -- --nocapture
```

### LocalStack (AWS SQS)
```bash
docker run -d --name sc-localstack -p 4566:4566 -e SERVICES=sqs -e AWS_DEFAULT_REGION=us-east-1 localstack/localstack
curl -sf "http://127.0.0.1:4566/?Action=CreateQueue&QueueName=sc-it-traces"
SC_IT_SQS=1 AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1 \
  SC_IT_SQS_URI=sqs://us-east-1/000000000000/sc-it-traces \
  cargo test -p systemcircuit-server --features sqs --test event_buses_it it_sqs_publish_and_worker_consume -- --nocapture
```

### GCP Pub/Sub Emulator
```bash
docker run -d --name sc-pubsub -p 8085:8085 gcr.io/google.com/cloudsdktool/google-cloud-cli:emulators \
  gcloud beta emulators pubsub start --host-port=0.0.0.0:8085
curl -sf -X PUT http://127.0.0.1:8085/v1/projects/sc-it-project/topics/sc-it-traces
curl -sf -X PUT http://127.0.0.1:8085/v1/projects/sc-it-project/subscriptions/sc-it-sub \
  -H "Content-Type: application/json" -d '{"topic":"projects/sc-it-project/topics/sc-it-traces"}'
SC_IT_PUBSUB=1 PUBSUB_EMULATOR_HOST=127.0.0.1:8085 SC_IT_PUBSUB_URI=pubsub://sc-it-project/sc-it-traces/sc-it-sub \
  cargo test -p systemcircuit-server --features pubsub --test event_buses_it it_pubsub_publish_and_worker_consume -- --nocapture
```

### Azure Event Hubs Emulator (Kafka-compatible endpoint)
```bash
# Start Azure Event Hubs emulator (requires Azurite + ACCEPT_EULA=Y) exposing Kafka port on 127.0.0.1:9092
SC_IT_EVENTHUBS=1 SYSTEMCIRCUIT_EVENTHUBS_BROKER=127.0.0.1:9092 SC_IT_EVENTHUBS_URI=eventhubs://sc-it-ns/sc-it-hub \
  cargo test -p systemcircuit-server --features eventhubs --test event_buses_it it_eventhubs_publish_and_worker_consume -- --nocapture
```
