---
title: Development setup
description: Install the toolchains, clone and build SystemCircuit, run the sc CLI and the web explorer, and find your way around the repository.
---

This page gets you from a fresh machine to a working build. You only need the toolchains for the parts you plan to change.

## Toolchains

The versions below match what CI uses in [`.github/workflows/ci.yml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/.github/workflows/ci.yml).

| Area | You need | Notes |
| :--- | :--- | :--- |
| Rust workspace (default features) | Rust 1.89 or later, with `rustfmt` and `clippy` | `rust-version = "1.89"` in `Cargo.toml`. CI uses the latest stable. |
| Rust with the `sqs` feature, or `--all-features` | Rust 1.94 or later | The locked AWS SDK crates need rustc 1.94+. The `Dockerfile` builds with `rust:1.94`. |
| Rust cloud features (`sqs`, `eventgrid`, `pubsub`, `oidc`, cloud storage) | A C compiler (CMake and Clang help) | These pull `aws-lc-rs`, which compiles C code. |
| Web explorer (`ui/`) and this website (`website/`) | Node.js 22 | CI uses Node 22 for `ui/`. |
| .NET SDK and the C# reference app | .NET 10 SDK | |
| Python SDK | Python 3.12 | |
| Go SDK | Go 1.22 | |
| Java SDK | JDK 17 (Temurin) and Maven | |
| C++ SDK | CMake and a C++17 compiler | |
| Helm chart | Helm 3 | For `helm lint` and `helm template`. |
| Emulator integration tests | Docker | See [testing](/SystemCircuit/contribute/testing/). |
| Supply-chain check (optional) | `cargo-deny` | `cargo install cargo-deny --locked` |

The default Rust build needs no network, cloud, or TLS crates and no C compiler.

## Clone and build

Fork the repository on GitHub, then clone your fork. To build from the main repository:

```bash
git clone https://github.com/Manish0Jha/SystemCircuit.git
cd SystemCircuit
cargo build --workspace
```

Build the `sc` binary in release mode:

```bash
cargo build -p systemcircuit-cli --release
```

The binary is `target/release/sc` (`sc.exe` on Windows). To include optional backends, pass features, for example `--features cloud-storage,oidc,event-buses`. See [Cargo features](/SystemCircuit/reference/cargo-features/).

## Run `sc`

You can run the CLI through Cargo without installing it. This imports a synthetic fixture into the local run store (`.systemcircuit/runs` by default) and prints the graph and critical path:

```bash
cargo run -p systemcircuit-cli -- version
cargo run -p systemcircuit-cli -- import ./fixtures/synthetic/otlp/valid_order_trace.otlp.json \
  --run demo-baseline --source-revision v1 --workload-id demo
cargo run -p systemcircuit-cli -- graph --run demo-baseline
```

Start the local server on `127.0.0.1:8090`:

```bash
cargo run -p systemcircuit-cli -- serve
```

See the [CLI reference](/SystemCircuit/reference/cli/) for every command.

## Run the web explorer

The explorer is a React and `@xyflow/react` app in `ui/`. The Vite dev server listens on `127.0.0.1:5173` and proxies `/v1` to `http://127.0.0.1:8090`, so start `sc serve` first in another terminal.

```bash
cd ui
npm ci
npm run dev
```

`npm run build` runs the TypeScript check and a production build, the same as CI. See [web explorer](/SystemCircuit/guides/web-explorer/).

## Run this website

```bash
cd website
npm install
npm run dev
```

See [documentation](/SystemCircuit/contribute/documentation/).

## Repository layout

| Path | Contents |
| :--- | :--- |
| `crates/` | The Rust workspace: `contracts`, `ingest`, `graph`, `analysis`, `simulation`, `store`, `experiments`, `server`, `cli`, and the Rust SDK in `sdk`. |
| `sdk/` | Helper SDKs for `dotnet`, `node`, `python`, `go`, `java`, and `cpp`. |
| `ui/` | The React web explorer. |
| `website/` | This documentation site (Astro Starlight). |
| `deploy/` | The Helm chart (`deploy/helm/systemcircuit/`) and an OpenTelemetry Collector gateway config (`deploy/otel-collector/`). |
| `schemas/` | JSON Schema v1 contracts and `openapi.v1.yaml`. |
| `fixtures/` | Synthetic graph, OTLP, vendor, and migration fixtures. All are synthetic. |
| `examples/` | Quickstarts and the paired synthetic C# (ASP.NET Core) and Rust (Axum) Order APIs. |
| `docs/` | Design docs, decision records in `docs/adr/`, and build reports in `docs/dev/`. |
| `fuzz/` | `cargo-fuzz` targets. |
| `upstream/` | The third-party reuse and license audit. |
| `benchmarks/` | Benchmark methodology. |

The `runs/` directory is git-ignored and holds private evidence from local experiments. Never commit real traces.

## Next steps

- Run the checks CI runs: [testing](/SystemCircuit/contribute/testing/).
- Read the [architecture](/SystemCircuit/learn/architecture/) overview before changing a crate boundary.
