# Controllers and routing

A **controller** turns a facade implementation into HTTP routes. You annotate the
`impl` with `#[seiva::controller]`; the macro generates a `<trait>_router(service)`
builder — you never write a route or a URLconf.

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

## The routing convention

The method name chooses the verb and path; the resource is the facade name,
lowercased and pluralised; the version is the descriptor's. `{id}` has the name of the
parameter in the facade:

| method | HTTP | path | request |
| --- | --- | --- | --- |
| `create` | `POST` | `/{version}/{resource}` | the DTO body (`201`) |
| `get` | `GET` | `/{version}/{resource}/{id}` | id from the path |
| `list` | `GET` | `/{version}/{resource}` | optional query |
| *other* | `POST` | `/{version}/{resource}/{method}` | the DTO body |

### Declaring the verb and the path

To choose the route yourself, write `#[route(VERB, "path")]` on the method, in the facade:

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

- The verb is `GET`, `POST`, `PUT`, `PATCH` or `DELETE`. The path is added after
  `/{version}/{resource}`, so it does not start with `/`; `""` is the resource itself.
- Each `{name}` is a parameter of the method, matched by name. One more parameter may be left, besides
  `ctx`: the query on `GET` and `DELETE`, the JSON body on the others. A body comes after the path
  parameters. A mistake in any of this does not compile.
- A declared route that returns `Result<(), _>` answers `204` with no body.
- `#[requires]` or `#[public]` is still needed, and the guard covers the route.
- A name alone means nothing new: `delete` without `#[route]` stays `POST …/delete`.

A method has one route, so adding `#[route]` to a published method breaks its clients.

To read a request header, declare it on a method that takes `ctx: &Ctx`:

```rust
#[route(PATCH, "{id}")]
#[header("If-Match", required)]            // without it, 400
#[header("Idempotency-Key")]
async fn update(&self, ctx: &Ctx, id: String, cmd: UpdateVm) -> Result<VmDto, VmError>;
// in the service: ctx.header("If-Match")
```

The OpenAPI document lists it. `ctx.header` answers `None` for a header that the method does not declare.

### A facade under a parent

`path` in `#[facade]` says where the whole facade lives, after the version and in place of the plural of
its name:

```rust
#[facade(version = "v1", path = "projects/{project}/vms")]
pub trait Vms {
    #[requires("vms.create")]                  // POST /v1/projects/{project}/vms
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError>;

    #[requires("vms.read")]                    // GET /v1/projects/{project}/vms/{id}
    async fn get(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;
}
```

- Every method takes each `{name}` of the path as a parameter. Then the rules above apply: `create`, `get`
  and `list` keep their routes under the new path, and a `#[route]` is added after it.
- `path` does not start with `/`, and a mistake in it does not compile.
- **The parent proves nothing.** `project` is input from the caller. Check in the service that the caller
  may use that project and that the VM is in it, and answer `404` when it is not. Use the same words for a
  VM of another tenant and for one that does not exist, or the answer tells which it is.
- The parent is text, not a dependency: the module that owns the projects is not imported.
- Changing the `path` of a published facade breaks its clients.

`examples/vms` is a whole module of this kind, with the five verbs. Each use case starts by asking a port
whether the project belongs to the caller's tenant, and every query takes the tenant and the project:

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

The tenant comes from `ctx.scope()` and never from the request. The composition root chooses who answers
the port. Copy the tests in `examples/vms/tests/http.rs` too: they send each operation as another tenant.

### The plural

A name that ends in `s` stays as it is; a consonant and `y` becomes `ies`; `ch`, `sh`,
`x` and `z` take `es`; anything else takes `s`. So `Orders` serves `/v1/orders`,
`Category` serves `/v1/categories` and `Search` serves `/v1/searches`.
`seiva routes` lists the paths your project really serves.

### Routes that clash

At boot the routes of all the facades are compared, and a clash stops the service with a message that names
the methods:

- **Two methods on one verb and path**, such as `create` in the facades `Account` and `Accounts`, which both
  serve `/v1/accounts`. Rename one, or give it its own `path`.
- **Two names for one position**, such as `get(id)` beside `#[route(DELETE, "{name}")]`. Use one name.

Two facades may share a path while their routes differ.

## The generated handler

For each route the handler pulls the injected service from axum state, extracts
the request, calls the facade method, and maps the result:

- **write** methods read the single body parameter with `seiva::http::Valid<T>` —
  a validated JSON body (see [Validation](../validation.md)); the body **is** the
  DTO, so the OpenAPI documents it directly (no `{cmd: …}` envelope).
- an argument in the **path** or the **query** is read with `serde`; a value that does not
  fit its type, such as `/v1/vms/abc` for a number, is a `400` `Problem`.
- a **`ctx: &Ctx`** parameter is supplied from the request: the caller, the tenant and
  the `Idempotency-Key`. It is not part of the wire contract.
- the `Ok` value is serialised to JSON; the `Err` maps to an RFC 9457 `Problem`.

## Per-route permission

Each route's required permission is the method's `#[requires("…")]`, read from the
descriptor at run time and enforced by `seiva::http::permission_guard` — never
hard-coded. A route anyone may call says so with `#[public]` in place of `#[requires]`.
A caller with no credential gets `401`; one without the permission gets `403`.

## A route the convention does not cover

A file download or a WebSocket is not a facade method. Write an axum handler, take the
caller with `RequestCtx`, and add it to `modules` so the framework layers cover it:

```rust
async fn export(RequestCtx(ctx): RequestCtx) -> Response { /* ctx.scope(), ctx.principal() */ }

let modules = modules.route("/v1/notes/export", get(export));
```

The permission guard reads facades, so check the permission yourself with `ctx.has(…)`.
The route is not in the OpenAPI document either.

## Composition

The controller is generic over its ports, so the `interface` layer never names a
concrete adapter — the composition root in `apps/<name>-api` injects them and
merges the router (`seiva module new` auto-wires this). The merge happens *before*
the framework layers, so authn/security/rate-limit apply to module routes — see
[the application and composition root](application-and-composition.md) and
[middleware and layers](middleware-layers.md).

## Related

- [Facades](facades.md) · [Validation](../validation.md) · [API documents](../api-documents.md)

---

*Part of the [Seiva documentation](../../index.md).*
