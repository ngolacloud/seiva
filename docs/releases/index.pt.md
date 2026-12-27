# Notas de lançamento

O que mudou, e quando. O registo de engenharia corrente vive em
[progress.md](../progress.md); esta página regista os resumos por lançamento.

## 0.8.0 — nenhuma escrita perdida dada como sucesso (2026-12-27)

Os quatro crates estão no [crates.io](https://crates.io/crates/seiva) na `0.8.0`.

```toml
seiva = { version = "0.8", features = ["sqlx", "auth"] }
```

- **Uma escrita perdida no sqlx é um erro.** Quando o código ignorava o erro de uma instrução falhada, o
  `SqlxUnitOfWork` respondia `Ok`, embora o PostgreSQL não tivesse guardado nada.
- **Um subscritor que entra em panic já não pára a outbox.** O evento dele é repetido e depois posto de
  lado, e os seguintes são entregues.
- **Só se lê como JSON o que é JSON.** Uma escrita com corpo e outro `Content-Type`, ou nenhum, recebe um `415`.

Para mudar um projecto da 0.7, corre isto na raiz dele:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

O `seiva upgrade` não trata disto por ti:

- **Envia `Content-Type: application/json`** em todos os clientes que escrevem. O cliente TypeScript gerado
  já o faz.
- **Põe num savepoint uma instrução que possa falhar**, como mostram as
  [transacções](../topics/data-layer/transactions.md), senão a transacção toda é um erro.
- **O `seiva::sqlx` saiu.** Dentro de um grupo `use seiva::{…}`, muda `sqlx` para `persistence::sqlx`.

O [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) tem os pormenores.

## 0.7.0 — um ORM nativo, e produção por omissão (2026-12-26)

Os quatro crates estão no [crates.io](https://crates.io/crates/seiva) na `0.7.0`.

```toml
seiva = { version = "0.7", features = ["orm", "auth"] }
```

- **O [`seiva::orm`](../dorm/index.md)** é o DORM como módulo do Seiva, sobre o sqlx e nas transacções
  dele. É experimental. O DORM publicado saiu.
- **Um só comando para o esquema.** O `seiva schema sync` mantém iguais o esquema, o código Rust e as
  migrações.
- **Um trace atravessa a outbox**, do pedido até ao subscritor do evento.
- **Mais seguro por omissão.** As credenciais recusadas são limitadas e registadas, e um login já não
  diz que contas existem.

Para mudar um projecto da 0.6, corre isto na raiz dele:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

Dois valores por omissão mudaram, e o `seiva upgrade` não os define por ti:

- **Sem `APP_ENV`, um serviço corre como `production`.** Para um `cargo run` simples, define
  `APP_ENV=development`; o `seiva start` já o faz.
- **`/docs`, `/redoc`, `/scalar` e `/openapi.json` respondem `404` em produção.** Define
  `SEIVA_EXPOSE_DOCS=true` para os publicar.

Um projecto com `data/dorm.schema` tem [passos próprios](../howto/switch-to-dorm.md#a-partir-do-dorm-publicado).
O [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) tem os pormenores.

## 0.6.0 — uma framework, quatro crates (2026-12-25)

O [crates.io](https://crates.io/crates/seiva) tem quatro crates do Seiva na `0.6.0`: `seiva`,
`seiva-core`, `seiva-macros` e `seiva-cli`. Os outros crates `seiva-*` são agora módulos do
`seiva`, e ligas o que precisas com uma feature
([ADR 0061](../adr/0061-four-published-crates.md)).

```toml
seiva = { version = "0.6", features = ["sqlx", "auth"] }
```

Para mudar um projecto da 0.4 ou da 0.5, corre isto na raiz dele:

```console
$ cargo install seiva-cli --locked
$ seiva upgrade && cargo update && seiva check
```

O `seiva upgrade` troca os crates antigos, muda os caminhos no código e lista o que não
mudou. Os crates antigos continuam no crates.io, com a `0.4.1` como última versão, por isso um projecto que não
actualize continua a compilar.

A `0.5.0` e a `0.5.1` saíram só no GitHub, por isso para quem vem da 0.4 esta versão traz
também as mudanças delas. O [cheatsheet](../reference/cheatsheet.md) lista-as, e o
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) tem os pormenores.

## 0.4.0 — a framework instala-se a partir do registo (2026-12-15)

Trinta e cinco crates no [crates.io](https://crates.io/crates/seiva) em `0.4.0`, o
`seiva-cli` entre eles: a CLI passa a instalar-se do registo em vez de por git.

```toml
seiva = "0.4"
```

```console
$ cargo install seiva-cli --locked
```

**O crate chapéu é o `seiva`.** Para a `0.1.0` foi publicado como
`delonix-seiva`; esse nome foi renomeado (commit `fbad8d5`) e a sua única versão
está **retirada**, pelo que a linha de dependência antiga já não resolve. O
crates.io não redirecciona, por isso quem chegar ao nome antigo só vê que foi
retirado.

### Porque é que a menor subiu

Antes da 1.0, uma quebra move `0.3 → 0.4` ([estabilidade](../stability.md)), e este
lançamento tem uma: o `seiva-identity` passa a assentar no `jsonwebtoken` 10.4 em
vez do 9, pelo que o `JwtAuthenticator::new` recebe o `JwkSet` desse crate. Quem
leia o seu JWKS com o `jsonwebtoken` 9 e passe o resultado deixa de compilar: mova
também essa dependência para `10.4`. O `JwtAuthenticator::from_jwks_json` recebe uma
string e não é afectado, e um projecto que nunca construa um `JwkSet` passa à `0.4`
sem tocar numa linha.

O `cargo-semver-checks` **não** acusa esta quebra: o caminho do tipo não mudou, só a
sua origem. É por isso que o registo que vale, aqui, é o CHANGELOG e não a
ferramenta.

### Segurança

O `jsonwebtoken` 9.3.1 traz a
[GHSA-h395-gr6q-cpjc](https://github.com/advisories/GHSA-h395-gr6q-cpjc), uma
confusão de tipos que pode contornar a autorização, corrigida na 10.3.0 — e o crate
que valida cada Bearer dependia dele. O `cargo deny` nunca a viu: o RustSec não tem
entrada, e ela apareceu pela base de avisos do GitHub. A partir da 10.x o backend de
criptografia é escolha obrigatória e o crate deixa de trazer o `ring`; o Seiva
escolhe o **`aws_lc_rs`**. A alternativa em Rust puro, o `rust_crypto`, puxa o
`rsa 0.9.10` com a RUSTSEC-2023-0071 (Marvin, recuperação de chave por canal
lateral de tempo) contra exactamente o caminho RSA que um verificador de JWT usa.

Esse backend é também o custo de compilação principal do lançamento. Medido numa
árvore limpa com o registo quente, o `aws-lc-sys` são **63,8 s dos 86,6 s de
compilação** de um projecto gerado — 74 % dela.

### Corrigido — a primeira hora de um projecto novo

A maior parte deste lançamento é a CLI e o scaffold a dizerem a verdade:

- Uma **colisão de prefixo de rota** passa a falhar o arranque nomeando as facades
  que colidem (`Account` e `Accounts` dão ambas `accounts`), em vez de rebentar
  dentro do axum com uma mensagem que não nomeia nem módulo nem causa. A guarda que
  existia para isto nunca podia correr: vivia onde o router já chega construído.
- O `seiva upgrade` deixava um `[patch.crates-io]` apontado a uma checkout da
  framework que já lá não estava, pelo que um projecto actualizado para fora de uma
  checkout local dizia `done.` e depois não compilava.
- O `seiva routes`, o `seiva openapi` e o `seiva proto` **penduravam-se para sempre
  em três das quatro espécies de projecto**: só uma raiz `api` responde ao
  `SEIVA_EMIT`, pelo que num projecto `worker`, `gateway` ou `event` compilavam o
  binário e ficavam à espera de um ciclo que nunca regressa. Agora recusam e dizem
  porquê.
- O `seiva module new` aceitava um nome cujo prefixo de rota já estava tomado e
  **sobrescrevia um módulo existente em silêncio**. Ambos são recusados antes de
  qualquer escrita.
- O `seiva start` gastava uma compilação inteira para descobrir que o endereço
  estava ocupado; agora mede o endereço primeiro e nomeia quem o detém.
- O `seiva db` deixava a ferramenta do próprio adaptador falar pelo Seiva,
  aconselhando uma opção que o próprio `seiva db init` recusa.

### Percurso medido

[O primeiro dia](../first-day.md) foi re-medido contra este lançamento numa
`CARGO_HOME` limpa, com a CLI instalada do crates.io: instalação 66 s, `cargo build`
251 s a frio, `cargo test` 18 s, e o servidor pronto 4 s depois do `seiva start`,
com o `/v1/notes` a responder `403 application/problem+json` a uma chamada não
autenticada.

### Ligações

- Crate: <https://crates.io/crates/seiva>
- Changelog completo: [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md)
- Código: <https://github.com/ngolacloud/seiva>

> As linhas `0.2.x` e `0.3.0` não têm resumo nesta página. O
> [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) é o
> registo delas: traz todos os lançamentos a partir da `0.2.1`.

## 0.1.0 — primeiro lançamento público (2026-11-05)

> Entrada histórica, mantida como registo daquele lançamento. O crate que nomeia,
> `delonix-seiva`, foi mais tarde renomeado para `seiva` e a sua `0.1.0` está
> **retirada**, pelo que a linha de dependência abaixo já não resolve — ver a 0.4.0
> acima.

O primeiro corte publicado da linha `0.1`. A framework está ligada ponta-a-ponta e
verde no CI, e os crates publicáveis estão no
[crates.io](https://crates.io/crates/delonix-seiva) em `0.1.0`, por isso um projecto
gerado compila standalone contra dependências versionadas.

### Destaques

- **Um contrato por módulo.** `#[seiva::facade]` captura as assinaturas de métodos de
  um módulo num `FacadeDescriptor`; o controller HTTP (`#[seiva::controller]`
  → axum), o documento OpenAPI 3.1 e o `.proto` gRPC são todos *gerados* a partir
  dele — sem reflexão, tudo conhecido em tempo de compilação.
- **Clean Architecture imposta pelo grafo de crates.** Cinco crates por módulo
  (`domain`, `application`, `facade`, `infrastructure`, `interface`); a regra de
  dependência é imposta pelo compilador, não por convenção. A camada de application
  codifica apenas contra a fronteira de trait estável em SemVer `seiva-ports`.
- **Um servidor pronto para produção e cluster.** `seiva-server::serve()` compõe o
  router, `/openapi.json`, `/health` (`Starting → Ready → Draining`), encerramento
  gracioso (ctrl-c + SIGTERM), um host de workers e config 12-factor.
- **Baterias.** Identidade Argon2id (`seiva-auth`), config 12-factor tipada
  (`seiva-config`), HMAC Standard Webhooks (`seiva-webhooks`), despacho CQRS
  (`seiva-cqrs`), CloudEvents + brokers (`seiva-messaging`), idempotência durável,
  rate limiting distribuído (Redis), e uma consola de admin servida a partir dos
  contratos do módulo.
- **DORM como a camada de dados por omissão e opcional** por trás de um gateway,
  mantida fora do workspace público para que os crates da framework compilem sem
  credenciais privadas.
- **Scaffold.** `seiva project new` / `seiva module new` emitem módulos com
  transporte ligado que compilam e respondem `POST → 201` prontos a usar.

### Crates publicados (crates.io, `0.1.0`)

Treze crates de framework: `delonix-seiva` (o entrypoint), `seiva-ports`,
`seiva-macros`, `seiva-config`, `seiva-auth`, `seiva-webhooks`, `seiva-cqrs`,
`seiva-openapi`, `seiva-http`, `seiva-server`, `seiva-messaging`,
`seiva-identity` e `seiva-testing`. Adiciona a framework a um projecto com:

```toml
delonix-seiva = "0.1"
```

Os crates acoplados ao DORM (`seiva-data-dorm`, `seiva-outbox-relay`,
`seiva-rag-worker`, `seiva-mcp`) e os `seiva-cli` / `seiva-grpc` acoplados à demo
são `publish = false` por intenção; vê [publicação](../publishing.md) para a
justificação. O `seiva-cli` instala-se com
`cargo install --git https://github.com/ngolacloud/seiva seiva-cli`.

### Desempenho

Numa i9-13900H de 20 cores sobre loopback (medido a 2026-11-05, ressalvas em
[benchmarks](../benchmarks.md)), o servidor Rust serviu aproximadamente **3.4× o
débito de uma framework Python interpretada** e **16× o de uma stack Python WSGI**
em `GET /health`, e **~4.8× / ~15×** respectivamente num `POST` JSON com validação,
com um p99 abaixo de **0.8 ms** em ambos os endpoints. Volta a medir no teu próprio
hardware antes de citar um rácio.

### Ligações

- Crate: <https://crates.io/crates/delonix-seiva>
- Referência da API (rustdoc): <https://ngolacloud.github.io/seiva/>
- Fonte: <https://github.com/ngolacloud/seiva>

## Relacionado

- [Registo de engenharia](../progress.md) · [Estado da publicação](../publishing.md) ·
  [O processo de lançamento](../internals/release-process.md)

---

*Parte da [documentação do Seiva](../index.md), organizada pelos quatro modos
Diátaxis (tutoriais · guias temáticos · referência · guias práticos).*
