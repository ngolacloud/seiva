# A CLI `seiva`

O `seiva` é a ferramenta de linha de comandos instalável (binário `seiva`, crate
`seiva-cli`): faz scaffold de projectos e módulos, corre o ciclo de dev, conduz a
camada de dados, faz lint à arquitectura, e imprime os contratos gerados. É a CLI
única do Seiva para todo o ciclo de vida do projecto.

Esta página é um **tour por ordem de ciclo de vida** — lê de cima a baixo e
percorres um projecto do nada até um módulo implantado como serviço próprio. Cada passo
mostra a shell. Para o aprofundamento da camada de dados ver
[a camada de dados](../topics/data-layer/index.md); para as definições ver
[Definições e ambiente](settings.md).

## Instalar

A CLI é uma ferramenta global — instala-a com o Cargo, a partir do crates.io:

```console
$ cargo install seiva-cli                    # a partir de um checkout: cargo install --path crates/seiva-cli
$ seiva --help
```

> **Esta página acompanha o `main`.** O que ainda não está no crates.io está em
> **Unreleased**, no [CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md); para
> o usares já, instala a partir de um checkout. A [cheatsheet](cheatsheet.md) lista o que mudou desde a 0.4.0.

> **Utilizadores do `dx`:** para fixar o `seiva` como ferramenta local do projecto
> e offline, usa antes `dx tool install --path crates/seiva-cli` e corre-o via
> `dx tool run seiva …`. De resto o `dx` gere o build e as dependências do teu
> projecto (`dx build`, `dx run`, `dx add`), de forma compatível com o Cargo.

## Os comandos num relance

```
Project Commands:
  project     Create a new Seiva project
  new         Create a new Seiva project (short for `seiva project new`)
  generate    Generate code into the project: a module, an operation, a service, a migration [alias: g]
  service     Add and remove a module's standalone service (ADR 0056 D4)
  module      Add the project's modules. `split`/`merge` are deprecated (ADR 0056 D4)
  upgrade     Bring an existing project up to this seiva's conventions
  ext         Add optional extensions (e.g. the admin console)

Development Commands:
  start       Run the project locally, with hot-reload [alias: run]
  token       Print a token to call the routes of a server run by `seiva start`
  task        Run one of the project's own tasks (`[tasks]` in seiva.toml), or list them
  db          The data layer: setup, migrations, seed data
  user        Manage user credential records

Contract Commands:
  openapi     Print the OpenAPI 3.1 document
  routes      List every route the project serves, with the permission it requires
  client      Generate a typed client for this project's API
  proto       Print or write the proto3 service documents
  expand      Show what the Seiva macros expand to, through `cargo expand`

Quality Commands:
  lint        Check the architecture rules (the fitness functions)
  check       Run every gate a pull request should pass, and report them all
  doctor      Check the environment: toolchain, the tools the project needs, the project

Tooling Commands:
  completion  Print the shell completion script (bash, zsh, fish, elvish, powershell)
  version     Print the version, build and how to start (= `--version`)
```

O `seiva --help` lista os comandos por secção, com o fluxo de trabalho habitual no
fim. Cada grupo é seccionado da mesma forma (`seiva db --help`: Setup / Migration /
Data). O `-h` é o resumo de uma linha; o `--help` acrescenta **EXAMPLES** e
**SEE ALSO** desse comando — por exemplo `seiva module new --help`.

## Convenções que todos os comandos seguem

- `-C <dir>` corre qualquer comando como se arrancasse em `<dir>` (como o
  `git -C`): `seiva -C services/shop check`.
- Um comando encontra o seu projecto a partir de qualquer directório dentro dele, como o
  cargo, e corre na raiz do projecto. Um caminho que escrevas (`--out`) continua relativo
  ao sítio onde estás.
- O `seiva.toml` é verificado antes de qualquer coisa correr. Um valor que o seiva não
  conhece (`layer = "sqlxx"`) é um erro com código de saída 64, nunca um palpite, e nada é
  escrito.
- Um gerador muda tudo ou nada: se um ficheiro não puder ser editado, o projecto fica como
  estava.
- `--json` imprime saída para máquinas onde se imprimiria uma tabela
  (`seiva routes --json`, `doctor --json`, `version --json`); `--dry-run` lista
  o que um gerador escreveria (`seiva new`, `generate`, `module new`,
  `module reshape`, `service add`), e o que o `service remove` apagaria.
