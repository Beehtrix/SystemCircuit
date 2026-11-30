# SystemCircuit — Pluggable Architecture & 100k RPS Cloud-Scale Guide

SystemCircuit is a **cloud-agnostic, zero-AI, deterministic causal observability engine** (`#![forbid(unsafe_code)]`). It runs identically on a single developer workstation (`127.0.0.1:8090`, local disk) and in multi-tenant Kubernetes clusters handling **100,000+ RPS** ingress behind an OpenTelemetry Collector gateway.

---

## 1. The 6 Pluggable Service Provider Interfaces (SPIs)

Every external integration boundary in SystemCircuit is isolated behind a narrow, deterministic contract so teams can swap storage, event buses, authentication, and vendor log links without modifying the core graph or critical-path engine.

| # | SPI | Purpose | Built-in / Supported Providers |
|---|---|---|---|
| 1 | `TelemetryAdapter` | Normalizes incoming telemetry into canonical `SpanRecord` / `GraphSnapshot` v1 with deterministic PII scrubbing and clock-quality tracking. | OTLP/HTTP Protobuf + Gzip (`/v1/traces`), OTLP/JSON, and OTel Collector gateway fan-out from Datadog/Elastic/Grafana/Chronicle/New Relic/Kusto/Splunk pipelines. |
| 2 | `ArtifactStore` & `MetadataIndex` | Content-addressed, SHA-256 verified persistence for raw run artifacts, `GraphSnapshot`s, and run manifests partitioned by tenant and safe `run_id`. | `local` (filesystem), `aws_s3`, `azure_blob`, `gcp_gcs`, `s3_compatible` (MinIO, Ceph RGW, Cloudflare R2). |
| 3 | `JobQueue` & CloudEvents v1.0 | Decouples high-throughput trace ingestion from asynchronous graph construction, run comparison, and regression notification using CloudEvents v1.0 envelopes. | `in_memory`, `kafka`, `azure_event_hubs`, `azure_event_grid`, `aws_sqs`, `gcp_pubsub`, `nats` (JetStream). |
| 4 | `TenantAuthProvider` & `RateLimiter` | Authenticates callers, resolves tenant isolation scopes, and enforces per-tenant RPS / span-rate quotas before payload decoding. | `loopback_no_auth` (local dev only), `bearer_api_key`, `oidc_jwt` (JWKS + tenant claim). |
| 5 | `ExperimentRunner` | Policy-gated controlled experiment planner and executor with explicit blast-radius budgets, expiry timestamps, and deterministic rollback triggers. | Local dry-run / canary manifest runner; pluggable into Kubernetes Argo Rollouts, Flagger, or feature-flag controllers. |
| 6 | `ExternalLogLink` | Correlates any SystemCircuit trace or critical-path span directly to raw logs in the team's existing observability/SIEM platform without duplicating log storage. | `datadog`, `elastic` (Kibana), `grafana`, `chronicle`, `newrelic`, `kusto` (ADX), `splunk` (`ui/src/logLinks.ts`). |

### Security Invariants Across All SPIs
- **Path-traversal & ID hygiene**: All `tenant_id`, `run_id`, and `trace_id` values are validated against strict allowlists before touching storage paths or object keys.
- **Loopback-first defaults**: `sc serve` binds `127.0.0.1:8090` by default; cluster deployments must explicitly pass `--allow-non-loopback` and enable `bearer_api_key` or `oidc_jwt`.
- **Safe external deep-links**: `ExternalLogLink` strictly enforces `https:` or `http:` base URLs (rejecting `javascript:`, `data:`, `file:`, and embedded credentials) and encodes all trace/span IDs with `encodeURIComponent`, opening links with `target="_blank" rel="noopener noreferrer"`.
- **Epistemic transparency**: Sampling policy, graph completeness (`complete` vs. `partial`), clock quality, ties, and unexplained gaps are always preserved end-to-end and never hidden in CLI, API, or UI outputs.

---

## 2. Plugging In Cloud Storage & Event Buses (Helm)

All cloud backends are configured declaratively in [`deploy/helm/systemcircuit/values.yaml`](../deploy/helm/systemcircuit/values.yaml).

### Object Storage (`storage.provider`)
Switch `storage.provider` to one of `local`, `aws_s3`, `azure_blob`, `gcp_gcs`, or `s3_compatible`:

- **AWS S3 (`aws_s3`)**: Set `storage.aws_s3.bucket`, `region`, and optional `kmsKeyArn`. Prefer EKS IRSA annotations on `serviceAccount.annotations` instead of static keys.
- **Azure Blob Storage (`azure_blob`)**: Set `storage.azure_blob.storageAccount` and `container`. Prefer Azure Workload Identity on the Pod ServiceAccount.
- **Google Cloud Storage (`gcp_gcs`)**: Set `storage.gcp_gcs.bucket` and `projectId`. Prefer GKE Workload Identity.
- **S3-Compatible (`s3_compatible`)**: Point `endpoint` to MinIO, Ceph RGW, or R2 with `forcePathStyle: true` and an `existingSecret` reference.

### Event Bus / Job Queue (`eventBus.provider`)
Switch `eventBus.provider` to decouple ingestion from analysis workers:

- **Apache Kafka (`kafka`)**: Configure `brokers`, `topicIngest`, `topicEvents`, `consumerGroup`, and `SASL_SSL` credentials via `existingSecret`.
- **Azure Event Hubs (`azure_event_hubs`)** / **Azure Event Grid (`azure_event_grid`)**: Configure `namespace` + `eventHubName` (Kafka/AMQP stream) or `topicEndpoint` (CloudEvents v1.0 push).
- **AWS SQS (`aws_sqs`)**: Configure `queueUrl` and `region` with long polling (`waitTimeSeconds: 20`).
- **GCP Pub/Sub (`gcp_pubsub`)**: Configure `projectId`, `topic`, and `subscription`.
- **NATS JetStream (`nats`)**: Configure `url`, `stream`, and `subjectPrefix`.

### Multi-Tenant Authentication (`auth.provider`)
- Local workstation: `loopback_no_auth` (default).
- Service-to-service / OTel Collector ingress: `bearer_api_key` with `Authorization: Bearer <token>` and `X-SystemCircuit-Tenant: <tenant>` backed by a Kubernetes Secret.
- Enterprise SSO / UI API access: `oidc_jwt` with `issuerUrl`, `audience`, and `tenantClaim`.

---

## 3. 100,000 RPS Architecture: Tail Sampling + Micro-Batching

Sustaining **100,000 RPS** without blowing up storage or CPU budgets relies on a two-stage pipeline:

```text
Application Fleet (100,000 RPS, OTLP gRPC/HTTP)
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
        │       └─ Server micro-batching + HPA (3..40 replicas) -> Object Storage + Event Bus
        └──▶ Optional Fan-Out: Datadog / Elastic / Grafana Tempo / Chronicle / New Relic / Kusto / Splunk
```

### Why This Scales Cleanly
1. **95–98% Volume Reduction Without Losing Signal**: At 100,000 RPS, tail sampling retains **100% of errors**, **100% of slow traces (`> 250ms`)**, and **100% of canary/experiment arms**, while keeping a **1% probabilistic baseline** (~1,000–3,000 RPS forwarded to SystemCircuit).
2. **Protobuf + Gzip Micro-Batching**: Encoding 4,096–8,192 spans per gzipped protobuf batch reduces network overhead and HTTP framing cost by >10x compared to per-span JSON.
3. **Zero Log Duplication**: SystemCircuit stores compact causal execution graphs and critical-path evidence while linking directly to raw logs in Datadog, Kibana, Grafana, Chronicle, New Relic, Kusto, or Splunk via `ExternalLogLink`.
4. **HPA Elasticity**: `deploy/helm/systemcircuit/values.yaml` configures Kubernetes HPA (`minReplicas: 3`, `maxReplicas: 40`, fast scale-up over 30s, conservative 300s scale-down stabilization) with non-root read-only containers built from the root [`Dockerfile`](../Dockerfile).

---

## 4. Quickstart Commands

```bash
# Build the cloud-agnostic container image (Rust `sc` release + React `ui/` static bundle)
docker build -t systemcircuit:local .

# Run locally on loopback only (127.0.0.1:8090)
docker run --rm -p 127.0.0.1:8090:8090 systemcircuit:local

# Deploy the OTel Collector gateway config alongside SystemCircuit
otelcol-contrib --config deploy/otel-collector/multi-vendor-100k-rps.yaml
```
