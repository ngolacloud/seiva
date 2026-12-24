# Estado da publicação

Para um projecto gerado pelo `seiva project new` compilar **standalone** — fora da
árvore do próprio framework — cada crate `seiva-*` que ele nomeia tem de resolver
por versão a partir do crates.io. O scaffold emite requisitos por versão
(`seiva = "0.5"`, `seiva-core = "0.5"`, …; as camadas do próprio projecto ficam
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

Dezasseis dos 30 crates da árvore não estão no crates.io (medido a 2026-12-24), e a
[ADR 0061](adr/0061-four-published-crates.md) mantém-nos assim: o Seiva publica quatro
crates, e não se acrescenta nenhum nome. Treze levam `publish = false`, por isso o cargo
recusa enviá-los:

| Crate | Porquê |
| --- | --- |
| `seiva-mcp`, `seiva-rag-worker` | Dependem do DORM por **revisão de git**, e o crates.io recusa isso à partida |
| `seiva-data-dorm`, `seiva-outbox-relay` | `publish = false`: a fronteira do DORM, mantida fora da superfície publicada ([ADR 0004](adr/0004-dorm-data-layer-gateway.md)) |
| `seiva-data-seaorm` | `publish = false`, ao contrário do irmão de sqlx. O `--data seaorm` regista a camada e o projecto compila, mas o adaptador de referência não se instala a partir do registo |
| `seiva-auth-webauthn`, `seiva-duckdb`, `seiva-jobs-sqlx`, `seiva-llm-reqwest`, `seiva-mail-dns`, `seiva-mail-smtp`, `seiva-mail-templates`, `seiva-rag-pgvector` | `publish = false`: nunca publicados. Todos menos o `seiva-duckdb` e o `seiva-auth-webauthn` passam a fazer parte de um dos quatro |

O `seiva-core` é um dos quatro e espera pela `0.6.0`. Substitui o `seiva-ports`, o
`seiva-contract`, o `seiva-testing` e o `seiva-cqrs`; o `seiva` substitui o `seiva-http`, o
`seiva-openapi`, o `seiva-server`, o `seiva-config`, o `seiva-worker`, o
`seiva-observability`, o `seiva-client`, o `seiva-resilience`, o
`seiva-identity`, o `seiva-auth`, o `seiva-kms`, o `seiva-events`, o `seiva-messaging`, o
`seiva-webhooks`, o `seiva-webhook-delivery` e o `seiva-realtime`. Os nomes antigos ficam no
registo na `0.4.0`. Os outros dois são o `seiva-mail` e o
`seiva-notifications`. Há crates no crates.io que dependem deles, por isso continuam
publicáveis até serem integrados. Não os publiques. O portão `published_names` falha quando
qualquer outro nome pode ser publicado.

## A ordem de publicação

**A `0.5.x` não vai para o crates.io.** A próxima release que vai é a `0.6.0`, com os quatro
crates da ADR 0061: `seiva-macros`, `seiva-core`, `seiva` e `seiva-cli`, cada um depois de
estarem no índice aqueles de que depende.

Um patch `0.4.x` publica-se a partir da linha da `v0.4.0`, só para os crates que já estão no
registo. A ordem deriva-se do grafo e não de uma lista: ordena-os topologicamente pelo array
`dependencies` do `cargo metadata --format-version 1`, que inclui as dependências declaradas
para os testes, e deita fora a aresta de um crate para si próprio. Um crate que liga a sua
própria feature `testing` tem uma, e a ordenação reporta-a como ciclo.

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
- **O `FRAMEWORK_VERSION`** em `crates/seiva-cli/src/scaffold.rs`, o requisito que o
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
