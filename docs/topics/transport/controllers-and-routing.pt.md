# Controladores e encaminhamento

Um **controlador** transforma a implementação de uma fachada em rotas HTTP. Anotas
o `impl` com `#[seiva::controller]`; a macro gera um construtor
`<trait>_router(service)` — nunca escreves uma rota ou um URLconf.

```rust
#[seiva::controller]
impl<R, G, U, E> Notes for NotesController<R, G, U, E>
where R: RecordRepository + Send + Sync + 'static,
      G: IdGenerator + Send + Sync + 'static,
      U: UnitOfWork + Send + Sync + 'static,
      E: EventPublisher + Send + Sync + 'static,
{
    async fn create(&self, cmd: CreateNote) -> Result<NoteDto, NoteError> {
        self.0.create(cmd).await      // the application service
    }
}
// generates: pub fn notes_router(service) -> axum::Router
```

## A convenção de encaminhamento

O nome do método escolhe o verbo e o caminho; o recurso é o nome da fachada, em
minúsculas e no plural; a versão é a do descriptor. O `{id}` tem o nome do parâmetro
na fachada:

| método | HTTP | caminho | pedido |
| --- | --- | --- | --- |
| `create` | `POST` | `/{version}/{resource}` | o corpo do DTO (`201`) |
| `get` | `GET` | `/{version}/{resource}/{id}` | id a partir do caminho |
| `list` | `GET` | `/{version}/{resource}` | consulta opcional |
| *outro* | `POST` | `/{version}/{resource}/{method}` | o corpo do DTO |

### Declarar o verbo e o caminho

Para escolheres tu a rota, escreve `#[route(VERBO, "caminho")]` no método, na fachada:

```rust
#[facade(version = "v1")]
pub trait Vms {
    #[requires("vms.update")]
    #[route(PATCH, "{id}")]                    // PATCH /v1/vms/{id}
    async fn update(&self, id: String, cmd: UpdateVm) -> Result<VmDto, VmError>;

    #[requires("vms.delete")]
    #[route(DELETE, "{id}")]                   // DELETE /v1/vms/{id}, answers 204
    async fn delete(&self, id: String) -> Result<(), VmError>;

    #[requires("vms.read")]
    #[route(GET, "{id}/disks/{disk}")]         // GET /v1/vms/{id}/disks/{disk}
    async fn disk(&self, id: String, disk: u32) -> Result<DiskDto, VmError>;
}
```

- O verbo é `GET`, `POST`, `PUT`, `PATCH` ou `DELETE`. O caminho junta-se a seguir a
  `/{version}/{resource}`, por isso não começa por `/`; `""` é o próprio recurso.
- Cada `{name}` é um parâmetro do método, encontrado pelo nome. Pode sobrar mais um parâmetro, além do
  `ctx`: a query no `GET` e no `DELETE`, o corpo JSON nos outros. Um corpo vem depois dos parâmetros do
  caminho. Um engano em qualquer destes pontos não compila.
- Uma rota declarada que devolve `Result<(), _>` responde `204` sem corpo.
- O `#[requires]` ou o `#[public]` continua a ser preciso, e a guarda cobre a rota.
- Um nome sozinho não ganha sentido novo: `delete` sem `#[route]` continua `POST …/delete`.

Um método tem uma só rota, por isso juntar `#[route]` a um método já publicado parte os seus clientes.

Para ler um cabeçalho do pedido, declara-o num método que receba `ctx: &Ctx`:

```rust
#[route(PATCH, "{id}")]
#[header("If-Match", required)]            // without it, 400
#[header("Idempotency-Key")]
async fn update(&self, ctx: &Ctx, id: String, cmd: UpdateVm) -> Result<VmDto, VmError>;
// in the service: ctx.header("If-Match")
```

O documento OpenAPI lista-o. O `ctx.header` responde `None` para um cabeçalho que o método não declara.

### Uma fachada sob um recurso pai

O `path` no `#[facade]` diz onde vive a fachada inteira, a seguir à versão e em vez do plural do seu
nome:

```rust
#[facade(version = "v1", path = "projects/{project}/vms")]
pub trait Vms {
    #[requires("vms.create")]                  // POST /v1/projects/{project}/vms
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError>;

    #[requires("vms.read")]                    // GET /v1/projects/{project}/vms/{id}
    async fn get(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;
}
```

- Cada método recebe como parâmetro cada `{name}` do caminho. Depois aplicam-se as regras acima: `create`,
  `get` e `list` mantêm as suas rotas sob o novo caminho, e um `#[route]` junta-se a seguir.