- O `-q` cala as notas de progresso do próprio seiva («building …», «starting …»),
  mas os erros e a saída do comando continuam a ser impressos. O `-v` mostra cada
  comando externo, com as aspas da shell, antes de o correr:
  `+ cargo run --quiet --bin shop-api`. As duas flags não se combinam.
- A cor desliga-se com `NO_COLOR` definido, quando a saída não é um terminal, ou
  com `TERM=dumb`.
- Códigos de saída, também no `seiva --help`:

| Código | Significado |
|---|---|
| 0 | sucesso |
| 1 | o comando falhou (um build, uma verificação, uma escrita) |
| 2 | a própria linha de comando está errada (erro de uso do clap) |
| 64 | entrada inválida, ou nada a fazer (retirar um serviço que não existe) |
| 65 | falta um passo manual; o patch exacto foi impresso (`ext add`) |

Um comando que corre uma ferramenta (`start`, `db`, `expand`, os passos do
`check`) passa o código de saída dela, ou dá `1` para um passo falhado.

## Autocompletar na shell — `seiva completion <shell>`

O autocompletar é dinâmico: o script chama o `seiva` a cada TAB, por isso completa
comandos e flags **e valores** — `--kind`, `--data`, as extensões
conhecidas, e os módulos do projecto no directório actual (`seiva service add
<TAB>` oferece os módulos sem serviço, `service remove <TAB>` os que já o
têm). Continua correcto quando o `seiva` é actualizado.

```console
$ echo 'source <(seiva completion bash)' >> ~/.bashrc                 # bash
$ echo 'source <(seiva completion zsh)' >> ~/.zshrc                   # zsh, depois do compinit
$ seiva completion fish > ~/.config/fish/completions/seiva.fish      # fish
```

O `elvish` e o `powershell` também são suportados.

## Versão e build — `seiva --version`

O `seiva --version` (ou `seiva version`) é o cartão do build: o commit (e quantos
commits passou da última tag de release), a data do build e o compilador, o que
este binário liga (camada de dados, comandos de demonstração), a versão do
framework sobre a qual os projectos novos são gerados, como é a forma de um
projecto Seiva, e o que correr primeiro. O `seiva -V` (ou `seiva version --short`)
imprime só `seiva <versão>`, para scripts.

```console
$ seiva --version
seiva 0.8.0
Delonix Seiva — a Rust backend framework for robust, high-criticality systems
commit: b2a4d2ce4 · built: 2026-12-27 · rustc 1.100.1 · MIT OR Apache-2.0
…
```

## 1. Criar um projecto — `seiva project new <name>`

Faz scaffold de um workspace Cargo (um **monólito modular**): a raiz de composição
(`apps/<name>-api`), o kernel partilhado, um `schema/<name>.schema`, e o
empacotamento cloud-native (`Delonixfile`, `compose.yaml`, `.dockerignore`).
Compila de forma autónoma, sobre os crates do framework que estão no crates.io. Uma CLI
compilada a partir de um checkout, ou o `SEIVA_FRAMEWORK_DIR`, aponta antes o projecto
para esse checkout. Uma CLI instalada com `cargo install --git` aponta-o para a revisão de
git de que foi compilada, por isso também compila noutra máquina quando essa versão ainda
não está no crates.io.

```console
$ seiva project new polls-site
Created project `polls-site`. Next: cd polls-site && seiva module new <name>
$ cd polls-site
```

A camada de dados é o **sqlx** a menos que passes `--data seaorm | dorm | external`;
fica escrita no `seiva.toml` como `[data] layer`, e cada `seiva module new` e
`seiva db …` lê-a daí.

Formas curtas, como no Rails e no Nest: `seiva new <name>` é o `seiva project
new <name>`, e o `seiva generate` (ou `seiva g`) chega aos geradores:

```console
$ seiva g module orders            # = seiva module new orders
$ seiva g service orders           # = seiva service add orders
$ seiva g migration add_price      # = seiva db dev add_price
$ seiva g module orders --dry-run  # lista os ficheiros que criaria e editaria; não escreve nada
```

O `--dry-run` também funciona no `seiva new`, `project new`, `module new`,
`module reshape`, `service add` e `service remove`.

O `--kind` escolhe outra natureza de projecto: `api` (por omissão), `worker`, `gateway`
ou `event` (ADR 0024).

## 2. Verificar o ambiente — `seiva doctor`

