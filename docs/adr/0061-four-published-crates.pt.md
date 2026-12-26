# ADR 0061 — Quatro crates publicados: o `seiva` é o framework, as capacidades são features, e a divisão em crates deixa de ser pública

- Estado: Aceite (2026-12-23; construído — ver «Estado da implementação»)
- Data: 2026-12-23
- Decisores: NgolaCloud
- Emenda: ADR 0056 (a família `seiva-orm*` do D1 e o adaptador de git do D5 passam a módulos e features, não a crates publicados)
- Emendada por: [ADR 0062](0062-one-persistence-contract.md) (2026-12-26; decisão 4: os nomes e a pasta dos crates não publicados)
- Segue: ADR 0003 (a regra das camadas), ADR 0056 (o `seiva-core` e a regra sem I/O), ADR 0058 (a regra das camadas lida no código-fonte)

## Contexto

O Seiva é um só framework. No crates.io parece trinta e cinco produtos. Medido a
2026-12-23:

| o que se mediu | número |
| --- | --- |
| crates em `crates/` | 57 |
| desses, já no crates.io (`0.4.0`) | 35 |
| desses, publicáveis mas nunca publicados | 16 |
| versões em que esses crates andam | 1, todos juntos |
| linhas do `seiva` que são o scaffold da CLI | cerca de 7 800 em 10 500 |

Dividir uma biblioteca em crates publicados compra versões independentes. O Seiva não as
usa: todos os crates saem com o mesmo número no mesmo dia. Fica só o custo. Quem chega tem
de aprender qual de trinta e cinco nomes acrescentar, uma release é uma sequência ordenada
de envios irreversíveis, e cada fronteira interna é uma API pública que o SemVer passa a
proteger.

Os outros frameworks Rust respondem a isto de forma consistente. A tabela conta os crates da
mesma família alcançados a partir do crate principal, com os opcionais e sem as CLIs, lidos
do índice do crates.io a 2026-12-23:

| framework | crates na família |
| --- | --- |
| poem, loco | 2 |
| axum, rocket | 3 |
| cot | 4 |
| sqlx | 7 |
| actix-web | 11 |
| salvo | 23 |
| dioxus | 33 |
| bevy | 69 |

O número varia; a porta de entrada não. Todos pedem ao utilizador que dependa de **um** crate
e escolha features. O Seiva pede `seiva`, `seiva-http`, `seiva-server`, `seiva-openapi`,
`seiva-ports`, `seiva-contract` e mais, num só projecto gerado.

Dois factos da ferramenta marcam o mínimo. Uma macro procedural tem de viver num crate
próprio. E o `cargo publish` recusa uma dependência que não esteja no registo, por isso um
crate publicado não consegue esconder um que não o seja: uma fronteira que não deve ser
pública tem de ser um módulo.

## Decisão

**O Seiva publica quatro crates: `seiva`, `seiva-core`, `seiva-macros` e `seiva-cli`. Cada
capacidade é um módulo do `seiva` atrás de uma feature do cargo. Não se publica mais nenhum
nome de crate.**

1. **O que é cada crate.**

    | crate | contém | quem o nomeia |
    | --- | --- | --- |
    | `seiva` | o framework: transporte, servidor, dados, eventos, auth, mail, IA | a raiz de composição, `interface`, `infrastructure` |
    | `seiva-core` | os ports, o contrato de fio, os descritores de facade e de eventos, o port de git, e os duplos em memória atrás de `testing` | `facade`, `application`, e qualquer outra camada |
    | `seiva-macros` | as macros procedurais | ninguém: são reexportadas |
    | `seiva-cli` | o binário `seiva`, o `cargo seiva lint`, o scaffold | a máquina de quem desenvolve |

    O `seiva` reexporta o `seiva-core`. O `seiva-core` é o D2 da ADR 0056, com a regra sem
    I/O e o seu portão inalterados.

