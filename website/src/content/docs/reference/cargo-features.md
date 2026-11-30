---
title: Cargo features
description: Each optional Cargo feature, what it enables, the dependencies it adds, and the toolchain each needs. The default build has no network crates.
---

All cloud storage, event bus, and OIDC support is behind opt-in Cargo features. With no features, `sc` is an offline binary: no cloud SDKs, no `reqwest`, no TLS stack, and no C code.

Features are defined in [`crates/cli/Cargo.toml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/cli/Cargo.toml), which forwards them to [`crates/server/Cargo.toml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/Cargo.toml) and [`crates/store/Cargo.toml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/store/Cargo.toml). Build the CLI with them like this:

```bash
cargo build --release -p systemcircuit-cli --features "cloud-storage,oidc,event-buses"
```

## Feature list

| Feature | Enables | Key dependencies added | Notes |
| --- | --- | --- | --- |
| *(default)* | Everything except the items below: import, analysis, `sc serve` with local storage, bearer auth, `memory://` events | none beyond `axum`, `tokio`, `serde`, `clap` | Builds on the MSRV (Rust 1.89). |
| `cloud-object-store` | Shared `object_store` adapter used by the three storage features | `object_store` 0.14, `tokio`, `futures-util` | Implied by each `cloud-*` feature; no backend on its own. |
| `cloud-aws` | `s3://` storage (AWS S3 and S3-compatible endpoints) | `object_store/aws` | Compiles C (see below). |
| `cloud-azure` | `azblob://` storage | `object_store/azure` | Compiles C. |
| `cloud-gcp` | `gcs://` storage | `object_store/gcp` | Compiles C. |
| `cloud-storage` | `cloud-aws` + `cloud-azure` + `cloud-gcp` | all of the above | Umbrella. |
| `nats` | `nats://` publisher and worker source (JetStream) | `async-nats` 0.53 (ring), `futures-util` | Pure Rust. |
| `kafka` | `kafka://` publisher and worker source | `rskafka` 0.6, `rustls` 0.23 (ring provider), `rustls-native-certs` | Pure Rust; no `librdkafka`. |
| `eventhubs` | `eventhubs://` publisher and worker source (Kafka protocol) | same as `kafka` | Implies `kafka`. |
| `eventgrid` | `eventgrid://` publisher (push only) | `reqwest` 0.13 (rustls) | Compiles C. |
| `sqs` | `sqs://` publisher and worker source | `aws-config` 1.x, `aws-sdk-sqs` 1.x | Needs Rust 1.94+ and compiles C. |
| `pubsub` | `pubsub://` publisher and worker source (REST API) | `reqwest` 0.13, `base64` | Compiles C. |
| `event-buses` | `nats` + `kafka` + `eventhubs` + `eventgrid` + `sqs` + `pubsub` | all of the above | Umbrella. Needs Rust 1.94+. |
| `oidc` | `sc serve --auth oidc` (OIDC discovery, JWKS, RS256/ES256) | `jsonwebtoken` 9, `reqwest` 0.13 | Compiles C. |

There is no feature for bearer API-key auth, rate limiting, or the HTTP API; those are always built.

## Toolchain requirements

| Build | Minimum Rust | C toolchain |
| --- | --- | --- |
| Default (no features) | 1.89 (`rust-version` in the workspace) | not needed |
| `nats`, `kafka`, `eventhubs` only | 1.89 | not needed |
| Any of `cloud-aws`, `cloud-azure`, `cloud-gcp`, `cloud-storage`, `eventgrid`, `pubsub`, `oidc` | 1.89 | needed |
| `sqs` or `event-buses` | 1.94 | needed |

Why a C toolchain: `reqwest` 0.13's `rustls` support uses the `aws-lc-rs` crypto provider, and the AWS SDK used by `sqs` does too. `aws-lc-sys` compiles C with the `cc` crate and can fall back to CMake. On Debian or Ubuntu, install `cmake` and `clang` (the Docker builder does). For other platforms, see the `aws-lc-rs` build requirements.

Why Rust 1.94 for `sqs`: the locked `aws-sdk-sqs` and `aws-smithy-*` crates require it. `rust-version = "1.89"` holds only for builds without `sqs`.

## Checking what a binary contains

`sc plugins` and `GET /v1/plugins` always list every scheme, whether or not its feature was compiled in. To check a binary, use a URI that needs the feature; a missing feature fails at startup with a message that names it:

```text
unsupported operation: aws-s3 storage backend is disabled in this build; recompile with Cargo feature 'cloud-aws' (or 'cloud-storage')
unsupported operation: NATS JetStream event bus support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)
unsupported operation: OIDC auth requires Cargo feature `oidc`
```

## Prebuilt artifacts

| Artifact | Features |
| --- | --- |
| Release `sc-linux-x86_64`, `sc-macos-arm64`, `sc-macos-x86_64`, `sc-windows-x86_64` | none (default) |
| Release `sc-linux-x86_64-cloud` | `cloud-storage,oidc,event-buses` |
| Docker image (`Dockerfile`, `ARG CARGO_FEATURES`) | `cloud-storage,oidc,event-buses` by default; pass `--build-arg CARGO_FEATURES=""` for an offline build |

Release artifacts are built by `.github/workflows/release.yml` on `v*` tags. See [Installation](/SystemCircuit/start/installation/) and [Docker](/SystemCircuit/guides/docker/).

## Supply-chain checks

- CI checks that the default build of `systemcircuit-cli` pulls no network crates.
- `cargo deny check` (configuration in `deny.toml`) passes with all features enabled. `deny.toml` allows `CDLA-Permissive-2.0` for `webpki-roots` and limits the `reqwest` ban to `systemcircuit-server` and `object_store`.
- All crates use `#![forbid(unsafe_code)]`.
