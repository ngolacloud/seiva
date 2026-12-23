# Architecture Decision Records

Um registo por decisão: o contexto, o que se decidiu, o que mais foi considerado, e as
consequências. Um registo tem data e fica como foi escrito; quando uma decisão posterior
o altera, é o registo posterior que o diz. Cada um indica o seu próprio estado, e alguns
estão decididos mas não totalmente construídos.

Os números 0023 e 0051–0054 não estão em uso.

## Fundações e estrutura do módulo

- [ADR 0001](../adr/0001-seiva-foundations.md) — Fundações do Seiva
- [ADR 0002](../adr/0002-core-ports-and-test-doubles.md) — Portas do núcleo e duplos de teste
- [ADR 0003](../adr/0003-module-layering-and-facade-impl.md) — Camadas do módulo e a fachada
- [ADR 0010](../adr/0010-extension-integration-contract.md) — Contrato de integração de extensões
- [ADR 0024](../adr/0024-project-kinds.md) — Perfis de projecto (--kind)
- [ADR 0056](../adr/0056-cloud-native-platform-framework.md) — Framework de plataforma cloud-native — substitui o 0030; construído em parte
- [ADR 0058](../adr/0058-lite-module-shape.md) — O formato lite de módulo

## Contrato e transporte

- [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md) — Fidelidade de contrato do wire-schema
- [ADR 0012](../adr/0012-cloud-native-health-and-limits.md) — Saúde e limites cloud-native
- [ADR 0018](../adr/0018-wire-ids-as-strings.md) — Ids no fio como strings
- [ADR 0025](../adr/0025-wire-schema-serde-fidelity.md) — O WireSchema reflecte o serde
- [ADR 0026](../adr/0026-per-route-load-control.md) — Controlo de carga por rota
- [ADR 0046](../adr/0046-typed-event-contract.md) — Contrato tipado de eventos
- [ADR 0047](../adr/0047-mutual-tls.md) — TLS mútuo

## Dados

- [ADR 0004](../adr/0004-dorm-data-layer-gateway.md) — O gateway da camada de dados DORM
- [ADR 0011](../adr/0011-durable-idempotency.md) — Idempotência durável
- [ADR 0022](../adr/0022-seed-and-demo-data-as-csv.md) — Dados de seed e demo em CSV
- [ADR 0030](../adr/0030-pluggable-data-layer.md) — Camada de dados plugável — substituído pelo 0056
- [ADR 0032](../adr/0032-object-storage.md) — Armazenamento de objectos
- [ADR 0044](../adr/0044-native-rls.md) — RLS nativo do Postgres
- [ADR 0055](../adr/0055-project-schema-independent-of-the-orm.md) — O esquema do projecto, independente do ORM
- [ADR 0057](../adr/0057-native-duckdb.md) — DuckDB nativo

## Eventos, workers e entrega

- [ADR 0020](../adr/0020-command-bus-and-pipeline-behaviors.md) — Bus de comandos e behaviors do pipeline
- [ADR 0021](../adr/0021-in-process-event-bus-and-choreography.md) — Bus de eventos em processo e coreografia
- [ADR 0028](../adr/0028-worker-concurrency-safety.md) — Segurança de concorrência dos workers
- [ADR 0031](../adr/0031-native-realtime-ws-sse.md) — Tempo real nativo (WebSocket + SSE)
- [ADR 0033](../adr/0033-webhook-delivery-engine.md) — Motor de entrega de webhooks
- [ADR 0034](../adr/0034-durable-job-queue.md) — Fila de jobs durável
- [ADR 0041](../adr/0041-native-mail.md) — Mail nativo
- [ADR 0042](../adr/0042-notifications-webpush.md) — Notificações e Web Push
- [ADR 0050](../adr/0050-webhook-ledger-claim-fencing.md) — Vedação de claims do ledger de webhooks

## Identidade e segurança

- [ADR 0005](../adr/0005-object-level-authorization-bola.md) — Autorização ao nível do objecto (BOLA)
- [ADR 0006](../adr/0006-identity-and-authentication.md) — Identidade e autenticação
- [ADR 0014](../adr/0014-supply-chain-audit-excluded-lockfiles.md) — Auditoria da cadeia de fornecimento dos lockfiles excluídos
- [ADR 0015](../adr/0015-distributed-rate-limit.md) — Rate limiting distribuído
- [ADR 0017](../adr/0017-pluggable-password-hashing.md) — Hashers de password plugáveis
- [ADR 0019](../adr/0019-fail-closed-authorization.md) — Autorização fail-closed
- [ADR 0029](../adr/0029-bola-lint-fitness-function.md) — Fitness function de BOLA no lint
- [ADR 0035](../adr/0035-refresh-tokens.md) — Refresh tokens rotativos
- [ADR 0036](../adr/0036-mfa-totp.md) — MFA (TOTP)
- [ADR 0037](../adr/0037-passkeys-webauthn.md) — Passkeys (WebAuthn)
- [ADR 0038](../adr/0038-oauth-authz-server.md) — Servidor de autorização OAuth 2.1
- [ADR 0039](../adr/0039-scim-provisioning.md) — Provisionamento SCIM
- [ADR 0040](../adr/0040-oidc-sso-flow.md) — Fluxo de login OIDC SSO
- [ADR 0043](../adr/0043-append-only-audit.md) — Log de auditoria append-only
- [ADR 0045](../adr/0045-egress-ssrf-guard.md) — Guarda de egress / SSRF
- [ADR 0049](../adr/0049-envelope-encryption-kms.md) — Cifra por envelope (seiva-kms)

## Consola de admin

- [ADR 0008](../adr/0008-admin-console-as-an-extension.md) — A consola de admin como extensão
- [ADR 0009](../adr/0009-per-module-admin-registration.md) — Registo de admin por módulo
- [ADR 0013](../adr/0013-admin-mutation-audit.md) — Auditoria de mutações de admin
- [ADR 0016](../adr/0016-dxjs-admin-console.md) — Consola de admin em dxjs

## Observabilidade e IA

- [ADR 0027](../adr/0027-native-observability.md) — Observabilidade nativa
- [ADR 0048](../adr/0048-ai-gateway-and-llm-harness.md) — Gateway de IA e harness de LLM

---

*Parte da [documentação do Seiva](../index.md).*
