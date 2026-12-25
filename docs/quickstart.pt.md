# Quickstart

Do nada até um serviço Seiva a correr. Tudo aqui compila **sem** o DORM: a camada
de dados por omissão do scaffold é o sqlx e o repositório de um módulo fica em
memória até ligares uma base de dados, por isso não há nada a instalar além do
Rust.

Pré-requisitos: uma toolchain Rust estável recente (`rustup`). Todas as saídas
abaixo foram medidas num projecto acabado de gerar.

## 1. Instalar a CLI e verificar o ambiente

```console
$ cargo install seiva-cli --locked
$ seiva doctor
toolchain
  ok    rustc            rustc 1.100.1 (20ddd0171 2026-11-25)
  ok    rustfmt          rustfmt 1.11.0-stable (20ddd01716 2026-11-25)
  ok    clippy           clippy 0.1.100 (20ddd01716 2026-11-25)
project
  warn  seiva.toml       none here — not inside a Seiva project
tools
  ok    cargo-watch      cargo-watch 8.5.3
  warn  cargo-expand     not found (optional) — `seiva expand`: cargo install cargo-expand
  ok    containers       docker: Docker version 29.10.2, build 57d3ebd
environment
  ok    APP_ENV          unset
  ok    SEIVA_HTTP_ADDR  unset
  ok    PORT             unset
  ok    DATABASE_URL     unset
  ok    DELONIX_ORM_DSN  unset
binary
  ok    version          0.6.0
  ok    dorm feature     on (marks the boundary; no gateway linked)
  ok    demo commands    off (feature `demo`)
```

O `doctor` reporta cinco secções: a **toolchain** de que precisa, o **projecto**
onde está, as **ferramentas** opcionais que sabe usar, as variáveis de
**ambiente** que mudam o comportamento de uma execução, e com que foi construído o
próprio **binário**. Fora de um projecto a
linha do `seiva.toml` avisa — é o esperado aqui, e passa a `ok` a partir do passo
2. A trabalhar a partir de um checkout em vez do crates.io? O
`cargo install --path crates/seiva-cli` instala o mesmo binário.

O `seiva --help` agrupa todos os comandos: **Project** (`project`, `new`,
`generate`, `service`, `module`, `upgrade`, `ext`), **Development** (`start`,
`task`, `db`, `user`), **Contract** (`openapi`, `routes`, `client`, `proto`,
`expand`), **Quality** (`lint`,
`check`, `doctor`) e **Tooling**. Esta página usa o `project`, o `module`, o
`routes`, o `proto`, o `openapi`, o `start`, o `lint` e o `check`.

## 2. Gerar um projecto e um módulo

```console
$ seiva project new shop
Created `shop` (kind: api). Next: cd shop && seiva module new <name>   # add a module, then `seiva start`

Tip: choose the shape that fits your service with `--kind` (ADR 0024):
  api      an HTTP+gRPC server that hosts your modules (the default)
  worker   a background service for jobs/schedules (no HTTP surface)
  gateway  an HTTP edge/BFF that aggregates upstream services
  event    an event-processor that drains the event bus and reacts

$ cd shop
$ seiva module new catalog
Created module `catalog` (facade v1, 5 layer crates). Registered in the workspace, seiva.toml and schema, and wired into the composition root. Data layer: sqlx — `seiva db init`, `db dev <name>` and `db migrate` drive its native tool.
```

Os nomes são snake_case minúsculo (`shop`, `order_items`). O `project new` dispõe
`modules/`, `apps/shop-api`, `schema/`, `shared/kernel` e `seiva.toml`. O
`seiva module new` escreve depois as cinco camadas já ligadas à framework:
`#[seiva_core::facade]` no contrato, `#[seiva::controller]` no adaptador de interface
(o router axum), e os auxiliares de interface que geram o OpenAPI e o `.proto` do
módulo a partir do descritor. O repositório é em memória, por isso o projecto
compila e corre sem base de dados nenhuma.

Cada camada é um crate, por isso é o compilador que impõe a regra de dependência.
Para um módulo pequeno, o `seiva module new <name> --shape lite` mantém as mesmas
cinco camadas como módulos de **um só** crate, e quem verifica a regra é o `seiva
lint`; o `seiva module reshape` converte entre os dois formatos.

Só um projecto `api` aloja módulos de negócio — num `worker`, `gateway` ou `event`
o `module new` recusa e di-lo, nomeando o comando que ali se aplica. Um nome cujo
prefixo de rota já esteja tomado também é recusado: `account` e `accounts`
montariam ambos em `/v1/accounts`.

## 3. Ler os contratos que a fachada gera

Um `trait` comanda as rotas HTTP, o documento OpenAPI e o proto. Pergunta ao
projecto o que é que ele expõe:

