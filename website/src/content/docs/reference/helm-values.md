---
title: Helm values
description: Every value in the SystemCircuit Helm chart with its default and effect, and the render-time guards that refuse unsafe or broken configurations.
---

The chart is in [`deploy/helm/systemcircuit/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/deploy/helm/systemcircuit). Chart version `0.1.0`, app version `0.1.0-alpha.0`. Values are in [`values.yaml`](https://github.com/Manish0Jha/SystemCircuit/blob/main/deploy/helm/systemcircuit/values.yaml); validation is in [`templates/_helpers.tpl`](https://github.com/Manish0Jha/SystemCircuit/blob/main/deploy/helm/systemcircuit/templates/_helpers.tpl).

:::caution
The chart passes `helm lint` and `helm template` checks in CI but has not been installed on a real cluster. See [Status](/SystemCircuit/operate/status/).
:::

The default values do not render: `auth.provider` is `bearer` and no API keys Secret is configured. Set `auth.bearer.existingSecret` or `auth.bearer.keysJson` (or switch to `oidc`) for a first install. See [Kubernetes with Helm](/SystemCircuit/guides/kubernetes-helm/).

## Image and pod

| Value | Default | Effect |
| --- | --- | --- |
| `replicaCount` | `1` | Server replicas when autoscaling is off. Must be `1` with `storage.provider=local`. |
| `image.repository` | `ghcr.io/manish0jha/systemcircuit` | Image for server and worker. |
| `image.pullPolicy` | `IfNotPresent` | Pull policy. |
| `image.tag` | `""` | Tag; empty means `.Chart.AppVersion` (`0.1.0-alpha.0`). |
| `imagePullSecrets` | `[]` | Pull secrets for server and worker pods. |
| `nameOverride` | `""` | Overrides the chart name in resource names. |
| `fullnameOverride` | `""` | Overrides the full resource name. |
| `serviceAccount.create` | `true` | Create a ServiceAccount. |
| `serviceAccount.annotations` | `{}` | Annotations for workload identity, for example `eks.amazonaws.com/role-arn`, `azure.workload.identity/client-id`, `iam.gke.io/gcp-service-account`. |
| `serviceAccount.name` | `""` | Name to use; empty means the full name (or `default` when `create` is false). |
| `podAnnotations` | `{}` | Annotations on server and worker pods. |
| `podSecurityContext` | non-root UID/GID `10001`, `fsGroup: 10001`, `seccompProfile: RuntimeDefault` | Pod security context for server and worker. |
| `securityContext` | `allowPrivilegeEscalation: false`, `readOnlyRootFilesystem: true`, drop `ALL` | Container security context. An `emptyDir` is mounted at `/tmp`. |
| `resources` | requests `1000m` CPU, `1Gi`; limits `4000m`, `4Gi` | Server container resources. |
| `livenessProbe` | GET `/v1/health` on port `http`, initial delay 5 s, period 10 s | Server liveness probe. |
| `readinessProbe` | GET `/v1/health` on port `http`, initial delay 3 s, period 5 s | Server readiness probe. |

## Service and ingress

| Value | Default | Effect |
| --- | --- | --- |
| `service.type` | `ClusterIP` | Service type. |
| `service.port` | `80` | Service port, forwarded to the container port named `http`. |
| `ingress.enabled` | `false` | Render an Ingress. |
| `ingress.className` | `""` | `ingressClassName`. |
| `ingress.annotations` | `{}` | Ingress annotations. |
| `ingress.hosts` | one host `systemcircuit.local`, path `/`, `Prefix` | Host and path rules, all routed to the Service. |
| `ingress.tls` | `[]` | TLS entries (`hosts`, `secretName`). |

## Server

| Value | Default | Effect |
| --- | --- | --- |
| `server.bindAddress` | `"0.0.0.0"` | Host part of `sc serve --bind`. |
| `server.port` | `8090` | Port of `--bind` and of the container port `http`. |
| `server.allowNonLoopback` | `true` | Adds `--allow-non-loopback`. Pods must bind a non-loopback address to be reachable. |
| `server.storePath` | `"/data/runs"` | Store path and mount path when `storage.provider=local`. |

The server container runs `sc serve --bind <bindAddress>:<port> --store <store URI> --events <events URI>` plus the auth and rate-limit flags below.

## Storage

| Value | Default | Effect |
| --- | --- | --- |
| `storage.provider` | `"local"` | `local`, `aws_s3`, `s3_compatible`, `azure_blob`, or `gcp_gcs`. |
| `storage.local.persistence.enabled` | `true` | Use a PersistentVolumeClaim; `false` uses an `emptyDir` (data lost on restart). |
| `storage.local.persistence.storageClass` | `""` | StorageClass; empty uses the cluster default. |
| `storage.local.persistence.accessMode` | `ReadWriteOnce` | PVC access mode. |
| `storage.local.persistence.size` | `50Gi` | PVC size. |
| `storage.aws_s3.bucket` | `""` | Required for `aws_s3`. |
| `storage.aws_s3.region` | `"us-east-1"` | Rendered as `?region=`. |
| `storage.aws_s3.prefix` | `"systemcircuit/runs"` | Key prefix. |
| `storage.aws_s3.existingSecret` | `""` | Secret loaded with `envFrom` (for example `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`). Prefer IRSA. |
| `storage.s3_compatible.endpoint` | `"https://minio.storage.svc.cluster.local:9000"` | Required for `s3_compatible`. Rendered as `?endpoint=`. |
| `storage.s3_compatible.bucket` | `"systemcircuit-runs"` | Required for `s3_compatible`. |
| `storage.s3_compatible.region` | `"us-east-1"` | Rendered as `?region=` (`us-east-1` if empty). |
| `storage.s3_compatible.prefix` | `""` | Key prefix. |
| `storage.s3_compatible.existingSecret` | `""` | Secret loaded with `envFrom`. |
| `storage.azure_blob.storageAccount` | `""` | Required for `azure_blob`. |
| `storage.azure_blob.container` | `"systemcircuit-runs"` | Required for `azure_blob`. |
| `storage.azure_blob.prefix` | `"runs"` | Blob prefix. |
| `storage.azure_blob.existingSecret` | `""` | Secret loaded with `envFrom`. Prefer Azure workload identity. |
| `storage.gcp_gcs.bucket` | `""` | Required for `gcp_gcs`. |
| `storage.gcp_gcs.prefix` | `"systemcircuit/runs"` | Object prefix. |
| `storage.gcp_gcs.existingSecret` | `""` | Secret loaded with `envFrom`. Prefer GKE workload identity. |

Rendered `--store` values:

| Provider | Rendered value |
| --- | --- |
| `local` | `server.storePath` |
| `aws_s3` | `s3://<bucket>[/<prefix>][?region=<region>]` |
| `s3_compatible` | `s3://<bucket>[/<prefix>]?region=<region>&endpoint=<endpoint>` |
| `azure_blob` | `azblob://<storageAccount>/<container>[/<prefix>]` |
| `gcp_gcs` | `gcs://<bucket>[/<prefix>]` |

Leading and trailing `/` are stripped from prefixes. See [Storage URIs](/SystemCircuit/reference/storage-uris/).

## Event bus

`eventBus` renders two URIs: the lifecycle events URI (`--events` on server and worker) and the ingest URI (`--from` on the worker). They must resolve to different destinations.

| Value | Default | Effect |
| --- | --- | --- |
| `eventBus.provider` | `"in_memory"` | `in_memory`, `nats`, `kafka`, `azure_event_hubs`, `azure_event_grid`, `aws_sqs`, or `gcp_pubsub`. |
| `eventBus.nats.host` | `"nats.nats.svc.cluster.local:4222"` | NATS `host:port` (a `nats://` prefix is stripped). |
| `eventBus.nats.subject` | `"systemcircuit.events"` | Lifecycle events subject. |
| `eventBus.nats.ingestSubject` | `"systemcircuit.traces.ingest"` | Worker ingest subject. |
| `eventBus.nats.existingSecret` | `""` | Secret with `SYSTEMCIRCUIT_NATS_*` variables. |
| `eventBus.kafka.brokers` | `["kafka-bootstrap.kafka.svc.cluster.local:9092"]` | Bootstrap brokers, joined with `,`. |
| `eventBus.kafka.topic` | `"systemcircuit.events"` | Lifecycle events topic. |
| `eventBus.kafka.ingestTopic` | `"systemcircuit.traces.ingest"` | Worker ingest topic. |
| `eventBus.kafka.groupId` | `"systemcircuit-workers"` | Rendered as `?group_id=` on the ingest URI. |
| `eventBus.kafka.existingSecret` | `""` | Secret with `SYSTEMCIRCUIT_KAFKA_*` variables. |
| `eventBus.azure_event_hubs.namespace` | `""` | Required for `azure_event_hubs`. |
| `eventBus.azure_event_hubs.eventHubName` | `"systemcircuit-events"` | Lifecycle events hub. |
| `eventBus.azure_event_hubs.ingestEventHubName` | `"systemcircuit-traces"` | Worker ingest hub. |
| `eventBus.azure_event_hubs.consumerGroup` | `"$Default"` | Rendered as `?consumer_group=`. |
| `eventBus.azure_event_hubs.existingSecret` | `""` | Secret with `SYSTEMCIRCUIT_EVENTHUBS_CONNECTION_STRING` (required in practice). |
| `eventBus.azure_event_grid.topicEndpoint` | `""` | Required for `azure_event_grid`. `https://`, `http://`, or `eventgrid://` prefixes are stripped. |
| `eventBus.azure_event_grid.existingSecret` | `""` | Secret with `SYSTEMCIRCUIT_EVENTGRID_KEY` or `SYSTEMCIRCUIT_EVENTGRID_TOKEN`. |
| `eventBus.aws_sqs.region` | `"us-east-1"` | Required for `aws_sqs`. |
| `eventBus.aws_sqs.accountId` | `""` | Required for `aws_sqs`. Quote it to keep it a string. |
| `eventBus.aws_sqs.queueName` | `"systemcircuit-events"` | Lifecycle events queue. |
| `eventBus.aws_sqs.ingestQueueName` | `"systemcircuit-traces-ingest"` | Worker ingest queue. |
| `eventBus.aws_sqs.existingSecret` | `""` | Secret with AWS credentials. Prefer IRSA. |
| `eventBus.gcp_pubsub.projectId` | `""` | Required for `gcp_pubsub`. |
| `eventBus.gcp_pubsub.topic` | `"systemcircuit-events"` | Lifecycle events topic. |
| `eventBus.gcp_pubsub.ingestTopic` | `"systemcircuit-traces"` | Worker ingest topic. |
| `eventBus.gcp_pubsub.ingestSubscription` | `"systemcircuit-workers"` | Worker subscription. |
| `eventBus.gcp_pubsub.existingSecret` | `""` | Secret with `GOOGLE_OAUTH_ACCESS_TOKEN`. On GKE, workload identity is used instead. |

Only the `existingSecret` of the selected storage provider and the selected event bus provider are mounted with `envFrom`. See [Event bus URIs](/SystemCircuit/reference/event-bus-uris/).

## Authentication

| Value | Default | Effect |
| --- | --- | --- |
| `auth.provider` | `"bearer"` | `bearer` or `oidc`. `none` is refused at render time. |
| `auth.bearer.existingSecret` | `""` | Pre-created Secret holding the keys file. Set exactly one of this and `keysJson`. |
| `auth.bearer.secretKey` | `"keys.json"` | Key inside the Secret. Mounted at `/etc/systemcircuit/api-keys/keys.json`. |
| `auth.bearer.keysJson` | `""` | Inline keys JSON (`{"keys":[...]}`, hashes only). The chart creates `<fullname>-api-keys` and adds a checksum annotation so pods restart when it changes. |
| `auth.oidc.issuerUrl` | `""` | Required for `oidc`. Must be `https://` (or loopback `http://`). |
| `auth.oidc.audience` | `"systemcircuit-api"` | Required for `oidc`. |
| `auth.oidc.tenantClaim` | `"tenant_id"` | `--oidc-tenant-claim`. |
| `auth.oidc.scopesClaim` | `"scope"` | `--oidc-scopes-claim`. |

The chart has no value for `--require-scopes`.

## Rate limiting

| Value | Default | Effect |
| --- | --- | --- |
| `rateLimit.rps` | `2000` | `--rate-limit-rps`, per tenant and per pod. `0` or empty omits the flag. |
| `rateLimit.burst` | `4000` | `--rate-limit-burst`. `0` or empty omits the flag. |

## Worker

| Value | Default | Effect |
| --- | --- | --- |
| `worker.enabled` | `false` | Render a `<fullname>-worker` Deployment running `sc worker`. |
| `worker.from` | `""` | Explicit `--from` URI; overrides the `eventBus.<provider>.ingest*` values. |
| `worker.replicaCount` | `1` | Worker replicas. Must be `1` for Kafka or Event Hubs ingest. |
| `worker.tenant` | `"local"` | `--tenant`. |
| `worker.format` | `"auto"` | `--format`. |
| `worker.resources` | requests `250m`, `256Mi`; limits `1000m`, `1Gi` | Worker container resources. |

The worker container runs `sc worker --from <ingest URI> --events <events URI> --store <store URI> --tenant <tenant> --format <format>`. `--max-messages` is not set, so the worker runs until stopped. The worker has no probes and no Service.

## Autoscaling and disruption budget

| Value | Default | Effect |
| --- | --- | --- |
| `autoscaling.enabled` | `false` | Render an HPA (`autoscaling/v2`) for the server and drop `replicas` from the Deployment. |
| `autoscaling.minReplicas` | `3` | HPA minimum. |
| `autoscaling.maxReplicas` | `40` | HPA maximum. |
| `autoscaling.targetCPUUtilizationPercentage` | `65` | CPU target; empty omits the metric. |
| `autoscaling.targetMemoryUtilizationPercentage` | `75` | Memory target; empty omits the metric. |
| `autoscaling.behavior` | scale up 100% per 30 s (window 30 s); scale down 20% per 60 s (window 300 s) | HPA `behavior` block, copied as is. |
| `podDisruptionBudget.enabled` | `true` | Render a PDB, but only when more than one server replica is guaranteed (`replicaCount > 1`, or `autoscaling.minReplicas > 1` with autoscaling). |
| `podDisruptionBudget.minAvailable` | `1` | PDB `minAvailable`. |

With `storage.provider=local`, the Deployment uses the `Recreate` strategy because a ReadWriteOnce volume cannot be attached to old and new pods at once.

## Render-time guards

`helm install` and `helm template` fail with these messages. Each one is a `fail` or `required` call in the templates.

### Storage

| Condition | Message |
| --- | --- |
| Unknown storage provider | `Unsupported storage.provider "<p>" (supported: local, aws_s3, s3_compatible, azure_blob, gcp_gcs)` |
| `aws_s3` without bucket | `storage.aws_s3.bucket is required when storage.provider=aws_s3` |
| `s3_compatible` without bucket | `storage.s3_compatible.bucket is required when storage.provider=s3_compatible` |
| `s3_compatible` without endpoint | `storage.s3_compatible.endpoint is required when storage.provider=s3_compatible` |
| `azure_blob` without account | `storage.azure_blob.storageAccount is required when storage.provider=azure_blob` |
| `azure_blob` without container | `storage.azure_blob.container is required when storage.provider=azure_blob` |
| `gcp_gcs` without bucket | `storage.gcp_gcs.bucket is required when storage.provider=gcp_gcs` |
| `local` with autoscaling | `storage.provider=local is a single ReadWriteOnce volume and cannot be shared by autoscaled replicas. Set autoscaling.enabled=false, or use a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs) to scale out.` |
| `local` with `replicaCount > 1` | `storage.provider=local is a single ReadWriteOnce volume; replicaCount=<n> is not supported. Set replicaCount=1, or use a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs) to scale out.` |

### Authentication

| Condition | Message |
| --- | --- |
| Unknown auth provider | `Unsupported auth.provider "<p>" (supported: bearer, oidc, none)` |
| `none` with `allowNonLoopback: true` | `Refusing to render: server.allowNonLoopback=true is forbidden with auth.provider=none. Configure auth.provider=bearer or auth.provider=oidc.` |
| `none` in any other case | `Refusing to render: auth.provider=none is not supported in Kubernetes. ...` |
| `bearer` with both `keysJson` and `existingSecret` | `Set only one of auth.bearer.keysJson and auth.bearer.existingSecret.` |
| `bearer` with neither | `auth.provider=bearer needs an API keys file. Either create a Secret and set auth.bearer.existingSecret ...` (includes the expected JSON shape and a hashing command) |
| `keysJson` is not `{"keys":[...]}` | `auth.bearer.keysJson must be a JSON object of the form {"keys":[{"sha256":"<64-hex>","tenant_id":"...","subject":"...","scopes":[...]}]}` |
| `oidc` without issuer | `auth.oidc.issuerUrl is required when auth.provider=oidc` |
| `oidc` with non-https issuer | `auth.oidc.issuerUrl must use https:// (plain http:// is only accepted for loopback hosts); got "<url>"` |
| `oidc` without audience | `auth.oidc.audience is required when auth.provider=oidc` |

### Event bus

| Condition | Message |
| --- | --- |
| Unknown provider | `Unsupported eventBus.provider "<p>" (supported: in_memory, nats, kafka, azure_event_hubs, azure_event_grid, aws_sqs, gcp_pubsub)` |
| `nats` without host or subject | `eventBus.nats.host is required when eventBus.provider=nats` / `eventBus.nats.subject (lifecycle events subject) is required when eventBus.provider=nats` |
| `kafka` without brokers or topic | `eventBus.kafka.brokers must be non-empty when eventBus.provider=kafka` / `eventBus.kafka.topic (lifecycle events topic) is required when eventBus.provider=kafka` |
| `azure_event_hubs` without namespace or hub | `eventBus.azure_event_hubs.namespace is required ...` / `eventBus.azure_event_hubs.eventHubName (lifecycle events hub) is required ...` |
| `azure_event_grid` without endpoint | `eventBus.azure_event_grid.topicEndpoint is required when eventBus.provider=azure_event_grid` |
| `aws_sqs` without region, account, or queue | `eventBus.aws_sqs.region is required ...` / `eventBus.aws_sqs.accountId is required ...` / `eventBus.aws_sqs.queueName (lifecycle events queue) is required ...` |
| `gcp_pubsub` without project or topic | `eventBus.gcp_pubsub.projectId is required ...` / `eventBus.gcp_pubsub.topic (lifecycle events topic) is required ...` |

### Worker (only when `worker.enabled=true`)

| Condition | Message |
| --- | --- |
| `storage.provider=local` | `worker.enabled=true requires a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs): the worker runs in a separate pod and cannot share the server's local ReadWriteOnce volume.` |
| No pull-based source (`in_memory` or `azure_event_grid` without `worker.from`) | `worker.enabled=true but eventBus.provider=<p> has no pull-based ingest source. Use nats, kafka, azure_event_hubs, aws_sqs or gcp_pubsub, or set worker.from explicitly.` |
| Missing ingest name | `eventBus.<provider>.ingest... is required for the worker (or set worker.from)` |
| Kafka or Event Hubs ingest with `worker.replicaCount > 1` | `worker.replicaCount=<n> is not supported for Kafka / Event Hubs ingest: the worker tracks partition offsets itself (no broker-side consumer-group rebalancing), so every replica would read every partition. Use worker.replicaCount=1.` |
| Ingest and events resolve to the same destination | `Refusing to render: worker --from (<from>) and --events (<events>) resolve to the same destination, so the worker would consume its own lifecycle events. ...` |

For the last check, query strings are ignored, and for `pubsub://` the subscription segment is ignored, so `kafka://b/t?group_id=g` and `kafka://b/t` count as the same destination.

## Example

```yaml
storage:
  provider: aws_s3
  aws_s3:
    bucket: my-systemcircuit-runs
    region: eu-west-1
serviceAccount:
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/systemcircuit
auth:
  provider: bearer
  bearer:
    existingSecret: systemcircuit-api-keys
eventBus:
  provider: kafka
  kafka:
    brokers: ["kafka-0.kafka:9092"]
worker:
  enabled: true
replicaCount: 2
```

The image must contain the Cargo features the values need. The default `Dockerfile` build includes `cloud-storage,oidc,event-buses`. See [Cargo features](/SystemCircuit/reference/cargo-features/).
