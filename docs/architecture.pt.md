# Arquitectura

O Delonix Seiva é uma framework de backend assente numa ideia: **um módulo é dono
dos seus dados e expõe um único contrato legível por máquina.** Tudo o resto — as
rotas HTTP, o serviço gRPC, o documento OpenAPI, as verificações de permissões —
é derivado desse contrato. Este guia explica a estratificação, o contrato, e como
as peças se encaixam.

## A regra de dependência

Um módulo são cinco camadas. Por omissão cada uma é um crate, e o compilador impõe a direcção das dependências — não
consegues violar a arquitectura e ainda assim compilar. Uma seta `a ──► b` lê-se
«`a` depende de `b`» (ADR 0003); `application` e `infrastructure` dependem também
do crate só-de-traits `seiva-ports`:

```
            interface
             │      │
             ▼      ▼
      application ──► facade ──► (seiva, seiva-contract)
        │      ▲
        ▼      │
      domain   │
        ▲      │
        └───infrastructure
```

- **`domain`** — entidades e regras de negócio, mais a **porta de repositório** do
  módulo (um trait com um erro de domínio, `RepositoryError`). Não depende de nada
  (nem sequer da framework). Exemplo: `notes_domain::Note`, `accounts_domain::User`
  com as suas regras de username/credenciais.
- **`facade`** — o contrato público e versionado do módulo: um trait anotado com
  `#[seiva::facade]` mais os seus DTOs. Os DTOs não carregam segredos nem
  preocupações de persistência. Esta é a *única* coisa que outros módulos e
  transportes vêem.
- **`application`** — os casos de uso: um serviço que implementa o trait da
  fachada sobre **portas** de saída (a porta de repositório que o `domain` define e
  a `application` reexporta, mais as portas transversais da framework, de
  `seiva-ports`). Sem transporte e sem camada de dados — não nomeia `axum`, nem SQL,
  nem DORM.
- **`infrastructure`** — adaptadores concretos para essas portas (o repositório). Um
  módulo novo começa em memória; com sqlx, o `seiva-data-sqlx` dá a unidade de
  trabalho, a outbox e a transacção a que o teu repositório se junta.
- **`interface`** — ligação do transporte (o `#[seiva::controller]` vive aqui).
  Depende da `application` e da `facade` — nunca da `infrastructure` nem do
  `domain` (ADR 0003): o controller é genérico sobre as portas, e a app que corre o
  módulo (a sua raiz de composição) injecta os adaptadores concretos.

Os módulos `examples/notes` e `examples/accounts` são a forma canónica e
exactamente o que `seiva module new` esqueletiza.

**O formato lite (ADR 0058).** `seiva module new <m> --shape lite` mantém as mesmas
cinco camadas e a mesma regra num **só** crate: `src/facade.rs` …
`src/interface.rs`, ligado como `<m>::interface::…`. O compilador deixa de recusar
uma dependência proibida; quem a recusa é o `seiva lint`, que lê que camadas irmãs
e que crates o código de cada camada nomeia, por isso um projecto lite tem de
correr o `seiva lint` no CI. É o começo mais leve para um módulo pequeno; o
`examples/bookmarks` é a referência. O `seiva service add` separa um módulo lite
da mesma maneira, e o `seiva module reshape <m> --to layered` passa-o a cinco
crates quando deixar de caber num.

## O contrato de fachada

`#[seiva::facade(version = "v1")]` mantém o teu trait tal como escrito e gera um
tipo `<Trait>Facade` de tamanho zero cujo `DESCRIPTOR` é conhecido em tempo de
compilação:

```rust
pub struct FacadeDescriptor {
    pub name: &'static str,        // "Accounts"
    pub version: &'static str,     // "v1"
    pub methods: &'static [MethodDescriptor],
}
pub struct MethodDescriptor {
    pub name: &'static str,        // "create_user"
    pub requires: &'static str,    // "accounts.create"  (from #[requires(..)])
    pub params: &'static [Param],  // [{ name: "cmd", ty: "CreateUser" }]
    pub output: &'static str,      // "Result<UserDto, AccountsError>"
}
```

Não há reflexão nem registo em runtime: um método ou permissão em falta é um facto
de tempo de compilação. O equivalente escrito à mão daquilo que a macro gera está
documentado em `seiva::contract`.