2. **Para onde vão os cinquenta e sete.**

    | destino | crates |
    | --- | --- |
    | `seiva-core` (4) | `seiva-ports`, `seiva-contract`, `seiva-testing`, `seiva-git` |
    | `seiva-macros` (1) | o próprio |
    | `seiva-cli` (2) | o próprio, `cargo-seiva`; e o scaffold que hoje vive no `seiva` |
    | `seiva` (1 + 41) | o próprio, e os 41 agrupados abaixo |
    | não publicados (8) | ver a decisão 4 |

    O duplo de LLM do `seiva-testing` vai para o `seiva`, junto do port de LLM que implementa.

3. **As features do `seiva`** são capacidades que o leitor reconhece, não os nomes dos crates
    antigos. Os grupos abaixo fixam para onde vai o código; os nomes finais das features
    decidem-se na fatia que move cada grupo.

    | grupo | crates que passam a módulos |
    | --- | --- |
    | http e servidor (9) | `seiva-http`, `seiva-openapi`, `seiva-cqrs`, `seiva-server`, `seiva-config`, `seiva-worker`, `seiva-observability`, `seiva-client`, `seiva-resilience` |
    | dados (4) | `seiva-data-sqlx`, `seiva-sql-ambient-tx`, `seiva-jobs-sqlx`, `seiva-rag-pgvector` |
    | eventos (7) | `seiva-events`, `seiva-messaging`, `seiva-webhooks`, `seiva-webhook-delivery`, `seiva-jobs`, `seiva-realtime`, `seiva-notifications` |
    | auth (7) | `seiva-identity`, `seiva-auth`, `seiva-auth-mfa`, `seiva-oauth`, `seiva-scim`, `seiva-kms`, `seiva-egress` |
    | mail (4) | `seiva-mail`, `seiva-mail-smtp`, `seiva-mail-dns`, `seiva-mail-templates` |
    | IA (6) | `seiva-llm`, `seiva-llm-reqwest`, `seiva-ai-gateway`, `seiva-agent`, `seiva-rag`, `seiva-mcp-server` |
    | outros (4) | `seiva-grpc`, `seiva-storage`, `seiva-console-admin`, `seiva-ratelimit-redis` |

    As features por omissão servem HTTP e mais nada. Não ligam cliente de base de dados, nem
    cliente HTTP de saída, nem broker. Um projecto escreve uma linha:

    ```toml
    seiva = { version = "0.6", features = ["sqlx", "auth", "mail"] }
    ```

4. **O que fica no repositório e não se publica.** `seiva-data-dorm`, `seiva-outbox-relay`,
    `seiva-mcp` e `seiva-rag-worker`, porque são a fronteira do DORM. `seiva-data-seaorm`,
    como hoje. `seiva-duckdb`, porque uma feature punha uma compilação de C++ de cerca de 24
    minutos em cada `--all-features`. `seiva-auth-webauthn`, porque exige Rust 1.89 e traz uma
    dependência MPL-2.0. O `seiva-controller-test` passa a teste do `seiva`. Publicar qualquer
    deles exige uma emenda a esta ADR.

5. **A regra das camadas mantém o sentido e muda a leitura.** Hoje o lint julga nomes de
    crates, por isso `seiva-http` numa `facade` é uma violação. Com um só crate de framework o
    nome nada diz: `seiva::http` e `seiva::sqlx` são a mesma dependência. Portanto:
    - `facade` e `application` dependem do `seiva-core` e não podem nomear o `seiva`. Num
      módulo layered, o grafo de crates continua a impô-lo.
    - `domain` não pode nomear nenhum dos dois, como hoje.
    - `infrastructure` e `interface` dependem do `seiva`, e o lint julga o **caminho do
      módulo** no código-fonte, com o leitor que a ADR 0058 construiu para o formato lite.

6. **A partir de agora nenhum nome novo chega ao crates.io.** Uma capacidade nova é um módulo
    e uma feature. Um portão falha quando um crate fora dos quatro é publicável, para que um
    quinto nome seja uma decisão num diff.

