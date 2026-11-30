# SystemCircuit Upstream OSS Reuse & License Audit

- **Audit Date**: 2026-11-29
- **Ticket**: B02 (M0 OSS Reuse & License Audit)
- **SystemCircuit Core License**: Apache-2.0 (see [`LICENSE`](../LICENSE) and [`NOTICE`](../NOTICE))
- **Policy Reference**: [`ADR-0006: License and OSS Reuse Policy`](../docs/adr/ADR-0006-license-and-oss-reuse.md)
- **AI/LLM Runtime Dependency Check**: **PASS — ZERO AI/LLM runtime dependencies** in `Cargo.toml`, `Cargo.lock`, or adopted upstream libraries.

---

## 1. Upstream Candidate Audit (`OSS-REUSE.md`)

Integration approaches:
- `adopt` — Direct library/SDK/protocol dependency or dev-tooling integration in the monorepo (permissive license verified).
- `external-tool` — Invoked strictly out-of-process as a standalone executable or over standard wire protocols (e.g., OTLP, HTTP/JSON); never linked into or bundled inside SystemCircuit binaries.
- `reference-only` — Inspected for architectural concepts, UI patterns, or synthetic test fixtures only; zero code or runtime dependency imported.
- `defer-license-review` — Deferred until R2/R3 and gated on formal legal/license review (e.g., AGPLv3 copyleft boundary or platform/maintenance constraints).
- `reject` — Not approved for integration.

