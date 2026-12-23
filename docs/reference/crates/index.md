# Crate reference

Seiva is a workspace of focused crates; your project uses only the ones it needs. This
page says what each one owns. The type-level API is in the
[API reference](https://ngolacloud.github.io/seiva/api/), and `cargo doc --no-deps` builds
it for your version.

A new project starts with `seiva`, `seiva-contract`, `seiva-ports`, `seiva-http`,
`seiva-server`, `seiva-openapi`, `seiva-grpc` and, for its tests, `seiva-testing`. Everything else is added when a
module needs it.

## The contract

| Crate | Owns |
| --- | --- |
| `seiva` | The entrypoint your modules depend on: the `facade`, `controller` and `WireSchema` macros, the `contract` descriptor, seed data, and the worker runtime (feature `worker`). |
| `seiva-contract` | The types a facade needs and no transport: `Problem` (RFC 9457), `Validate`, `Ctx`, `Principal`. |
| `seiva-ports` | The traits the application layer codes against: `UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`, `Scope`, and the store traits. |
| `seiva-macros` | The procedural macros, re-exported by `seiva`. |
| `seiva-openapi` | The OpenAPI 3.1 document, from the facades. |
| `seiva-grpc` | The proto3 documents, from the facades; error mapping to a gRPC `Status` (feature `tonic`). |
| `seiva-cqrs` | A command/query mediator with typed middleware. |

## Serving

| Crate | Owns |
| --- | --- |
| `seiva-http` | The HTTP transport: `router_with_modules`, the layer stack, `Valid<T>`, the permission guard, `Scoped<T>`, `RequestCtx`, health and `/docs`. |
| `seiva-server` | The runtime: configuration from the environment, the serve loop, graceful shutdown, mutual TLS (feature `mtls`). |
| `seiva-config` | Typed environment variables, all checked at startup, and the `AppEnv` production guard. |
| `seiva-worker` | The worker loop: interval, graceful shutdown, metrics. Re-exported as `seiva::worker`. |
| `seiva-observability` | Opt-in Prometheus metrics and OpenTelemetry traces. |
| `seiva-ratelimit-redis` | One rate limit shared by every replica, in Redis. |
| `seiva-client` | Calls to another module's service, with breaker, retries and timeout. |
| `seiva-resilience` | Circuit breaker, retry policy and timeout, for any call. |
| `seiva-console-admin` | The optional admin console at `/admin`. A service without it answers `404` there. |

## Data

sqlx is the default. The adapters marked *not published* are built from this repository only.

| Crate | Owns |
| --- | --- |
| `seiva-data-sqlx` | The default layer, on Postgres: unit of work, outbox and its relay, idempotency, audit, refresh tokens, row-level security, notifications (feature `notifications`). |
| `seiva-sql-ambient-tx` | The transaction a repository joins without being handed it; shared by the SQL adapters. |
| `seiva-data-seaorm` | The SeaORM reference adapter. It has no outbox relay. *Not published.* |
| `seiva-data-dorm` | The DORM adapter, experimental (feature `dorm`). *Not published.* |
| `seiva-outbox-relay` | The relay of DORM's outbox to a broker. *Not published.* |
| `seiva-duckdb` | Export and import of Parquet and CSV through DuckDB, and read-only analytics. *Not published.* |

## Events, jobs and delivery

| Crate | Owns |
| --- | --- |
| `seiva-events` | The in-process bus: subscribers, and a dispatcher that skips events already handled. |
| `seiva-messaging` | The CloudEvents envelope and the brokers: NATS, AMQP and Kafka, each behind a feature. |
| `seiva-jobs` | The durable job queue port: leases, retries, dead letters. |
| `seiva-jobs-sqlx` | The job queue on Postgres. *Not published.* |
| `seiva-webhooks` | Signing and verifying webhooks (Standard Webhooks). |
| `seiva-webhook-delivery` | Delivering webhooks to subscribers, with retries. |
| `seiva-egress` | The guard for outbound calls: blocks private addresses and unlisted hosts (client behind feature `client`). |

## Files, mail and real time

| Crate | Owns |
| --- | --- |
| `seiva-storage` | Object storage per tenant, on local disk or S3 (feature `s3`), with presigned URLs and byte ranges. |
| `seiva-realtime` | The WebSocket and SSE hub (feature `ws`), and the bridge between replicas (feature `redis-bridge`). |
| `seiva-notifications` | A notification inbox, preferences per channel, and fan-out to email and real time. |
| `seiva-mail` | The mail message, the `Mailer` port, and sending through the job queue. |
| `seiva-mail-smtp` | The SMTP mailer; TLS is mandatory. *Not published.* |
| `seiva-mail-templates` | Mail templates, HTML-escaped, with overrides per tenant. *Not published.* |
| `seiva-mail-dns` | The check that a recipient's domain accepts mail. *Not published.* |

## Identity and secrets

| Crate | Owns |
| --- | --- |
| `seiva-identity` | Who is calling: JWT and API-key authenticators, JWKS rotation, access and refresh tokens. |
| `seiva-auth` | Password hashing (Argon2id). |
| `seiva-auth-mfa` | TOTP codes, recovery codes and step-up. *Not published.* |
| `seiva-auth-webauthn` | Passkeys. *Not published.* |
| `seiva-oauth` | The logic of an OAuth 2.1 authorization server, without its HTTP endpoints. *Not published.* |
| `seiva-scim` | SCIM 2.0 user and group provisioning (routes behind feature `http`). *Not published.* |
| `seiva-kms` | Encryption of stored secrets, with keys in Vault, a cloud KMS or a local file. |

## Language models

| Crate | Owns |
| --- | --- |
| `seiva-llm` | The model port: messages, tools, streaming, routes and fallback. |
| `seiva-llm-reqwest` | The HTTP transport for `seiva-llm`. *Not published.* |
| `seiva-ai-gateway` | Identity, budget, masking, guardrails and audit around each model call. |
| `seiva-agent` | A bounded agent loop, with approval for writes. |
| `seiva-mcp-server` | Your facades as MCP tools, under the caller's own permissions. |
| `seiva-mcp` | DORM's MCP server over HTTP. *Not published.* |
| `seiva-rag` | Retrieval that filters by tenant and permission, with cited sources. |
| `seiva-rag-pgvector` | The vector index on Postgres. *Not published.* |
| `seiva-rag-worker` | Indexing of DORM models. *Not published.* |

## Tooling and tests

| Crate | Owns |
| --- | --- |
| `seiva-cli` | The `seiva` command: `cargo install seiva-cli`. |
| `cargo-seiva` | The architecture rules behind `seiva lint`, also as `cargo seiva lint`. |
| `seiva-testing` | In-memory doubles for the ports, for your tests. |
| `seiva-git` | Git as a port, with an in-memory double (feature `testing`). It has no real adapter yet. *Not published.* |
| `seiva-controller-test` | This repository's own proof of the controller macro. *Not published.* |

## Related

- [Architecture](../../architecture.md) · [The contract descriptor](../contract-descriptor.md)
- [Topic guides](../../topics/index.md) · [Publishing status](../../publishing.md)

---

*Part of the [Seiva documentation](../../index.md).*