## Transportes gerados a partir do descritor

Um contrato, três transportes — nenhum mantido à mão:

- **HTTP** (`seiva-http` + `#[seiva::controller]`): a macro gera
  `<trait>_router(service) -> axum::Router`, uma rota por método. A versão do
  caminho e a permissão exigida são lidas do descritor (nunca fixadas no código); a
  guarda rejeita um chamador sem a permissão com um `application/problem+json`
  RFC 9457. Os corpos de pedido são validados (`Valid<T>`).
- **gRPC** (`seiva-grpc`): `proto_document(&FacadeDescriptor) -> String` renderiza
  um serviço proto3 via um mapa documentado e auditável de tipo-Rust → tipo-proto;
  os parâmetros de contexto da framework não são campos de fio; `Result<T, E>` é
  desembrulhado para `T`. A feature opcional `tonic` mapeia um erro de fachada para
  `tonic::Status` pela sua variante tipada: `status_from_error` aceita qualquer
  `E: Into<Problem>` (a mesma conversão que o HTTP usa), e o status do problema
  escolhe o código gRPC, de modo que uma variante se apresenta da mesma forma nos
  dois transportes. Um erro `String` sem tipo recorre a uma pesquisa de
  palavras-chave na sua mensagem.
- **OpenAPI** (`seiva-openapi`): `openapi_document(ApiInfo, &[FacadeDescriptor])`
  constrói um documento OpenAPI 3.1 válido — operações sob os seus caminhos
  versionados, `x-seiva-requires` e segurança bearer para métodos guardados,
  esquemas placeholder honestos para tipos opacos. Servido ao vivo em
  `/openapi.json`.

O `seiva openapi`, o `seiva routes`, o `seiva proto` e o `seiva client generate`
constroem o teu projecto e lêem as fachadas dele, por isso o que imprimem é o que o
serviço serve.

## As portas (`seiva-ports`)

A camada de application depende apenas deste crate só-de-traits, por isso é
testável sem servidor, broker ou base de dados (`seiva-testing` fornece dublês em
memória):

- `Clock` — a fonte de tempo.
- `IdGenerator` — ids estáveis de 16 bytes.
- `EventPublisher` — publicar um evento de domínio.
- `Scope` — o inquilino para o qual uma transacção corre, ou `Scope::Global`, que o
  `seiva lint` recusa sem um marcador revisto.
- `UnitOfWork` — **por escopo**: `transaction(scope, || async { ... })` corre o
  corpo numa só transacção. Com o `seiva-data-sqlx`, o `EventPublisher` escreve para a
  **outbox transaccional** na *mesma* transacção, por isso a mudança de negócio e o
  evento fazem commit juntos; o `SqlxOutboxRelay` entrega-o depois aos subscritores.

O mesmo crate define as portas opcionais: `IdempotencyStore`, `AuditSink`,
`RateLimitStore`, `RefreshTokenStore` e `AnalyticalQueries`.

## Despacho de comandos/consultas (`seiva-cqrs`)

O barramento interno de aplicação: traits `Command`/`Query`, os seus handlers, e um
`Mediator<H>` ligado estaticamente (monomorfizado — um handler em falta é um erro
de compilação, não um panic em runtime). Middleware tipado embrulha o despacho:
`Instrument` (conta despachos) e `CacheQueries` (memoiza uma consulta, deixa passar
os comandos). Esta é a costura onde os atributos `#[cached]`/`#[policy]` da fachada
assentam.

## O servidor (`seiva-server`)

O runtime que um módulo instala — o "main":

- `serve(config, shutdown)` liga um listener, constrói a app a partir de
  `seiva_http::router` (`/openapi.json`, `/docs`, `/health/live`, `/health/ready`), comuta a saúde
  `Starting → Ready` uma vez ligado e `→ Draining` no sinal de encerramento,
  continua a servir durante o atraso de drenagem (`SEIVA_SHUTDOWN_DRAIN_SECS`)
  para o orquestrador o tirar de rotação, e serve com
  `axum::serve(..).with_graceful_shutdown(..)`. Uma raiz de composição chama
  `serve_router_with_drain(.., config.shutdown_drain, ..)`.
- As passagens de fundo — o relay da outbox, uma fila de jobs — correm ao lado com o
  `seiva::worker::run_worker`, que é dono do intervalo, da verificação de encerramento
  e das métricas.