Verifica o que um projecto Seiva precisa, e sai com 1 quando falta algo
obrigatório:

- **toolchain**: o `rustc` contra a MSRV (1.88), o `rustfmt` e o `clippy` (que o
  `seiva check` usa);
- **projecto**: nome, camada de dados, porta, módulos, e os serviços com as suas
  portas;
- **ferramentas**: a CLI de que a camada de dados precisa (`sqlx` ou `sea-orm-cli`;
  uma falha quando falta), e as opcionais `cargo-watch`, `cargo-expand` e
  um runtime de contentores (`delonix`, `docker` ou `podman`);
- **ambiente**: se `APP_ENV`, `SEIVA_HTTP_ADDR`, `PORT` e
  `DATABASE_URL` estão definidas (nunca os valores, que podem ser segredos);
- **binário**: a versão desta CLI e o que ela liga.

```console
$ seiva doctor
toolchain
  ok    rustc            rustc 1.94.1 (…)
…
tools
  FAIL  sqlx             not found — the `sqlx` layer needs it for `seiva db`: cargo install sqlx-cli …
$ seiva doctor --json        # as mesmas verificações para CI: group, name, status, detail
```

## 3. Adicionar um módulo — `seiva module new <name>`

Faz scaffold de um módulo de cinco camadas (facade, domain, application,
infrastructure, interface), um crate por camada, ligado aos transportes reais do framework, e regista-o
no workspace, no `seiva.toml` e no esquema — e funde o seu router na raiz de
composição, para que seja servido de imediato.

```console
$ seiva module new polls
Created module `polls` (facade v1, 5 layer crates). Registered in the workspace, seiva.toml and schema, and wired into the composition root. Data layer: sqlx — `seiva db init`, `db dev <name>` and `db migrate` drive its native tool.
```

`--admin` regista um recurso de administração (exposto pela extensão opcional
`console-admin`); `--data external` deixa a persistência contigo, sem ferramenta
de migrações.

O módulo corre logo sobre adaptadores em memória, seja qual for a camada de dados.
Em sqlx, o `--persist` escreve os de PostgreSQL (abaixo), e o `--data dorm` escreve-os com o ORM;
noutra camada, o repositório escreve-lo tu: ver [a camada de dados](../topics/data-layer/index.md).

Um nome com que o código gerado não compilaria é recusado, e nada é escrito: uma palavra
reservada de Rust (`type`), ou um tipo ou crate que esse código usa (`result`, `tokio`).

### Um crate em vez de cinco — `--shape lite`

```console
$ seiva module new tags --shape lite                # five layers as modules of one crate
$ seiva module reshape tags --to layered --dry-run  # list what a conversion would change
$ seiva module reshape tags --to layered            # convert it: one crate becomes five
```

Um módulo pequeno pode manter as cinco camadas num só crate: `modules/tags/src/facade.rs`,
`domain.rs` e assim por diante. As regras entre camadas são as mesmas. Em cinco crates é o
compilador que as impõe; num só crate é o `seiva lint`, por isso mantém-no na tua CI. O
contrato, as rotas e a composição não mudam (ADR 0058).

O `reshape` converte nos dois sentidos e reescreve cada crate que nomeia o módulo. Recusa
ficheiros com alterações por versionar, a menos que passes `--allow-dirty`.

### Mais uma operação — `seiva generate operation <módulo> <nome>`

```console
$ seiva generate operation polls close
  edit    modules/polls/facade/src/lib.rs
  edit    modules/polls/application/src/lib.rs
  edit    modules/polls/interface/src/lib.rs
$ seiva routes | grep close
POST    /v1/polls/close   polls.close   polls_close
```

A unidade de geração é um método da fachada. O comando leva-o às três camadas
que o vêem:

- **fachada:** um DTO `CloseRequest` validado, um DTO `CloseResponse` e o método
  guardado por `#[requires("polls.close")]`;
- **application:** o método como um esboço que responde `{"accepted": true}`, com
  um teste unitário;
- **interface:** a delegação do controller.

O projecto compila, o `seiva check` passa, e a rota fica servida de imediato.
Num módulo lite, as mesmas três edições vão para `facade.rs`, `application.rs` e
`interface.rs`. Fica a faltar o trabalho real: os campos do pedido, o caso de uso, e conceder
`polls.close` a quem precisa de o chamar. `create`, `get` e `list` são recusados,
porque o controller encaminha-os ele próprio. O `--dry-run` lista os três
ficheiros sem os escrever.

