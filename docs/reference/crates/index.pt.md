# Referência de crates

O Seiva é um workspace de crates focados; o teu projecto usa só os de que precisa. Esta
página diz o que cada um detém. A API ao nível dos tipos está na
[referência da API](https://ngolacloud.github.io/seiva/api/), e o `cargo doc --no-deps`
gera-a para a tua versão.

Um projecto novo começa com `seiva` e `seiva-core`. Tudo o resto se
acrescenta quando um módulo precisa: uma feature do `seiva`, ou um dos crates abaixo.

## O contrato

| Crate | Detém |
| --- | --- |
| `seiva` | O ponto de entrada de que os teus módulos dependem: as macros `facade`, `controller` e `WireSchema`, os dados de seed, o documento OpenAPI 3.1 (`seiva::openapi`), e os módulos listados em [Servir](#servir). |
| `seiva-core` | Aquilo contra que se escrevem uma fachada e um caso de uso, sem transporte: as portas (`UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`), os tipos do contrato (`Problem`, `Validate`, `Ctx`), as macros do contrato, o mediador de comandos e consultas (`cqrs`), o git como porta, e os doubles em memória na feature `testing`. |
| `seiva-macros` | As macros procedurais, reexportadas pelo `seiva`. |
| `seiva::grpc` | Os documentos proto3, a partir das fachadas; conversão de erros para um `Status` gRPC (feature `grpc-tonic`). |

## Servir

Estes são módulos do `seiva`. As features predefinidas são `server`, que traz `http` e
`worker`; `config` e `openapi` estão sempre lá.

| Módulo | Feature | Detém |
| --- | --- | --- |
| `seiva::http` | `http` | O transporte HTTP: `router_with_modules`, a pilha de camadas, `Valid<T>`, a guarda de permissões, `Scoped<T>`, `RequestCtx`, saúde e `/docs`. |
| `seiva::server` | `server` | O runtime: configuração a partir do ambiente, o ciclo de serviço, encerramento gracioso. HTTP/2 é a feature `http2`, TLS mútuo é a `mtls`. |
| `seiva::config` | nenhuma | Variáveis de ambiente tipadas, todas verificadas no arranque, e a guarda de produção `AppEnv`. |
| `seiva::worker` | `worker` | O ciclo de um worker: intervalo, encerramento gracioso, métricas. |
| `seiva::observability` | `metrics`, `tracing-otlp` | Métricas Prometheus e traces OpenTelemetry, opcionais. |
| `seiva::client` | `client` | Chamadas ao serviço de outro módulo, com breaker, novas tentativas e limite de tempo. |
| `seiva::resilience` | `resilience` | Circuit breaker, política de novas tentativas e limite de tempo, para qualquer chamada. |

E estes são crates:

| Crate | Detém |
| --- | --- |
| `seiva::ratelimit` | Um limite de taxa partilhado por todas as réplicas, em Redis (feature `ratelimit-redis`). |
| `seiva::console_admin` | A consola de administração opcional em `/admin` (feature `console-admin`). Um serviço sem ela responde `404` aí. |

## Dados

O sqlx é o predefinido. Os adaptadores marcados *não publicado* só se compilam a partir deste repositório.

| Crate | Detém |
| --- | --- |
| `seiva::persistence::sqlx` | A camada predefinida, sobre Postgres (feature `sqlx`; precisa do Rust 1.94): unit of work, outbox e o seu relay, idempotência, auditoria, refresh tokens, segurança ao nível da linha, notificações (feature `notifications`), entregas de webhooks (feature `webhook-delivery`). |
| `seiva::ambient_tx` | A transacção a que um repositório se junta sem a receber; partilhada pelos adaptadores SQL (feature `ambient-tx`, ligada com a `sqlx`). |
| `seiva_persistence::seaorm` | A camada SeaORM (feature `seaorm`). O relay do `seiva::persistence::sqlx` entrega os seus eventos. *Não publicado.* |
| `seiva::orm` | O DORM, o ORM nativo (feature `orm`, experimental): corre na transacção do `seiva::persistence::sqlx`, com a sua outbox. |
| `seiva-analytics` | Exportação e importação de Parquet e CSV através do DuckDB, e análise só de leitura. *Não publicado.* |

## Eventos, jobs e entrega

| Crate | Detém |
| --- | --- |
| `seiva::events` | O bus em processo: subscritores, e um despachante que salta eventos já tratados. |
| `seiva::messaging` | O envelope CloudEvents e os brokers: NATS, AMQP e Kafka (features `messaging-nats`, `messaging-amqp`, `messaging-kafka`). |
| `seiva::jobs` | A porta da fila de jobs duráveis: leases, novas tentativas, dead letters. |
| `seiva::persistence::sqlx::jobs` | A fila de jobs sobre Postgres (features `sqlx` e `jobs`). |
| `seiva::webhooks` | Assinar e verificar webhooks (Standard Webhooks). |
| `seiva::webhooks::delivery` | Entregar webhooks a subscritores, com novas tentativas (feature `webhook-delivery`). |
| `seiva::egress` | A guarda das chamadas de saída: bloqueia endereços privados e hosts fora da lista (cliente na feature `egress-client`). |

## Ficheiros, email e tempo real

| Crate | Detém |
| --- | --- |
| `seiva::storage` | Armazenamento de objectos por tenant (feature `storage`), em disco local ou S3 (`storage-s3`), com URLs pré-assinados e intervalos de bytes (`storage-http`). |
| `seiva::realtime` | O hub de WebSocket e SSE (feature `realtime-ws`), e a ponte entre réplicas (feature `realtime-redis`). |
| `seiva::notifications` | Uma caixa de notificações, preferências por canal, e distribuição por email (feature `mail`) e tempo real (feature `realtime`). |
| `seiva::mail` | A mensagem de email, a porta `Mailer`, e o envio através da fila de jobs. |
| `seiva::mail::smtp` | O mailer SMTP; o TLS é obrigatório (feature `mail-smtp`). |
| `seiva::mail::templates` | Modelos de email, com HTML escapado e variantes por tenant (feature `mail-templates`). |
| `seiva::mail::dns` | A verificação de que o domínio do destinatário aceita email (feature `mail-dns`). |

## Identidade e segredos

| Crate | Detém |
| --- | --- |
| `seiva::identity` | Quem está a chamar: autenticadores de JWT e de chaves de API, rotação de JWKS, tokens de acesso e refresh tokens. |
| `seiva::auth` | Hashing de palavras-passe (Argon2id), a política para uma nova e o bloqueio do login. |
| `seiva::mfa` | Códigos TOTP, códigos de recuperação e step-up. |
| `seiva-passkeys` | Passkeys. *Não publicado.* |
| `seiva::oauth` | A lógica de um servidor de autorização OAuth 2.1, sem os endpoints HTTP. |
| `seiva::scim` | Aprovisionamento de utilizadores e grupos por SCIM 2.0 (rotas com a feature `http` também). |
| `seiva::kms` | Cifra de segredos guardados, com chaves no Vault, num KMS de cloud ou num ficheiro local. |

## Modelos de linguagem

| Crate | Detém |
| --- | --- |
| `seiva::llm` | A porta do modelo: mensagens, ferramentas, streaming, rotas e alternativas. |
| `seiva::llm::client` | O transporte HTTP do `seiva::llm` (feature `llm-client`). |
| `seiva::ai_gateway` | Identidade, orçamento, máscara, guardrails e auditoria à volta de cada chamada ao modelo (feature `ai-gateway`; os seus endpoints são a `ai-gateway-server`). |
| `seiva::agent` | Um ciclo de agente com limites, com aprovação para escritas. |
| `seiva::mcp_server` | As tuas fachadas como ferramentas MCP, com as permissões de quem chama. |
| `seiva::rag` | Recuperação que filtra por tenant e permissão, com fontes citadas, e um índice que segue o outbox. |
| `seiva::persistence::sqlx::pgvector` | O índice vectorial sobre Postgres (features `sqlx` e `rag`). |

## Ferramentas e testes

| Crate | Detém |
| --- | --- |
| `seiva-cli` | O comando `seiva`: `cargo install seiva-cli`. |

## Relacionado

- [Arquitectura](../../architecture.md) · [O descritor de contrato](../contract-descriptor.md)
- [Guias temáticos](../../topics/index.md) · [Estado de publicação](../../publishing.md)

---

*Parte da [documentação do Seiva](../../index.md).*
