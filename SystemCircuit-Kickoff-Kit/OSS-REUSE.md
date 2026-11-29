# Reuse inventory and decision policy
Do not rebuild instrumentation, graph primitives, rendering, load testing or profiling. Candidates below require pin, LICENSE/NOTICE audit including transitive dependencies, compatibility smoke test and maintainer/security assessment. No dependency is approved merely by being listed. Prefer upstream integration; adapt only small compatible pieces; fork last. Maintain SBOM and provenance for copied code.
| Candidate | Purpose | Approach |
|---|---|---|
| https://github.com/decoderesearch/circuit-tracer | attribution graph, pruning, annotation and interventions | reference concepts/UI; no neural algorithms or PyTorch dependency; MIT reported upstream |
| https://github.com/anthropics/attribution-graphs-frontend | graph exploration patterns | archived reference, inspect license and rendering scalability |
| https://github.com/open-telemetry/opentelemetry-collector | OTLP collection | integrate upstream |
| https://github.com/open-telemetry/opentelemetry-rust | Rust telemetry | integrate |
| https://github.com/open-telemetry/opentelemetry-dotnet | .NET telemetry | integrate |
| https://github.com/tokio-rs/tracing | Rust instrumentation | integrate |
| https://github.com/petgraph/petgraph | graph primitives | integrate |
| https://github.com/xyflow/xyflow | interactive graph | integrate compatible core |
| https://github.com/jaegertracing/jaeger | trace storage/import and comparison baseline | optional adapter/reference |
| https://github.com/grafana/tempo | existing trace backend | optional query integration; license review |
| https://github.com/plasma-umass/coz | causal performance profiling | study experiments; platform and license review |
| https://github.com/py-why/dowhy | statistical causal inference | optional offline reference/adapter; not core dependency |
| https://github.com/chaos-mesh/chaos-mesh | controlled test fault injection | optional R3 integration |
| https://github.com/grafana/k6 | load generation | external executable, license review |
| https://github.com/bheisler/criterion.rs | Rust microbenchmarks | integrate dev tooling |
| https://github.com/dotnet/BenchmarkDotNet | .NET microbenchmarks | integrate dev tooling |
| https://github.com/flamegraph-rs/flamegraph | Rust CPU profile | optional external tooling |
| https://github.com/open-telemetry/opentelemetry-demo | realistic synthetic traces | reference fixtures |
## Original engineering
Temporal activity DAG semantics, completeness and uncertainty, cross-language canonical alignment, comparable outcome attribution, bounded replay, evidence ledger, migration report, experiment guardrails. No numerical reuse target until audit. Circuit Tracer upstream README describes neural feature attribution and intervention; it is not a direct software causal analysis library. Source reviewed: https://github.com/decoderesearch/circuit-tracer and https://github.com/decoderesearch (MIT listing). Other candidates require verification.