O `--route "VERBO caminho"` declara outro verbo e outro caminho
([ADR 0065](../adr/0065-http-verbs-and-nested-paths.md)):

```console
$ seiva generate operation polls rename --route "PATCH {id}"
$ seiva generate operation polls delete --route "DELETE {id}"
```

Cada `{nome}` passa a parâmetro, com o tipo que outro método lhe dá, ou `String`. O `GET` e o
`DELETE` não têm DTO de pedido, e o `DELETE` responde `204`. Numa facade com `path`, cada
operação recebe também os parâmetros desse caminho.

### Campos teus — `--field name:type`

O registo gerado tem um campo de exemplo, `title`. O `--field`, repetido, põe os teus no
lugar dele em todas as camadas, nos testes, nos dados de seed e no esquema do projecto:

```console
$ seiva module new products --field name:string --field price:u64 --field note:string:optional
```

Os tipos são `string`, `bool`, `i32`, `i64`, `u32` e `u64`; o `:optional` marca um campo que
pode faltar. Um `string` obrigatório não pode ser vazio. Qualquer outro tipo, e qualquer
outra regra, escreve-los tu no código gerado. O registo continua a chamar-se `Record`.

### Registos em PostgreSQL — `--persist`

Por omissão, um módulo novo guarda os registos em memória. O `--persist` escreve também o
repositório sqlx, as migrações e a ligação na raiz de composição (ADR 0060):

```console
$ seiva module new products --persist --field name:string --field price:u64
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init
$ seiva db migrate
$ seiva start
```

O serviço passa a precisar de `DATABASE_URL`, e não arranca sem a base de dados e as suas
tabelas. Os eventos vão para um outbox na mesma transacção, e um relay entrega-os; regista o
que reage a um deles em `apps/shop-api/src/main.rs`. O `seiva service add products` dá ao
serviço a sua própria base de dados, lida de `PRODUCTS_DATABASE_URL`.

O código é teu para mudar. Antes de produção, acrescenta o filtro de tenant se o serviço tiver
vários tenants, e `sslmode=verify-full` à DSN de uma base de dados remota: o
manifesto gerado tem o TLS ligado (`sqlx-tls`), mas o `prefer`, por omissão, aceita texto claro. O `--data dorm`
escreve o mesmo com um repositório em [`seiva::orm`](../dorm/using-from-seiva.md). O SeaORM não tem
essa opção.

## 4. Corrê-lo — `seiva start`

Corre o servidor `apps/<name>-api` do projecto em desenvolvimento — o comando de
dev-server do Seiva (o `seiva run` é o mesmo comando). Recarrega a cada
alteração quando o `cargo-watch` está instalado; o `--watch` torna isso obrigatório e o
`--no-watch` desliga-o.

```console
$ seiva start                 # or, directly: dx run -p polls-site-api / APP_ENV=development cargo run -p polls-site-api
seiva: serving on http://127.0.0.1:8080
$ seiva start --port 3000     # outra porta para esta execução
$ seiva start --service polls # o serviço próprio de um módulo, na sua porta (ver §7)
```

A porta é o `[server] port` do `seiva.toml` (8080 num projecto novo), ligada a
127.0.0.1. O `--port` sobrepõe-se. Um `SEIVA_HTTP_ADDR` ou `PORT` que tenhas
exportado fica intacto, a menos que passes `--port`.

O serviço serve `/health/live`, `/health/ready`, `/openapi.json`, e a documentação interactiva:
`/docs` (Swagger UI), `/redoc` (ReDoc) e `/scalar` (Scalar) — todas as três
geradas a partir das tuas fachadas sem anotações. Abre
<http://localhost:8080/docs> para experimentar chamadas contra o serviço em
execução.

### As tarefas do próprio projecto — `seiva task`

O `[tasks]` do `seiva.toml` dá nome aos comandos do projecto, como o `npm run` ou o
`just`. Um projecto novo traz duas:

```toml
[tasks]
check-all = "seiva check"
openapi = "seiva openapi > openapi.json"
```

```console
$ seiva task                         # lista-as
$ seiva task openapi                 # corre uma (sh -c, a partir da raiz do projecto)
$ seiva task seed -- --count 100     # os argumentos depois de -- são acrescentados, entre aspas
```

O código de saída da tarefa é o do seiva; uma tarefa desconhecida sai com 64 e lista
as conhecidas.

