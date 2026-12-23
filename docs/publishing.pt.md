# Estado da publicação

Para um projecto gerado pelo `seiva project new` compilar **standalone** — fora da
árvore do próprio framework — cada crate `seiva-*` que ele nomeia tem de resolver
por versão a partir do crates.io. O scaffold emite requisitos por versão
(`seiva = "0.4"`, `seiva-http = "0.4"`, …; as camadas do próprio projecto ficam
`path`), por isso o que conta é se o registo os tem.

## Estado, medido a 2026-12-15

**35 crates estão no crates.io na `0.4.0`**, sob a licença dupla MIT/Apache.
Medido contra o próprio registo (`GET /api/v1/crates?q=seiva`), e não contra uma
lista mantida à mão:

```
cargo-seiva  seiva  seiva-agent  seiva-ai-gateway  seiva-auth  seiva-cli
seiva-client  seiva-config  seiva-console-admin  seiva-contract  seiva-cqrs
seiva-data-sqlx  seiva-events  seiva-grpc  seiva-http  seiva-identity
seiva-kms  seiva-llm  seiva-macros  seiva-mcp-server  seiva-messaging
seiva-observability  seiva-openapi  seiva-ports  seiva-rag
seiva-ratelimit-redis  seiva-realtime  seiva-resilience  seiva-server
seiva-sql-ambient-tx  seiva-storage  seiva-testing  seiva-webhook-delivery
seiva-webhooks  seiva-worker
```

