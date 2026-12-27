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

### The plural

A name that ends in `s` stays as it is; a consonant and `y` becomes `ies`; `ch`, `sh`,
`x` and `z` take `es`; anything else takes `s`. So `Orders` serves `/v1/orders`,
`Category` serves `/v1/categories` and `Search` serves `/v1/searches`.
`seiva routes` lists the paths your project really serves.

Two facades that land on the same version and resource stop the boot with a message
that names both.

## The generated handler

For each route the handler pulls the injected service from axum state, extracts
the request, calls the facade method, and maps the result:

- **write** methods read the single body parameter with `seiva::http::Valid<T>` —
  a validated JSON body (see [Validation](../validation.md)); the body **is** the
  DTO, so the OpenAPI documents it directly (no `{cmd: …}` envelope).
- **`get`** reads the id with `axum::extract::Path<T>`; **`list`** an optional
  `axum::extract::Query<T>`.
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
