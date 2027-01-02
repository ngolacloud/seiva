# ADR 0065 — Um método da facade pode declarar o verbo HTTP e o caminho com `#[route]`, e uma facade pode viver sob um recurso pai

- Estado: Aceite (2026-12-27; construído — ver «Estado da implementação»)
- Data: 2026-12-27
- Decisores: NgolaCloud
- Segue: ADR 0003 (camadas e a facade), ADR 0007 (fidelidade do contrato), ADR 0019 (autorização que falha fechada), ADR 0048 (métodos da facade como ferramentas de agentes)

## Contexto

No Seiva, a API de um módulo é um trait em Rust, a *facade*. Dela saem as rotas HTTP, a verificação
de permissão de cada rota, o documento OpenAPI e o proto gRPC. Ninguém escreve uma rota à mão.

A rota vem do nome do método, e há quatro formas:

| Método | Rota |
| --- | --- |
| `create` | `POST /v1/vms` |
| `get` | `GET /v1/vms/{id}` |
| `list` | `GET /v1/vms` |
| qualquer outro | `POST /v1/vms/<método>` |

Por isso, uma rota gerada nunca é um `PUT`, um `PATCH` ou um `DELETE`, e o seu caminho tem no máximo
um parâmetro, no fim. Uma API de recursos precisa das duas coisas:
`DELETE /v1/projects/{project}/vms/{id}`.

**O que isto custa hoje**, medido a 2026-12-27 em duas aplicações feitas com o Seiva:

| | métodos de facade | fora de `create`, `get`, `list` | chamados `update`, `delete` ou `remove` |
| --- | --- | --- | --- |
| delonix-360 | 340 | 218 | 53 |
| dxstorage | 45 | 21 | 4 |

Esses 57 métodos são servidos como `POST …/update` ou `POST …/delete`, com o id dentro do corpo.
Uma biblioteca cliente, um proxy ou uma ferramenta como o Terraform não consegue saber que um deles é
uma eliminação que se pode repetir sem risco.

**Uma actualização não consegue dizer «limpa este campo».** Com `Option<T>`, um campo omitido e um campo
enviado como `null` chegam ambos como `None`. A mesma aplicação contorna isto de duas maneiras opostas:
no módulo de projectos, um texto vazio limpa uma data; nos módulos de relatórios e de facturação, um
texto vazio mantém o segredo guardado. Um número não tem texto vazio: um zero tem de fazer de «nenhum»,
mesmo onde o zero é um valor como os outros. É num `PATCH` que um cliente espera que o `null` funcione.

A saída para os verbos e os caminhos, hoje, é uma rota axum escrita à mão. Não está no documento OpenAPI, e a guarda de permissões
não a vê: o autor tem de se lembrar da verificação. Perdem-se as duas garantias para que a facade
existe.

**Uma restrição molda o desenho.** O `#[seiva::controller]` gera as rotas a partir do bloco `impl`,
noutro crate que não o do trait. Uma macro só vê o texto em que está posta, por isso o controlador não
consegue ler um atributo escrito no trait. Lê o descritor da facade, mas só quando o programa corre,
tarde de mais para escolher o tipo que lê cada argumento.

## Decisão

**Um método da facade pode declarar o verbo e o caminho com `#[route(VERBO, "caminho")]`, e uma facade
pode declarar o caminho sob o qual vive com `path = "…"`. Um método que nada declare mantém a rota
que tem hoje. Um campo que uma actualização pode limpar tem o tipo `Change<T>`, que distingue um campo
omitido de um `null`.**

```rust
#[seiva_core::facade(version = "v1", path = "projects/{project}/vms")]
pub trait Vms {
    #[requires("vms.create")]                       // POST   /v1/projects/{project}/vms
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError>;

    #[requires("vms.read")]                         // GET    /v1/projects/{project}/vms/{id}
    async fn get(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;

    #[requires("vms.update")]
    #[route(PATCH, "{id}")]                         // PATCH  /v1/projects/{project}/vms/{id}
    async fn update(&self, ctx: &Ctx, project: String, id: String, cmd: UpdateVm)
        -> Result<VmDto, VmError>;

    #[requires("vms.delete")]
    #[route(DELETE, "{id}")]                        // DELETE /v1/projects/{project}/vms/{id}
    async fn delete(&self, ctx: &Ctx, project: String, id: String) -> Result<(), VmError>;

    #[requires("vms.start")]
    #[route(POST, "{id}/start")]                    // POST   /v1/projects/{project}/vms/{id}/start
    async fn start(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;
}
```

