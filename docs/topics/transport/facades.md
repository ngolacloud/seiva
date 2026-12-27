# Facades: the contract

A **facade** is a module's versioned public contract: a trait annotated with
`#[seiva_core::facade]`. It is the single source of truth — the HTTP routes, the
OpenAPI document, the proto service and the permission checks are all derived from
it, never hand-written.

## Declaring a facade

```rust
use seiva_core::{facade, WireId, WireSchema};

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, WireSchema)]
pub struct CreateNote { pub title: String }

#[derive(Debug, Clone, serde::Serialize, WireSchema)]
pub struct NoteDto { pub id: WireId, pub title: String }

#[facade(version = "v1")]
pub trait Notes {
    #[requires("notes.create")]
    async fn create(&self, cmd: CreateNote) -> Result<NoteDto, NoteError>;
}
```

- **`#[facade(version = "v1")]`** — marks the trait as a contract at a version.
  Versions live side by side (`/v1/…`, `/v2/…`). An optional `path = "projects/{project}/vms"` puts it
  [under a parent](controllers-and-routing.md#a-facade-under-a-parent).
- **`#[requires("notes.create")]`** — the permission a caller must hold for this
  method. Read from the descriptor and enforced before the handler runs.
- **`#[route(DELETE, "{id}")]`** — optional: the HTTP verb and path, when the method's name does
  not give the ones you want. See
  [declaring the verb and the path](controllers-and-routing.md#declaring-the-verb-and-the-path).
- **DTOs** are the wire types: they derive `serde` and
  [`WireSchema`](../../reference/wire-schema.md) so the OpenAPI document carries
  their real fields (not an opaque placeholder). A write DTO also implements
  [`Validate`](../validation.md).
- **Every method says who may call it:** `#[requires("…")]`, or `#[public]` for anyone.

## The error is a type

Give the facade one error variant for each way it can fail, and map each to a status.
The type decides the answer, never the text of a message:

```rust
pub enum NoteError { Invalid(String), Internal }

impl From<NoteError> for Problem {
    fn from(error: NoteError) -> Self {
        match error {
            NoteError::Invalid(detail) => Problem::unprocessable_entity(detail),     // 422
            NoteError::Internal => Problem::internal("an internal error occurred"),  // 500
        }
    }
}
```

`Problem`, `Validate` and `Ctx` come from `seiva-core`, which brings no transport:
a facade depends on it, on `seiva` and on `serde`, and not on axum.

## Knowing the caller

A method that needs the caller or the tenant takes the request context first:

```rust
#[requires("notes.create")]
async fn create(&self, ctx: &Ctx, cmd: CreateNote) -> Result<NoteDto, NoteError>;
```

`ctx.principal()` is who is calling and `ctx.scope()` is the tenant for the transaction.
The context comes from the verified token, so it is not part of the body or of the
published contract. See [Authorization](../authorization.md).

## What it generates (no hidden magic)

The macro only *adds* a zero-sized `NotesFacade` whose `DESCRIPTOR` lists the
name, version and methods (each with its `requires` and signature), and registers
it in a link-time inventory. The hand-written equivalent is documented in
`seiva::contract`; run `seiva expand` to see it. Nothing is reflective —
the descriptor is known at compile time.

Because every facade registers itself, a running service's `/openapi.json` (and
`seiva openapi`/`proto`) lists **every mounted module** with no central registry
to maintain — closing OWASP API9 (improper inventory).

## The layers around it

The facade is the top of a module's five layers: `domain` (entities/rules),
`application` (the use case over ports), `infrastructure` (adapters), and
`interface` (the controller). The facade's DTOs and trait are what the other
modules and the transports see; the implementation stays private. See
[Architecture](../../architecture.md). The layers are five crates by default, or five
modules of one crate with `seiva module new <name> --shape lite`; the facade is written
the same way in both.

## Related

- [Controllers and routing](controllers-and-routing.md) · [Validation](../validation.md)
- [The contract descriptor](../../reference/contract-descriptor.md) · [ADR 0007 — WireSchema](../../adr/0007-wire-schema-contract-fidelity.md)

---

*Part of the [Seiva documentation](../../index.md).*