7. **A árvore consolidada sai como `0.6.0`, e a `0.5.0` não vai para o crates.io.** A `0.5.0`
    recebeu a tag no GitHub a 2026-12-23 e, medido no mesmo dia, nenhum crate dela estava no
    registo. Publicá-la são 51 crates, 16 deles pela primeira vez. Restringi-la aos 35 nomes
    existentes não funciona: o `seiva-webhooks` e o `seiva-data-sqlx` arrastam `seiva-egress`,
    `seiva-jobs`, `seiva-mail` e `seiva-notifications`. A tag fica onde está, por isso a
    consolidação leva o número seguinte. Uma correcção que não possa esperar vai para o
    crates.io como patch `0.4.x`.

8. **Os crates publicados são retirados de uso, não apagados.** A `0.4.0` continua instalável
    e não leva yank, porque há projectos gerados que dependem dela. Depois da `0.6.0`, cada
    crate retirado recebe um último patch cuja descrição e README apontam para o `seiva`.
    Apagar algum é uma escolha à parte e posterior; o crates.io só o permite enquanto o crate
    tiver um único dono, poucos downloads e nenhum crate dependente.

## Alternativas consideradas

- **Publicar só o `seiva`.** É o objectivo à letra, e não é possível: as macros precisam de um
  crate próprio. A CLI podia ser um binário do `seiva`, mas as dependências dela passavam a
  dependências opcionais de todos os serviços.
- **Três crates, com o núcleo dentro do `seiva`.** Menos um nome. O preço é a garantia mais
  forte do framework: um crate `application` que liste o `seiva` alcança o axum e o sqlx, e o
  cargo unifica as features num workspace, por isso desligá-las num manifesto não as desliga
  na compilação. O axum mantém o `axum-core` por uma razão parecida.
- **Manter os crates e pôr uma fachada por cima,** como fazem o bevy e o dioxus. O utilizador
  fica com uma linha, quase sem custo em código. O registo mantém todos os nomes, a release
  mantém os envios ordenados e cada fronteira interna continua pública. Serve um projecto cujas
  partes se usam isoladas; nada do que se mediu diz que as do Seiva o são.
- **Fundir tudo, excepções incluídas.** Uniforme, e faz da compilação do DuckDB e da versão de
  compilador do WebAuthn um custo do `--all-features` de cada contribuidor.
- **Publicar a 0.5.0 no crates.io tal como tem a tag, e consolidar na 0.6.0.** As correcções chegam mais cedo aos
  utilizadores. Acrescenta 16 nomes para retirar uma release depois, e pede duas migrações.

## Consequências

**Mais fácil.** Uma dependência e uma versão para aprender. Uma release são quatro envios.
Mover código entre duas capacidades deixa de ser uma quebra. Os clientes pesados escolhem-se
por feature, em vez de se procurar o crate certo.

**Mais difícil.**

- **A `0.5.0` existe no GitHub e não no crates.io.** Um projecto gerado por uma CLI compilada a
  partir dessa tag pede `"0.5"`, que só um `[patch.crates-io]` fornece. O que essa CLI escreve
  nomeia um caminho na máquina de quem a instalou; tem de nomear a revisão de git. Voltar a
  `"0.4"` não é opção: um módulo `--persist` precisa de uma feature que a `0.4.0` não tem.
- **Todos os utilizadores mudam imports.** `seiva_http::Ctx` passa a um caminho sob `seiva` ou
  `seiva_core`. O CHANGELOG leva a tabela completa de nomes antigos e novos, e os caminhos que
  as macros emitem (`::seiva_http`, `::seiva_mcp_server`) mudam com ele.
- **Uma garantia passa do compilador para o lint.** Em `interface`, o grafo de crates deixa de
  impedir o uso da camada de dados. Tem de ser o `seiva lint` a fazê-lo, por isso a regra nova
  prova-se com uma fixture que a quebra.