| Candidate | URL | Verified License | Pinned Version / Revision | Integration Approach | Maintenance / Platform / Security Notes | AI-Free Confirmation |
|---|---|---|---|---|---|---|
| **decoderesearch/circuit-tracer** | https://github.com/decoderesearch/circuit-tracer | MIT | Reference only (no pin) | `reference-only` | Upstream is a Python/PyTorch neural mechanistic interpretability library. Used **strictly** for conceptual inspiration (attribution graph pruning, annotation, counterfactual UX). **Zero** code, neural algorithms, or PyTorch dependencies imported. | Confirmed (not imported; zero Python/PyTorch/LLM deps) |
| **anthropics/attribution-graphs-frontend** | https://github.com/anthropics/attribution-graphs-frontend | MIT | Archived 2025-04-03 (read-only) | `reference-only` | Archived research companion UI; unmaintained. Used strictly as a visual/UX exploration reference for large DAG inspection patterns. Do not vendor or fork; build SystemCircuit UI cleanly on `@xyflow/react`. | Confirmed (reference only; no AI runtime) |
| **open-telemetry/opentelemetry-collector** | https://github.com/open-telemetry/opentelemetry-collector | Apache-2.0 | Wire protocol (OTLP/HTTP JSON & gRPC); pin release on R1/R2 compose | `external-tool` | CNCF graduated project; actively maintained. Integrate via standard OTLP wire protocol (no Go code embedded in Rust core). Enforce payload size, depth, cardinality, and localhost/TLS boundaries per `SECURITY.md`. | Confirmed |
| **open-telemetry/opentelemetry-rust** | https://github.com/open-telemetry/opentelemetry-rust | Apache-2.0 | Deferred to R1 (`opentelemetry` / `opentelemetry-otlp` pin at R1) | `adopt` | Active CNCF Rust SDK; API stabilizing toward 1.0 (expect minor breaking upgrades). Will be adopted in `crates/sdk` and `crates/ingest` in R1; M0 uses native OTLP JSON schemas and `tracing`. | Confirmed |
| **open-telemetry/opentelemetry-dotnet** | https://github.com/open-telemetry/opentelemetry-dotnet | Apache-2.0 | Deferred to R1 (`OpenTelemetry` NuGet >= 1.9 pin at R1) | `adopt` | Mature, production-grade CNCF .NET SDK built on `System.Diagnostics.ActivitySource`. Adopted in `sdk/dotnet` (R1) for zero-FFI C# migration dogfood telemetry export over OTLP. | Confirmed |
| **tokio-rs/tracing** | https://github.com/tokio-rs/tracing | MIT | `tracing 0.1.44`, `tracing-subscriber 0.3.23` (`Cargo.lock`) | `adopt` | Core Rust ecosystem instrumentation maintained by Tokio team. Actively maintained, low security risk. Keep pure domain crates (`contracts`, `graph`, `analysis`, `simulation`) free of subscriber/IO initialization. | Confirmed |
| **petgraph/petgraph** | https://github.com/petgraph/petgraph | MIT OR Apache-2.0 | `petgraph 0.7.1` (`Cargo.lock`) | `adopt` | Standard Rust graph library; pure Rust, `no_std`-friendly core, actively maintained. Used in `crates/graph` for temporal activity DAG primitives. Enforce graph node/edge caps to prevent DoS on untrusted telemetry. | Confirmed |
| **xyflow/xyflow** | https://github.com/xyflow/xyflow | MIT (core); proprietary (Pro examples) | Deferred to R1/R2 (`@xyflow/react` v12 pin at UI init) | `adopt` | Actively maintained interactive graph UI library. **License guardrail**: adopt **only** the MIT-licensed open-source core (`@xyflow/react`); strictly forbid copying or bundling paid `xyflow Pro` templates/examples. Enforce safe HTML/text escaping on all graph attributes. | Confirmed |
| **jaegertracing/jaeger** | https://github.com/jaegertracing/jaeger | Apache-2.0 | Optional wire/JSON import (pin on R2/R4 adapter) | `external-tool` | CNCF graduated tracing backend; actively maintained. Optional trace import adapter and comparison baseline via OTLP/JSON export formats; not a required runtime dependency. | Confirmed |
| **grafana/tempo** | https://github.com/grafana/tempo | **AGPL-3.0** (v0.7.0+; Apache-2.0 only <= v0.6.0) | None (not adopted in M0–R2) | `defer-license-review` | **Copyleft risk (AGPLv3)**. Never link, vendor, or bundle Tempo code into SystemCircuit. If optional query integration is added in R4, it must be strictly over Tempo's external HTTP/TraceQL API as a user-operated external service, gated on legal review. | Confirmed |
| **plasma-umass/coz** | https://github.com/plasma-umass/coz | BSD-2-Clause | None (not adopted) | `defer-license-review` | **Platform & maintenance risk**: Linux (`perf_event_open`) and macOS (`kperf`) only — **no native Windows support** (WSL2 workaround only); academic project with low maintenance cadence; bundled sample apps may have mixed licenses. Study causal profiling methodology only; do not depend on Coz in core or cross-platform R1–R3 runners. | Confirmed |
| **py-why/dowhy** | https://github.com/py-why/dowhy | MIT | None (not adopted in core) | `reference-only` | Python statistical causal inference library (active under PyWhy/LF AI & Data). Heavy Python scientific stack (`numpy`/`scipy`/`pandas`). Not permitted as a core runtime dependency; optional offline statistical validation reference only. | Confirmed (classical causal statistics; not integrated into runtime) |
| **chaos-mesh/chaos-mesh** | https://github.com/chaos-mesh/chaos-mesh | Apache-2.0 | None (optional R3/R4) | `external-tool` | CNCF incubating Kubernetes chaos platform. High blast-radius security risk: requires cluster privileges. Strictly prohibited by default per `SECURITY.md`; optional R3/R4 external runner only behind signed/approved experiment manifests, non-prod sandboxes, and explicit rollback/abort guardrails. | Confirmed |
| **grafana/k6** | https://github.com/grafana/k6 | **AGPL-3.0** | None (external CLI only in R3) | `defer-license-review` | **Copyleft risk (AGPLv3)**. Permissible to run as an unmodified, user-installed external CLI executable for local/CI load generation, provided SystemCircuit never links Go packages, embeds, modifies, or redistributes k6 binaries. Formal license review required before shipping any k6 runner adapter in R3. | Confirmed |
| **bheisler/criterion.rs** | https://github.com/bheisler/criterion.rs | Apache-2.0 OR MIT | Deferred to R1/R2 (`[dev-dependencies]` pin) | `adopt` | Standard Rust microbenchmarking harness. Dev-only dependency (never shipped in release binaries). Transitive plotters/regex deps stay isolated to `dev-dependencies`. | Confirmed |
| **dotnet/BenchmarkDotNet** | https://github.com/dotnet/BenchmarkDotNet | MIT | Deferred to R1/R2 (`.NET` test/bench project only) | `adopt` | Official .NET Foundation microbenchmarking harness; actively maintained. Dev/benchmark-only tooling for C#-to-Rust migration dogfood comparison. | Confirmed |
| **flamegraph-rs/flamegraph** | https://github.com/flamegraph-rs/flamegraph | Apache-2.0 OR MIT | None (optional external CLI) | `external-tool` | Actively maintained Rust CPU profiling CLI (`cargo-flamegraph`). Optional external developer tool; relies on `perf` (Linux), DTrace (macOS), or `blondie`/ETW (Windows). Not a runtime dependency. | Confirmed |
| **open-telemetry/opentelemetry-demo** | https://github.com/open-telemetry/opentelemetry-demo | Apache-2.0 | Reference fixtures (pin commit SHA when importing synthetic traces) | `reference-only` | Official OpenTelemetry multi-service synthetic demo. Approved source for sanitized synthetic OTLP reference fixtures; never deploy full demo stack as a required CI dependency for M0–R2. | Confirmed |

