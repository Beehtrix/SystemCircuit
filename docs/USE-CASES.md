# SystemCircuit Production Use Cases & Playbooks

Five concrete engineering playbooks showing how teams use SystemCircuit in real workflows — from single-service language migrations to multi-tenant cloud deployments (100,000 RPS untested design target).

---

## Playbook 1: Migrating a Hot C# / Python / Node Service to Rust with Zero Behavioral Regressions

**Problem**: Your team is rewriting a latency-critical order or pricing service from C# (or Python / Node.js) to Rust. Internal frameworks and span shapes differ, and you must prove **both** behavioral equivalence and real end-to-end p95 improvement before cutting over traffic.

```mermaid
flowchart LR
    CS["C# / Python / Node Baseline<br/>(SDK: systemcircuit.operation.id)"]
    RS["Rust Axum Candidate<br/>(crates/sdk: operation_span)"]
    IMP["sc import<br/>(SHA-256 Run Store)"]
    CMP["sc compare --mapping<br/>(1:1 & 1:N alignment + outcome stratification)"]
    EXP["sc experiment run<br/>(Parity Gate + Interleaved A/B)"]
    VIEW["sc view --compare<br/>(Standalone PR Evidence Report)"]

    CS --> IMP
    RS --> IMP
    IMP --> CMP
    CMP --> EXP
    CMP --> VIEW
```

### Step-by-Step Commands
1. Instrument both services with canonical `systemcircuit.operation.id` tags using [`sdk/dotnet/`](../sdk/dotnet/), [`sdk/python/`](../sdk/python/), [`sdk/node/`](../sdk/node/), and [`crates/sdk/`](../crates/sdk/).
2. Capture OTLP/JSON traces under identical workload seeds and import both runs:
```bash
sc import ./fixtures/migration/traces/csharp-order-gold.otlp.json \
  --run migrate-baseline --source-revision csharp-main --workload-id order-replay-v1

sc import ./fixtures/migration/traces/rust-order-gold.otlp.json \
  --run migrate-candidate --source-revision rust-pr-42 --workload-id order-replay-v1
```
3. Diff with an explicit operation mapping and generate a reviewable HTML report:
```bash
sc compare \
  --baseline migrate-baseline \
  --candidate migrate-candidate \
  --mapping ./fixtures/migration/operation-mapping.v1.json \
  > migration-diff.json

sc view --run migrate-baseline --compare ./migration-diff.json --out ./migration-report.html
```
4. Verify zero error-rate regressions and zero unmapped hot paths in `migration-diff.json` before running a parity-gated staging experiment (`sc experiment run`).

---

## Playbook 2: Hunting p95 Regressions Alongside Datadog, Elastic, Grafana, New Relic, Kusto, Splunk & Chronicle

**Problem**: Your organization already stores logs and traces in Datadog, Elastic (Kibana), Grafana, New Relic, Azure Data Explorer (Kusto), Splunk, or Google Chronicle. During a p95 incident, you need exact critical-path attribution without duplicating raw log storage or ripping out your existing APM.

```mermaid
flowchart LR
    V["Vendor Export JSON<br/>(Datadog / Elastic / Grafana /<br/>New Relic / Kusto / Splunk / Chronicle)"]
    SC["sc import --format <vendor><br/>Deterministic DAG + Critical Path"]
    UI["SystemCircuit Explorer UI<br/>(DAG + Slack + Warnings)"]
    LINK["External Log Deep-Link (UI)<br/>(Safe https:// jump back to raw vendor logs)"]

    V --> SC --> UI --> LINK
```