- **As features têm de ser testadas em separado.** O `--all-features` prova a união e esconde um
  módulo que se esqueceu de declarar uma. Um monólito também o esconde, porque o cargo unifica
  as features entre módulos, e o erro aparece quando o `seiva service add` compila o módulo
  sozinho. A CI verifica cada feature isolada, e compila cada serviço gerado com `-p`.
- **A versão mínima do Rust depende das features.** A de omissão fica em 1.88; o sqlx pede 1.94.
  A documentação de cada feature di-lo.
- **Uma quebra numa capacidade é uma quebra no `seiva`.** Na prática já é assim, porque todos os
  crates partilham a versão.
- **Os tempos de compilação não estão medidos.** Um crate maior recompila-se como uma unidade
  quando muda o próprio framework. A primeira fusão (fatia 3) mede-o antes de as outras seguirem.

**ADR 0056.** O D1 previa uma família publicada de crates `seiva-orm*`. Com esta ADR o ORM é um
módulo do `seiva` atrás de uma feature, e o derive vive no `seiva-macros`. O adaptador de git do
D5 serve a CLI, por isso é uma feature do `seiva-cli`. O resto da ADR 0056 mantém-se.

**Ordem de trabalho.** Cada fatia deixa a `main` verde e não publica nada.

1. O portão da decisão 6, com uma lista dos nomes de hoje que só pode encolher.
2. O `seiva-core`; o scaffold e o lint passam para o `seiva-cli`.
3. http e servidor, com o tempo de compilação medido antes e depois, e o lint da decisão 5.
4. dados, eventos, auth, mail, IA e o resto, um grupo por pull request.
5. O scaffold, os exemplos, a documentação e o canário de adopção; depois a `0.6.0`.

## Estado da implementação (2026-12-25)

**Construído.** Os números do Contexto foram medidos a 2026-12-23, sobre a árvore em
`7af1ce7`, a API do crates.io e o seu índice.

### Construído

- **Fatia 1, o portão da decisão 6.** O `crates/cargo-seiva/tests/published_names.rs` lê
  todos os pacotes em `crates/`, `apps/` e `examples/`, incluindo os que estão fora do
  workspace, e falha quando um deles, fora dos quatro e de uma lista de 36 nomes a retirar,
  pode ser publicado. Uma entrada cujo crate já não é publicável também falha, por isso a
  lista encolhe e não volta a crescer.
- **Doze dos dezasseis nomes nunca publicados levam `publish = false`,** por isso é o próprio
  cargo que os recusa. Os outros quatro são o `seiva-egress`, o `seiva-jobs`, o `seiva-mail`
  e o `seiva-notifications`. Há crates publicados que dependem deles, e a regra de publicação
  da ADR 0056 recusa isso num crate com `publish = false`; esperam pelas fatias 3 e 4.

- **Fatia 2: o `seiva-core`.** Contém `ports`, `wire`, `git`, `testing` e os
  descritores `contract`, `schema`, `event` e `id`, que saíram do `seiva`. O `seiva-ports`, o
  `seiva-contract`, o `seiva-testing` e o `seiva-git` desapareceram, o que levou a árvore de
  57 crates para 54. O duplo de LLM é o `seiva_llm::testing`. As fachadas
  de referência e as geradas dependem do `seiva-core` e não do `seiva`.
- **Fatia 2: o scaffold e o lint no `seiva-cli`.** O `cargo-seiva` desapareceu e o binário
  dele é o segundo do `seiva-cli`. O `seiva` já não contém os geradores. A árvore tem 53
  crates e a lista de nomes a retirar 32.

- **Fatia 3: http e servidor.** Oito dos nove crates são módulos do `seiva`, atrás das
  features `http`, `server`, `http2`, `mtls`, `metrics`, `tracing-otlp`, `worker`,
  `resilience` e `client`. A predefinida é a `server`. O `seiva-controller-test` é um teste do
  `seiva`. A árvore tem 43 crates e a lista de nomes a retirar 23.