1. **É opcional, e os nomes não ganham significado novo.** Um método chamado `delete` sem `#[route]`
   continua a ser `POST …/delete`. Os verbos são `GET`, `POST`, `PUT`, `PATCH` e `DELETE`.
2. **A versão é sempre o primeiro segmento.** O `path` substitui o plural do nome do trait, e o caminho
   do `#[route]` junta-se depois dele. Nenhum começa por `/`. Uma rota não consegue sair da sua facade.
3. **Os argumentos ligam-se pelo nome.** Cada `{nome}` do caminho tem de ser um parâmetro do método, e
   um nome sem parâmetro não compila. Pode sobrar no máximo um parâmetro, além do `&Ctx`. É a query
   em `GET` e `DELETE`, e o corpo JSON validado nos outros. O `get` sem `#[route]` mantém a sua regra:
   o último parâmetro é o id, seja qual for o nome.
4. **O código de estado decorre do contrato.** O `create` responde `201`. Um método com `#[route]` que
   devolve `Result<(), _>` responde `204`, sem corpo. Tudo o resto responde `200`. Um valor do caminho
   que não serve no seu tipo é um problema `400`.
5. **As permissões não mudam.** `#[requires]` ou `#[public]` continua a ser obrigatório em cada método,
   e a guarda continua a cobrir cada rota. Um pai no caminho não prova nada: `project` é um dado que
   vem de quem chama. O serviço tem de verificar que o projecto é de quem chama e que a VM está nesse
   projecto, e responder `404` quando não for assim.
6. **Uma só função resolve uma rota.** O `seiva-core` recebe o único código que transforma um descritor
   num verbo, num caminho e na origem de cada argumento. O controlador, o documento OpenAPI, a
   verificação no arranque e o CLI chamam-no. Hoje, o controlador e o gerador de OpenAPI têm cada um a
   sua cópia da regra.
7. **Rotas em conflito param o arranque com uma mensagem.** A verificação compara verbo e caminho, e já
   não só o recurso. Recusa também dois nomes para a mesma posição, como `GET x/{id}` com
   `DELETE x/{name}`, porque o axum entra em pânico com eles.
8. **Um pai é texto, não uma dependência.** Um módulo `compute` pode viver sob `projects/{project}` sem
   importar o módulo dono dos projectos. Os módulos continuam a nunca se importar uns aos outros.

9. **O `Change<T>` tem três estados.** Vive no `seiva-core`, ao lado do `Validate`:

    | No JSON | Em Rust | Significado |
    | --- | --- | --- |
    | o campo é omitido | `Change::Keep` | deixar como está |
    | `"due": null` | `Change::Clear` | retirar o valor |
    | `"due": "2027-01-31"` | `Change::Set(value)` | guardar este |

    ```rust
    #[derive(Debug, Default, Deserialize, Serialize, WireSchema)]
    #[serde(default)]
    pub struct UpdateVm {
        pub name: Option<String>,        // pode mudar, e não pode ser limpo
        #[serde(skip_serializing_if = "Change::is_keep")]
        pub expires_on: Change<String>,  // pode mudar, e pode ser limpo
    }
    ```

    - **O tipo diz o que se pode limpar.** O documento OpenAPI dá `null` como valor aceite de um
      `Change<T>`, e de nenhum outro campo. Um `Option<T>` fica como é hoje.
    - **Um engano nunca limpa.** Sem `#[serde(default)]`, um campo omitido é um `422` que diz o seu nome,
      e o documento lista-o como obrigatório. Escrever um `Keep` que não foi saltado é um erro, e não um
      `null`.
    - **Um valor substitui o campo inteiro**, incluindo listas e objectos aninhados. Não é uma fusão em
      profundidade. Um texto vazio é um valor como outro qualquer.
    - **Serve em qualquer corpo de escrita**, e não só num `PATCH`, por isso um `POST …/update` de hoje
      também o pode usar. O domínio não o vê: o serviço de aplicação aplica-o à linha que leu.

