# SystemCircuit Examples

Runnable polyglot examples demonstrating canonical OpenTelemetry operation annotations, sensitive-key telemetry guards, cross-language migration analysis, and end-to-end `sc` CLI workflows.

## Index

| Example | Language / Runtime | What It Demonstrates | Quick Run |
| --- | --- | --- | --- |
| [`quickstart-node`](./quickstart-node/README.md) | Node.js (ESM) | `@systemcircuit/sdk` (`OperationAnnotation`, `withOperationSpan`, `trySetSafeAttribute`, `isSensitiveKey`), e-commerce checkout span tree, sensitive-key blocking | `node examples/quickstart-node/index.mjs` |
| [`quickstart-python`](./quickstart-python/README.md) | Python 3.10+ | `systemcircuit_sdk` (`OperationAnnotation`, `operation_span`, `try_set_safe_attribute`, `is_sensitive_key`), checkout span tree, PII/secret key rejection | `python examples/quickstart-python/app.py` |
| [`quickstart-cli`](./quickstart-cli/README.md) | PowerShell / Bash + `sc` CLI | Full CLI workflow: `version`, `plugins`, multi-vendor `import`, `graph`, `compare`, `simulate`, `prune`, `view`, and `experiment plan` | `pwsh -File examples/quickstart-cli/walkthrough.ps1` |
| [`synthetic-order-csharp`](./synthetic-order-csharp/SyntheticOrderCSharp.sln) | C# (.NET 10) | Baseline ASP.NET Core synthetic order service instrumented with `ActivitySource` and canonical `systemcircuit.operation.id` attributes | `dotnet test examples/synthetic-order-csharp/SyntheticOrderCSharp.sln` |
| [`synthetic-order-rust`](./synthetic-order-rust/Cargo.toml) | Rust (Axum) | Candidate Rust synthetic order service instrumented with `tracing` + OTLP export for C# -> Rust migration parity and performance comparison | `cargo test --manifest-path examples/synthetic-order-rust/Cargo.toml` |

## Prerequisites

- **CLI (`sc`)**: Rust toolchain (`cargo build -p systemcircuit-cli` or `cargo run -p systemcircuit-cli -- ...`)
- **Node.js quickstart**: Node.js 20+ (imports directly from `sdk/node/dist/index.js`; rebuild with `npm --prefix sdk/node run build` if needed)
- **Python quickstart**: Python 3.10+ (imports `systemcircuit_sdk` directly from `sdk/python/src` if not installed via `pip`)
- **Synthetic order apps**: .NET 10 SDK for C#, Rust toolchain for Rust

## Safety & Epistemic Guarantees

All examples follow SystemCircuit core guarantees:
- **Zero-trust telemetry**: sensitive keys (`authorization`, `cookie`, `password`, `token`, `secret`, `connection_string`, `user_id`, `body`, `payload`) are rejected before reaching spans.
- **Deterministic outputs**: canonical JSON with sorted keys and explicit provenance (`OBSERVED`, `DERIVED`, `SIMULATED`, `EXPERIMENTAL`).
- **Read-only by default**: controlled experiment manifests are evaluated with `sc experiment plan` and denied by default unless explicitly approved within policy bounds.
