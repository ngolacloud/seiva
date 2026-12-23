# Referência de crates

O Seiva é um workspace de crates focados; o teu projecto usa só os de que precisa. Esta
página diz o que cada um detém. A API ao nível dos tipos está na
[referência da API](https://ngolacloud.github.io/seiva/api/), e o `cargo doc --no-deps`
gera-a para a tua versão.

Um projecto novo começa com `seiva`, `seiva-contract`, `seiva-ports`, `seiva-http`,
`seiva-server`, `seiva-openapi`, `seiva-grpc` e, para os testes, `seiva-testing`. Tudo o resto se acrescenta quando um
módulo precisa.

## O contrato

| Crate | Detém |
| --- | --- |
| `seiva` | O ponto de entrada de que os teus módulos dependem: as macros `facade`, `controller` e `WireSchema`, o descritor `contract`, os dados de seed, e o runtime de workers (feature `worker`). |
| `seiva-contract` | Os tipos de que uma fachada precisa, sem transporte: `Problem` (RFC 9457), `Validate`, `Ctx`, `Principal`. |
| `seiva-ports` | Os traits contra os quais a camada de aplicação programa: `UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`, `Scope`, e os traits de armazenamento. |
| `seiva-macros` | As macros procedurais, reexportadas pelo `seiva`. |
| `seiva-openapi` | O documento OpenAPI 3.1, a partir das fachadas. |
| `seiva-grpc` | Os documentos proto3, a partir das fachadas; conversão de erros para um `Status` gRPC (feature `tonic`). |
| `seiva-cqrs` | Um mediador de comandos e consultas com middleware tipado. |

## Servir

| Crate | Detém |
| --- | --- |
| `seiva-http` | O transporte HTTP: `router_with_modules`, a pilha de camadas, `Valid<T>`, a guarda de permissões, `Scoped<T>`, `RequestCtx`, saúde e `/docs`. |
| `seiva-server` | O runtime: configuração a partir do ambiente, o ciclo de serviço, encerramento gracioso, TLS mútuo (feature `mtls`). |
| `seiva-config` | Variáveis de ambiente tipadas, todas verificadas no arranque, e a guarda de produção `AppEnv`. |
| `seiva-worker` | O ciclo de um worker: intervalo, encerramento gracioso, métricas. Reexportado como `seiva::worker`. |
| `seiva-observability` | Métricas Prometheus e traces OpenTelemetry, opcionais. |
| `seiva-ratelimit-redis` | Um limite de taxa partilhado por todas as réplicas, em Redis. |
| `seiva-client` | Chamadas ao serviço de outro módulo, com breaker, novas tentativas e limite de tempo. |
| `seiva-resilience` | Circuit breaker, política de novas tentativas e limite de tempo, para qualquer chamada. |
| `seiva-console-admin` | A consola de administração opcional em `/admin`. Um serviço sem ela responde `404` aí. |

## Dados

O sqlx é o predefinido. Os adaptadores marcados *não publicado* só se compilam a partir deste repositório.

| Crate | Detém |
| --- | --- |
| `seiva-data-sqlx` | A camada predefinida, sobre Postgres: unit of work, outbox e o seu relay, idempotência, auditoria, refresh tokens, segurança ao nível da linha, notificações (feature `notifications`). |
| `seiva-sql-ambient-tx` | A transacção a que um repositório se junta sem a receber; partilhada pelos adaptadores SQL. |
| `seiva-data-seaorm` | O adaptador de referência SeaORM. Não tem relay da outbox. *Não publicado.* |
| `seiva-data-dorm` | O adaptador DORM, experimental (feature `dorm`). *Não publicado.* |
| `seiva-outbox-relay` | O relay da outbox do DORM para um broker. *Não publicado.* |
| `seiva-duckdb` | Exportação e importação de Parquet e CSV através do DuckDB, e análise só de leitura. *Não publicado.* |

## Eventos, jobs e entrega

| Crate | Detém |
| --- | --- |
| `seiva-events` | O bus em processo: subscritores, e um despachante que salta eventos já tratados. |
| `seiva-messaging` | O envelope CloudEvents e os brokers: NATS, AMQP e Kafka, cada um por trás de uma feature. |
| `seiva-jobs` | A porta da fila de jobs duráveis: leases, novas tentativas, dead letters. |
| `seiva-jobs-sqlx` | A fila de jobs sobre Postgres. *Não publicado.* |
| `seiva-webhooks` | Assinar e verificar webhooks (Standard Webhooks). |
| `seiva-webhook-delivery` | Entregar webhooks a subscritores, com novas tentativas. |
| `seiva-egress` | A guarda das chamadas de saída: bloqueia endereços privados e hosts fora da lista (cliente na feature `client`). |

## Ficheiros, email e tempo real

| Crate | Detém |
| --- | --- |
| `seiva-storage` | Armazenamento de objectos por tenant, em disco local ou S3 (feature `s3`), com URLs pré-assinados e intervalos de bytes. |
| `seiva-realtime` | O hub de WebSocket e SSE (feature `ws`), e a ponte entre réplicas (feature `redis-bridge`). |
| `seiva-notifications` | Uma caixa de notificações, preferências por canal, e distribuição por email e tempo real. |
| `seiva-mail` | A mensagem de email, a porta `Mailer`, e o envio através da fila de jobs. |
| `seiva-mail-smtp` | O mailer SMTP; o TLS é obrigatório. *Não publicado.* |
| `seiva-mail-templates` | Modelos de email, com HTML escapado e variantes por tenant. *Não publicado.* |
| `seiva-mail-dns` | A verificação de que o domínio do destinatário aceita email. *Não publicado.* |

## Identidade e segredos

| Crate | Detém |
| --- | --- |
| `seiva-identity` | Quem está a chamar: autenticadores de JWT e de chaves de API, rotação de JWKS, tokens de acesso e refresh tokens. |
| `seiva-auth` | Hashing de palavras-passe (Argon2id). |
| `seiva-auth-mfa` | Códigos TOTP, códigos de recuperação e step-up. *Não publicado.* |
| `seiva-auth-webauthn` | Passkeys. *Não publicado.* |
| `seiva-oauth` | A lógica de um servidor de autorização OAuth 2.1, sem os endpoints HTTP. *Não publicado.* |
| `seiva-scim` | Aprovisionamento de utilizadores e grupos por SCIM 2.0 (rotas na feature `http`). *Não publicado.* |
| `seiva-kms` | Cifra de segredos guardados, com chaves no Vault, num KMS de cloud ou num ficheiro local. |

## Modelos de linguagem

| Crate | Detém |
| --- | --- |
| `seiva-llm` | A porta do modelo: mensagens, ferramentas, streaming, rotas e alternativas. |
| `seiva-llm-reqwest` | O transporte HTTP do `seiva-llm`. *Não publicado.* |
| `seiva-ai-gateway` | Identidade, orçamento, máscara, guardrails e auditoria à volta de cada chamada ao modelo. |
| `seiva-agent` | Um ciclo de agente com limites, com aprovação para escritas. |
| `seiva-mcp-server` | As tuas fachadas como ferramentas MCP, com as permissões de quem chama. |
| `seiva-mcp` | O servidor MCP do DORM sobre HTTP. *Não publicado.* |
| `seiva-rag` | Recuperação que filtra por tenant e permissão, com fontes citadas. |
| `seiva-rag-pgvector` | O índice vectorial sobre Postgres. *Não publicado.* |
| `seiva-rag-worker` | Indexação de modelos do DORM. *Não publicado.* |

## Ferramentas e testes

| Crate | Detém |
| --- | --- |
| `seiva-cli` | O comando `seiva`: `cargo install seiva-cli`. |
| `cargo-seiva` | As regras de arquitectura por trás do `seiva lint`, também como `cargo seiva lint`. |
| `seiva-testing` | Doubles em memória das portas, para os teus testes. |
| `seiva-git` | O git como porta, com um double em memória (feature `testing`). Ainda não tem um adaptador real. *Não publicado.* |
| `seiva-controller-test` | A prova da macro de controlador, deste repositório. *Não publicado.* |

## Relacionado

- [Arquitectura](../../architecture.md) · [O descritor de contrato](../contract-descriptor.md)
- [Guias temáticos](../../topics/index.md) · [Estado de publicação](../../publishing.md)

---

*Parte da [documentação do Seiva](../../index.md).*
