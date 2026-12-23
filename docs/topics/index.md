# Topic guides ("Using Seiva")

These guides are **understanding-oriented**: each one discusses a layer or concern
in depth, explaining not just *how* but *why*. They are the "Using Seiva" topic
guides.

## The layers

- **[The data layer](data-layer/index.md)** — sqlx by default, behind your own
  repository port: models, queries, migrations, transactions, multiple databases.
- **[The transport layer](transport/index.md)** — facades, controllers, routing,
  requests/responses, the middleware stack, composition.
- **[Validation and DTOs](validation.md)** — validated input and RFC 9457 errors.
- **[API documents](api-documents.md)** — OpenAPI, the docs UI and proto. (Seiva is
  API-first: it generates the API's own documents instead of HTML templates.)

## Identity, security, correctness

- [Authentication](authentication.md) — one verified `Principal`: OIDC/JWT, API keys, second factors, deny-by-default
- [Sessions](sessions.md) — short access tokens and rotating refresh tokens
- [Authorization](authorization.md) — object-level, fail-closed `Scoped<T>` (BOLA)
- [Security](security.md) — the secure-by-default posture (headers, rate limit, OWASP API Top 10)
- [Testing](testing.md) — fakes, controller tests, architecture fitness functions

## Operating a service

- [Configuration](configuration.md) — typed 12-factor config and the AppEnv guard
- [Observability](observability.md) — structured logs, correlation, metrics, tracing
- [Performance & cloud-native](performance.md) — single binary, distroless, probes

## Cross-cutting tools

- [Messaging & events](messaging-and-events.md) — the outbox, the in-process bus, brokers
- [Durable jobs](durable-jobs.md) — work that is queued, retried and dead-lettered
- [CQRS dispatch](cqrs.md) — command/query mediation with typed middleware
- [Background workers](background-workers.md) — work beyond the request
- [Object storage](object-storage.md) — files on disk or S3, per tenant
- [Real-time](real-time.md) — WebSocket and SSE from one hub
- [Notifications](notifications.md) — an inbox, preferences and email
- [Sending email](sending-email.md) — a queued mailer over SMTP
- [Outbound HTTP & webhooks](outbound-http.md) — the egress guard and signed deliveries
- [Caching](caching.md) · [Pagination](pagination.md) · [Serialization](serialization.md)

## Language models

- [Language models](language-models.md) · [Agents](agents.md) ·
  [Agent tools (MCP)](agent-tools.md) · [Retrieval (RAG)](retrieval.md)

---

*Part of the [Seiva documentation](../index.md).*
