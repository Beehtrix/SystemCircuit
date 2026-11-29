# SystemCircuit master plan
## Mission
Make software execution interpretable: reconstruct execution graphs, quantify measured contributions to outcomes, estimate bounded what-if effects and validate interventions. No model inference or AI dependency in the product. AI coding agents may develop the product, but runtime remains deterministic wherever practical.
## Flagship dogfood
Use the owner's C# to Rust migration as the first real workload. SystemCircuit must answer: does Rust preserve behavior; where does each implementation spend time, CPU, allocations and I/O; which paths regressed; which change is likely to help; did a controlled experiment actually improve the outcome? Do not assume Rust is faster. Use only authorized repositories and synthetic/deidentified data. Public release must not include proprietary code or traces.
## Product entry points
1. CLI: ingest two trace bundles, compare circuits, export evidence and render local explorer.
2. Embedded Rust graph library and optional Rust instrumentation helpers.
3. .NET client and instrumentation helpers built on ActivitySource/OpenTelemetry; shared wire format instead of a mandatory native FFI.
4. Self-hosted OTLP receiver and analysis API, web explorer.
5. Experiment runner with explicit intervention authorization; read-only by default.
## Four releases
R1 Observe and compare: OTLP import, deterministic DAG, critical path, graph explorer, C#/Rust parity and performance comparison. R2 Explain and simulate: regression attribution, slack, pruning, what-if model, confidence and uncertainty. R3 Experiment and optimize: controlled A/B tests, candidate comparison, CPU/memory integrations, verified optimization ledger. R4 Generalize: scale and multi-service integrations, cost/error attribution plugins, SDKs and broader workloads. Define contracts upfront but implement incrementally. Do not build a replacement observability stack.
## Success measures
Correctness parity is a hard gate; no unapproved API, business-rule or data integrity differences. Proposed goals: exact critical paths on deterministic fixtures; 100% accepted findings linked to evidence; at least one reproducible Rust improvement with no material correctness or resource regression; target >=10% p95 latency or CPU/request improvement in a selected real workload, subject to baseline and confidence intervals. No claim before measurement. Instrumentation overhead target <=5% on reference workload, measured separately. Publish methodology, negative results and limitations.
## Scope boundaries
Not a neural circuit tracer, not a universal proof of causation, not automatic production fault injection, not a rewrite engine, not an APM replacement. R1 does not require enterprise SaaS, Kubernetes, graph DB, AI, or full causal inference. Use Apache-2.0 for original core pending name and license review. Reuse upstream libraries, audit at pinned revisions, contribute fixes upstream. No assumed reuse percentage.