**Como o controlador sabe a origem de um argumento.** O `#[facade]` passa a gerar também, para cada
argumento, uma implementação de um trait marcador sobre `VmsFacade` que diz *caminho*, *query* ou
*corpo*. Os marcadores são tipos vazios no `seiva-core`, sem transporte nenhum. O controlador nomeia o
marcador, e o compilador resolve-o. O `seiva::http` diz como se lê cada origem. A rota escreve-se uma
só vez, no trait.

## Alternativas consideradas

- **Dar um verbo a `update` e `delete` por convenção.** Sem sintaxe nova, e os projectos novos
  recebiam-no de graça. Mudaria a rota de 57 métodos nas duas aplicações medidas, numa actualização e
  sem erro nenhum. O id deles está no corpo, por isso também não haveria o que pôr no caminho.
- **Repetir o `#[route]` no `impl`.** O controlador passaria a vê-lo, sem tipos marcadores. O contrato
  ficaria escrito em dois sítios, e o segundo não é o contrato.
- **Tipos que embrulham na assinatura, `Path<String>` e `Query<T>`, como no axum.** Visíveis para as
  duas macros, e familiares. A camada de aplicação implementa a facade, por isso o HTTP entraria na
  camada que não o pode conhecer, e o gRPC e as ferramentas de agentes levariam embrulhos que ali nada
  significam.
- **Manter a rota axum e acrescentar uma forma de a registar à mão** no documento OpenAPI e na guarda.
  Menos para construir. Deixa a verificação à memória, que é o que a ADR 0019 quis acabar.
- **Escrever primeiro o documento OpenAPI e gerar o trait.** Dá controlo total do HTTP. Tira a fonte de
  verdade do Rust e inverte a ADR 0007.
- **`Option<Option<T>>` para um campo que se pode limpar.** Sem tipo novo. O serde lê um `null` como o
  `None` de fora, a não ser que cada campo nomeie uma função sua, e esquecê-la perde a diferença sem
  erro nenhum. `Some(None)` também nada diz a quem o lê.
- **Uma lista dos campos a mudar (`update_mask`), como nas APIs da Google.** Serve ao gRPC, que também
  não distingue um campo em falta. Em JSON, o cliente diz tudo duas vezes, e as duas podem discordar.
- **JSON Patch (RFC 6902).** Também consegue editar dentro de uma lista. O corpo passa a ser uma lista de
  operações, e não o DTO, por isso nem o documento OpenAPI nem o `Validate` o descrevem.
- **Um método para cada campo que se pode limpar**, como `clear_due`. É o que esta ADR dizia no primeiro
  rascunho. Multiplica rotas e permissões, e duas mudanças deixam de ser uma só transacção.
- **Não fazer nada.** `POST` para tudo funciona, e há APIs grandes feitas assim. As ferramentas à volta
  do HTTP perdem então o que lêem do verbo, e as APIs de plataforma a que o Seiva se destina são
  geridas por ferramentas dessas.

## Consequências

**Mais fácil.** Uma API de recursos declara-se na facade, com a sua permissão, a sua entrada no OpenAPI
e o seu cliente. Escrevem-se menos rotas à mão. O verbo diz a um cliente que chamadas pode repetir.

**Mais difícil.**

- **É uma versão que quebra para quem constrói descritores à mão.** `MethodDescriptor` e
  `FacadeDescriptor` são structs simples com campos públicos, e ganham campos. O código que usa as
  macros não muda. Pelas regras da página [Estabilidade](../stability.md), pede uma nova versão menor.