---

## 2. Pinned M0 Workspace Crates Audit (`Cargo.toml` / `Cargo.lock`)

Verified directly against `Cargo.toml`, `Cargo.lock`, and Cargo registry crate manifests on 2026-11-29.

| Crate | Pinned Version (`Cargo.lock`) | Verified License | Repository | Approach | Transitive / Security Notes | AI-Free |
|---|---|---|---|---|---|---|
| `serde` | `1.0.229` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde | `adopt` | Industry-standard Rust serialization; `derive` proc-macro audited widely. | Yes |
| `serde_json` | `1.0.154` | `MIT OR Apache-2.0` | https://github.com/serde-rs/json | `adopt` | Enforce input size and recursion depth limits when parsing untrusted OTLP JSON (`SECURITY.md`). | Yes |
| `schemars` | `0.8.22` | `MIT` | https://github.com/GREsau/schemars | `adopt` | JSON Schema generation for contract types; deterministic output. | Yes |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` | https://github.com/dtolnay/thiserror | `adopt` | Minimal derive macro for structured error types; zero runtime overhead. | Yes |
| `petgraph` | `0.7.1` | `MIT OR Apache-2.0` | https://github.com/petgraph/petgraph | `adopt` | Core DAG primitives; pair with explicit node/edge/depth limits. | Yes |
| `tracing` | `0.1.44` | `MIT` | https://github.com/tokio-rs/tracing | `adopt` | Structured diagnostics facade; zero runtime I/O by itself. | Yes |
| `tracing-subscriber` | `0.3.23` | `MIT` | https://github.com/tokio-rs/tracing | `adopt` | JSON/env-filter subscriber for CLI/server; ensure sensitive attributes are redacted before logging. | Yes |
| `tokio` | `1.54.1` | `MIT` | https://github.com/tokio-rs/tokio | `adopt` | Async runtime confined to I/O crates (`ingest`, `server`, `cli`); excluded from pure core crates. | Yes |
| `axum` | `0.8.9` | `MIT` | https://github.com/tokio-rs/axum | `adopt` | HTTP server framework; bind localhost by default, enforce body size limits (`DefaultBodyLimit`), and disallow unauthenticated remote exposure per `SECURITY.md`. | Yes |
| `clap` | `4.6.10` | `MIT OR Apache-2.0` | https://github.com/clap-rs/clap | `adopt` | CLI argument parser with `derive` feature; actively maintained. | Yes |
| `sha2` | `0.10.9` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/hashes | `adopt` | RustCrypto SHA-256 for canonical artifact/evidence ledger hashing. | Yes |
| `hex` | `0.4.3` | `MIT OR Apache-2.0` | https://github.com/KokaKiwi/rust-hex | `adopt` | Minimal hex encoding for SHA-256 digests and trace/span IDs. | Yes |
| `jsonschema` | `0.28.3` | `MIT` | https://github.com/Stranger6667/jsonschema | `adopt` | Configured with `default-features = false` in `Cargo.toml` (confining `jsonschema` to `dev-dependencies` and removing `reqwest` completely from `Cargo.lock`). | Yes |
| `flate2` | `1.0` | `MIT OR Apache-2.0` | https://github.com/rust-lang/flate2-rs | `adopt` | Streaming bounded gzip decompression in `crates/ingest` (`max_decompress_ratio = 20`) to defeat gzip bombs. | Yes |
| `prost` | `0.13` | `Apache-2.0` | https://github.com/tokio-rs/prost | `adopt` | Pure-Rust OTLP v1 binary `ExportTraceServiceRequest` decoding in `crates/ingest`. | Yes |

