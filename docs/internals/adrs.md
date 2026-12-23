# Architecture Decision Records

One record per decision: the context, what was decided, what else was considered, and
the consequences. A record is dated and stays as written; when a later decision
changes it, the later record says so. Each one states its own status, and some are
decided but not fully built.

The numbers 0023 and 0051–0054 are not in use.

## Foundations and module structure

- [ADR 0001](../adr/0001-seiva-foundations.md) — Seiva foundations
- [ADR 0002](../adr/0002-core-ports-and-test-doubles.md) — Core ports and test doubles
- [ADR 0003](../adr/0003-module-layering-and-facade-impl.md) — Module layering and the facade
- [ADR 0010](../adr/0010-extension-integration-contract.md) — Extension integration contract
- [ADR 0024](../adr/0024-project-kinds.md) — Project kinds (--kind)
- [ADR 0056](../adr/0056-cloud-native-platform-framework.md) — Cloud-native platform framework — supersedes 0030; built in part
- [ADR 0058](../adr/0058-lite-module-shape.md) — The lite module shape

## Contract and transport

- [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md) — Wire-schema contract fidelity
- [ADR 0012](../adr/0012-cloud-native-health-and-limits.md) — Cloud-native health and limits
- [ADR 0018](../adr/0018-wire-ids-as-strings.md) — Wire ids as strings
- [ADR 0025](../adr/0025-wire-schema-serde-fidelity.md) — WireSchema reflects serde
- [ADR 0026](../adr/0026-per-route-load-control.md) — Per-route load control
- [ADR 0046](../adr/0046-typed-event-contract.md) — Typed event contract
- [ADR 0047](../adr/0047-mutual-tls.md) — Mutual TLS

## Data

- [ADR 0004](../adr/0004-dorm-data-layer-gateway.md) — The DORM data-layer gateway
- [ADR 0011](../adr/0011-durable-idempotency.md) — Durable idempotency
- [ADR 0022](../adr/0022-seed-and-demo-data-as-csv.md) — Seed and demo data as CSV
- [ADR 0030](../adr/0030-pluggable-data-layer.md) — Pluggable data layer — superseded by 0056
- [ADR 0032](../adr/0032-object-storage.md) — Object storage
- [ADR 0044](../adr/0044-native-rls.md) — Native Postgres RLS
- [ADR 0055](../adr/0055-project-schema-independent-of-the-orm.md) — The project schema, independent of the ORM
- [ADR 0057](../adr/0057-native-duckdb.md) — Native DuckDB

## Events, workers and delivery

- [ADR 0020](../adr/0020-command-bus-and-pipeline-behaviors.md) — Command bus and pipeline behaviors
- [ADR 0021](../adr/0021-in-process-event-bus-and-choreography.md) — In-process event bus and choreography
- [ADR 0028](../adr/0028-worker-concurrency-safety.md) — Worker concurrency safety
- [ADR 0031](../adr/0031-native-realtime-ws-sse.md) — Native real-time (WebSocket + SSE)
- [ADR 0033](../adr/0033-webhook-delivery-engine.md) — Webhook delivery engine
- [ADR 0034](../adr/0034-durable-job-queue.md) — Durable job queue
- [ADR 0041](../adr/0041-native-mail.md) — Native mail
- [ADR 0042](../adr/0042-notifications-webpush.md) — Notifications and Web Push
- [ADR 0050](../adr/0050-webhook-ledger-claim-fencing.md) — Webhook ledger claim fencing

## Identity and security

- [ADR 0005](../adr/0005-object-level-authorization-bola.md) — Object-level authorization (BOLA)
- [ADR 0006](../adr/0006-identity-and-authentication.md) — Identity and authentication
- [ADR 0014](../adr/0014-supply-chain-audit-excluded-lockfiles.md) — Supply-chain audit of excluded lockfiles
- [ADR 0015](../adr/0015-distributed-rate-limit.md) — Distributed rate limiting
- [ADR 0017](../adr/0017-pluggable-password-hashing.md) — Pluggable password hashers
- [ADR 0019](../adr/0019-fail-closed-authorization.md) — Fail-closed authorization
- [ADR 0029](../adr/0029-bola-lint-fitness-function.md) — BOLA lint fitness function
- [ADR 0035](../adr/0035-refresh-tokens.md) — Rotating refresh tokens
- [ADR 0036](../adr/0036-mfa-totp.md) — MFA (TOTP)
- [ADR 0037](../adr/0037-passkeys-webauthn.md) — Passkeys (WebAuthn)
- [ADR 0038](../adr/0038-oauth-authz-server.md) — OAuth 2.1 authorization server
- [ADR 0039](../adr/0039-scim-provisioning.md) — SCIM provisioning
- [ADR 0040](../adr/0040-oidc-sso-flow.md) — OIDC SSO login flow
- [ADR 0043](../adr/0043-append-only-audit.md) — Append-only audit log
- [ADR 0045](../adr/0045-egress-ssrf-guard.md) — Egress / SSRF guard
- [ADR 0049](../adr/0049-envelope-encryption-kms.md) — Envelope encryption (seiva-kms)

## Admin console

- [ADR 0008](../adr/0008-admin-console-as-an-extension.md) — Admin console as an extension
- [ADR 0009](../adr/0009-per-module-admin-registration.md) — Per-module admin registration
- [ADR 0013](../adr/0013-admin-mutation-audit.md) — Admin mutation audit
- [ADR 0016](../adr/0016-dxjs-admin-console.md) — dxjs admin console

## Observability and AI

- [ADR 0027](../adr/0027-native-observability.md) — Native observability
- [ADR 0048](../adr/0048-ai-gateway-and-llm-harness.md) — AI gateway and LLM harness

---

*Part of the [Seiva documentation](../index.md).*
