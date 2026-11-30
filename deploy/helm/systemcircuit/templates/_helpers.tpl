{{/*
Expand the name of the chart.
*/}}
{{- define "systemcircuit.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/*
Create a default fully qualified app name.
We truncate at 63 chars because some Kubernetes name fields are limited to this (by the DNS naming spec).
*/}}
{{- define "systemcircuit.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "systemcircuit.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/*
Common labels.
*/}}
{{- define "systemcircuit.labels" -}}
helm.sh/chart: {{ include "systemcircuit.chart" . }}
{{ include "systemcircuit.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{/*
Server selector labels.
*/}}
{{- define "systemcircuit.selectorLabels" -}}
app.kubernetes.io/name: {{ include "systemcircuit.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: server
{{- end -}}

{{/*
Worker common labels.
*/}}
{{- define "systemcircuit.workerLabels" -}}
helm.sh/chart: {{ include "systemcircuit.chart" . }}
{{ include "systemcircuit.workerSelectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{/*
Worker selector labels.
*/}}
{{- define "systemcircuit.workerSelectorLabels" -}}
app.kubernetes.io/name: {{ include "systemcircuit.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: worker
{{- end -}}

{{/*
Create the name of the ServiceAccount to use.
*/}}
{{- define "systemcircuit.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "systemcircuit.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{/*
Resolve the container image tag (defaults to Chart.AppVersion).
*/}}
{{- define "systemcircuit.image" -}}
{{- $tag := .Values.image.tag | default .Chart.AppVersion -}}
{{- printf "%s:%s" .Values.image.repository $tag -}}
{{- end -}}

{{/*
`sc serve --bind` address derived from server.bindAddress and server.port
(server.port is also the named container port `http`).
*/}}
{{- define "systemcircuit.bind" -}}
{{- printf "%s:%d" (.Values.server.bindAddress | default "0.0.0.0") (int .Values.server.port) -}}
{{- end -}}

{{/*
Build the `--store` path or URI from `storage.*` values.
*/}}
{{- define "systemcircuit.storeUri" -}}
{{- $provider := .Values.storage.provider -}}
{{- if eq $provider "local" -}}
{{- .Values.server.storePath | default "/data/runs" -}}
{{- else if eq $provider "aws_s3" -}}
{{- $cfg := .Values.storage.aws_s3 -}}
{{- if empty $cfg.bucket -}}
{{- fail "storage.aws_s3.bucket is required when storage.provider=aws_s3" -}}
{{- end -}}
{{- $prefix := trimPrefix "/" (trimSuffix "/" (default "" $cfg.prefix)) -}}
{{- $base := printf "s3://%s" $cfg.bucket -}}
{{- if not (empty $prefix) -}}
{{- $base = printf "%s/%s" $base $prefix -}}
{{- end -}}
{{- if not (empty $cfg.region) -}}
{{- printf "%s?region=%s" $base $cfg.region -}}
{{- else -}}
{{- $base -}}
{{- end -}}
{{- else if eq $provider "s3_compatible" -}}
{{- $cfg := .Values.storage.s3_compatible -}}
{{- if empty $cfg.bucket -}}
{{- fail "storage.s3_compatible.bucket is required when storage.provider=s3_compatible" -}}
{{- end -}}
{{- if empty $cfg.endpoint -}}
{{- fail "storage.s3_compatible.endpoint is required when storage.provider=s3_compatible" -}}
{{- end -}}
{{- $prefix := trimPrefix "/" (trimSuffix "/" (default "" $cfg.prefix)) -}}
{{- $region := default "us-east-1" $cfg.region -}}
{{- $base := printf "s3://%s" $cfg.bucket -}}
{{- if not (empty $prefix) -}}
{{- $base = printf "%s/%s" $base $prefix -}}
{{- end -}}
{{- printf "%s?region=%s&endpoint=%s" $base $region $cfg.endpoint -}}
{{- else if eq $provider "azure_blob" -}}
{{- $cfg := .Values.storage.azure_blob -}}
{{- if empty $cfg.storageAccount -}}
{{- fail "storage.azure_blob.storageAccount is required when storage.provider=azure_blob" -}}
{{- end -}}
{{- if empty $cfg.container -}}
{{- fail "storage.azure_blob.container is required when storage.provider=azure_blob" -}}
{{- end -}}
{{- $prefix := trimPrefix "/" (trimSuffix "/" (default "" $cfg.prefix)) -}}
{{- if not (empty $prefix) -}}
{{- printf "azblob://%s/%s/%s" $cfg.storageAccount $cfg.container $prefix -}}
{{- else -}}
{{- printf "azblob://%s/%s" $cfg.storageAccount $cfg.container -}}
{{- end -}}
{{- else if eq $provider "gcp_gcs" -}}
{{- $cfg := .Values.storage.gcp_gcs -}}
{{- if empty $cfg.bucket -}}
{{- fail "storage.gcp_gcs.bucket is required when storage.provider=gcp_gcs" -}}
{{- end -}}
{{- $prefix := trimPrefix "/" (trimSuffix "/" (default "" $cfg.prefix)) -}}
{{- if not (empty $prefix) -}}
{{- printf "gcs://%s/%s" $cfg.bucket $prefix -}}
{{- else -}}
{{- printf "gcs://%s" $cfg.bucket -}}
{{- end -}}
{{- else -}}
{{- fail (printf "Unsupported storage.provider %q (supported: local, aws_s3, s3_compatible, azure_blob, gcp_gcs)" $provider) -}}
{{- end -}}
{{- end -}}

{{/*
Lifecycle CloudEvents URI: `sc serve --events` and `sc worker --events`.
*/}}
{{- define "systemcircuit.eventsUri" -}}
{{- $provider := .Values.eventBus.provider -}}
{{- if eq $provider "in_memory" -}}
memory://
{{- else if eq $provider "nats" -}}
{{- $cfg := .Values.eventBus.nats -}}
{{- if empty $cfg.host -}}
{{- fail "eventBus.nats.host is required when eventBus.provider=nats" -}}
{{- end -}}
{{- if empty $cfg.subject -}}
{{- fail "eventBus.nats.subject (lifecycle events subject) is required when eventBus.provider=nats" -}}
{{- end -}}
{{- printf "nats://%s/%s" (trimPrefix "nats://" $cfg.host) $cfg.subject -}}
{{- else if eq $provider "kafka" -}}
{{- $cfg := .Values.eventBus.kafka -}}
{{- if empty $cfg.brokers -}}
{{- fail "eventBus.kafka.brokers must be non-empty when eventBus.provider=kafka" -}}
{{- end -}}
{{- if empty $cfg.topic -}}
{{- fail "eventBus.kafka.topic (lifecycle events topic) is required when eventBus.provider=kafka" -}}
{{- end -}}
{{- printf "kafka://%s/%s" (join "," $cfg.brokers) $cfg.topic -}}
{{- else if eq $provider "azure_event_hubs" -}}
{{- $cfg := .Values.eventBus.azure_event_hubs -}}
{{- if empty $cfg.namespace -}}
{{- fail "eventBus.azure_event_hubs.namespace is required when eventBus.provider=azure_event_hubs" -}}
{{- end -}}
{{- if empty $cfg.eventHubName -}}
{{- fail "eventBus.azure_event_hubs.eventHubName (lifecycle events hub) is required when eventBus.provider=azure_event_hubs" -}}
{{- end -}}
{{- printf "eventhubs://%s/%s" $cfg.namespace $cfg.eventHubName -}}
{{- else if eq $provider "azure_event_grid" -}}
{{- $cfg := .Values.eventBus.azure_event_grid -}}
{{- if empty $cfg.topicEndpoint -}}
{{- fail "eventBus.azure_event_grid.topicEndpoint is required when eventBus.provider=azure_event_grid" -}}
{{- end -}}
{{- $endpoint := trimPrefix "eventgrid://" (trimPrefix "https://" (trimPrefix "http://" $cfg.topicEndpoint)) -}}
{{- printf "eventgrid://%s" $endpoint -}}
{{- else if eq $provider "aws_sqs" -}}
{{- $cfg := .Values.eventBus.aws_sqs -}}
{{- include "systemcircuit.sqsRequired" . -}}
{{- if empty $cfg.queueName -}}
{{- fail "eventBus.aws_sqs.queueName (lifecycle events queue) is required when eventBus.provider=aws_sqs" -}}
{{- end -}}
{{- printf "sqs://%s/%s/%s" $cfg.region (include "systemcircuit.sqsAccountId" .) $cfg.queueName -}}
{{- else if eq $provider "gcp_pubsub" -}}
{{- $cfg := .Values.eventBus.gcp_pubsub -}}
{{- if empty $cfg.projectId -}}
{{- fail "eventBus.gcp_pubsub.projectId is required when eventBus.provider=gcp_pubsub" -}}
{{- end -}}
{{- if empty $cfg.topic -}}
{{- fail "eventBus.gcp_pubsub.topic (lifecycle events topic) is required when eventBus.provider=gcp_pubsub" -}}
{{- end -}}
{{- printf "pubsub://%s/%s" $cfg.projectId $cfg.topic -}}
{{- else -}}
{{- fail (printf "Unsupported eventBus.provider %q (supported: in_memory, nats, kafka, azure_event_hubs, azure_event_grid, aws_sqs, gcp_pubsub)" $provider) -}}
{{- end -}}
{{- end -}}

{{/*
AWS account id as a string; tolerates unquoted numeric values from --set or
YAML (which would otherwise render as int64/float64). Quote it in values to
keep leading zeros.
*/}}
{{- define "systemcircuit.sqsAccountId" -}}
{{- $id := .Values.eventBus.aws_sqs.accountId -}}
{{- if kindIs "string" $id -}}
{{- $id -}}
{{- else -}}
{{- printf "%d" (int64 $id) -}}
{{- end -}}
{{- end -}}

{{- define "systemcircuit.sqsRequired" -}}
{{- $cfg := .Values.eventBus.aws_sqs -}}
{{- if empty $cfg.region -}}
{{- fail "eventBus.aws_sqs.region is required when eventBus.provider=aws_sqs" -}}
{{- end -}}
{{- if empty $cfg.accountId -}}
{{- fail "eventBus.aws_sqs.accountId is required when eventBus.provider=aws_sqs" -}}
{{- end -}}
{{- end -}}

{{/*
Telemetry ingest URI: `sc worker --from`. `worker.from` overrides; otherwise it
is derived from the provider's ingest* values. Empty when no ingest source can
be derived (in_memory, or push-only azure_event_grid, without worker.from).
*/}}
{{- define "systemcircuit.ingestUri" -}}
{{- $provider := .Values.eventBus.provider -}}
{{- if .Values.worker.from -}}
{{- .Values.worker.from -}}
{{- else if eq $provider "nats" -}}
{{- $cfg := .Values.eventBus.nats -}}
{{- if empty $cfg.ingestSubject -}}
{{- fail "eventBus.nats.ingestSubject is required for the worker (or set worker.from)" -}}
{{- end -}}
{{- printf "nats://%s/%s" (trimPrefix "nats://" $cfg.host) $cfg.ingestSubject -}}
{{- else if eq $provider "kafka" -}}
{{- $cfg := .Values.eventBus.kafka -}}
{{- if empty $cfg.ingestTopic -}}
{{- fail "eventBus.kafka.ingestTopic is required for the worker (or set worker.from)" -}}
{{- end -}}
{{- $base := printf "kafka://%s/%s" (join "," $cfg.brokers) $cfg.ingestTopic -}}
{{- if $cfg.groupId -}}
{{- printf "%s?group_id=%s" $base $cfg.groupId -}}
{{- else -}}
{{- $base -}}
{{- end -}}
{{- else if eq $provider "azure_event_hubs" -}}
{{- $cfg := .Values.eventBus.azure_event_hubs -}}
{{- if empty $cfg.ingestEventHubName -}}
{{- fail "eventBus.azure_event_hubs.ingestEventHubName is required for the worker (or set worker.from)" -}}
{{- end -}}
{{- $base := printf "eventhubs://%s/%s" $cfg.namespace $cfg.ingestEventHubName -}}
{{- if $cfg.consumerGroup -}}
{{- printf "%s?consumer_group=%s" $base $cfg.consumerGroup -}}
{{- else -}}
{{- $base -}}
{{- end -}}
{{- else if eq $provider "aws_sqs" -}}
{{- $cfg := .Values.eventBus.aws_sqs -}}
{{- include "systemcircuit.sqsRequired" . -}}
{{- if empty $cfg.ingestQueueName -}}
{{- fail "eventBus.aws_sqs.ingestQueueName is required for the worker (or set worker.from)" -}}
{{- end -}}
{{- printf "sqs://%s/%s/%s" $cfg.region (include "systemcircuit.sqsAccountId" .) $cfg.ingestQueueName -}}
{{- else if eq $provider "gcp_pubsub" -}}
{{- $cfg := .Values.eventBus.gcp_pubsub -}}
{{- if or (empty $cfg.ingestTopic) (empty $cfg.ingestSubscription) -}}
{{- fail "eventBus.gcp_pubsub.ingestTopic and eventBus.gcp_pubsub.ingestSubscription are required for the worker (or set worker.from)" -}}
{{- end -}}
{{- printf "pubsub://%s/%s/%s" $cfg.projectId $cfg.ingestTopic $cfg.ingestSubscription -}}
{{- end -}}
{{- end -}}

{{/*
Destination identity of a broker URI for the worker self-consumption guard:
drops the query string and, for pubsub://, the subscription segment, so e.g.
`kafka://b/t?group_id=g` and `kafka://b/t` compare equal.
*/}}
{{- define "systemcircuit.brokerIdentity" -}}
{{- $uri := regexReplaceAll "\\?.*$" (trim .) "" -}}
{{- if hasPrefix "pubsub://" $uri -}}
{{- $parts := splitList "/" (trimPrefix "pubsub://" $uri) -}}
{{- if gt (len $parts) 1 -}}
{{- printf "pubsub://%s/%s" (index $parts 0) (index $parts 1) -}}
{{- else -}}
{{- $uri -}}
{{- end -}}
{{- else -}}
{{- $uri -}}
{{- end -}}
{{- end -}}

{{/*
Chart-wide fail-closed validation, included from the server Deployment.
*/}}
{{- define "systemcircuit.validate" -}}
{{- $local := eq .Values.storage.provider "local" -}}
{{- if and $local .Values.autoscaling.enabled -}}
{{- fail "storage.provider=local is a single ReadWriteOnce volume and cannot be shared by autoscaled replicas. Set autoscaling.enabled=false, or use a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs) to scale out." -}}
{{- end -}}
{{- if and $local (gt (int .Values.replicaCount) 1) -}}
{{- fail (printf "storage.provider=local is a single ReadWriteOnce volume; replicaCount=%v is not supported. Set replicaCount=1, or use a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs) to scale out." .Values.replicaCount) -}}
{{- end -}}
{{- if .Values.worker.enabled -}}
{{- if $local -}}
{{- fail "worker.enabled=true requires a cloud storage.provider (aws_s3, s3_compatible, azure_blob, gcp_gcs): the worker runs in a separate pod and cannot share the server's local ReadWriteOnce volume." -}}
{{- end -}}
{{- $from := include "systemcircuit.ingestUri" . -}}
{{- if empty $from -}}
{{- fail (printf "worker.enabled=true but eventBus.provider=%s has no pull-based ingest source. Use nats, kafka, azure_event_hubs, aws_sqs or gcp_pubsub, or set worker.from explicitly." .Values.eventBus.provider) -}}
{{- end -}}
{{- if and (or (hasPrefix "kafka://" $from) (hasPrefix "eventhubs://" $from)) (gt (int .Values.worker.replicaCount) 1) -}}
{{- fail (printf "worker.replicaCount=%v is not supported for Kafka / Event Hubs ingest: the worker tracks partition offsets itself (no broker-side consumer-group rebalancing), so every replica would read every partition. Use worker.replicaCount=1." .Values.worker.replicaCount) -}}
{{- end -}}
{{- $events := include "systemcircuit.eventsUri" . -}}
{{- if eq (include "systemcircuit.brokerIdentity" $from) (include "systemcircuit.brokerIdentity" $events) -}}
{{- fail (printf "Refusing to render: worker --from (%s) and --events (%s) resolve to the same destination, so the worker would consume its own lifecycle events. Use a separate ingest topic/subject/queue (eventBus.<provider>.ingest*) or worker.from." $from $events) -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Name of the Secret holding the bearer API keys file: the chart-managed Secret
(auth.bearer.keysJson) or a pre-created auth.bearer.existingSecret.
*/}}
{{- define "systemcircuit.apiKeysSecretName" -}}
{{- $b := .Values.auth.bearer -}}
{{- if and $b.keysJson $b.existingSecret -}}
{{- fail "Set only one of auth.bearer.keysJson and auth.bearer.existingSecret." -}}
{{- end -}}
{{- if $b.keysJson -}}
{{- printf "%s-api-keys" (include "systemcircuit.fullname" .) -}}
{{- else -}}
{{- required "auth.provider=bearer needs an API keys file. Either create a Secret and set auth.bearer.existingSecret (e.g. `kubectl create secret generic systemcircuit-api-keys --from-file=keys.json=./keys.json`), or pass the JSON inline via auth.bearer.keysJson. The file stores SHA-256 hex digests of API keys, never plaintext: {\"keys\":[{\"sha256\":\"<64-hex>\",\"tenant_id\":\"acme\",\"subject\":\"ci-bot\",\"scopes\":[\"runs:read\"]}]}. Hash a key with: printf %s \"$KEY\" | sha256sum" $b.existingSecret -}}
{{- end -}}
{{- end -}}

{{/*
Validate authentication settings and render `sc serve` auth args. Pods bind a
non-loopback address, so auth.provider=none is always rejected.
*/}}
{{- define "systemcircuit.authArgs" -}}
{{- $provider := .Values.auth.provider -}}
{{- if not (has $provider (list "bearer" "oidc" "none")) -}}
{{- fail (printf "Unsupported auth.provider %q (supported: bearer, oidc, none)" $provider) -}}
{{- end -}}
{{- if and .Values.server.allowNonLoopback (eq $provider "none") -}}
{{- fail "Refusing to render: server.allowNonLoopback=true is forbidden with auth.provider=none. Configure auth.provider=bearer or auth.provider=oidc." -}}
{{- end -}}
{{- if eq $provider "none" -}}
{{- fail "Refusing to render: auth.provider=none is not supported in Kubernetes. Pods must bind a non-loopback address to be reachable by the Service and probes, and `sc serve` refuses that without authentication. Configure auth.provider=bearer or auth.provider=oidc." -}}
{{- end -}}
- "--auth"
- {{ $provider | quote }}
{{- if eq $provider "bearer" }}
{{- $_ := include "systemcircuit.apiKeysSecretName" . }}
- "--api-keys-file"
- "/etc/systemcircuit/api-keys/keys.json"
{{- else if eq $provider "oidc" }}
{{- $issuer := .Values.auth.oidc.issuerUrl | default "" }}
{{- if empty $issuer }}
{{- fail "auth.oidc.issuerUrl is required when auth.provider=oidc" }}
{{- end }}
{{- if not (or (hasPrefix "https://" $issuer) (regexMatch "^http://(localhost|127\\.[0-9.]+|\\[::1\\])(:[0-9]+)?(/.*)?$" $issuer)) }}
{{- fail (printf "auth.oidc.issuerUrl must use https:// (plain http:// is only accepted for loopback hosts); got %q" $issuer) }}
{{- end }}
{{- if empty .Values.auth.oidc.audience }}
{{- fail "auth.oidc.audience is required when auth.provider=oidc" }}
{{- end }}
- "--oidc-issuer"
- {{ $issuer | quote }}
- "--oidc-audience"
- {{ .Values.auth.oidc.audience | quote }}
{{- if not (empty .Values.auth.oidc.tenantClaim) }}
- "--oidc-tenant-claim"
- {{ .Values.auth.oidc.tenantClaim | quote }}
{{- end }}
{{- if not (empty .Values.auth.oidc.scopesClaim) }}
- "--oidc-scopes-claim"
- {{ .Values.auth.oidc.scopesClaim | quote }}
{{- end }}
{{- end }}
{{- end -}}

{{/*
Render `envFrom` secretRef entries for configured storage and eventBus secrets.
*/}}
{{- define "systemcircuit.envFromSecrets" -}}
{{- $secrets := list -}}
{{- if and (eq .Values.storage.provider "aws_s3") (not (empty .Values.storage.aws_s3.existingSecret)) -}}
{{- $secrets = append $secrets .Values.storage.aws_s3.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.storage.provider "s3_compatible") (not (empty .Values.storage.s3_compatible.existingSecret)) -}}
{{- $secrets = append $secrets .Values.storage.s3_compatible.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.storage.provider "azure_blob") (not (empty .Values.storage.azure_blob.existingSecret)) -}}
{{- $secrets = append $secrets .Values.storage.azure_blob.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.storage.provider "gcp_gcs") (not (empty .Values.storage.gcp_gcs.existingSecret)) -}}
{{- $secrets = append $secrets .Values.storage.gcp_gcs.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "nats") (not (empty .Values.eventBus.nats.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.nats.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "kafka") (not (empty .Values.eventBus.kafka.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.kafka.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "azure_event_hubs") (not (empty .Values.eventBus.azure_event_hubs.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.azure_event_hubs.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "azure_event_grid") (not (empty .Values.eventBus.azure_event_grid.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.azure_event_grid.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "aws_sqs") (not (empty .Values.eventBus.aws_sqs.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.aws_sqs.existingSecret -}}
{{- end -}}
{{- if and (eq .Values.eventBus.provider "gcp_pubsub") (not (empty .Values.eventBus.gcp_pubsub.existingSecret)) -}}
{{- $secrets = append $secrets .Values.eventBus.gcp_pubsub.existingSecret -}}
{{- end -}}
{{- $secrets = uniq $secrets -}}
{{- if $secrets -}}
{{- range $secrets }}
- secretRef:
    name: {{ . | quote }}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Whether the ingest worker Deployment is rendered ("true" or empty).
Misconfiguration is rejected by "systemcircuit.validate" rather than the
worker being silently skipped.
*/}}
{{- define "systemcircuit.workerEnabled" -}}
{{- if .Values.worker.enabled -}}
true
{{- end -}}
{{- end -}}