- **Uma API existente não muda de graça.** Um método tem uma rota, por isso acrescentar `#[route]` a um
  já publicado quebra os seus clientes. O caminho é uma nova versão da facade, ou um segundo método
  enquanto os clientes mudam.
- **Os erros ficam mais longe da causa.** Um tipo errado num argumento é apontado contra um trait
  marcador. A macro tem de verificar antes tudo o que puder, e dizê-lo por palavras.
- **Mais sítios lêem um verbo**, e cada um é trabalho desta ADR:
  - a consola de administração encontra a edição e a eliminação pelos sufixos `/update` e `/delete`;
  - o `#[seiva::tools]` aceita um parâmetro, e um método aninhado tem vários;
  - o cliente TypeScript gerado tem de preencher o caminho e enviar o verbo;
  - o `seiva generate operation` só escreve `POST`.
- **Um `null` num `Option<T>` continua a ser ignorado.** O cliente não é avisado de que o campo não se
  pode limpar; só o documento o diz. Dívida aceite a 2026-12-27: recusá-lo mudaria todas as
  actualizações já publicadas.
- **Mudar um campo publicado de `Option<T>` para `Change<T>` dá ao `null` um efeito novo.** Um cliente
  que envia `null` no que não preencheu começa a limpar dados. Deve tratar-se como quebra do contrato.
- **Um agente pode enviar `null` num argumento que não quis dar.** Numa ferramenta de escrita, isso agora
  limpa. A aprovação da ADR 0048 mostra os argumentos, e o esquema da ferramenta tem de dizer o que o
  `null` faz.
- **O `Change<T>` precisa de um formato que se descreva a si próprio**, como o JSON. O gRPC vai precisar
  de outra forma quando o Seiva o servir.

**De fora, para ADRs próprias:** `If-Match` e `ETag`, operações longas que respondem `202`, envio de
ficheiros, e tipos de conteúdo que não JSON.

**Como se faz cumprir.**

- Testes que não podem compilar: um `{nome}` sem parâmetro, dois parâmetros a sobrar, um verbo
  desconhecido, um caminho que começa por `/`, e um método sem permissão.
- Um teste que envia um pedido a cada rota do documento OpenAPI de um exemplo, e encontra no documento
  uma rota para cada uma que o router serve. Tem de falhar quando se estraga um dos lados de propósito.
- Um registo das rotas de todos os exemplos antes da mudança, igual depois dela.
- Um exemplo com uma facade aninhada e os cinco verbos, onde quem chama de outro inquilino recebe `404`.
- Testes do `Change<T>` para um campo omitido, um `null` e um valor, em cada espécie de tipo; para um DTO
  sem `#[serde(default)]`; para um `Keep` escrito; e para um campo desconhecido dentro de um valor
  aninhado, que tem de continuar a ser recusado. Uma ida e volta pelo cliente TypeScript gerado.

## Estado da implementação (2026-12-27)

**Construído.** Os seis passos da ordem do trabalho estão construídos. Um método pode declarar o seu verbo e o
seu caminho, e uma facade o caminho sob o qual vive. Nenhum URL existente mudou. A consola `/admin/dx` foi a
última, a 2027-01-02; ver «as ferramentas que lêem uma rota», abaixo.

### Construído: uma só função resolve uma rota (ponto 6)

A `seiva_core::contract::resolve_route` dá o verbo, o caminho, o estado de sucesso e a origem de cada
argumento. Lêem-na o controlador gerado, o documento OpenAPI e o texto que o CLI escreve.

- **As rotas são as mesmas.** O `apps/shop-api/tests/routes_contract.rs` guarda as 24 rotas dos exemplos,
  registadas antes da mudança. Também envia cada verbo a sete dos routers gerados e compara o que
  responde com o que o documento publica. O `notes` e o `polls` não têm controlador gerado, por isso só o
  documento deles é verificado.
- **O teste falha quando deve.** Uma regra alterada, um controlador que ignora o caminho e um documento
  que ignora o verbo fizeram-no falhar, cada um por si.