### Chamar uma rota guardada — `seiva token`

Um módulo gerado guarda todas as rotas, e um projecto novo não tem fornecedor de
identidade. Um servidor corrido pelo `seiva start` aceita os tokens que o `seiva token`
imprime, durante 8 horas:

```console
$ curl -H "Authorization: Bearer $(seiva token)" http://127.0.0.1:8080/v1/orders
$ seiva token --permission orders.read        # a caller who may only read, to see the 403
$ seiva token --tenant acme --subject ana     # a caller of one tenant
```

O token é assinado com uma chave no `target/` deste projecto, e nenhum servidor arrancado de
outra forma confia nele ([ADR 0059](../adr/0059-development-token.md)). Assim que houver uma
variável `SEIVA_OIDC_*` definida, o `seiva start` usa o
[teu fornecedor](../howto/add-authentication.md) e o `seiva token` recusa.

## 5. Inspeccionar o contrato — `seiva openapi` / `seiva proto` / `seiva routes`

```console
$ seiva openapi               # the PROJECT's OpenAPI 3.1 (build+run, emit, exit); --compact for one line
$ seiva openapi | grep -o '"/v1/polls"'
"/v1/polls"
$ seiva proto --out proto     # one proto3 file per facade; --facade <NAME> prints one
$ seiva routes                # cada rota, com a permissão que exige
METHOD  PATH           ACCESS          OPERATION
GET     /v1/polls      polls.read      polls_list
POST    /v1/polls      polls.create    polls_create
GET     /health/live   public          liveness probe
…
$ seiva routes --json         # as mesmas linhas em JSON; --service <módulo> para o serviço próprio de um módulo
```

O `seiva routes` lê o mesmo documento: o método, o caminho e o `x-seiva-requires`
de cada operação (`public` quando o método é `#[public]`), e depois as rotas da
própria framework. Responde a "o que é que este serviço expõe, e a quem" sem ler
as fachadas.

Dentro de um projecto estes documentam os **teus** módulos via descoberta de
fachadas em tempo de link (sem lista central — OWASP API9); fora de um projecto saem
com um erro. Com várias fachadas, o `seiva proto` precisa de `--out` ou `--facade`, porque
um ficheiro `.proto` contém um só package. Os corpos são *fiéis* — o DTO directamente, com os seus campos reais (ver
[Documentos de API](../topics/api-documents.md)).

### Um cliente tipado — `seiva client generate`

```console
$ seiva client generate                       # client/api.ts, a partir do documento OpenAPI do projecto
seiva: wrote client/api.ts (4 operations).
$ seiva client generate --out ../web/src/api.ts
$ seiva client generate --service orders --out -   # o serviço próprio de um módulo, para o stdout
$ seiva client generate --lang rust           # client/api.rs
```

```ts
import { Client, ApiError } from "./client/api.ts";

const api = new Client({ baseUrl: "http://127.0.0.1:8080", token: () => session.token });
const poll = await api.pollsCreate({ title: "Lunch?" });    // pedido e resposta tipados
try {
  await api.pollsList();
} catch (e) {
  if (e instanceof ApiError) console.log(e.status, e.problem?.title);  // o corpo RFC 9457
}
```

O resultado é um único ficheiro TypeScript, sem dependências, sobre o `fetch` da
plataforma. É gerado a partir do mesmo documento que o `seiva openapi` imprime e
contém:

- um tipo por cada schema com nome;
- um tipo de pedido e um de resposta por operação, com o nome tirado do operation id
  (`polls_create` → `PollsCreateRequest` / `PollsCreateResponse`);
- um `Client` com um método por operação (`pollsCreate`), cujo comentário diz a
  permissão que a rota exige.

Uma resposta fora de 2xx lança um `ApiError` com o seu `status`, os seus `headers` (como o
`Retry-After`) e o problem detail, que fica `undefined` quando a resposta veio de um proxy e não
do serviço. Um cabeçalho que o documento declara é um argumento do método. Para ler os
cabeçalhos de uma resposta que correu bem:

```ts
const { data, headers } = await api.withResponse((api) => api.pollsCreate({ title: "Lunch?" }));
```

