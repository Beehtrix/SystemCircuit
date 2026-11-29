# ADR-0006: License, OSS Reuse, Copyleft Isolation, and Zero-AI Policy

- **Status**: Accepted (M0)
- **Date**: 2026-11-29
- **Owner**: OSS Engineer (B02)

## Context
SystemCircuit is an open-source, standalone, non-AI causal observability, execution-graph attribution, and performance optimization platform. Its engineering mandate requires reusing mature, battle-tested open-source components for telemetry, graph primitives, UI rendering, load generation, and benchmarking rather than rebuilding commodity infrastructure, while preserving clean Apache-2.0 licensing, deterministic offline operation, and strict supply-chain security (`SECURITY.md`).

Several candidate upstream tools in the observability and load-testing ecosystem carry strong copyleft licenses (specifically **AGPL-3.0** for `grafana/tempo` and `grafana/k6`), commercial open-core tiers (`xyflow Pro`), platform restrictions (`plasma-umass/coz` has no native Windows support), or AI/PyTorch runtime stacks (`decoderesearch/circuit-tracer`). Without an explicit licensing and integration boundary policy, accidental linking or vendoring could taint SystemCircuit's Apache-2.0 distribution or introduce prohibited AI runtime dependencies.

## Decision
1. **Core License (`Apache-2.0`)**:
   - All SystemCircuit first-party code (`crates/*`, `sdk/*`, `ui/*`, `schemas/*`, `examples/*`) is licensed under the **Apache License, Version 2.0** with a maintained root [`LICENSE`](../../LICENSE) and [`NOTICE`](../../NOTICE).
2. **Reuse-First Hierarchy & Audit Gate**:
   - Prefer upstream integration over adaptation, and adaptation over forking.
   - No candidate is approved merely by being listed in `OSS-REUSE.md`. Every adopted dependency must be pinned (`Cargo.lock`, `package-lock.json`, NuGet lockfile), license-audited (including transitive dependencies), checked for maintenance and security posture, and recorded in [`upstream/AUDIT.md`](../../upstream/AUDIT.md) and [`NOTICE`](../../NOTICE).
3. **Permissive License Allowlist for Linked Dependencies**:
   - Direct and transitive dependencies linked into SystemCircuit binaries or distributed bundles must use OSI-approved permissive licenses compatible with Apache-2.0: `Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`, `Unlicense`, `MIT-0`, `Zlib`, or dual-licensed expressions where one of the above is selectable (e.g., `Apache-2.0 OR BSL-1.0`).
   - Any other license (including `MPL-2.0`, `LGPL`, `GPL`, `AGPL`, `SSPL`, or proprietary/open-core add-ons such as `xyflow Pro`) is **denied** for linked or vendored code unless granted a formal written ADR exception after legal review.
4. **Hard Copyleft (AGPL/GPL) Isolation Boundary**:
   - Strong copyleft tools (such as **Grafana k6** and **Grafana Tempo**, both **AGPL-3.0**) must **never** be statically/dynamically linked, vendored, modified-and-redistributed, or bundled inside SystemCircuit binaries or containers.
   - Interaction with such tools is permitted **only** across a strict process or standard wire-protocol boundary:
     - **External executable boundary** (e.g., invoking a user-installed, unmodified `k6` CLI binary as a subprocess in R3 local/sandbox experiments).
     - **Network/wire-protocol boundary** (e.g., querying a user-operated Tempo instance via standard HTTP/OTLP/TraceQL APIs in R4).
   - Shipping any official adapter for AGPL tools remains `defer-license-review` until legal sign-off in R3/R4.
5. **Zero AI / LLM Runtime Dependency Policy**:
   - SystemCircuit core crates, SDKs, CLI, server, and UI must have **zero** mandatory or embedded AI/LLM/neural runtime dependencies (no PyTorch, ONNX/Candle/ORT inference runtimes, OpenAI/Anthropic/Gemini SDKs, or external LLM API calls).
   - References to mechanistic interpretability projects (`decoderesearch/circuit-tracer`, `anthropics/attribution-graphs-frontend`) are strictly **conceptual/UX only**; zero source code or neural algorithms may be imported.
6. **Provenance, SBOM, and Continuous Enforcement**:
   - Maintain [`upstream/AUDIT.md`](../../upstream/AUDIT.md) and [`NOTICE`](../../NOTICE) on every dependency change.
   - Enforce automated license allowlist checks, vulnerability scanning (`cargo-deny` / RustSec), and SBOM generation in CI starting in R1.

## Consequences
- **Positive**:
  - Clean, predictable Apache-2.0 licensing for enterprise adoption and C#-to-Rust migration dogfooding without copyleft contamination risk.
  - Zero AI/LLM supply-chain bloat, nondeterminism, or data-exfiltration risk.
  - Clear guardrails allow teams to leverage external ecosystem tools (OTel Collector, Jaeger, k6, flamegraph) without coupling SystemCircuit's core license to them.
- **Trade-offs / Costs**:
  - Contributors must update `upstream/AUDIT.md` and `NOTICE` when adding direct dependencies.
  - Some optional R3/R4 integrations (`grafana/tempo`, `grafana/k6`, `plasma-umass/coz`) require either strict external-tool boundaries or clean native Rust implementations (`crates/simulation`, `crates/experiments`) to preserve cross-platform Windows/Linux support and Apache-2.0 purity.