### Step-by-Step Commands
1. Export the slow trace JSON from your observability platform (or test locally with `fixtures/synthetic/vendors/`):
```bash
sc import ./fixtures/synthetic/vendors/datadog.json --format datadog --run incident-409-dd
sc import ./fixtures/synthetic/vendors/kusto.json   --format kusto   --run incident-409-adx
sc import ./fixtures/synthetic/vendors/splunk.json  --format splunk  --run incident-409-splunk
```
2. Extract the exact critical path, slack, and any `CLOCK_SKEW_DETECTED` or `UNKNOWN_TIME_GAP` warnings:
```bash
sc graph --run incident-409-dd
```
3. Open the live React explorer (`sc serve` + `ui/`) and click any critical-path node's **External Log Link** (`ui/src/logLinks.ts`) to jump straight to that exact `trace_id` and `span_id` in Datadog, Kibana, Grafana, New Relic, Kusto, Splunk, or Chronicle.

---

## Playbook 3: Pre-Release Counterfactual Capacity & Bottleneck Planning

**Problem**: Before investing two sprints in caching a downstream dependency or refactoring a microservice, you want to know: *"If we cut this call from 70 ms to 30 ms, how much end-to-end latency will we actually recover, and what becomes the next bottleneck?"*

```mermaid
flowchart TD
    G["sc graph --run prod-trace<br/>Identify zero-slack critical nodes"]
    S1["sc simulate --node branch_b --duration-ms 10<br/>Delta = 0ms (Don't waste a sprint!)"]
    S2["sc simulate --node branch_a --duration-ms 30<br/>Delta = -30ms, path_switched = true"]
    P["Prioritize branch_a first,<br/>then plan branch_b (new bottleneck)"]

    G --> S1
    G --> S2 --> P
```

### Step-by-Step Commands
```bash
# 1. Inspect current critical path and per-node slack
sc graph --run worked-example

# 2. Test candidate optimization A (off critical path -> 0ms gain)
sc simulate --run worked-example --node branch_b --duration-ms 10

# 3. Test candidate optimization B (on critical path -> -30ms gain, bottleneck shifts to branch_b)
sc simulate --run worked-example --node branch_a --duration-ms 30 > sim-branch-a.json

# 4. Share a self-contained visual brief with the team
sc view --run worked-example --simulation ./sim-branch-a.json --out ./capacity-brief.html
```
Remember: `sc simulate` stamps `"provenance": "SIMULATED"` — use it to rank engineering bets, then validate the winning bet with a controlled experiment.

---

## Playbook 4: Adding a SystemCircuit Parity & Regression Gate to GitHub Actions CI

**Problem**: Performance regressions sneak into `main` because unit tests only check functional correctness. You want an automated, offline, deterministic CI gate that compares PR traces against a checked-in baseline, verifies artifact integrity, and fails the build if latency regresses or error rates rise.

```mermaid
flowchart LR
    PR["Pull Request"] --> TEST["Run Service & Export OTLP JSON"]
    TEST --> IMP["sc import baseline & candidate"]
    IMP --> CMP["sc compare -> comparison.json"]
    CMP --> GATE{"Error Rate = 0% &<br/>p95 Within Budget?"}
    GATE -->|"Pass"| ART["Upload sc view HTML Artifact"]
    GATE -->|"Fail"| BLOCK["Fail CI Check"]
```

### Sample `.github/workflows/systemcircuit-gate.yml`
```yaml
name: SystemCircuit Performance & Parity Gate

on:
  pull_request:

jobs:
  perf-gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Build SystemCircuit CLI
        run: cargo build --release -p systemcircuit-cli

      - name: Import Baseline & Candidate Traces
        run: |
          ./target/release/sc import ./fixtures/migration/traces/csharp-order-gold.otlp.json \
            --run ci-baseline --source-revision main --workload-id ci-smoke
          ./target/release/sc import ./fixtures/migration/traces/rust-order-gold.otlp.json \
            --run ci-candidate --source-revision "${{ github.sha }}" --workload-id ci-smoke

      - name: Compare & Generate Standalone HTML Explorer
        run: |
          ./target/release/sc compare \
            --baseline ci-baseline \
            --candidate ci-candidate \
            --mapping ./fixtures/migration/operation-mapping.v1.json \
            > comparison.json
          ./target/release/sc view \
            --run ci-baseline \
            --compare comparison.json \
            --out ci-explorer.html

      - name: Enforce Zero Candidate Error-Rate Increase
        run: |
          python3 -c '
          import json, sys
          report = json.load(open("comparison.json"))
          warnings = [w for w in report.get("warnings", []) if "ERROR_RATE" in str(w)]
          if warnings:
              print("Blocked by error-rate regression:", warnings, file=sys.stderr)
              sys.exit(1)
          print("SystemCircuit gate passed.")
          '

      - name: Upload Interactive Explorer Report
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: systemcircuit-explorer
          path: |
            comparison.json
            ci-explorer.html
```

