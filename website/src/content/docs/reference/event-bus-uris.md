---
title: Event bus URIs
description: Grammar, defaults, and validation for memory, nats, kafka, eventhubs, eventgrid, sqs, and pubsub broker URIs used by --events and --from.
---

Broker URIs appear in two places:

- `sc serve --events` and `sc worker --events`: where lifecycle CloudEvents are published.
- `sc worker --from`: where telemetry is consumed.

They are parsed by `EventBrokerConfig::from_uri` in [`crates/server/src/spi.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/src/spi.rs).

## Summary

| Scheme | Form | Query parameters | Publish (`--events`) | Consume (`--from`) | Cargo feature |
| --- | --- | --- | --- | --- | --- |
| `memory` | `memory://` | none | yes (in memory only) | yes (no-op) | none |
| `nats` | `nats://<host>[:<port>]/<subject>` | none | yes | yes | `nats` |
| `kafka` | `kafka://<host:port>[,<host:port>...]/<topic>` | `group_id` | yes | yes | `kafka` |
| `eventhubs` | `eventhubs://<namespace>/<event_hub>` | `consumer_group` | yes | yes | `eventhubs` |
| `eventgrid` | `eventgrid://<host>[/<path>]` | `cloudevents_version` | yes | no (push-only) | `eventgrid` |
| `sqs` | `sqs://<region>/<account>/<queue>` or `sqs://<sqs-host>/<account>/<queue>` | `region` | yes | yes | `sqs` |
| `pubsub` | `pubsub://<project>/<topic>[/<subscription>]` | `subscription` | yes | yes | `pubsub` |

`event-buses` enables all six broker features.

## Rules for every URI

- Leading and trailing whitespace is trimmed. Empty values, NUL bytes, `\`, and `#` are rejected.
- The `://` separator is required. Other schemes fail with `unsupported event broker URI scheme '<scheme>' (supported: memory, kafka, eventhubs, eventgrid, sqs, pubsub, nats)`.
- Topic, stream, queue, project, subscription, namespace, and path segments must be safe identifiers: `[A-Za-z0-9._-]+`, not `.`, no `..`.
- Hosts must be safe identifiers too, with an optional non-zero port. Whitespace in hosts is rejected.
- Query strings are `key=value` pairs joined by `&`. A pair without `=`, an empty value, or an unknown key is rejected (`unsupported query parameter '<key>' in <scheme>:// URI`).

## memory://

```text
memory://
```

Nothing may follow the `//`. As `--events`, events are kept in process memory and not delivered anywhere. As `--from`, the worker exits at once with an empty summary.

## nats://

```text
nats://<host>[:<port>]/<subject>
```

- No query parameters (`nats:// URI does not accept query parameters`).
- The path segment is a JetStream subject, for example `systemcircuit.traces.ingest`. It must not contain `/`.
- A stream is created on demand if missing. Its name is the subject with every character other than letters, digits, `-`, and `_` replaced by `_`.
- The worker uses a durable pull consumer named `systemcircuit-worker-<stream name>` with explicit acks and a 120-second ack wait.
- The NATS server must run with JetStream enabled (`nats-server -js`).

```text
nats://nats.nats.svc.cluster.local:4222/systemcircuit.events
```

Credentials and TLS: `SYSTEMCIRCUIT_NATS_TOKEN`, or `SYSTEMCIRCUIT_NATS_USER` plus `SYSTEMCIRCUIT_NATS_PASSWORD`; `SYSTEMCIRCUIT_NATS_TLS=1` requires TLS.

## kafka://

```text
kafka://<host:port>[,<host:port>...]/<topic>[?group_id=<group>]
```

| Parameter | Default | Meaning |
| --- | --- | --- |
| `group_id` | `systemcircuit` | Offset namespace for the worker. Must be a safe identifier. |

- At least one broker is required; the topic must not contain `/`.
- The topic must already exist.
- The worker reads every partition and stores offsets in the run store (`<backend>-offsets/<group>/<topic>/p<partition>` under the worker-state area), not in Kafka. There is no consumer-group rebalancing, so run one worker per `group_id`.
- A message that fails transiently blocks its partition and is retried with backoff from 1 to 60 seconds; other partitions continue.
- Out-of-range offsets reset to the earliest offset.

```text
kafka://kafka-0:9092,kafka-1:9092/systemcircuit.traces.ingest?group_id=sc-workers
```

TLS and SASL/PLAIN: `SYSTEMCIRCUIT_KAFKA_TLS=1`, `SYSTEMCIRCUIT_KAFKA_SASL_USERNAME`, `SYSTEMCIRCUIT_KAFKA_SASL_PASSWORD`. Kafka support uses the pure-Rust `rskafka` client; `librdkafka` is not needed.

## eventhubs://

```text
eventhubs://<namespace>/<event_hub>[?consumer_group=<group>]
```

| Parameter | Default | Meaning |
| --- | --- | --- |
| `consumer_group` | `$Default` | Offset namespace for the worker. `$Default` or a safe identifier. |

- Uses the Event Hubs Kafka endpoint. The broker address is `<namespace>.servicebus.windows.net:9093` when the namespace has no dot, and `<namespace>:9093` when it has one (for example `my-ns.servicebus.windows.net`).
- Requires `SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING` (SASL/PLAIN with username `$ConnectionString`, over TLS). Without it: `Azure Event Hubs requires SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING (namespace or event hub connection string) for SASL/PLAIN authentication`.
- `SYSTEMCIRCUIT_EVENTHUBS_BROKER` overrides the broker (for an emulator); TLS is then on only with `SYSTEMCIRCUIT_EVENTHUBS_TLS=1`.
- Same offset and single-worker rules as `kafka://`.

```text
eventhubs://my-namespace/systemcircuit-traces?consumer_group=sc-workers
```

:::caution
The Event Hubs code path is tested against Redpanda over plaintext. TLS plus SASL against a real Azure namespace has not been verified. See [Status](/SystemCircuit/operate/status/).
:::

## eventgrid://

```text
eventgrid://<host>[:<port>][/<path>...][?cloudevents_version=1.0]
```

| Parameter | Default | Meaning |
| --- | --- | --- |
| `cloudevents_version` | `1.0` | Only `1.0` is accepted. |

- Publishes by HTTPS POST to `https://<host>/<path>`. A trailing `/` is ignored.
- Authentication: `SYSTEMCIRCUIT_EVENTGRID_KEY` (sent as `aeg-sas-key`) or `SYSTEMCIRCUIT_EVENTGRID_TOKEN` (Entra ID bearer token, not refreshed). With neither set, a warning is printed and requests are sent unauthenticated.
- Push-only. `sc worker --from eventgrid://...` fails with ``Azure Event Grid is push-only and cannot be consumed by `sc worker`; configure an Event Grid subscription to push CloudEvents v1.0 to `POST /v1/events/cloudevents` ``.

```text
eventgrid://my-topic.eastus-1.eventgrid.azure.net/api/events
```

## sqs://

```text
sqs://<region>/<account>/<queue>[?region=<region>]
sqs://<sqs-host>[:<port>]/<account>/<queue>[?region=<region>]
```

- If the first segment has no `.`, it is a region and the queue URL becomes `https://sqs.<region>.amazonaws.com/<account>/<queue>`.
- If it has a `.`, it is a host and the queue URL becomes `https://<host>/<account>/<queue>`. The region is taken from a host of the form `sqs.<region>.<...>`, or defaults to `us-east-1`.
- `?region=` overrides the region in both forms.
- `AWS_ENDPOINT_URL` redirects all SQS calls (for LocalStack). Credentials come from the standard AWS SDK chain.
- The worker receives up to 10 messages per call with a 5-second wait. Messages that fail transiently are not deleted and reappear after the visibility timeout; configure a redrive policy.

```text
sqs://us-east-1/123456789012/systemcircuit-traces-ingest
```

## pubsub://

```text
pubsub://<project>/<topic>[/<subscription>][?subscription=<subscription>]
```

- Two or three path segments. The subscription defaults to `<topic>-sub`; a third segment or `?subscription=` overrides it (the query wins).
- Publishing uses the topic; the worker pulls from the subscription.
- Uses the Pub/Sub REST API at `https://pubsub.googleapis.com`, or `PUBSUB_EMULATOR_HOST` (no auth) when set.
- Tokens: `GOOGLE_OAUTH_ACCESS_TOKEN` (static, not refreshed), otherwise the GCE/GKE metadata server (`GCE_METADATA_HOST`, default `metadata.google.internal`), refreshed 60 seconds before expiry.
- Transient failures are nacked for redelivery; configure a dead-letter topic.

```text
pubsub://my-project/systemcircuit-traces/systemcircuit-workers
```

## Worker source and events must differ

`sc worker` refuses to start when `--events` addresses the same destination as `--from`:

| Scheme | Treated as the same destination when |
| --- | --- |
| `kafka` | same topic and at least one broker in common |
| `eventhubs` | same namespace and event hub |
| `sqs` | same queue URL |
| `pubsub` | same project and topic (subscription ignored) |
| `nats` | same URL and subject |

```text
validation error: --events 'kafka://k:9092/t' points at the same topic/queue/subject as --from 'kafka://k:9092/t?group_id=g'; the worker would consume its own lifecycle events. Use a separate destination for --events
```

## Builds without the feature

The URI parses, then opening the broker fails, for example:

```text
unsupported operation: NATS JetStream event bus support is disabled in this build; rebuild with `--features nats` (or `--features event-buses`)
unsupported operation: `sc worker` broker kafka (feature `kafka`) is disabled in this build; rebuild with `--features event-buses` (or the specific broker feature)
```

All broker operations (connect, publish, metadata fetch) time out after 15 seconds. See [Worker and event buses](/SystemCircuit/guides/worker-and-event-buses/) and [CloudEvents](/SystemCircuit/reference/cloudevents/).