- **O `seiva-cqrs` foi para o `seiva-core`, e não para o `seiva`** (2026-12-24, uma correcção à
  tabela da decisão 2). Uma `application` despacha comandos através dele, e a decisão 5 diz que
  uma `application` não pode nomear o `seiva`.
- **O lint da decisão 5.** Uma `facade` que dependa do `seiva` é recusada. Em `interface` e
  `infrastructure` o lint lê o código-fonte, e recusa uma `interface` que nomeie um módulo de
  dados. A lista de módulos de dados é `sqlx` e `orm`; um teste falha quando o `seiva` ganha um
  módulo que ninguém classificou. Até à fatia 4 a camada de dados ainda são crates à parte, por
  isso esta regra guarda nomes que ainda não existem.
- **Fatia 4, o grupo da autenticação.** Os sete crates são os módulos `identity`, `auth`, `mfa`,
  `oauth`, `scim`, `kms` e `egress`, cada um atrás de uma feature com esse nome. Os guardiões
  remotos de chaves são `kms-vault`, `kms-gcp`, `kms-azure` e `kms-aws`; o resolvedor e o cliente
  da guarda de saída são `egress-resolve` e `egress-client`. A `testing` liga os doubles.
  A árvore tem 36 crates e a lista de nomes a retirar tem 19.
- **O hash de palavras-passe passou a ser uma porta do `seiva-core`** (2026-12-24). A
  `application` do `examples/accounts` chamava o `seiva-auth`, o que a decisão 5 já não
  permite. Agora recebe um `PasswordHasher`, e a sua `interface` liga o Argon2id.
- **Fatia 4, o grupo dos eventos.** Seis crates são os módulos `events`, `messaging`, `jobs`,
  `webhooks` e `realtime`: o `seiva-webhook-delivery` juntou-se ao motor que liga, em
  `webhooks::delivery`. Os brokers são `messaging-nats`, `messaging-amqp` e
  `messaging-kafka`; os endpoints do hub e a sua ponte são `realtime-ws` e `realtime-redis`.
  A árvore tem 30 crates e a lista de nomes a retirar tem 13.
- **Fatia 4, o grupo do correio.** Os quatro crates de correio são `mail`, `mail::smtp`,
  `mail::dns` e `mail::templates`, atrás das features `mail`, `mail-smtp`, `mail-dns` e
  `mail-templates`. O `seiva-notifications` é o módulo `notifications`; o seu canal de email
  vem com a `mail`, e o envio ao vivo com a `realtime`. A árvore tem 25 crates e a lista de
  nomes a retirar tem 11.
- **O cliente SMTP e o resolvedor de DNS estão agora no lockfile da raiz** (2026-12-25). Eram
  crates fora do workspace para não entrarem nele (ADR 0041). Como features do `seiva` estão
  desligados por omissão e nenhuma compilação predefinida os inclui, mas o `--all-features`
  inclui, e o lockfile leva o `rsa` 0.9 com a RUSTSEC-2023-0071. O `deny.toml` aceita-a para o
  DKIM, como antes, e diz porquê.
- **Fatia 4, o grupo da IA.** Seis crates são os módulos `llm`, `ai_gateway`, `mcp_server`,
  `agent` e `rag`, atrás das features `llm`, `ai-gateway`, `mcp-server`, `agent` e `rag`: o
  `seiva-llm-reqwest` é o `llm::client`, atrás da `llm-client`, e os endpoints do gateway são a
  `ai-gateway-server`. Os codecs dos fornecedores não têm dependências próprias, por isso a
  `llm` traz todos. A árvore tem 19 crates e a lista de nomes a retirar tem 6.
- **Fatia 4, os outros quatro crates.** São os módulos `grpc`, `storage`, `console_admin` e
  `ratelimit`. Os documentos proto do `grpc` não precisam de feature, e o `Status` gRPC é a
  `grpc-tonic`. As restantes são `storage`, `storage-http`, `storage-s3`, `console-admin` e
  `ratelimit-redis`. A árvore tem 15 crates e a lista de nomes a retirar tem 2.
