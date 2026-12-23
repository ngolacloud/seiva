# Guias temáticos ("Usar o Seiva")

Estes guias são **orientados à compreensão**: cada um discute uma camada ou
preocupação em profundidade, explicando não só o *como* mas o *porquê*. São os
guias temáticos "Usar o Seiva".

## As camadas

- **[A camada de dados](data-layer/index.md)** — sqlx por omissão, por trás da tua
  própria porta de repositório: modelos, consultas, migrações, transacções,
  múltiplas bases de dados.
- **[A camada de transporte](transport/index.md)** — fachadas, controladores,
  encaminhamento, pedidos/respostas, a pilha de middleware, composição.
- **[Validação e DTOs](validation.md)** — entrada validada e erros RFC 9457.
- **[Documentos da API](api-documents.md)** — OpenAPI, a UI dos docs e proto. (O
  Seiva é API-first: gera os próprios documentos da API em vez de templates HTML.)

## Identidade, segurança, correcção

- [Autenticação](authentication.md) — um `Principal` verificado: OIDC/JWT, chaves de API, segundos factores, negação por omissão
- [Sessões](sessions.md) — tokens de acesso curtos e refresh tokens rotativos
- [Autorização](authorization.md) — ao nível do objecto, `Scoped<T>` fail-closed (BOLA)
- [Segurança](security.md) — a postura segura por omissão (cabeçalhos, limitação de taxa, OWASP API Top 10)
- [Testes](testing.md) — fakes, testes de controlador, funções de fitness arquitectural

## Operar um serviço

- [Configuração](configuration.md) — config 12-factor tipada e a guarda AppEnv
- [Observabilidade](observability.md) — logs estruturados, correlação, métricas, tracing
- [Desempenho e cloud-native](performance.md) — binário único, distroless, probes

## Ferramentas transversais

- [Mensageria e eventos](messaging-and-events.md) — a outbox, o bus em processo, brokers
- [Jobs duráveis](durable-jobs.md) — trabalho em fila, com novas tentativas e dead letter
- [Despacho CQRS](cqrs.md) — mediação comando/consulta com middleware tipado
- [Workers em segundo plano](background-workers.md) — trabalho para além do pedido
- [Armazenamento de objectos](object-storage.md) — ficheiros em disco ou S3, por inquilino
- [Tempo real](real-time.md) — WebSocket e SSE a partir de um só hub
- [Notificações](notifications.md) — uma caixa de entrada, preferências e email
- [Envio de email](sending-email.md) — um mailer em fila sobre SMTP
- [HTTP de saída e webhooks](outbound-http.md) — a guarda de egress e entregas assinadas
- [Caching](caching.md) · [Paginação](pagination.md) · [Serialização](serialization.md)

## Modelos de linguagem

- [Modelos de linguagem](language-models.md) · [Agentes](agents.md) ·
  [Ferramentas para agentes (MCP)](agent-tools.md) · [Recuperação (RAG)](retrieval.md)

---

*Parte da [documentação do Seiva](../index.md).*
