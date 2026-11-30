---
title: Server configuration
description: All sc serve flags grouped by purpose, their defaults, and the fail-closed rules the server checks before it binds a port.
---

`sc serve` is configured only through command-line flags (plus environment variables for broker and cloud credentials). There is no config file. The flags map onto `ServerConfig` in [`crates/server/src/lib.rs`](https://github.com/Manish0Jha/SystemCircuit/blob/main/crates/server/src/lib.rs).

## Defaults

`ServerConfig::default()` and the CLI defaults give this configuration:

| Setting | Default |
| --- | --- |
| Bind address | `127.0.0.1:8090` |
| Store | `.systemcircuit/runs` (local directory, relative to the working directory) |
| Non-loopback binding | refused |
| Authentication | `none` (every request is tenant `local`) |
| Rate limiting | off |
| Scope enforcement | off |
| Lifecycle events | `memory://` (kept in memory, not sent anywhere) |

## Binding

| Flag | Default | Effect |
| --- | --- | --- |
| `--bind <ADDR>` | `127.0.0.1:8090` | IP and port to listen on. Must parse as a socket address, for example `127.0.0.1:8090` or `[::1]:8090`. |
| `--allow-non-loopback` | off | Required for any address that is not loopback (`127.0.0.0/8` or `::1`), including `0.0.0.0`. |
| `--insecure-no-auth` | off | Allows `--allow-non-loopback` together with `--auth none`. Prints `WARNING: starting SystemCircuit server on '<addr>' with --allow-non-loopback and --auth none (--insecure-no-auth); all API endpoints are unauthenticated!` |

## Storage

| Flag | Default | Effect |
| --- | --- | --- |
| `--store <PATH-or-URI>` | `.systemcircuit/runs` | A value containing `://` is parsed as a storage URI (`file://`, `s3://`, `azblob://`, `gcs://`). Anything else is a local directory, created if missing. |

Cloud URIs need the matching Cargo feature. Grammar and credentials are in [Storage URIs](/SystemCircuit/reference/storage-uris/).

On local storage, tenant `local` uses the store root directly; any other tenant uses `<store>/tenants/<tenant_id>/`. Import job records are stored under `jobs/` in the tenant directory.

## Authentication

| Flag | Default | Effect |
| --- | --- | --- |
| `--auth <MODE>` | `none` | `none`, `bearer`, or `oidc` (case-insensitive). |
| `--api-keys-file <PATH>` | none | Hashed API keys file. Required for `bearer`. Maximum size 10 MiB. |

The API keys file holds SHA-256 hex digests of keys, never the keys. Two layouts are accepted:

```json
{ "keys": [ { "sha256": "<64 hex chars>", "tenant_id": "acme", "subject": "ci-bot", "scopes": ["runs:read"] } ] }
```

```json
{ "<64 hex chars>": { "tenant_id": "acme", "subject": "ci-bot", "scopes": ["runs:*"] } }
```

In the `keys` layout, `hash` and `token_sha256` are accepted as aliases for `sha256`. Each `tenant_id` must be a safe identifier and must not be `local`; `subject` must not be empty; `scopes` is optional. Hash a key with:

```bash
printf %s "$KEY" | sha256sum
```

## OIDC

Requires the `oidc` Cargo feature; without it `--auth oidc` fails with ``OIDC auth requires Cargo feature `oidc` ``.

| Flag | Default | Effect |
| --- | --- | --- |
| `--oidc-issuer <URL>` | none | Issuer URL. Must be `https://`; `http://` is accepted only for loopback hosts. Discovery uses `<issuer>/.well-known/openid-configuration`. |
| `--oidc-audience <AUD>` | none | Required `aud` value. |
| `--oidc-tenant-claim <NAME>` | `tenant_id` | Claim that must hold a safe tenant ID string. |
| `--oidc-scopes-claim <NAME>` | `scope` | Claim with scopes, as a space-separated string or an array of strings. |

Fixed behavior (not configurable from the CLI):

| Property | Value |
| --- | --- |
| Accepted algorithms | RS256 and ES256 only |
| Required claims | `exp`, `iss`, `aud`; `nbf` is checked when present |
| Clock leeway | 60 seconds |
| JWKS cache TTL | 300 seconds |
| Refetch on unknown `kid` | at most once per 30 seconds |
| HTTP timeout | 10 seconds; redirects not followed |
| Maximum discovery or JWKS response | 1 MiB |

The discovered `jwks_uri` must also be `https://` (or loopback `http://`). Discovery happens on first use, not at startup, so a wrong issuer shows up as `401` responses and an `authentication failed (oidc...)` line in the server log. A token without a `sub` claim gets subject `unknown`.

## Rate limiting

| Flag | Default | Effect |
| --- | --- | --- |
| `--rate-limit-rps <N>` | none | Tokens added per second to each tenant's bucket. |
| `--rate-limit-burst <N>` | same as `--rate-limit-rps` | Bucket capacity. Each tenant starts with a full bucket. |

Every protected request costs one token. An empty bucket returns `429` with `Retry-After: 1` and code `RATE_LIMITED`. `GET /v1/health` is not rate limited. Buckets are per process, so with several replicas the effective limit is multiplied by the replica count.

## Scopes

| Flag | Default | Effect |
| --- | --- | --- |
| `--require-scopes` | off | GET and HEAD need `runs:read`; POST needs `runs:write`. `runs:*` or `*` grant both. A missing scope returns `403` with code `INSUFFICIENT_SCOPE`. |

Without `--require-scopes`, any authenticated principal has full access to its own tenant. In `--auth none` mode the single principal has scope `*`.

## Events

| Flag | Default | Effect |
| --- | --- | --- |
| `--events <URI>` | `memory://` | Lifecycle CloudEvents destination: `memory://`, `nats://`, `kafka://`, `eventhubs://`, `eventgrid://`, `sqs://`, `pubsub://`. |

Broker publishers other than `memory://` sit behind a bounded queue of 1,024 events drained by a background thread, so a slow broker never delays HTTP responses. When the queue is full, events are dropped and counted in the log. Each broker operation times out after 15 seconds. See [Event bus URIs](/SystemCircuit/reference/event-bus-uris/) and [CloudEvents](/SystemCircuit/reference/cloudevents/).

## Fail-closed rules

`validate_server_config` runs before the store is opened or the socket is bound. The checks, in order:

| Condition | Result |
| --- | --- |
| Non-loopback `--bind` without `--allow-non-loopback` | `permission denied: refusing to bind to non-loopback address '<addr>'; localhost-only binding is enforced by default (set allow_non_loopback = true only after threat-model review)` |
| `--allow-non-loopback` with `--auth none` and no `--insecure-no-auth` | `permission denied: refusing non-loopback bind with --auth none; configure --auth bearer\|oidc or pass --insecure-no-auth explicitly` |
| `--auth bearer` without `--api-keys-file` | `validation error: --api-keys-file is required when --auth bearer is configured` |
| `--auth oidc` without issuer and audience | `validation error: --oidc-issuer and --oidc-audience are required when --auth oidc is configured` |
| OIDC issuer empty, contains whitespace, or is plain `http://` on a non-loopback host | `validation error` naming `--oidc-issuer` |
| OIDC audience, tenant claim, or scopes claim empty | `validation error` naming the flag |
| `--auth oidc` in a build without the `oidc` feature | ``unsupported operation: OIDC auth requires Cargo feature `oidc` `` |
| Rate limit RPS or burst set to `0` | `validation error: rate limit rps and burst must both be >= 1` |
| `--store` URI that does not parse | `validation error` from the URI parser |
| `--events` URI that does not parse, or whose broker feature is not compiled in | `validation error` or `unsupported operation` |

Two more checks happen in the CLI before validation: `--rate-limit-burst` without `--rate-limit-rps` fails with `--rate-limit-burst requires --rate-limit-rps`, and an unknown `--auth` value fails with `unsupported --auth mode '<value>'; expected one of: none, bearer, oidc`.

After validation, startup can still fail while loading the API keys file, opening the store, connecting the event publisher, or binding (`failed to bind HTTP listener on '<addr>': ...`).

## Request limits

| Limit | Value |
| --- | --- |
| Request body | 10 MiB plus 1 KiB framework limit; telemetry payloads over 10 MiB (10,485,760 bytes) return `413` |
| `Idempotency-Key` | 256 bytes |
| In-memory job records | 10,000 (older jobs stay readable from the store) |

Telemetry limits (spans, traces, attributes) are listed in [Security](/SystemCircuit/operate/security/).

## Examples

Local development, no auth:

```bash
sc serve
```

Network-reachable with API keys, scopes, and a rate limit:

```bash
sc serve --bind 0.0.0.0:8090 --allow-non-loopback \
  --auth bearer --api-keys-file /etc/systemcircuit/keys.json \
  --require-scopes --rate-limit-rps 200 --rate-limit-burst 400 \
  --store s3://my-bucket/systemcircuit?region=eu-west-1
```

OIDC with a custom tenant claim:

```bash
sc serve --bind 0.0.0.0:8090 --allow-non-loopback \
  --auth oidc --oidc-issuer https://login.example.com/realms/eng \
  --oidc-audience systemcircuit-api --oidc-tenant-claim org_id
```

See [Run the server](/SystemCircuit/guides/run-the-server/) and [Secure the server](/SystemCircuit/guides/secure-the-server/) for walkthroughs.