Um projecto gerado compila, portanto, só a partir do crates.io — sem
`[patch.crates-io]`, sem git. O workflow
[`adoption-canary`](https://github.com/ngolacloud/seiva/blob/main/.github/workflows/adoption-canary.yml)
prova-o todas as semanas de fora da árvore: instala o `seiva-cli` do registo, gera
um projecto, afirma que o manifesto não traz secção de patch, e compila-o.

## Fora do crates.io

Treze dos 57 crates da árvore não estão lá por um motivo que a próxima versão, só por
si, não resolve (medido a 2026-12-23), e a razão não é a mesma:

| Crate | Porquê |
| --- | --- |
| `seiva-mcp`, `seiva-rag-worker` | Dependem do DORM por **revisão de git**, e o crates.io recusa isso à partida |
| `seiva-data-dorm`, `seiva-outbox-relay` | `publish = false`: a fronteira do DORM, mantida fora da superfície publicada ([ADR 0004](adr/0004-dorm-data-layer-gateway.md)) |
| `seiva-data-seaorm` | `publish = false`, ao contrário do irmão de sqlx. O `--data seaorm` regista a camada e o projecto compila, mas o adaptador de referência não se instala a partir do registo |
| `seiva-controller-test` | `publish = false`: um crate de prova para a macro `#[seiva::controller]`, não um produto |
| `seiva-auth-webauthn`, `seiva-llm-reqwest`, `seiva-rag-pgvector`, `seiva-jobs-sqlx`, `seiva-mail-smtp`, `seiva-mail-dns`, `seiva-duckdb` | Publicáveis, apenas nunca publicados. Cada um está fora do workspace por omissão — uma dependência MPL-2.0 e Rust 1.89, no primeiro; uma pilha HTTP/TLS pesada, no segundo; um cliente de Postgres, nos dois seguintes; o `lettre` com a pilha de TLS dele, no quinto; o `hickory-resolver`, no sexto; e um amálgama C++ que leva ~24 minutos a compilar, no último — e cada um compila num job de CI próprio |

Outros nove faltam só porque não houve release desde que foram acrescentados: o
`seiva-auth-mfa`, o `seiva-egress`, o `seiva-git`, o `seiva-jobs`, o `seiva-mail`, o
`seiva-mail-templates`, o `seiva-notifications`, o `seiva-oauth` e o `seiva-scim`. São membros
publicáveis vulgares e o próximo release leva-os, e é por isso que não estão na
tabela acima — a tabela é para crates que um release não resolve.

## A ordem de publicação

Publica-se de baixo para cima, um crate de cada vez, esperando que cada um se
propague no índice antes do seguinte. A ordem deriva-se do grafo, não de uma lista
num documento — **as dependências declaradas para os testes contam**, e é por isso
que o `seiva-testing` tem de vir antes dos onze crates cujos testes o usam.

Ordena topologicamente os membros publicáveis do workspace pelo array
`dependencies` do `cargo metadata --format-version 1` (que também lista as
dependências de tipo `dev`), **deitando fora a aresta de um crate para si
próprio**. Esta última parte não é pormenor: um crate que liga a sua própria
feature `testing` para os testes dele declara uma dependência `dev` de **si
mesmo**, e uma ordenação que leve essa aresta a sério nunca o consegue colocar.
Sete crates faltavam à ordem que esta página dava até 2026-12-18 exactamente por
isso — o `seiva-auth-mfa`, o `seiva-git`, o `seiva-jobs`, o `seiva-mail`, o
`seiva-notifications`, o `seiva-oauth` e o `seiva-scim` — que é o que uma
derivação reportou como ciclo e um leitor tomou por lista completa. Os 43 membros
publicáveis, numa ordem que vale hoje:

```
seiva-auth → seiva-config → seiva-git → seiva-kms → seiva-macros →
seiva-messaging → seiva-observability → seiva-ports → seiva-contract →
seiva-ratelimit-redis → seiva-resilience → seiva-client → seiva-egress →
seiva-llm → seiva-sql-ambient-tx → seiva-storage → seiva-testing →
seiva-auth-mfa → seiva-cqrs → seiva-identity → seiva-ai-gateway →
seiva-oauth → seiva-realtime → seiva-webhooks → seiva-worker → seiva →
cargo-seiva → seiva-events → seiva-grpc → seiva-jobs → seiva-mail →
seiva-mail-templates → seiva-notifications → seiva-openapi → seiva-cli →
seiva-http → seiva-console-admin → seiva-mcp-server → seiva-agent →
seiva-rag → seiva-scim → seiva-server → seiva-webhook-delivery
```

O `seiva-data-sqlx` está fora do workspace, por isso publica-se por caminho —
`cargo publish --manifest-path crates/seiva-data-sqlx/Cargo.toml` — depois de o
`seiva-ports`, o `seiva-sql-ambient-tx`, o `seiva-messaging`, o `seiva-events` e o
`seiva-notifications` da mesma
versão estarem no índice. Os outros sete crates publicáveis fora do workspace vão no fim,
da mesma forma: `seiva-duckdb`, `seiva-llm-reqwest`, `seiva-auth-webauthn`,
`seiva-jobs-sqlx`, `seiva-mail-dns`, `seiva-mail-smtp` e `seiva-rag-pgvector`. Com eles,
uma release completa são 51 crates.

## O que um bump de versão tem de tocar

Um bump não é só o campo `version`:

- **Os vinte lockfiles fora da raiz.** Cada crate e cada app excluídos do
  workspace têm o seu `Cargo.lock`, e os jobs de CI que os compilam correm com
  `--locked`: `apps/ai-gateway`, `apps/admin-data-e2e`, `apps/dorm-e2e`,
  `apps/webhook-delivery-service`, `apps/webhook-delivery-e2e`, `benchmarks/hot-path`,
  `crates/seiva-auth-webauthn`, `crates/seiva-data-dorm`,
  `crates/seiva-data-seaorm`, `crates/seiva-data-sqlx`, `crates/seiva-duckdb`,
  `crates/seiva-jobs-sqlx`, `crates/seiva-llm-reqwest`, `crates/seiva-mail-dns`,
  `crates/seiva-mail-smtp`,
  `crates/seiva-mcp`, `crates/seiva-outbox-relay`, `crates/seiva-rag-pgvector`,
  `crates/seiva-rag-worker` e `benchmarks/rust-frameworks/seiva`. Deixa o cargo reconciliar cada um
  (`cargo metadata --manifest-path <dir>/Cargo.toml`) — nunca se edita um lockfile
  à mão, e muito menos com procurar-e-substituir sobre um número de versão: um
  crate de terceiros pode ter o mesmo número.
- **Os requisitos de versão no projecto de benchmark gerado**
  (`benchmarks/rust-frameworks/seiva`), que pede o framework por requisito
  (`"0.4"`) com um `[patch.crates-io]` local. Um bump de minor que deixe o
  requisito para trás faz o patch deixar de casar, e o cargo vai buscar a versão
  antiga ao crates.io sem dizer nada.
- **O `FRAMEWORK_VERSION`** em `crates/seiva/src/scaffold.rs`, o requisito que o
  scaffold emite, e o manifesto da extensão da consola
  (`crates/seiva-console-admin/seiva-extension.toml`). Os testes do scaffold
  derivam do `FRAMEWORK_VERSION`, por isso um bump que se esqueça de um destes
  rebenta a suite.

Depois do bump, e antes de publicar, prova-se o empacotamento: o
`cargo package -p <crate>` resolve as dependências internas por versão, por isso
só passa quando a versão da árvore já é a que vai ser publicada.

## Uma quebra sobe o minor

Antes da 1.0, uma quebra na API de um crate publicado move `0.3 → 0.4`, nunca
`0.3.0 → 0.3.1`: o cargo actualiza um patch sozinho, por isso uma quebra enviada
como patch parte todas as compilações a jusante que pediram `"0.3"`. O job
`semver` corre o `cargo-semver-checks` em cada pull request contra a sua própria
base, e a etiqueta `semver-breaking` é o registo de que a quebra foi decidida; a
secção «Upgrading» do CHANGELOG diz como migrar.

## Histórico

- **2026-11-05** — os primeiros 12 crates de biblioteca publicados na `0.1.0`.
- **2026-11-16** — `seiva-cli` destravado: os comandos de demonstração passaram
  para trás de uma feature `demo` desligada por omissão, e as dependências de
  exemplo não publicáveis saíram do manifesto, porque o `cargo publish` exige
  `version` em toda a dependência `path`, optional ou não.
- **2026-12-01** — o `seiva-grpc`, o `seiva-sql-ambient-tx` e o `seiva-data-sqlx`
  passaram a publicáveis, e um projecto que usa o adaptador de sqlx deixou de ter
  de fixar tudo por git.
- **2026-12-14** — `0.3.0`: 35 crates. O bump de minor foi forçado, não escolhido
  — o `cargo-semver-checks` mediu uma quebra de nível major no `seiva-webhooks`
  (o número de parâmetros de um método de trait, um campo de struct, uma variante
  de enum), vinda da vedação de reclamações do livro de webhooks
  ([ADR 0050](adr/0050-webhook-ledger-claim-fencing.md)).
- **2026-12-15** — `0.4.0`: 35 crates. Forçado outra vez, e desta vez por uma
  quebra que a ferramenta não vê: o `JwtAuthenticator::new` do `seiva-identity`
  recebe um `jsonwebtoken::jwk::JwkSet`, o crate não reexporta o `jsonwebtoken`, e
  a dependência passou da 9.3.1 para a 10.4 por causa da
  [GHSA-h395-gr6q-cpjc](https://github.com/advisories/GHSA-h395-gr6q-cpjc) — logo
  quem constrói o seu JWKS com a 9 deixa de compilar, enquanto o caminho do tipo na
  assinatura fica igual. Todo o resto da release é correcção; a secção «Upgrading»
  do CHANGELOG diz quem tem de agir.
- **2026-12-23** — `0.5.0` e `0.5.1`: com tag no GitHub, **não** no crates.io, onde a
  `0.4.0` continua a ser a última. Instala a CLI com
  `cargo install --git https://github.com/ngolacloud/seiva --tag v0.5.1 seiva-cli --locked`;
  os projectos que ela gera vão buscar o framework à mesma revisão de git.

## Nota

O `cargo publish` é externo, irreversível e exige a conta crates.io do dono. Não
está automatizado, e nada na CI o faz.
