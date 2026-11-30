---
title: CloudEvents
description: CloudEvents 1.0 types, extension attributes, and payloads SystemCircuit emits and accepts, and which types are skipped or rejected on ingest.
---

SystemCircuit uses the CNCF CloudEvents 1.0 JSON format in two directions:

- **Outbound lifecycle events**: published by `sc serve` and `sc worker` to the `--events` broker when runs are imported, imports fail, comparisons finish, or simulations finish.
- **Inbound telemetry envelopes**: accepted by `POST /v1/events/cloudevents` and by `sc worker` from its `--from` broker.

The definitions are in [`crates/server/src/events.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/src/events.rs) and [`crates/server/src/spi.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/src/spi.rs) (`CloudEventV1`).

## Event types

| Type | Direction | Emitted by | When |
| --- | --- | --- | --- |
| `io.systemcircuit.run.imported` | outbound | server, worker | A run was stored (`POST /v1/traces`, a finished `/v1/imports` or CloudEvents job, or a worker message). |
| `io.systemcircuit.import.failed` | outbound | server, worker | An asynchronous import job failed, or the worker rejected a message permanently. |
| `io.systemcircuit.comparison.completed` | outbound | server | `POST /v1/comparisons` finished. |
| `io.systemcircuit.simulation.completed` | outbound | server | `POST /v1/simulations` finished. |
| `io.systemcircuit.trace.ingest` | inbound | your producer | Telemetry to import. Any other non-lifecycle type is accepted too. |

## Envelope attributes

| Attribute | Required | Rules |
| --- | --- | --- |
| `specversion` | yes | Must be `"1.0"`. |
| `id` | yes | Non-empty, no NUL bytes. |
| `source` | yes | Non-empty, no NUL bytes. Outbound events use `urn:systemcircuit:server`. |
| `type` | yes | Non-empty, no NUL bytes. |
| `data` | yes | Inbound: a JSON object, a JSON array, or a non-empty string holding the telemetry file. Numbers, booleans, and `null` are rejected. |
| `datacontenttype` | no | Outbound events set `application/json`. Not interpreted on ingest. |
| `subject` | no | Outbound events set a resource path (see below). |
| `time` | no | Outbound events set the current UTC time, `YYYY-MM-DDTHH:MM:SSZ`. |

`data_base64` is not supported; binary payloads (OTLP Protobuf) must be sent to `POST /v1/traces` or `/v1/imports` instead.

## Extension attributes

| Extension | Inbound meaning | Outbound value |
| --- | --- | --- |
| `systemcircuitformat` | Adapter for `data`: `auto`, `otlp`, `datadog`, `elastic`, `grafana`, `newrelic`, `kusto`, `splunk`, `chronicle`. Must be non-empty if present. Default: `auto` on HTTP, the worker's `--format` on the worker. | not set |
| `systemcircuitrunid` | Run ID to store the telemetry under. Must match `[A-Za-z0-9._-]+`. | The run the event is about |
| `systemcircuittenantid` | Must match `[A-Za-z0-9._-]+`. Optional. If present, it must name the tenant the event is imported into: on the worker, a value different from `--tenant` rejects the message; on `POST /v1/events/cloudevents`, a value different from the authenticated tenant is rejected with `403 TENANT_MISMATCH`. The tenant always comes from the worker's `--tenant` or the request's credential, never from the event. | The tenant the event belongs to |

## Ingest handling

| Event | `POST /v1/events/cloudevents` | `sc worker` |
| --- | --- | --- |
| Lifecycle type (`run.imported`, `import.failed`, `comparison.completed`, `simulation.completed`) | Rejected: `400 LIFECYCLE_EVENT_NOT_INGESTIBLE` | Acknowledged and skipped; counted in `messages_skipped` |
| Valid envelope, other type | Accepted as an import job (`202`) | Imported |
| `systemcircuittenantid` names another tenant | Rejected: `403 TENANT_MISMATCH` | Rejected; `import.failed` published, message acknowledged |
| Invalid envelope (bad `specversion`, empty `id`) | `400 VALIDATION_ERROR` | Treated as a raw telemetry payload, not as an envelope |
| Message that is not a CloudEvent at all | Plain-text `400` or `422` from the JSON parser | Whole message body imported as telemetry |

The lifecycle check exists to prevent feedback loops: an Event Grid subscription or a shared topic could otherwise route `run.imported` back into ingest.

On the worker, if neither `systemcircuitrunid` nor a run ID is supplied, the run ID is `worker-<first 24 hex chars of the payload SHA-256>`. A redelivered message therefore maps to the same run and is acknowledged as a duplicate.