- **Desapareceram duas diferenças entre as cópias.** O controlador chamava `{id}` ao parâmetro do
  caminho, fosse qual fosse o nome, e usa agora o nome que está na facade, como o documento já fazia. O
  URL é o mesmo; muda a etiqueta da rota nas métricas e nos traces de um `get` cujo parâmetro não se chame
  `id`. O documento só conhecia o contexto como `Ctx` ou `&Ctx`, por isso `&seiva::http::Ctx` saía como
  corpo do pedido.
- **O que resta da cópia.** Nada: desde o passo 4, a verificação no arranque lê a mesma função.

### Construído: um método declara o seu verbo e o seu caminho (pontos 1 a 5)

O `#[route(VERBO, "caminho")]` é o `MethodDescriptor::route`, e a função única lê-o. O `#[facade]`
implementa o `ArgOf` na facade para cada argumento, e o controlador lê o argumento por esse marcador.

- **Testado numa facade com os cinco verbos**, no `crates/seiva/tests/controller/routed.rs`: valores do
  caminho, da query e do corpo, num `impl` com outros nomes de parâmetros; o `204`; o `400`; a permissão
  de cada rota; as rotas servidas contra as publicadas; e os marcadores contra a função única.
- **Os testes de erro de compilação desta ADR estão na documentação do `DeclaredRoute`.** Cada mensagem
  foi também lida à mão, porque um teste desses passa com qualquer erro.
- **Viu-se cada teste falhar** com o código partido de propósito: um valor do caminho tirado pela posição,
  um `204` publicado com conteúdo, uma origem errada, um `200` em vez do `204`, um `#[route]` ignorado, e
  duas verificações retiradas da macro, uma de cada vez.
- **Juntou-se uma regra.** Um corpo JSON vem depois dos parâmetros do caminho, porque os argumentos são
  lidos por ordem e o corpo esgota o pedido. A macro di-lo.
- **Um valor errado no caminho ou na query é agora um documento de problema** em todas as rotas geradas.
  Era texto simples, com o mesmo estado.

### Construído: uma facade sob um recurso pai, e a verificação no arranque (pontos 2, 7 e 8)

O `path = "…"` é o `FacadeDescriptor::path`, e o `resource_segment` devolve-o em vez do plural. O
`route_collisions` e o `route_collision_report` comparam as rotas e nomeiam os métodos.

- **Testado numa facade sob `projects/{project}`**, no `crates/seiva/tests/controller/nested.rs`: `create`,
  `get`, `list`, um método sem verbo próprio e um `#[route]`; a guarda de cada um; e o documento.
- **A verificação foi comparada com o próprio axum**, em cada par de 33 rotas: recusa um par quando o axum
  entra em pânico com ele, e só então.
- **Viu-se cada teste falhar** com o código partido de propósito: um `path` ignorado, uma verificação cega
  aos nomes, ao verbo ou a uma rota repetida, um `get` que toma o pai pelo seu id, e três verificações
  retiradas da macro, uma de cada vez.
- **Duas facades podem agora partilhar um caminho** enquanto as rotas forem diferentes. Antes, bastava o
  mesmo recurso para impedir o arranque.
- **Com um `path`, qualquer engano é um erro de compilação na facade.** Sem ele, um método que o HTTP não
  pode servir continua a ser recusado só onde se escreve um controlador, porque uma facade pode nunca ser
  servida por HTTP.
- **Verificar que o pai é de quem chama** é trabalho do serviço. O `examples/vms` mostra-o.

### Construído: um campo que se pode limpar (ponto 9)

O `seiva_core::wire::Change<T>` tem os três estados, e `is_keep`, `value` e `apply_to`.

- **Testado em cada género de tipo:** texto, números até `u128`, um booleano, enums, listas, um objecto
  aninhado e um newtype; numa struct com `flatten`; para um DTO sem `#[serde(default)]`; para um `Keep`
  escrito; e através do `Valid<T>`, onde um campo desconhecido dentro do valor continua a ser recusado.
- **O documento diz a verdade sobre um valor por omissão em falta.** O `skip_serializing_if` sozinho já
  não torna um `Change<T>` opcional no esquema, porque lê-lo sem valor por omissão falha.