- **Uma extensão do Seiva é uma feature** (2026-12-25, uma emenda à ADR 0010). O `seiva ext
  add console-admin` liga a feature do `seiva` e insere a montagem; antes, acrescentava um
  crate. A consola já não leva um `seiva-extension.toml`, porque já não é um crate que uma
  ferramenta possa acrescentar. Uma extensão de terceiros continua a levar o seu.
- **Fatia 4, o grupo dos dados.** O `seiva-data-sqlx` é o módulo `sqlx`, atrás da feature com
  esse nome. A fila é o `sqlx::jobs`, com a `jobs`; o índice vectorial é o `sqlx::pgvector`,
  com a `rag`. O `seiva-sql-ambient-tx` é o `ambient_tx`, atrás da `ambient-tx`, porque o
  adaptador SeaORM o usa e não pode ligar o sqlx. A árvore tem 11 crates, os quatro e os sete
  da decisão 4. A lista de nomes a retirar está vazia e saiu do portão, que agora também falha
  quando um dos quatro não pode ser publicado.
- **O sqlx está agora no lockfile da raiz** (2026-12-25), desligado por omissão como o cliente
  SMTP. A `sqlx` precisa do Rust 1.94, e o `cargo check --workspace` continua a passar no 1.88.
- **A `infrastructure` nomeia o `seiva::sqlx`,** por isso o lint da decisão 5 guarda agora um
  módulo que existe. O `ambient_tx` entrou na sua lista de módulos de dados.
- **Fatia 5: o `seiva upgrade` muda um projecto** (2026-12-25). Troca os crates antigos por
  features, em cada secção de cada manifesto, e muda os caminhos no código. A tabela é
  `scaffold::FORMER_CRATES`, e um teste procura no framework cada módulo e cada feature dela.
  O que não sabe colocar, deixa e lista. A prova é um projecto da CLI 0.5.1 guardado nos
  testes, que tem de compilar, passar no lint e passar os seus testes depois do `upgrade`.
- **O canário de adopção pede os dois nomes** (2026-12-25). Acrescenta um módulo de cada formato
  e um serviço, e falha se um manifesto nomeia um crate do framework que não seja `seiva` ou
  `seiva-core`. Começa com a primeira CLI a partir da 0.6 no crates.io.
- **Decisão 7: a `0.6.0` está no crates.io** (2026-12-25), os quatro crates e mais nenhum. O
  canário de adopção instalou-a, e o passo novo dele correu pela primeira vez:
  [execução 51810024241](https://github.com/ngolacloud/seiva/actions/runs/51810024241).
- **Decisão 8: os 32 crates retirados têm o seu último patch** (2026-12-25), a `0.4.1`, a partir
  do ramo `0.4.x` ([#264](https://github.com/ngolacloud/seiva/pull/264)). O código é o da `0.4.0`: a descrição e o README dizem agora em
  que módulo cada um se tornou, e como mudar um projecto. Um projecto da CLI `0.4.0` compila com
  eles, e continua a compilar depois de o `seiva upgrade` o levar à `0.6.0`.
- **A CI verifica cada feature sozinha,** e compila com `-p` um módulo gerado e o seu serviço.
- **Tempo de compilação, antes e depois,** na `apps/shop-api`, 18 núcleos, debug, mediana de três
  compilações a frio e de cinco edições, com as duas árvores alternadas a 2026-12-24:

    | compilação | antes | depois |
    | --- | --- | --- |
    | a frio | 17,2 s | 15,4 s |
    | depois de uma edição no código HTTP | 1,20 s | 1,47 s |
    | depois de uma edição no ciclo do worker | 1,36 s | 1,33 s |
    | depois de uma edição num módulo da aplicação | 1,11 s | 1,07 s |

    As compilações a frio variaram até 4 s, por isso essa diferença é ruído. O custo é um quarto
    de segundo quando muda o código HTTP do próprio framework, e nada quando muda o de um projecto.