Um enum numa resposta aceita também um valor que o cliente não conhece, por isso um `switch`
precisa de um `default`. Os ids de
um módulo gerado são `WireId`, por isso chegam como `string` com todos os dígitos. Um
inteiro de 64 ou 128 bits que acrescentes fica tipado como `number`, e o comentário
avisa: o `JSON.parse` só o mantém exacto até 2^53. Regenera o
ficheiro quando as fachadas mudam; não é para editar à mão.

O `--lang rust` escreve um único ficheiro Rust a partir das mesmas operações, sobre `serde` e
`serde_json`. O cliente HTTP é teu: implementa o `Transport` com ele, e escolhe aí o TLS e as
repetições.

```rust
let api = Client::new(MyTransport::new(), "http://127.0.0.1:8080").with_token(token);
let answer = api.polls_create(&types::PollsCreateRequest { title: "Lunch?".into() }).await?;
println!("{} {:?}", answer.status, answer.data);
```

O valor de um enum que o cliente não conhece fica guardado em `Unknown`, e um campo que aceita
`null` é um `Option<Option<T>>`: omitido, limpo ou preenchido. Uma união de vários tipos é um
`serde_json::Value`.

## 6. A camada de dados — `seiva db …`

O `seiva db` lê `[data] layer` do `seiva.toml` e corre a ferramenta própria dessa
camada. Os verbos são os mesmos qualquer que seja a camada:

| `seiva db …` | sqlx (por omissão) e DORM | SeaORM |
|---|---|---|
| `init` | `sqlx database create` | `sea-orm-cli migrate init` |
| `dev <name>` | `sqlx migrate add -r <name>` | `sea-orm-cli migrate generate <name>` |
| `migrate` | `sqlx migrate run` | `sea-orm-cli migrate up` |
| `status` | `sqlx migrate info` | `sea-orm-cli migrate status` |
| `rollback [--to V]` | `sqlx migrate revert [--target-version V]` | `sea-orm-cli migrate down` (sem `--to`) |
| `reset --yes` | `sqlx database reset -y` | `sea-orm-cli migrate fresh` |
| `pull` | conselho: sem introspecção | `sea-orm-cli generate entity` |
| `seed [--demo]` | corre o projecto para carregar os dados `seed/` de cada módulo | o mesmo |

Com SeaORM, o `init` também torna a crate `migration/` utilizável onde está:
exclui-a do workspace e activa o driver de Postgres que o modelo deixa comentado.
Uma escolha já feita (membro do workspace, outro driver) é mantida.

```console
$ export DATABASE_URL=postgres://me@localhost/polls
$ seiva db init                       # cria a base de dados
$ seiva db dev initial                # escreve a próxima migração
$ seiva db migrate                    # aplica as migrações pendentes
$ seiva db status                     # aplicadas vs pendentes
$ seiva db rollback                   # desfaz a última migração
$ seiva db reset --yes                # apaga, recria, migra (nunca em produção; ver abaixo)
```

O `reset` sem `--yes` não faz nada, e recusa sempre quando o `APP_ENV` significa produção
(`production`, `prod`, `prd` ou `live`), no ambiente ou no `.env`. Por definir não conta
aqui como conta para um servidor: este comando corre numa estação de trabalho, por isso o que
te protege então é o `--yes` e o nome da base de dados. Imprime a base de dados
que vai apagar. Uma que não esteja nesta máquina tem de ser nomeada tal como a recusa a
imprime: `--confirm-target db.staging:5432/polls`.

O `db pull` entrega o `--dsn` à ferramenta pelo ambiente, e nenhuma saída
mostra uma palavra-passe. A própria opção fica no histórico da tua shell, por isso prefere
a variável.

