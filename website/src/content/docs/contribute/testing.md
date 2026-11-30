---
title: Testing
description: The exact checks CI runs on SystemCircuit, how to run them locally, how to run the cloud emulator tests, and how to fuzz.
---

Every pull request to `main` runs the jobs in [`.github/workflows/ci.yml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/.github/workflows/ci.yml). CI also runs on pushes to `main` and `feat/**` branches and can be started by hand. This page lists each job and the commands to reproduce it on your machine.

## Rust: default features

Job `rust`, on stable Rust:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Clippy warnings fail the build.

## Rust: all features

Job `rust-all-features` builds every optional backend (cloud storage, event buses, OIDC). You need Rust 1.94 or later and a C compiler for this. See [development setup](/SystemCircuit/contribute/development-setup/).

```bash
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

Tests that need a live emulator are skipped unless their `SC_IT_*` variables are set, so this job runs without Docker.

## Supply chain

Job `supply-chain` runs [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny) through `EmbarkStudios/cargo-deny-action`, which passes `--all-features` by default, so the optional cloud dependency graph is audited too:

```bash
cargo deny --all-features check advisories licenses bans sources
```

The same job then asserts that the default `sc` build is offline. It fails if `reqwest`, `hyper-rustls`, `rustls`, `object_store`, any `aws-*` crate, `async-nats`, `rskafka`, or `jsonwebtoken` appears in the normal dependency tree:

```bash
cargo tree -e normal -p systemcircuit-cli --prefix none \
  | grep -E '^(reqwest|hyper-rustls|rustls|object_store|aws-[a-z-]+|async-nats|rskafka|jsonwebtoken) v'
```

That command should print nothing. Finally, the job generates a CycloneDX SBOM with `cargo cyclonedx` and uploads it as a build artifact. The policy behind these checks is described in [governance](/SystemCircuit/contribute/governance/).

## Helm chart

Job `helm-lint`:

```bash
helm lint deploy/helm/systemcircuit --set auth.bearer.existingSecret=sc-api-keys
```

It then renders the chart with `helm template` for several provider combinations (local, AWS S3 with Kafka and OIDC, S3-compatible with NATS, Azure Blob with Event Hubs, GCS with Pub/Sub, S3 with SQS). It also checks that the chart refuses unsafe settings, for example `auth.provider=none`, bearer auth without keys, an `http://` OIDC issuer, local storage with autoscaling or several replicas, and a worker that reads from its own events destination. Copy the full matrix from the workflow file if you change the chart. See [Helm values](/SystemCircuit/reference/helm-values/).

## SDKs, reference app, and UI

| Job | Toolchain | Commands |
| :--- | :--- | :--- |
| `dotnet` | .NET 10 | `dotnet build` and `dotnet test` with `--configuration Release` for `examples/synthetic-order-csharp` and `sdk/dotnet/SystemCircuit.Sdk.sln` |
| `ui` | Node 22 | `cd ui && npm ci && npm run build` |
| `sdk-node` | Node 22 | `cd sdk/node && npm ci && npm test` |
| `sdk-python` | Python 3.12 | `cd sdk/python && PYTHONPATH=src python -m unittest discover -s tests -v` |
| `sdk-go` | Go 1.22 | `cd sdk/go && go test -v ./...` |
| `sdk-java` | JDK 17 (Temurin) | `cd sdk/java && mvn -B test` |
| `sdk-cpp` | CMake, C++17 | `cmake -S sdk/cpp -B sdk/cpp/build`, `cmake --build sdk/cpp/build`, `ctest --test-dir sdk/cpp/build --output-on-failure` |

For example, the .NET job:

```bash
dotnet build examples/synthetic-order-csharp --configuration Release
dotnet test examples/synthetic-order-csharp --configuration Release --no-build
dotnet build sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release
dotnet test sdk/dotnet/SystemCircuit.Sdk.sln --configuration Release --no-build
```

## Cloud emulator integration tests

Job `cloud-integration` starts Azurite, `tustvold/fake-gcs-server`, NATS with JetStream, Redpanda, LocalStack (S3 and SQS), and the Google Pub/Sub emulator with `docker run`, provisions buckets, queues, topics, and subscriptions, then runs:

```bash
cargo test --workspace --all-features --test cloud_object_store_it --test event_buses_it -- --nocapture
```

The tests are in `crates/store/tests/cloud_object_store_it.rs` and `crates/server/tests/event_buses_it.rs`. Each backend runs only when its `SC_IT_*` variable is `1`.

:::note
These tests use emulators. Passing them does not prove the code works against real AWS, Azure, or GCP. Running them against real services is one of the most useful [contributions](/SystemCircuit/contribute/overview/) you can make.
:::

### Run them locally

You need Docker and Rust 1.94 or later. These commands come from section 5 of [`docs/dev/CLOUD-BUILD-REPORT.md`](https://github.com/Manish0Jha/SystemCircuit/blob/main/docs/dev/CLOUD-BUILD-REPORT.md). They are written for bash; in PowerShell, set variables with `$env:NAME="value"`.

Start the emulators:

```bash
docker run -d --name sc-nats      -p 4222:4222 nats:2-alpine -js
docker run -d --name sc-redpanda  -p 9092:9092 redpandadata/redpanda:latest redpanda start \
  --overprovisioned --smp 1 --memory 1G --check=false \
  --kafka-addr PLAINTEXT://0.0.0.0:9092 --advertise-kafka-addr PLAINTEXT://127.0.0.1:9092
docker run -d --name sc-localstack -p 4566:4566 -e SERVICES=sqs,s3 localstack/localstack:4
docker run -d --name sc-pubsub    -p 8085:8085 gcr.io/google.com/cloudsdktool/google-cloud-cli:emulators \
  gcloud beta emulators pubsub start --host-port=0.0.0.0:8085 --project=sc-it-project
docker run -d --name sc-azurite   -p 10000:10000 mcr.microsoft.com/azure-storage/azurite \
  azurite-blob --blobHost 0.0.0.0 --loose
# object_store's GCS client needs this fork (upstream rejects its XML-API uploads)
docker run -d --name sc-gcs       -p 4443:4443 tustvold/fake-gcs-server \
  -scheme http -backend memory -public-host 127.0.0.1:4443
```

Provision topics, queues, buckets, and subscriptions once the containers are up:

```bash
docker exec sc-redpanda rpk topic create sc-it-traces sc-it-events -p 3
curl -s "http://127.0.0.1:4566/?Action=CreateQueue&QueueName=sc-it-traces"
curl -s "http://127.0.0.1:4566/?Action=CreateQueue&QueueName=sc-it-events"
curl -s -X PUT http://127.0.0.1:4566/systemcircuit-test                      # S3 bucket
PS=http://127.0.0.1:8085/v1/projects/sc-it-project
for pair in sc-it-traces:sc-it-sub sc-it-events:sc-it-events-sub; do
  t=${pair%%:*}; sub=${pair##*:}
  curl -s -X PUT "$PS/topics/$t"
  curl -s -X PUT "$PS/subscriptions/$sub" -H 'content-type: application/json' \
    -d "{\"topic\":\"projects/sc-it-project/topics/$t\"}"
done
curl -s -X POST http://127.0.0.1:4443/storage/v1/b -H 'content-type: application/json' \
  -d '{"name":"systemcircuit-test"}'
```

Create the Azurite container `systemcircuit-test` with `az storage container create` and the well-known `devstoreaccount1` development connection string. The exact command is in the `cloud-integration` job of `ci.yml`.

Run the event-bus tests:

```bash
SC_IT_NATS=1 SC_IT_NATS_URL=127.0.0.1:4222 \
SC_IT_KAFKA=1 SC_IT_KAFKA_BROKER=127.0.0.1:9092 \
SC_IT_SQS=1 AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test \
  AWS_DEFAULT_REGION=us-east-1 \
  SC_IT_SQS_URI=sqs://us-east-1/000000000000/sc-it-traces \
  SC_IT_SQS_EVENTS_URI=sqs://us-east-1/000000000000/sc-it-events \
SC_IT_PUBSUB=1 PUBSUB_EMULATOR_HOST=127.0.0.1:8085 \
  cargo test -p systemcircuit-server --features nats,kafka,sqs,pubsub --test event_buses_it -- --test-threads=1
```

The Pub/Sub test reads `SC_IT_PUBSUB_URI` and `SC_IT_PUBSUB_EVENTS_URI`; CI sets them to `pubsub://sc-it-project/sc-it-traces/sc-it-sub` and `pubsub://sc-it-project/sc-it-events/sc-it-events-sub`. The Kafka test uses the topics `sc-it-traces` and `sc-it-events` unless you set `SC_IT_KAFKA_TOPIC` and `SC_IT_KAFKA_EVENTS_TOPIC`.

Run the Event Hubs code path against Redpanda over plaintext (this is not a test of real Azure):

```bash
SC_IT_EVENTHUBS=1 SYSTEMCIRCUIT_EVENTHUBS_BROKER=127.0.0.1:9092 \
  SC_IT_EVENTHUBS_URI=eventhubs://sc-it-ns/sc-it-traces \
  SC_IT_EVENTHUBS_EVENTS_URI=eventhubs://sc-it-ns/sc-it-events \
  cargo test -p systemcircuit-server --features eventhubs --test event_buses_it it_eventhubs
```

Run the storage tests. The S3 test is named after MinIO but runs against LocalStack S3, because MinIO images can no longer be pulled:

```bash
SC_IT_MINIO=1 SC_IT_MINIO_ENDPOINT=http://127.0.0.1:4566 SC_IT_MINIO_BUCKET=systemcircuit-test \
  AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1 \
SC_IT_AZURITE=1 SC_IT_AZURITE_ENDPOINT=http://127.0.0.1:10000/devstoreaccount1 \
  SC_IT_AZURITE_CONTAINER=systemcircuit-test \
SC_IT_GCS=1 STORAGE_EMULATOR_HOST=http://127.0.0.1:4443 SC_IT_GCS_BUCKET=systemcircuit-test \
  cargo test -p systemcircuit-store --features cloud-storage --test cloud_object_store_it -- --test-threads=1
```

If a test fails, check the container logs with `docker logs <name>`.

## Fuzzing

The [`fuzz/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/fuzz) directory has two `cargo-fuzz` targets for untrusted input:

- `fuzz_ingest_otlp` feeds raw JSON, OTLP Protobuf, and gzip payloads to the ingest normalizer with bounded limits, including the 20:1 decompression-ratio cap.
- `fuzz_contracts_json` deserializes, validates, and canonically re-serializes the v1 contract types.

`libFuzzer` needs a nightly toolchain and works best on Linux, macOS, or WSL2:

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
cargo +nightly fuzz run fuzz_ingest_otlp -- -max_total_time=60
cargo +nightly fuzz run fuzz_contracts_json -- -max_total_time=60
```

Fuzzing is not part of CI. A deterministic 60-case adversarial corpus test, `adversarial_fuzz_corpus_never_panics` in `crates/ingest/tests/ingest_otlp.rs`, runs with every `cargo test`.

## Writing tests

- Put unit tests next to the code and integration tests in the crate's `tests/` directory.
- Use synthetic fixtures from `fixtures/`. Never commit real traces.
- Gate any test that needs an external service on an `SC_IT_*` variable so the default `cargo test` stays offline.
- When you fix a bug, add a test that fails without the fix.