```console
$ seiva routes
seiva: building `shop-api` to read this project's facades ...
METHOD  PATH           ACCESS          OPERATION
GET     /v1/catalogs   catalog.read    catalog_list
POST    /v1/catalogs   catalog.create  catalog_create
GET     /health/live   public          liveness probe
GET     /health/ready  public          readiness probe
GET     /openapi.json  public          OpenAPI document
GET     /docs          public          Swagger UI
GET     /redoc         public          ReDoc
GET     /scalar        public          Scalar
```

A coluna `ACCESS` é a permissão que a rota exige — declarada uma vez no método da
fachada, nunca no router.

```console
$ seiva proto
syntax = "proto3";

package seiva.catalog.v1;

// Generated by seiva from the `Catalog` facade descriptor (version v1).
// Do not edit by hand; regenerate from the facade contract.

service Catalog {
  // requires: catalog.create
  rpc Create(CreateRequest) returns (CreateResponse);
  // requires: catalog.read
  rpc List(ListRequest) returns (ListResponse);
}

$ seiva openapi | head -4
{
  "components": {
    "schemas": {
      "Problem": {
```

Estes três comandos **compilam o projecto** para ler as fachadas que os seus
módulos registam no link, por isso a primeira execução de cada um paga uma
compilação. E precisam de um projecto: corridos fora de um saem com `1` e dizem-no.
(Uma instalação avulsa não traz fachada nenhuma; o
`cargo install seiva-cli --features demo` acrescenta uma fachada de demonstração
embutida, e faz funcionar o `seiva user create`, para experimentar os geradores sem
gerar nada.) Com mais do que um módulo, o `seiva proto` pede `--out <dir>` ou
`--facade <NAME>`: um ficheiro `.proto` leva um só pacote.

## 4. Pôr a correr

```console
$ seiva start
seiva: starting `shop-api` in development ...
seiva: serving on http://127.0.0.1:8080
```

O `seiva start` põe `APP_ENV=development` e corre o binário do próprio projecto.
Com o `cargo watch` instalado recompila e reinicia a cada alteração; sem ele o
comando di-lo uma vez e corre um `cargo run` simples. Se o endereço já estiver
tomado, recusa no momento — dizendo quem o segura — em vez de pagar primeiro uma
compilação inteira.

Noutro terminal:

| Pedido | Resposta |
| --- | --- |
| `curl -s -o /dev/null -w '%{http_code}' localhost:8080/health/live` | `200` |
| `… /health/ready` | `200` com o serviço pronto, `503` enquanto arranca ou drena |
| `… /openapi.json` | `200` — o documento OpenAPI 3.1 gerado |
| `… /docs` | `200` — Swagger UI (também `/redoc` e `/scalar`) |
| `… /v1/catalogs` | `401` — rota guardada, e ainda não há chamador autenticado |

Esse `401` é o ponto: uma rota de fachada é negada por omissão. A rota exige
`catalog.read`, não há autenticação configurada, e por isso a resposta é um
documento de problema RFC 9457 em vez de dados. Define `SEIVA_OIDC_JWKS_FILE`,
`_ISSUER` e `_AUDIENCE` para verificar Bearer JWTs; um conjunto de chaves em falta
ou malformado faz o arranque falhar em vez de admitir toda a gente.

Precedência do endereço: `--port` › `SEIVA_HTTP_ADDR` (`host:porto` completo) ›
`PORT` (só o porto) › o porto configurado no projecto. O `APP_ENV=production` liga
a guarda de segurança de produção, por isso atalhos de desenvolvimento como o
`SEIVA_EXPOSE_ERROR_DETAILS` são recusados no arranque. Com `SIGTERM` (ou Ctrl-C)
a prontidão passa a `503` de imediato e os pedidos em curso drenam antes de o
processo sair.

## 5. Manter a arquitectura honesta

```console
$ seiva lint
seiva lint: contract check passed for 1 module(s).

$ seiva check

  fmt      ok
  clippy   ok
  lint     ok
  test     ok
seiva check: all 4 steps passed.
```

O `lint` corre as funções de aptidão — a regra de dependência entre camadas e o
contrato de confiança zero dos módulos. O `check` corre todos os portões que um
pull request deve passar e reporta-os em conjunto, para uma violação falhar
localmente em vez de falhar na CI.

## A seguir

- [Persistir um módulo em Postgres](howto/persist-a-module.md) — troca o
  repositório em memória.
- [O teu primeiro dia](first-day.md) — quanto custaram mesmo os primeiros dez
  minutos, medido.
- [O tutorial](getting-started/shop/part-1-the-modular-monolith.md) — o mesmo
  projecto `shop`, construído módulo a módulo.
- [Guia de arquitectura](architecture.md) — as camadas, o contrato e o papel de
  cada crate.
- O DORM é público ([ngolacloud/dorm](https://github.com/ngolacloud/dorm),
  Apache-2.0, `dorm-core` no crates.io) e não precisa de credenciais; ver «DORM:
  experimental, optional, and isolated» no guia de arquitectura.