- **O cliente TypeScript gerado correu contra um serviço**, à mão, no Node: um campo omitido, um `null`
  e um valor chegaram como os três estados. O teste que fica só verifica os tipos que ele escreve.
- **Correcção, 2026-12-27.** O segundo protótipo, abaixo, lia «qualquer valor» e entregava-o ao `T`. Isso
  falha com um newtype como `struct UserRef(String)`, que ele não tinha experimentado. O `Change<T>` pede
  ao serde um newtype e depois um `Option`, por isso o `T` lê o seu próprio tipo, e um campo em falta
  continua a ser um erro.

### Construído: as ferramentas que lêem uma rota (passo 5)

- **A consola de administração encontra as operações pela facade e pela versão**, e a edição e a eliminação
  pelo verbo e pelo caminho. Pede primeiro o pai de uma facade aninhada, envia cada valor com o seu tipo, e
  permite limpar um `Change<T>`. Um campo desse tipo que não mudou é omitido.
- **Recusa um valor vazio, `.` e `..` num caminho**, que chegariam a outra rota.
- **Testada no Chromium**, em `e2e/admin/disks.mjs`, numa facade sob `projects/{project}` com `POST`, `GET`,
  `PATCH`, `PUT` e `DELETE`. Esse teste corre a pedido e não no CI, como os outros da consola.
- **Uma ferramenta de agente com vários parâmetros recebe um argumento por cada um**, com o nome que tem na
  facade. Uma com um só parâmetro mantém o esquema, mas um `Option` deixa de ser obrigatório.
- **O cliente TypeScript já enviava cada verbo e preenchia cada caminho.** Encontraram-se dois defeitos: um
  objecto na query seguia como `[object Object]`, e um parâmetro do caminho chamado `body` ou `class` dava um
  ficheiro que não compila. O cliente correu no Node contra o serviço do teste da consola, à mão.
- **O `seiva generate operation --route "PATCH {id}"`** escreve o verbo e o caminho, e recebe os parâmetros
  do `path` da facade. O que escreveu num projecto novo compilou e passou os seus testes, à mão.
- **Cada teste foi visto a falhar** com o código partido de propósito.
- **Por fazer.** A segunda consola, `/admin/dx`, continua a conhecer só os nomes `/update` e `/delete`. O
  script dela é construído noutro repositório e copiado para aqui (ADR 0016).
- **Correcção e fim dessa dívida, 2027-01-02.** O ponto acima estava errado: a `/admin/dx` não conhecia nenhum
  dos dois nomes. Nunca permitiu editar nem apagar, não encontrava as operações de uma facade aninhada, e os
  seus formulários não tinham campos, por isso enviavam sempre `{}`. O script novo faz o que a `/admin` faz. Vem
  do `ngolacloud/dxjs`, no commit `b0a3bf8`, e o `e2e/admin/dx-disks.mjs` testa-o no Chromium sob a CSP da
  própria página, também a pedido.

### Construído: um método declara os cabeçalhos que lê (acrescentado em 2026-12-28)

`#[header("If-Match")]`, ou `#[header("If-Match", required)]`, num método que recebe um `&Ctx`. O valor vem de
`ctx.header("If-Match")`, e só para um nome declarado, por isso o documento lista todos os cabeçalhos de que um
método depende. Um cabeçalho obrigatório em falta é um `400`, tal como uma `Idempotency-Key` declarada que não seja
uma chave válida. É um atributo e não um parâmetro, porque um cabeçalho não diz nada ao gRPC nem a uma ferramenta de
agente: um `#[tool]` não pode exigir um. Os nomes que levam uma credencial, e o `Accept` e o `Content-Type`, são
recusados. O que significa uma versão no `If-Match`, e o `ETag` de uma resposta, ficam para um ADR próprio.

### Construído: o `Location` de um `create` (acrescentado a 2026-12-29)