---

## Playbook 5: Running SystemCircuit in a Multi-Tenant Cloud SaaS (100,000 RPS Untested Design Target)

> **Verification note**: Bearer/OIDC auth, per-tenant rate limiting, tenant-partitioned storage, Event Grid push, and persistent jobs are verified locally by automated tests. Cloud object-storage (`s3://`, `azblob://`, `gcs://`) and event-bus (`nats://`, `kafka://`, `sqs://`, `pubsub://`) backends are verified against local emulators (`SC_IT_*` integration tests) but not yet against the real cloud services; Event Hubs TLS/SASL against real Azure is untested. The **100,000 RPS** OTel Collector gateway config is an **untested design target** and has not been load-tested.

**Problem**: You operate a multi-tenant Kubernetes fleet emitting high-volume OTLP traces across AWS, Azure, or GCP. You need causal critical-path attribution for every slow or failing trace without paying to store 100% of healthy traffic.

```mermaid
flowchart TD
    Fleet["Application Fleet (100,000 RPS design target)"]
    T1["Tier 1: Trace-ID Consistent-Hash OTel Collectors"]
    T2["Tier 2: Tail-Sampling OTel Gateway<br/>100% errors | 100% >250ms | 100% canary | 1% baseline<br/>+ PII scrub + 4k-8k span Protobuf+Gzip micro-batches"]
    SC["SystemCircuit Cluster (HPA 3..40 replicas)<br/>/v1/traces + Bearer/OIDC Tenant Auth + Rate Limiter"]
    OBJ["Object Storage SPI (opt-in features)<br/>(AWS S3 / Azure Blob / GCP GCS / MinIO)"]
    BUS["Event Bus SPI (CloudEvents v1.0, opt-in features)<br/>(NATS / Kafka / Event Hubs / Event Grid / SQS / PubSub)"]
    VEND["Optional Fan-Out<br/>(Datadog / Elastic / Grafana / Kusto / Splunk)"]

    Fleet --> T1 --> T2
    T2 -->|"~1k-3k RPS (95-98% reduction)"| SC
    T2 -.-> VEND
    SC --> OBJ
    SC --> BUS
```

### Deployment References in This Repo
- **OTel Collector Gateway Config (100k RPS untested design target)**: [`deploy/otel-collector/multi-vendor-100k-rps.yaml`](../deploy/otel-collector/multi-vendor-100k-rps.yaml)
- **Kubernetes Helm Chart & Templates**: [`deploy/helm/systemcircuit/`](../deploy/helm/systemcircuit/) (`values.yaml` + `templates/`, fail-closed non-loopback auth enforced)
- **Container Image**: [`Dockerfile`](../Dockerfile) (`ARG CARGO_FEATURES="cloud-storage,oidc,event-buses"`)
- **Full SPI, Feature & CLI Configuration Guide**: [PLUGINS-AND-CLOUD-SCALE.md](PLUGINS-AND-CLOUD-SCALE.md)
- **Multi-Tenant Security & Rate-Limiting Checklist**: [SECURITY-AND-LIMITS.md](SECURITY-AND-LIMITS.md)
