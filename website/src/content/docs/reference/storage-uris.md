---
title: Storage URIs
description: Exact grammar of file://, s3://, azblob://, and gcs:// run store URIs, their query parameters, credential rules, and required Cargo features.
---

`sc serve --store` and `sc worker --store` accept either a local directory or a storage URI. A value is treated as a URI when it contains `://`. Parsing is done by `StorageBackendConfig::from_uri` in [`crates/store/src/spi.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/store/src/spi.rs); its accepted and rejected forms are tested in [`crates/store/tests/cloud_spi.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/store/tests/cloud_spi.rs).

:::note
`sc import`, `sc graph`, `sc compare`, and the other offline commands take a local directory only.
:::

## Summary

| Scheme | Form | Query parameters | Cargo feature |
| --- | --- | --- | --- |
| `file` | `file://<path>` | none | none (default build) |
| `s3` | `s3://<bucket>[/<prefix>][?region=<r>&endpoint=<url>]` | `region`, `endpoint` | `cloud-aws` (or `cloud-storage`) |
| `azblob` | `azblob://<account>/<container>[/<prefix>]` | none | `cloud-azure` (or `cloud-storage`) |
| `gcs` | `gcs://<bucket>[/<prefix>]` | none | `cloud-gcp` (or `cloud-storage`) |

Any other scheme fails with `unsupported storage backend URI scheme '<scheme>' (supported: file, s3, azblob, gcs)`.

## Rules for every URI

- Leading and trailing whitespace is trimmed. An empty value or one containing a NUL byte is rejected.
- The `://` separator is required.
- Cloud URIs (`s3`, `azblob`, `gcs`) must not contain `\` or a `#` fragment.
- Bucket, account, container, and each prefix segment must be a safe identifier: `[A-Za-z0-9._-]+`, not `.`, no `..`, no Windows reserved device names.
- A trailing `/` on the prefix is removed. A leading `/` or an empty segment (`a//b`) in the prefix is rejected.

## file://

```text
file://<path>
```

- The path must not be empty and must not contain `?` or `#`.
- Any `..` segment (with `/` or `\` separators) is rejected.
- Opens the same local store as a bare path. `file:///var/lib/systemcircuit/runs` is the absolute path `/var/lib/systemcircuit/runs`.

## s3://

```text
s3://<bucket>[/<prefix>][?region=<region>][&endpoint=<http(s)-url>]
```

| Parameter | Default | Rules |
| --- | --- | --- |
| `region` | `AWS_REGION`, then `AWS_DEFAULT_REGION`, then `us-east-1` | Safe identifier. Wins over the environment variables. |
| `endpoint` | none (AWS) | Must start with `http://` or `https://`. Setting it switches to path-style requests; `http://` endpoints are allowed. Use it for MinIO, Ceph RGW, Cloudflare R2, or LocalStack. |

Any other parameter fails with `unsupported query parameter '<name>' in s3:// URI`. A parameter without `=` or with an empty value is rejected.

:::caution[Region comes from the URI]
For `s3://` URIs the region is resolved in this order: `?region=` in the URI wins; otherwise `AWS_REGION`, then `AWS_DEFAULT_REGION`; otherwise `us-east-1`.
:::

Examples:

```text
s3://sc-prod-bucket
s3://sc-prod-bucket/org/runs
s3://sc-prod-bucket/runs?region=eu-west-1
s3://systemcircuit-runs?region=us-east-1&endpoint=http://minio.storage.svc:9000
```

## azblob://

```text
azblob://<account>/<container>[/<prefix>]
```

- Both account and container are required (`azblob://account-only` and `azblob://account/` are rejected).
- No query parameters are accepted: `azblob:// URI does not accept query parameters`.

```text
azblob://scaccount/traces
azblob://scaccount/traces/v1/prod
```

## gcs://

```text
gcs://<bucket>[/<prefix>]
```

- No query parameters are accepted: `gcs:// URI does not accept query parameters`.

```text
gcs://sc-gcp-bucket
gcs://sc-gcp-bucket/evidence/v1
```

## Credentials

Credentials are never accepted in the URI. These query parameter names are rejected on every cloud scheme, case-insensitively, before any other parsing:

`access_key`, `access_key_id`, `aws_access_key_id`, `secret_key`, `secret_access_key`, `aws_secret_access_key`, `token`, `session_token`, `aws_session_token`, `sas`, `sas_token`, `sig`, `password`, `key`, `api_key`, `account_key`, `credential`, `credentials`

The error is:

```text
validation error: credential query parameter 'access_key' is forbidden in s3:// URI; supply credentials via environment variables or cloud workload/managed identity
```

Cloud backends use the `object_store` crate's builders with `from_env()`, so they read that crate's standard environment variables and identity chains (for example `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`, IRSA web identity, `AZURE_STORAGE_ACCOUNT_KEY` or Azure workload identity, `GOOGLE_SERVICE_ACCOUNT` or the GCE metadata server). See [Environment variables](/SystemCircuit/reference/environment-variables/).

## Object layout

Inside a cloud store, everything sits under the URI prefix:

| Object | Key |
| --- | --- |
| Run artifacts | `<prefix>/tenants/<tenant_id>/runs/<run_id>/<relative path>` |
| Run manifest index | `<prefix>/tenants/<tenant_id>/manifests/<run_id>.json` |
| Worker state (Kafka offsets) | `<prefix>/worker-state/...` |

On a local store, tenant `local` uses the store root, other tenants use `<root>/tenants/<tenant_id>/`, and worker state lives in `<root>/.worker-state/`.

## Builds without the feature

The URI still parses, so the mistake is caught at startup:

```text
unsupported operation: aws-s3 storage backend is disabled in this build; recompile with Cargo feature 'cloud-aws' (or 'cloud-storage')
unsupported operation: azure-blob storage backend is disabled in this build; recompile with Cargo feature 'cloud-azure' (or 'cloud-storage')
unsupported operation: gcp-gcs storage backend is disabled in this build; recompile with Cargo feature 'cloud-gcp' (or 'cloud-storage')
```

See [Cargo features](/SystemCircuit/reference/cargo-features/) and the [Cloud storage guide](/SystemCircuit/guides/cloud-storage/).

## Rejected examples

From the test suite, each of these fails validation:

```text
http://example.com/bucket
file://
file:///var/lib/../etc/passwd
s3://
s3:///only-prefix
s3://bucket/../escape
s3://bucket/a//b
s3://bucket\prefix
s3://bucket/prefix?unknown=1
s3://bucket/prefix?endpoint=ftp://bad
azblob://account-only
azblob:///container
gcs://bucket/./current
gcs://bucket/a/../b
```

:::note
`sc plugins` and `GET /v1/plugins` list the storage backends `file`, `s3`, `azblob`, and `gcs`. There is no separate S3-compatible backend: S3-compatible stores are addressed as `s3://<bucket>?endpoint=<url>`.
:::