Com
`--data external` o projecto é dono da persistência, por isso cada verbo só imprime
um conselho. Num projecto cuja camada é `dorm`, o `dev <name>` é o
`seiva schema sync --name <name>`. Se também tem `data/dorm.schema`, está no
[DORM publicado](../dorm/index.md#o-dorm-publicado), e todos os verbos menos o `seed` recusam.
Ver [Migrações](../topics/data-layer/migrations.md) e
[Fazer consultas](../topics/data-layer/queries.md).

### A estrutura das tabelas — `seiva schema`

Para módulos em sqlx (ADR 0063 e 0064). Escreve o SQL de uma migração a partir do que mudou no
`schema/<project>.schema`, e nunca toca numa base de dados. Num módulo criado com `--persist`, as
structs `*Row` do seu `model.rs` dizem o mesmo que o esquema: muda qualquer um deles, e o `sync`
leva a mudança ao outro. Num módulo com a feature `orm` do `seiva`, o `sync` escreve as structs do
ORM em `models.rs`, que seguem o esquema.

```console
$ seiva schema sync --dry-run                          # aonde leva uma mudança
$ seiva schema sync --name add_color                   # escreve-a
$ seiva schema sync --rename orders_records.title=name # a mesma coluna, com os seus dados
$ seiva schema sync --rename orders=purchases          # a mesma tabela, com os seus dados
$ seiva schema sync --allow-drop                       # aceita que uma coluna saia, com os seus dados
$ seiva schema sync --module orders                    # cria as tabelas de um módulo em memória
$ seiva schema sync --baseline                         # as tabelas já existem: só as regista
$ seiva schema sync --overwrite-rust                   # reescreve um ficheiro gerado que foi editado
$ seiva schema check                                   # sai com 1 quando um sync tem que fazer
```

| num `model` | o que diz |
| --- | --- |
| `String` `Boolean` `Int` `BigInt` `Float` `Uuid` `Bytes` | um tipo; junta `?` quando pode faltar |
| `DateTime` `Decimal` `Json`, um `enum` | o mesmo. Uma `*Row` deixa-os de fora, por isso aí precisam de `?` ou de um `@default` |
| `@ignore` | a base de dados tem a coluna e o Rust não |
| tudo o resto | [Modelos e esquema](../topics/data-layer/models.md#em-sqlx-a-partir-do-esquema) |

O `schema/<project>.lock` é aquilo em que os dois lados concordaram pela última vez. Põe-no no git
e não o edites. Quando dois ramos derem conflito nele, resolve o esquema e o `model.rs`, fica com
o lock do ramo de destino e corre o `sync` outra vez.

## 7. Dar a um módulo o seu próprio serviço — `seiva service add` / `remove`

Dá a um módulo o seu próprio serviço sem mudar o seu código: o `add` escreve um
binário autónomo `apps/<name>-service` que monta apenas esse módulo, regista-o no
workspace, e define `mode = "service"` e uma `port` no `module.toml` do módulo. O
módulo continua a correr dentro do monólito também.

O `seiva module split` e o `seiva module merge` são grafias depreciadas deste par
(ADR 0056 D4). Continuam a funcionar durante uma versão menor e imprimem um aviso
no stderr: «split» nomeava uma divisão que não acontece, porque o módulo nunca
sai do monólito.

```console
$ seiva service add polls
Split module `polls` into a service. Created apps/polls-service (mounts only `polls`), registered it in the workspace and set mode = "service" and port = 8081 in modules/polls/module.toml.
$ seiva start --service polls         # serves ONLY polls, on http://127.0.0.1:8081
$ seiva start                         # the monolith, still on 8080, at the same time
$ seiva service remove polls          # fold it back: removes the service, resets mode = "library", frees the port (--dry-run lists it)
```

O serviço é dono da sua base de dados, e o esquema do projecto regista-a
seja qual for a camada de dados (ADR 0055): o `add` escreve o
`datasource polls`, lido de `POLLS_DATABASE_URL`, e o `compose.yaml` do serviço
define essa variável apontada ao seu próprio `polls-db`. O `remove` retira o bloco. O serviço
gerado arranca sobre os adaptadores em memória, como um módulo novo, ou sobre a sua
própria base de dados quando o módulo foi criado com `--persist`. O `--dry-run` lista
a edição do esquema com os ficheiros.

O `--data <layer>` põe o serviço numa camada de dados diferente da do projecto, e regista-a
como `service_data` no `module.toml`. Com `--data seaorm`, o serviço de um módulo criado com
`--persist` recebe o seu próprio repositório SeaORM; vê
[uma camada de dados por serviço](../topics/data-layer/multiple-databases.md#uma-camada-de-dados-por-servico).

A pasta do serviço tem o que ele precisa para correr e ser publicado sozinho (ADR 0064): o
`Delonixfile`, o `compose.yaml`, os manifestos de Kubernetes em `k8s/` e um `Makefile` sobre eles.
Corre `make` lá dentro para veres os alvos:

```console
$ make up                                                  # o serviço e a sua base de dados, em contentores
$ POLLS_DATABASE_URL=postgres://... make secret            # uma vez por cluster
$ make push deploy IMAGE=registry.example.com/polls TAG=1.2.0
```

Um serviço cujo módulo persiste leva as migrações desse módulo, e o `polls-service migrate`
aplica-as; o compose e o Kubernetes correm-no antes de o serviço arrancar.

Cada serviço recebe a sua própria porta: a primeira livre acima da do
monólito (8081, 8082, …; uma porta libertada pelo `remove` é reutilizada). Fica
escrita no `module.toml` do módulo como `port`, e o `Delonixfile` e o
`compose.yaml` do serviço usam-na, por isso o monólito e cada serviço correm lado a
lado sem colisão.

O `remove` apaga o directório do serviço. Se o mudaste desde que foi gerado, faz commit
primeiro: o seiva recusa apagar trabalho que o git não conseguiria trazer de volta, a não
ser que passes `--allow-dirty`.

Ver o [monólito → microserviço](../getting-started/shop/part-9-monolith-to-microservices.md)
do tutorial.

## 8. Adicionar uma extensão opcional — `seiva ext add <name>`

Integra uma extensão opcional na raiz de composição (ADR 0010): liga a
sua feature do `seiva` e insere a montagem na âncora gerida — explícita, idempotente, e não
executa nenhum script de instalação.

```console
$ seiva ext add console-admin         # mount the admin console at /admin
```

## 9. Manter a arquitectura honesta — `seiva check` / `seiva lint` / `seiva expand`

```console
$ seiva check                 # fmt, clippy, lint, deriva do OpenAPI e testes — todos os portões, um relatório
$ seiva check --no-test       # o mesmo sem os testes
$ seiva lint                  # the dependency rule + the anti-pattern catalogue
$ seiva expand                # show what #[facade]/#[controller]/#[derive(WireSchema)] expand to
```

O `check` corre todos os passos mesmo depois de um falhar, e sai com código
diferente de zero se algum falhou. O passo do OpenAPI corre quando o projecto
versiona um `openapi.json`: falha quando as fachadas já não batem com ele. Um
projecto acabado de sair do `seiva new` passa em tudo — os geradores correm o
`rustfmt` sobre o que escrevem.

`lint` é a passagem de funções de fitness (ver [Testes](../topics/testing.md)). Segue os
crates do próprio projecto, para que uma camada não alcance por um deles o que não pode nomear,
e aponta um módulo do `seiva.toml` que não tenha `module.toml`;
`expand` é o inspector "sem magia escondida".

## Actualizar um projecto existente — `seiva upgrade`

Põe um projecto gerado por um seiva mais antigo nas convenções deste, sem mudar o
que ele faz:

```console
$ seiva upgrade --dry-run
Dry run — nothing written. `seiva upgrade` would:
  seiva.toml: `[data] layer = "dorm"` made explicit (what it already meant)
  seiva.toml: `[server] port = 8080` added
  orders-service: port 8081 (module.toml, compose.yaml, Delonixfile)
$ seiva upgrade && cargo update && seiva check
```

Um projecto anterior à 0.6 nomeia crates que agora são módulos de `seiva` e `seiva-core`
(ADR 0061). O `upgrade` troca essas dependências pelas features em que se tornaram, muda os
caminhos no código e formata os ficheiros que já estavam formatados. Deixa como estão uma
dependência opcional ou renomeada, uma com `path` ou `git`, e uma entrada de `[features]`, e
lista cada uma com a sua linha.

Também acerta o requisito de versão de cada crate do framework com o desta CLI
(`"0.8"`), em todos os membros do workspace e dependências por caminho dentro do projecto, e repara o esquema do projecto (ADR 0055). Uma CLI instalada por git escreve
também o `[patch.crates-io]` que vai buscar essas versões à sua própria revisão, e uma do
crates.io retira-o. Um patch escrito por ti fica como está. Quanto ao esquema, escreve o
`schema/<project>.schema` quando o projecto não o tem, com um namespace por módulo e
um datasource por módulo com serviço próprio. Dá o `url` a um `datasource db` antigo,
`DATABASE_URL`. Corrido duas vezes, a segunda diz que o projecto já está actualizado.

## 10. Utilizadores — `seiva user create --username <NAME>`

```console
$ seiva user create --username alice  # an Argon2id credential record; the password (15 characters or more) is read from STDIN
```

## Relacionado

- [Primeiros passos](../getting-started/index.md) · [Arranque rápido](../quickstart.md)
- [Definições e ambiente](settings.md)
- [Os crates](crates/index.md)

---

*Parte da [documentação do Seiva](../index.md).*
