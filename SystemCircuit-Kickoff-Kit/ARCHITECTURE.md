# Architecture
```mermaid
flowchart TD
 A[C# baseline: ActivitySource and OTLP] --> C[Existing OTel Collector]
 B[Rust candidate: tracing and OTLP] --> C
 C --> D[OTLP import and normalization]
 E[Offline fixtures and profiler exports] --> D
 D --> F[Versioned execution graph]
 F --> G[Critical path and attribution]
 F --> H[Cross-version alignment]
 G --> I[Counterfactual simulation]
 H --> I
 I --> J[Explorer and CLI]
 J --> K[Approved experiment specification]
 K --> L[Isolated benchmark runner]
 L --> D
 L --> M[Evidence ledger]
```
## Logical modules
- `contracts`: versioned graph, outcome, evidence, workload, intervention and comparison types; serde and JSON Schema.
- `ingest`: OTLP traces over file and optionally gRPC/HTTP via existing protobuf libraries; normalize resource/scope attrs; reject malformed or oversize payloads; dedupe trace/span IDs.
- `graph`: execution DAG with typed relationships, local monotonic duration where available, explicit unknown gaps, completeness status; petgraph candidate. Keep temporal request graph distinct from cyclic service topology.
- `analysis`: critical path, exclusive intervals, slack, baseline/candidate diffs, trace stratification, ranked measured contributors.
- `simulation`: bounded deterministic replay of dependency constraints; no prediction of queueing, contention or retries unless explicit model supplied; sensitivity and assumptions.
- `experiments`: isolated run orchestration, randomization, manifests, metrics, policy enforcement; no production writes.
- `store`: local immutable trace bundles plus SQLite metadata initially, content-addressed artifacts; optional later remote backend.
- `api`: Axum read/query endpoint, job status and gated experiment endpoints; localhost only initially.
- `explorer`: React/TypeScript + React Flow candidate; waterfall, graph, side-by-side versions, pruned view, evidence panel.
- `sdk-rust`, `sdk-dotnet`: optional stable operation IDs and outcome annotations using existing OTel emitters; not another tracing protocol.
## Monorepo
`crates/{contracts,ingest,graph,analysis,simulation,store,cli,server,experiments,sdk}`; `sdk/dotnet`; `ui`; `fixtures/{synthetic,migration}`; `benchmarks`; `docs/adr`; `upstream`; `examples`; `tests`.
## Deployment
R1 CLI + local explorer, offline import, optional Collector sidecar; no mandatory database server. R2 local API with SQLite and filesystem. R3 experiment workers on dedicated test hosts. R4 optional PostgreSQL/object storage, auth, quotas, retention. Maintain stable versioned formats and adapter interfaces. Rust core independent of Tokio, HTTP and UI where possible; integer nanoseconds, explicit checked arithmetic, deterministic sorted output. No FFI until proven need. ADRs for storage, graph semantics, clock correction, alignment and license choice. Use existing collectors and exporters; do not mirror all telemetry into a new APM by default.