- `ServerConfig` é lido 12-factor (`seiva-config`): `SEIVA_HTTP_ADDR` > `PORT` >
  `127.0.0.1:8080`, mais `APP_ENV` e uma guarda que rejeita atalhos de dev em
  produção.

## Crates transversais

Todos são por adesão, e [os crates](reference/crates/index.md) lista-os todos:

- **Contrato** — `seiva-contract`: `Ctx`, `Principal`, `Problem` e `Validate` sem
  transporte, para uma fachada não depender nem de axum nem de tokio.
- **Eventos e trabalho** — `seiva-events`, `seiva-messaging` (NATS, AMQP, Kafka),
  `seiva-worker`, `seiva-jobs`.
- **Identidade** — `seiva-identity`, `seiva-auth` (Argon2id), `seiva-auth-mfa`,
  `seiva-auth-webauthn`, `seiva-oauth`, `seiva-scim`.
- **Chegar às pessoas** — `seiva-mail`, `seiva-notifications`, `seiva-realtime`.
- **Ficheiros e chamadas de saída** — `seiva-storage`, `seiva-egress`, `seiva-webhooks`,
  `seiva-webhook-delivery`.
- **Operação** — `seiva-config`, `seiva-observability`, `seiva-resilience`,
  `seiva-ratelimit-redis`, `seiva-kms`.
- **Inteligência artificial** — `seiva-llm`, `seiva-ai-gateway`, `seiva-agent`,
  `seiva-mcp-server`, `seiva-rag`.

## Fitness functions (`seiva lint`)

O `lint_project` do `cargo-seiva` codifica a arquitectura em quatro verificações,
pela ordem por que as corre: o contrato de zero-trust `[[uses]]`/`[[allow]]` do
módulo, a regra de dependência entre camadas, a neutralidade da camada de dados
(nenhum crate de ORM ou adaptador nomeado por uma camada pura, ADR 0030) e a
política de âmbito de inquilino (nenhum `Scope::Global` literal sem marcador na
camada de aplicação ou de domínio de um módulo, ADR 0029). Correm na CLI e são
testadas unitariamente no CI, por isso um desvio das regras falha o build em vez de
ser entregue.

## Para onde vai (ADR 0056)

Tudo o que está acima descreve o código de hoje. O
[ADR 0056](adr/0056-cloud-native-platform-framework.md) substitui o ADR 0030 e está
construído em parte. Construído: o `seiva service add`, o portão de publicação, a regra
que mantém os crates do núcleo sem I/O, e a porta `seiva-git`. Por construir: o DORM
trazido para dentro como ORM nativo, `seiva-orm`, o crate `seiva-core`, e o exemplo
`ngolacloud-mini`. Por isso a fronteira do DORM, abaixo, vale agora e não para sempre.

## DORM: experimental, opcional e isolado

O DORM é uma camada de dados experimental (o scaffold usa o sqlx por omissão) e entra através de exactamente um crate,
`seiva-data-dorm` (o padrão Gateway), por trás da feature `dorm`. Desligar a camada
de dados é simplesmente não compilar esse crate. Para que o build por omissão não
puxe ORM nenhum, o gateway e os seus companheiros (`seiva-outbox-relay`,
`seiva-rag-worker`, `seiva-mcp`) são **excluídos do workspace por omissão**.

O DORM é público ([ngolacloud/dorm](https://github.com/ngolacloud/dorm),
Apache-2.0): o gateway depende do `dorm-core`/`dorm-outbox` publicados no crates.io,
e o `seiva-rag-worker`/`seiva-mcp` fixam uma revisão git pública. Jobs de CI
dedicados (`dorm-gateway`, `rag-worker`, `dorm-e2e`) compilam e testam esses crates
sem segredo nenhum. A feature `dorm` continua por ligar no build por omissão: o job
de lint corre `cargo clippy --all-features`, por isso ligá-la puxaria o DORM para o
build por omissão. Isso já não é um problema de credenciais, só uma decisão sobre o
peso do build por omissão.

## Ver também

- [Quickstart](quickstart.md) — esqueletizar, correr e chamar um serviço
  ponta-a-ponta.
- [`docs/adr/`](internals/adrs.md) — as decisões de desenho (fundações, a fronteira do ORM, a
  resolução do modelo de tx, …).