## Inbound example

```json
{
  "specversion": "1.0",
  "id": "4b1d8a5e-9c55-4b0b-9a9a-0d0b6d1f6a10",
  "source": "urn:example:ci",
  "type": "io.systemcircuit.trace.ingest",
  "datacontenttype": "application/json",
  "systemcircuitformat": "otlp",
  "systemcircuitrunid": "checkout-build-1842",
  "data": { "resourceSpans": [] }
}
```

Send it to the server:

```bash
curl -sS -X POST http://127.0.0.1:8090/v1/events/cloudevents \
  -H "Content-Type: application/cloudevents+json" \
  -H "Authorization: Bearer $KEY" \
  --data-binary @event.json
```

## Outbound events

### io.systemcircuit.run.imported

```json
{
  "specversion": "1.0",
  "id": "evt-import-job-1796025014697529",
  "source": "urn:systemcircuit:server",
  "type": "io.systemcircuit.run.imported",
  "datacontenttype": "application/json",
  "subject": "runs/import-1796025014697529-e1fda745cfb4",
  "time": "2026-11-29T07:50:23Z",
  "systemcircuitrunid": "import-1796025014697529-e1fda745cfb4",
  "systemcircuittenantid": "acme",
  "data": {
    "job_id": "job-1796025014697529",
    "run_id": "import-1796025014697529-e1fda745cfb4",
    "tenant_id": "acme",
    "trace_ids": ["4bf92f3577b34da6a3ce929d0e0e4736"]
  }
}
```

`data.job_id` is present only for asynchronous imports. Event IDs by origin: `evt-import-<job_id>` (import job), `evt-otlp-<seq>` (`POST /v1/traces`), `evt-worker-imported-<run_id>` (worker).

### io.systemcircuit.import.failed

```json
{
  "type": "io.systemcircuit.import.failed",
  "id": "evt-import-failed-job-1796025014697530",
  "subject": "jobs/job-1796025014697530",
  "data": {
    "job_id": "job-1796025014697530",
    "run_id": "ce-1796025014697530-57bc3a530fb2",
    "tenant_id": "acme",
    "error": "validation error: telemetry payload produced zero traces"
  }
}
```

Worker failures use ID `evt-worker-failed-<run_id>`, subject `runs/<run_id>`, and omit `job_id`. If the message could not be parsed into a run, the run ID is `worker-invalid-<24 hex chars>`.

### io.systemcircuit.comparison.completed

```json
{
  "type": "io.systemcircuit.comparison.completed",
  "id": "evt-comparison-<seq>",
  "subject": "comparisons/csharp-v1..rust-v1",
  "systemcircuitrunid": "rust-v1",
  "data": {
    "report_id": "...",
    "baseline_run_id": "csharp-v1",
    "candidate_run_id": "rust-v1",
    "tenant_id": "acme",
    "operation_count": 12,
    "warning_count": 0
  }
}
```

### io.systemcircuit.simulation.completed

```json
{
  "type": "io.systemcircuit.simulation.completed",
  "id": "evt-simulation-<seq>",
  "subject": "runs/baseline-v1/graphs/4bf92f3577b34da6a3ce929d0e0e4736",
  "data": {
    "run_id": "baseline-v1",
    "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
    "tenant_id": "acme",
    "baseline_critical_path_ns": 120000000,
    "simulated_critical_path_ns": 95000000,
    "predicted_savings_ns": 25000000
  }
}
```

The abbreviated examples omit `specversion`, `source`, `datacontenttype`, `time`, and `systemcircuittenantid`, which are always set as in the first example.

## Wire format per broker

All brokers carry the full JSON envelope (structured mode).

| Broker | How the envelope is sent |
| --- | --- |
| NATS JetStream | Message payload |
| Kafka, Event Hubs | Record value; the event ID is the record key and picks the partition by hash |
| Event Grid | HTTPS POST body with `content-type: application/cloudevents+json` |
| SQS | Message body |
| Pub/Sub | Base64 `data`, with attributes `ce-id`, `ce-source`, `ce-type`, `ce-specversion` |

## Delivery guarantees

- Server lifecycle events are best effort. They are queued (capacity 1,024) and dropped with a log line when the queue is full or the broker fails. They are never retried.
- The worker publishes `run.imported` or `import.failed` after it has decided a message's outcome. A publish failure is logged and does not block acknowledgement.

See [Event bus URIs](/SystemCircuit/reference/event-bus-uris/) for broker configuration.
