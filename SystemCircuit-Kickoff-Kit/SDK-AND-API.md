# SDK and interface contracts (proposed)
Rust package names and NuGet identifiers are placeholders. Use existing `tracing`, `tracing-opentelemetry` and .NET `System.Diagnostics.ActivitySource` + OpenTelemetry SDK. Emit OTLP to the same Collector; optional helpers annotate canonical IDs/outcomes, not replace existing telemetry.
```rust
#[tracing::instrument(name = "inventory.check", skip_all, fields(systemcircuit.operation.id = "order.inventory"))]
async fn check_inventory(/* inputs */) { /* existing implementation */ }
```
```csharp
using var activity = Source.StartActivity("Inventory.Check");
activity?.SetTag("systemcircuit.operation.id", "order.inventory");
// Existing implementation; do not record customer payloads.
```
Examples are illustrative; compile against pinned SDK versions in M0. Canonical metadata: operation id, scenario id, revision, run id, language, schema version, experiment arm; avoid high-cardinality tags in aggregate metrics.
## CLI proposal
`sc import <bundle> --run <id>`; `sc graph --run <id> --trace <id>`; `sc compare --baseline <id> --candidate <id> --scenario <id>`; `sc simulate --graph <id> --node <id> --duration-ms 30`; `sc experiment plan <manifest>`; `sc experiment run <approved-manifest>`; `sc serve --bind 127.0.0.1`; `sc export --run <id>`. Return nonzero for validation failure; JSON output versioned; stdout data, stderr logs. Experiment command denies by default unless approved manifest and environment policy match.
## HTTP v1 proposal
POST /v1/imports (bounded upload, async job); GET /v1/jobs/{id}; GET /v1/runs; GET /v1/runs/{id}/graphs/{trace}; POST /v1/comparisons; POST /v1/simulations; GET /v1/evidence/{id}; POST /v1/experiments/plans; POST /v1/experiments/{id}/execute (R3, gated). Idempotency keys for imports/jobs, pagination, typed errors, request IDs, cancellation. JSON Schema and OpenAPI checked into schemas; no public listener by default. OTLP protobuf standard unchanged.
## Rust core interfaces
`normalize(bundle)->Result<NormalizedRun>`; `build_graph(trace, policy)->Result<GraphWithWarnings>`; `critical_path(graph,outcome)->Result<PathResult>`; `compare(baseline,candidate,mapping)->ComparisonReport`; `simulate(graph,intervention)->SimulationResult`. Result includes provenance and coverage; unsupported operations return explicit errors. .NET SDK calls portable JSON/HTTP analysis interface; embedded native bindings deferred. Stable IDs and deterministic serialization required.