Um `201` diz onde está o recurso novo ([issue 318](https://github.com/ngolacloud/seiva/issues/318)). É deduzido e não
declarado: a fachada tem um `get` no caminho do `create` com mais um parâmetro, e a resposta tem um campo com o nome
dele. O caminho é o que o cliente enviou, por isso um router dentro de um prefixo mantém-no. O documento só tem o
cabeçalho quando o campo está sempre na resposta. Um proxy que tire um prefixo do caminho não se vê aqui.

### Construído: o exemplo, e as páginas (passo 6)

O `examples/vms` é um módulo lite (ADR 0058) sob `projects/{project}/vms`, com `POST`, `GET`, `PATCH`, `PUT`
e `DELETE`, e um `Change<T>`. Guarda as VMs em memória, e nenhuma aplicação deste repositório o monta.

- **Cada caso de uso verifica o pai.** Pergunta ao port `Projects` se o tenant tem o projecto, e o
  repositório recebe o tenant e o projecto em cada chamada. Quem não tem tenant recebe `403`.
- **Quem é de outro tenant recebe `404`** nas seis operações, mesmo com todas as permissões. O corpo é o de um
  projecto ou de uma VM que não existe, também quando os dois tenants têm um projecto com o mesmo nome.
- **As rotas servidas são as publicadas**, no teste do próprio exemplo, que envia os cinco verbos aos seus
  caminhos e a alguns próximos deles.
- **Cada teste foi visto a falhar** com o código partido de propósito: um pai que não é verificado, um tenant
  ou um projecto ignorado, alguém sem tenant que passa, um `Change<T>` não aplicado, um verbo errado, uma
  permissão errada, e um verbo em falta só no documento ou só no router.
- **As páginas sobre rotas e sobre validação** apontam para ele, nas duas línguas.

### Medido antes de escrever

Um protótipo fora do repositório, sobre o axum 0.8.9, com o marcador escrito à mão em vez da macro:

- O lado do controlador só conhecia a assinatura do `impl`, com outros nomes de parâmetros, e leu dois
  valores do caminho e um corpo validado. `PATCH /v1/projects/acme/vms/7` respondeu `200`, um id que
  não é um número `400`, um corpo inválido `422`, e outro verbo `405`.
- `GET projects/{id}` e `GET projects/{project}/vms` são aceites em conjunto, e também
  `POST x/archive` e `POST x/{id}`.
- `GET x/{id}` com `DELETE x/{name}` entra em pânico, que é a razão do ponto 7.

Um segundo protótipo, sobre o serde, para o `Change<T>`:

- Um campo omitido, um `null` e um valor deram os três estados, para texto, números, um booleano, um
  enum, uma lista e um objecto aninhado. Um campo desconhecido dentro do objecto aninhado continuou a ser
  visto, por isso o `Valid<T>` pode continuar a recusá-lo.
- **Escrito da forma óbvia, a ler um `Option<T>`, apaga dados.** O serde transforma um campo em falta em
  `None` num tipo desses, por isso um campo omitido saiu como *limpar*. O `Change<T>` tem de ler o valor
  directamente, e então o mesmo engano é o erro `missing field`.

As camadas que não precisam de mudar foram lidas no código: o gerador de TypeScript já escreve
`T | null` para um esquema com duas alternativas, o `Valid<T>` já aceita `application/merge-patch+json`,
o CORS já permite os cinco verbos, e a auditoria da ADR 0013 já regista `PUT`, `PATCH` e `DELETE`.

### Ordem do trabalho

1. A função única no `seiva-core`, com o controlador, o OpenAPI e o CLI sobre ela, sem mudar nenhuma
   rota. **Construído.**
2. O `Change<T>`, que não depende de mais nada daqui. **Construído.**
3. O `#[route]` e os marcadores. **Construído.**
4. O `path = "…"` na facade, e a verificação no arranque. **Construído.**
5. A consola, as ferramentas de agentes, o cliente TypeScript e o `seiva generate operation`.
   **Construído.**
6. O exemplo, e as páginas sobre rotas e validação, nas duas línguas. **Construído.**

---

*Parte da [documentação do Seiva](../index.md).*