- O `path` não começa por `/`, e um engano nele não compila.
- **O pai não prova nada.** O `project` é um dado de quem chama. Verifica no serviço que quem chama pode
  usar esse projecto e que a VM está nele, e responde `404` quando não está. Usa as mesmas palavras para
  uma VM de outro tenant e para uma que não existe, ou a resposta diz qual das duas é.
- O pai é texto, não uma dependência: o módulo dono dos projectos não é importado.
- Mudar o `path` de uma fachada já publicada parte os seus clientes.

O `examples/vms` é um módulo inteiro deste género, com os cinco verbos. Cada caso de uso começa por
perguntar a um port se o projecto é do tenant de quem chama, e cada consulta recebe o tenant e o projecto:

```rust
async fn owned(&self, scope: &Scope, project: String) -> PortResult<ProjectRef> {
    let tenant = scope.tenant_id().ok_or(DomainError::NotFound)?;
    let project = ProjectRef { tenant: tenant.as_str().to_owned(), project };
    if !self.projects.exists(&project).await? {
        return Err(DomainError::NotFound.into());
    }
    Ok(project)
}
```

O tenant vem do `ctx.scope()` e nunca do pedido. É a raiz de composição que escolhe quem responde ao port.
Copia também os testes do `examples/vms/tests/http.rs`: enviam cada operação como outro tenant.

### O plural

Um nome que acaba em `s` fica como está; uma consoante seguida de `y` passa a `ies`; `ch`,
`sh`, `x` e `z` levam `es`; o resto leva `s`. Assim, `Orders` serve `/v1/orders`,
`Category` serve `/v1/categories` e `Search` serve `/v1/searches`. O `seiva routes` lista
os caminhos que o teu projecto serve de facto.

### Rotas em conflito

No arranque comparam-se as rotas de todas as fachadas, e um conflito pára o serviço com uma mensagem que
nomeia os métodos:

- **Dois métodos no mesmo verbo e caminho**, como o `create` nas fachadas `Account` e `Accounts`, que servem
  ambas `/v1/accounts`. Muda o nome a uma, ou dá-lhe o seu próprio `path`.
- **Dois nomes para uma posição**, como `get(id)` ao lado de `#[route(DELETE, "{name}")]`. Usa um só nome.

Duas fachadas podem partilhar um caminho enquanto as rotas forem diferentes.

## O handler gerado

Para cada rota o handler puxa o serviço injectado a partir do estado do axum,
extrai o pedido, invoca o método da fachada e mapeia o resultado:

- os métodos de **escrita** lêem o único parâmetro de corpo com
  `seiva::http::Valid<T>` — um corpo JSON validado (ver [Validação](../validation.md));
  o corpo **é** o DTO, por isso o OpenAPI documenta-o directamente (sem envelope
  `{cmd: …}`).
- um argumento no **caminho** ou na **query** é lido com o `serde`; um valor que não cabe no seu
  tipo, como `/v1/vms/abc` para um número, é um `Problem` `400`.
- um parâmetro **`ctx: &Ctx`** é fornecido a partir do pedido: quem chama, o tenant e a
  `Idempotency-Key`. Não faz parte do contrato de fio.
- o valor `Ok` é serializado para JSON; o `Err` mapeia para um `Problem` RFC 9457.

## Permissão por rota

A permissão exigida de cada rota é o `#[requires("…")]` do método, lido do
descriptor em tempo de execução e imposto por `seiva::http::permission_guard` —
nunca codificado à mão. Uma rota que qualquer um pode chamar di-lo com `#[public]` em vez
de `#[requires]`. Quem não traz credencial recebe `401`; quem não tem a permissão recebe
`403`.

## Uma rota que a convenção não cobre

Um download de ficheiro ou um WebSocket não é um método de fachada. Escreve um handler
axum, recebe quem chama com o `RequestCtx`, e junta-o a `modules` para que as camadas do
framework o cubram:

```rust
async fn export(RequestCtx(ctx): RequestCtx) -> Response { /* ctx.scope(), ctx.principal() */ }

let modules = modules.route("/v1/notes/export", get(export));
```

A guarda de permissões lê fachadas, por isso verifica tu a permissão com `ctx.has(…)`. A
rota também não aparece no documento OpenAPI.

## Composição

O controlador é genérico sobre as suas portas, por isso a camada `interface` nunca
nomeia um adaptador concreto — a raiz de composição em `apps/<name>-api`
injecta-os e funde o router (`seiva module new` liga isto automaticamente). A fusão
acontece *antes* das camadas do framework, por isso authn/segurança/rate-limit
aplicam-se às rotas do módulo — ver
[a aplicação e a raiz de composição](application-and-composition.md) e
[middleware e camadas](middleware-layers.md).

## Relacionado

- [Fachadas](facades.md) · [Validação](../validation.md) · [Documentos de API](../api-documents.md)

---

*Parte da [documentação do Seiva](../../index.md).*
