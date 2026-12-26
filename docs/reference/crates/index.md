# Crate reference

Seiva is a workspace of focused crates; your project uses only the ones it needs. This
page says what each one owns. The type-level API is in the
[API reference](https://ngolacloud.github.io/seiva/api/), and `cargo doc --no-deps` builds
it for your version.

A new project starts with `seiva` and `seiva-core`. Everything else is
added when a module needs it: a feature of `seiva`, or one of the crates below.

## The contract

| Crate | Owns |
| --- | --- |
| `seiva` | The entrypoint your modules depend on: the `facade`, `controller` and `WireSchema` macros, seed data, the OpenAPI 3.1 document (`seiva::openapi`), and the modules listed under [Serving](#serving). |
| `seiva-core` | What a facade and a use case are written against, with no transport: the ports (`UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`), the wire types (`Problem`, `Validate`, `Ctx`), the contract macros, the command/query mediator (`cqrs`), git as a port, and in-memory doubles behind the feature `testing`. |
| `seiva-macros` | The procedural macros, re-exported by `seiva`. |
| `seiva::grpc` | The proto3 documents, from the facades; error mapping to a gRPC `Status` (feature `grpc-tonic`). |

## Serving

These are modules of `seiva`. The default features are `server`, which brings `http` and
`worker`; `config` and `openapi` are always there.

| Module | Feature | Owns |
| --- | --- | --- |
| `seiva::http` | `http` | The HTTP transport: `router_with_modules`, the layer stack, `Valid<T>`, the permission guard, `Scoped<T>`, `RequestCtx`, health and `/docs`. |
| `seiva::server` | `server` | The runtime: configuration from the environment, the serve loop, graceful shutdown. HTTP/2 is the feature `http2`, mutual TLS is `mtls`. |
| `seiva::config` | none | Typed environment variables, all checked at startup, and the `AppEnv` production guard. |
| `seiva::worker` | `worker` | The worker loop: interval, graceful shutdown, metrics. |
| `seiva::observability` | `metrics`, `tracing-otlp` | Opt-in Prometheus metrics and OpenTelemetry traces. |
| `seiva::client` | `client` | Calls to another module's service, with breaker, retries and timeout. |
| `seiva::resilience` | `resilience` | Circuit breaker, retry policy and timeout, for any call. |

And these are crates:

| Crate | Owns |
| --- | --- |
| `seiva::ratelimit` | One rate limit shared by every replica, in Redis (feature `ratelimit-redis`). |
| `seiva::console_admin` | The optional admin console at `/admin` (feature `console-admin`). A service without it answers `404` there. |

## Data

sqlx is the default. The adapters marked *not published* are built from this repository only.

| Crate | Owns |
| --- | --- |
| `seiva::persistence::sqlx` | The default layer, on Postgres (feature `sqlx`; needs Rust 1.94): unit of work, outbox and its relay, idempotency, audit, refresh tokens, row-level security, notifications (feature `notifications`), webhook deliveries (feature `webhook-delivery`). |
| `seiva::ambient_tx` | The transaction a repository joins without being handed it; shared by the SQL adapters (feature `ambient-tx`, on with `sqlx`). |
| `seiva_persistence::seaorm` | The SeaORM layer (feature `seaorm`). The relay of `seiva::persistence::sqlx` delivers its events. *Not published.* |
| `seiva::orm` | DORM, the native ORM (feature `orm`, experimental): it runs in the transaction of `seiva::persistence::sqlx`, with its outbox. |
| `seiva-analytics` | Export and import of Parquet and CSV through DuckDB, and read-only analytics. *Not published.* |

## Events, jobs and delivery

| Crate | Owns |
| --- | --- |
| `seiva::events` | The in-process bus: subscribers, and a dispatcher that skips events already handled. |
| `seiva::messaging` | The CloudEvents envelope and the brokers: NATS, AMQP and Kafka (features `messaging-nats`, `messaging-amqp`, `messaging-kafka`). |
| `seiva::jobs` | The durable job queue port: leases, retries, dead letters. |
| `seiva::persistence::sqlx::jobs` | The job queue on Postgres (features `sqlx` and `jobs`). |
| `seiva::webhooks` | Signing and verifying webhooks (Standard Webhooks). |
| `seiva::webhooks::delivery` | Delivering webhooks to subscribers, with retries (feature `webhook-delivery`). |
| `seiva::egress` | The guard for outbound calls: blocks private addresses and unlisted hosts (client behind feature `egress-client`). |

## Files, mail and real time

| Crate | Owns |
| --- | --- |
| `seiva::storage` | Object storage per tenant (feature `storage`), on local disk or S3 (`storage-s3`), with presigned URLs and byte ranges (`storage-http`). |
| `seiva::realtime` | The WebSocket and SSE hub (feature `realtime-ws`), and the bridge between replicas (feature `realtime-redis`). |
| `seiva::notifications` | A notification inbox, preferences per channel, and fan-out to email (feature `mail`) and real time (feature `realtime`). |
| `seiva::mail` | The mail message, the `Mailer` port, and sending through the job queue. |
| `seiva::mail::smtp` | The SMTP mailer; TLS is mandatory (feature `mail-smtp`). |
| `seiva::mail::templates` | Mail templates, HTML-escaped, with overrides per tenant (feature `mail-templates`). |
| `seiva::mail::dns` | The check that a recipient's domain accepts mail (feature `mail-dns`). |

## Identity and secrets

| Crate | Owns |
| --- | --- |
| `seiva::identity` | Who is calling: JWT and API-key authenticators, JWKS rotation, access and refresh tokens. |
| `seiva::auth` | Password hashing (Argon2id), the policy for a new password and the login lockout. |
| `seiva::mfa` | TOTP codes, recovery codes and step-up. |
| `seiva-passkeys` | Passkeys. *Not published.* |
| `seiva::oauth` | The logic of an OAuth 2.1 authorization server, without its HTTP endpoints. |
| `seiva::scim` | SCIM 2.0 user and group provisioning (routes behind feature `http` as well). |
| `seiva::kms` | Encryption of stored secrets, with keys in Vault, a cloud KMS or a local file. |

## Language models

| Crate | Owns |
| --- | --- |
| `seiva::llm` | The model port: messages, tools, streaming, routes and fallback. |
| `seiva::llm::client` | The HTTP transport for `seiva::llm` (feature `llm-client`). |
| `seiva::ai_gateway` | Identity, budget, masking, guardrails and audit around each model call (feature `ai-gateway`; its endpoints are `ai-gateway-server`). |
| `seiva::agent` | A bounded agent loop, with approval for writes. |
| `seiva::mcp_server` | Your facades as MCP tools, under the caller's own permissions. |
| `seiva::rag` | Retrieval that filters by tenant and permission, with cited sources, and an index that follows the outbox. |
| `seiva::persistence::sqlx::pgvector` | The vector index on Postgres (features `sqlx` and `rag`). |

## Tooling and tests

| Crate | Owns |
| --- | --- |
| `seiva-cli` | The `seiva` command: `cargo install seiva-cli`. |

## Related

- [Architecture](../../architecture.md) · [The contract descriptor](../contract-descriptor.md)
- [Topic guides](../../topics/index.md) · [Publishing status](../../publishing.md)

---

*Part of the [Seiva documentation](../../index.md).*