---

## 3. Transitive Dependency License & Security Summary (`Cargo.lock`)

- **Total external crates in `Cargo.lock`**: `177`
- **Copyleft (GPL / AGPL / LGPL / MPL / SSPL) crates found**: **`0`**
- **AI / ML / LLM runtime crates found**: **`0`**
- **License breakdown (164 unpacked registry manifests inspected)**:
  - `MIT OR Apache-2.0` / `Apache-2.0 OR MIT` / `MIT/Apache-2.0` / `Apache-2.0/MIT`: `99`
  - `MIT`: `39`
  - `Unicode-3.0` (`icu_*`, `litemap`, `potential_utf`, `tinystr`, `writeable`, `yoke*`, `zerofrom*`, `zerotrie`, `zerovec*`): `18`
  - `Unlicense OR MIT` (`aho-corasick`, `memchr`): `2`
  - `Apache-2.0` (`sync_wrapper 1.0.2`): `1`
  - `MIT-0` (`borrow-or-share 0.2.4`): `1`
  - `BSD-2-Clause OR Apache-2.0 OR MIT` (`zerocopy 0.8.66`): `1`
  - `Apache-2.0 OR BSL-1.0` (`ryu 1.0.23` — Apache-2.0 elected): `1`
  - `(MIT OR Apache-2.0) AND Unicode-3.0` (`unicode-ident 1.0.27`): `1`
  - `MIT AND BSD-3-Clause` (`matchit 0.8.4` via `axum`): `1`
- **Target-specific / unpacked crates in `Cargo.lock` (13)**:
  - `bumpalo 3.20.4`, `js-sys 0.3.107`, `r-efi 6.0.0`, `rustversion 1.0.23`, `valuable 0.1.1`, `wasi 0.11.1+wasi-snapshot-preview1`, `wasm-bindgen*` (5 crates), `web-sys 0.3.107`, `zerocopy-derive 0.8.66`.
  - These were not unpacked in the Windows x86_64 Cargo cache because they are wasm/wasi/efi target-specific or inactive optional dependencies. All 13 are standard Rust ecosystem crates under permissive licenses (`MIT`/`Apache-2.0`/`Apache-2.0 WITH LLVM-exception`), and must be automatically verified across all target triples once `cargo-deny` is enabled in CI.

---

## 4. Open Risks & Follow-Up Actions

1. **Automated CI License & Vulnerability Gate**: **Done** — `deny.toml` (`version = 2`) and `EmbarkStudios/cargo-deny-action@v2` (`check advisories licenses bans sources`) + CycloneDX SBOM generation are active in `.github/workflows/ci.yml`.
2. **`jsonschema` Transitive HTTP Client**: **Done** — `jsonschema` uses `default-features = false` in `Cargo.toml` and `reqwest` is banned in `deny.toml` (**0** occurrences in `Cargo.lock`).
3. **AGPLv3 Isolation (`grafana/tempo`, `grafana/k6`)**: Enforce hard process/wire-protocol isolation in `ADR-0006`; require explicit legal review before adding any k6 runner or Tempo query adapter in R3/R4.
4. **`xyflow` Open-Core Boundary**: Document in `ui/README.md` (R1) that only MIT-licensed `@xyflow/react` packages may be installed; `xyflow Pro` code is prohibited.
5. **Coz Platform Limitation**: `plasma-umass/coz` does not support native Windows. Any causal profiling or virtual-speedup experiments in SystemCircuit must be implemented cross-platform in Rust (`crates/simulation`, `crates/experiments`) rather than depending on Coz.
