---
title: Environment variables
description: Every environment variable SystemCircuit reads, which Cargo feature reads it, and what it does, plus the SC_IT_* integration test switches.
---

SystemCircuit has no configuration file and no general-purpose environment settings. Environment variables are used only for broker and cloud credentials, emulator endpoints, and integration tests. A default build (no Cargo features) reads none of the variables on this page.

The list below comes from every `std::env::var`, `env_nonempty`, and `env_truthy` call under [`crates/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/crates), plus the standard credential chains of the libraries the cloud features use.

:::note
Values are trimmed, and an empty value counts as unset. Switch variables (`*_TLS`) are on when set to `1` or `true` (any case).
:::

## Event bus variables

| Variable | Feature | Purpose |
| --- | --- | --- |
| `SYSTEMCIRCUIT_NATS_TOKEN` | `nats` | Token authentication. Takes precedence over user and password. |
| `SYSTEMCIRCUIT_NATS_USER` | `nats` | Username; used only when `SYSTEMCIRCUIT_NATS_PASSWORD` is also set. |
| `SYSTEMCIRCUIT_NATS_PASSWORD` | `nats` | Password for `SYSTEMCIRCUIT_NATS_USER`. |
| `SYSTEMCIRCUIT_NATS_TLS` | `nats` | Require TLS for the NATS connection. |
| `SYSTEMCIRCUIT_KAFKA_TLS` | `kafka` | Use TLS (OS root certificates) for `kafka://` brokers. |
| `SYSTEMCIRCUIT_KAFKA_SASL_USERNAME` | `kafka` | SASL/PLAIN username; used only with the password. |
| `SYSTEMCIRCUIT_KAFKA_SASL_PASSWORD` | `kafka` | SASL/PLAIN password. |
| `SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING` | `eventhubs` | Required for Azure Event Hubs. Sent as the SASL/PLAIN password with username `$ConnectionString`, over TLS to port 9093. |
| `SYSTEMCIRCUIT_EVENTHUBS_BROKER` | `eventhubs` | Override the broker address (for example an emulator). Disables the connection-string requirement and TLS unless `SYSTEMCIRCUIT_EVENTHUBS_TLS` is set. |
| `SYSTEMCIRCUIT_EVENTHUBS_TLS` | `eventhubs` | Use TLS with `SYSTEMCIRCUIT_EVENTHUBS_BROKER`. |
| `SYSTEMCIRCUIT_EVENTGRID_KEY` | `eventgrid` | Topic access key, sent as the `aeg-sas-key` header. Takes precedence over the token. |
| `SYSTEMCIRCUIT_EVENTGRID_TOKEN` | `eventgrid` | Entra ID bearer token. Not refreshed; stops working when it expires (about one hour). |
| `AWS_ENDPOINT_URL` | `sqs` | Custom SQS endpoint, for example `http://127.0.0.1:4566` for LocalStack. |
| `PUBSUB_EMULATOR_HOST` | `pubsub` | Pub/Sub emulator `host:port` (or full `http://` URL). Switches to plain HTTP with no credentials. |
| `GOOGLE_OAUTH_ACCESS_TOKEN` | `pubsub` | Static OAuth 2.0 access token. Not refreshed. Ignored when `PUBSUB_EMULATOR_HOST` is set. |
| `GCE_METADATA_HOST` | `pubsub` | Metadata server host for access tokens. Default `metadata.google.internal`. Used when neither of the two variables above is set; tokens are refreshed 60 seconds before expiry. |

With `eventgrid` and neither key nor token set, the server prints a warning and publishes without authentication.

## Cloud storage and AWS SDK variables

The cloud storage features build their clients with the `object_store` crate's `from_env()` builders, and the `sqs` feature uses the AWS SDK default chain. Those libraries read their own standard variables; SystemCircuit does not rename or filter them. The ones most often needed:

| Variable | Read by | Purpose |
| --- | --- | --- |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` | `cloud-aws`, `sqs` | Static AWS credentials. |
| `AWS_WEB_IDENTITY_TOKEN_FILE`, `AWS_ROLE_ARN` | `cloud-aws`, `sqs` | Web identity (EKS IRSA). Set by EKS when the ServiceAccount is annotated. |
| `AWS_REGION`, `AWS_DEFAULT_REGION` | `sqs`; `cloud-aws` (see note) | Region. |
| `AZURE_STORAGE_ACCOUNT_KEY` | `cloud-azure` | Storage account key. |
| `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_FEDERATED_TOKEN_FILE` | `cloud-azure` | Azure workload identity. Set by AKS when workload identity is enabled. |
| `GOOGLE_SERVICE_ACCOUNT`, `GOOGLE_APPLICATION_CREDENTIALS` | `cloud-gcp` | Service account key file path. Without one, the GCE metadata server is used. |

For the complete list, see the `object_store` builder documentation for `AmazonS3Builder::from_env`, `MicrosoftAzureBuilder::from_env`, and `GoogleCloudStorageBuilder::from_env`, and the AWS SDK for Rust credential provider chain.

:::caution
For `s3://` URIs the region always comes from the URI (`?region=`, default `us-east-1`), so `AWS_REGION` and `AWS_DEFAULT_REGION` do not affect S3 storage. They do affect SQS. The account and container for `azblob://` and the bucket for `s3://` and `gcs://` also come from the URI, overriding any `AZURE_STORAGE_ACCOUNT_NAME` or bucket variable.
:::

Credentials are never accepted in storage URIs. See [Storage URIs](/SystemCircuit/reference/storage-uris/).

## Variables that are not read

| Variable | Note |
| --- | --- |
| `RUST_LOG` | Set to `info` in the Docker image, but no SystemCircuit crate reads it. Server and worker messages go to stderr unconditionally. |
| `STORAGE_EMULATOR_HOST` | Read only by the GCS integration test, not by `sc serve` or `sc worker`. |

## Integration test variables

These are read only by the opt-in tests in `crates/store/tests/cloud_object_store_it.rs` and `crates/server/tests/event_buses_it.rs`. Each `SC_IT_<NAME>` switch is off unless set to `1` (the event-bus switches also accept `true`). A switch that is on in a build without the matching feature makes the test panic with a message naming the feature.

### Storage tests (`cloud_object_store_it`)

| Variable | Default | Purpose |
| --- | --- | --- |
| `SC_IT_MINIO` | off | Run the S3-compatible round trip (feature `cloud-aws`). |
| `SC_IT_MINIO_ENDPOINT` | `http://127.0.0.1:9000` | S3-compatible endpoint. CI uses LocalStack at `http://127.0.0.1:4566`. |
| `SC_IT_MINIO_BUCKET` | `systemcircuit-test` | Bucket name. |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` | `minioadmin` | Test credentials. |
| `SC_IT_AZURITE` | off | Run the Azure Blob round trip against Azurite (feature `cloud-azure`). |
| `SC_IT_AZURITE_ENDPOINT` | `http://127.0.0.1:10000/devstoreaccount1` | Azurite blob endpoint. |
| `SC_IT_AZURITE_CONTAINER` | `systemcircuit-test` | Container name. |
| `AZURE_STORAGE_ACCOUNT_NAME`, `AZURE_STORAGE_ACCOUNT_KEY` | Azurite well-known account and key | Test credentials. |
| `SC_IT_GCS` | off | Run the GCS round trip against fake-gcs-server (feature `cloud-gcp`). |
| `STORAGE_EMULATOR_HOST` | `http://127.0.0.1:4443` | fake-gcs-server endpoint. |
| `SC_IT_GCS_BUCKET` | `systemcircuit-test` | Bucket name. |

### Event bus tests (`event_buses_it`)

| Variable | Default | Purpose |
| --- | --- | --- |
| `SC_IT_NATS` | off | Run the NATS JetStream worker scenario (feature `nats`). |
| `SC_IT_NATS_URL` | `127.0.0.1:4222` | NATS `host:port`. |
| `SC_IT_KAFKA` | off | Run the Kafka worker scenario (feature `kafka`). |
| `SC_IT_KAFKA_BROKER` | `127.0.0.1:9092` | Kafka or Redpanda broker. |
| `SC_IT_KAFKA_TOPIC` | `sc-it-traces` | Ingest topic. |
| `SC_IT_KAFKA_EVENTS_TOPIC` | `sc-it-events` | Lifecycle events topic. |
| `SC_IT_SQS` | off | Run the SQS worker scenario (feature `sqs`). Uses `AWS_ENDPOINT_URL`. |
| `SC_IT_SQS_URI` | `sqs://us-east-1/000000000000/sc-it-traces` | Ingest queue URI. |
| `SC_IT_SQS_EVENTS_URI` | `sqs://us-east-1/000000000000/sc-it-events` | Lifecycle events queue URI. |
| `SC_IT_PUBSUB` | off | Run the Pub/Sub worker scenario (feature `pubsub`). Uses `PUBSUB_EMULATOR_HOST`. |
| `SC_IT_PUBSUB_URI` | `pubsub://sc-it-project/sc-it-traces/sc-it-sub` | Ingest URI. |
| `SC_IT_PUBSUB_EVENTS_URI` | `pubsub://sc-it-project/sc-it-events/sc-it-events-sub` | Lifecycle events URI. |
| `SC_IT_EVENTHUBS` | off | Run the Event Hubs worker scenario (feature `eventhubs`). Uses `SYSTEMCIRCUIT_EVENTHUBS_BROKER`. |
| `SC_IT_EVENTHUBS_URI` | `eventhubs://sc-it-ns/sc-it-hub` | Ingest URI. |
| `SC_IT_EVENTHUBS_EVENTS_URI` | `eventhubs://sc-it-ns/sc-it-events` | Lifecycle events URI. |

The CI workflow also sets `SC_IT_NATS_EVENTS_SUBJECT`, which no test reads.

Example run against local emulators:

```bash
SC_IT_KAFKA=1 SC_IT_KAFKA_BROKER=127.0.0.1:9092 \
  cargo test -p systemcircuit-server --features kafka --test event_buses_it
```

See [Testing](/SystemCircuit/contribute/testing/) for how to start the emulators.
