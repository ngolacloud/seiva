# Object-level authorization

Authentication says *who* the caller is (a verified `Principal`); authorization
says *what they may do*. Seiva has two layers, and pushes the hard one to compile
time.

## Function-level: `#[requires]`

Each facade method declares the permission a caller must hold:

```rust
#[requires("notes.create")]
async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;
```

`seiva::http::permission_guard` reads that from the descriptor at run time and
enforces it before the handler runs: an authenticated caller without `notes.create`
gets `403`, and one that presented no credential gets `401`.
This is OWASP API5 (broken function-level authorization), closed by construction —
the permission travels with the contract, not a hand-written middleware list.

## Object-level: `Scoped<T>` (BOLA)

Function-level permission is not enough: a caller allowed to read *a* note must
still not read *someone else's* note. That is OWASP API1 (Broken Object Level
Authorization), the most common API breach. Seiva's `Scoped<T>` makes it a
**compile-time, fail-closed** concern (ADR 0005): a value that crosses the
boundary is wrapped so that reading it *requires* proving the caller's scope
(tenant/owner) matches. Code that forgets the check does not compile, rather than
silently serving another tenant's data.

```rust
// The row carries its own tenant; the only way to the value is to prove ownership.
// Another tenant's row is a 403 Problem, never a silent leak.
let note: Note = Scoped::new(row.tenant_id, row.note).owned_by(ctx.principal())?;
```

## Tenant isolation, end to end

- **The tenant comes from the caller, not from the body.** A facade method that takes
  `ctx: &Ctx` reads it with `ctx.scope()`, which is `None` when the token names no
  tenant. The macro supplies `Ctx` from the request; it is not part of the wire
  contract.
- **Every transaction names its scope:** `uow.transaction(scope, || async { … })`.
  `seiva lint` refuses a literal `Scope::Global` without a reviewed
  `// seiva:allow-global` comment.
- **Your queries filter by tenant.** The sqlx layer adds no filter for you. Write the
  `WHERE tenant_id = $1`, and use Postgres row-level security as the second line:
  `seiva::persistence::sqlx::rls` binds the scope to the transaction, so a query that forgets
  the filter returns no rows (ADR 0044).

`Scoped<T>` protects a single value once it is loaded; the filter and row-level
security protect lists.

## Related

- [Authentication](authentication.md) · [Security](security.md)
- [ADR 0005 — BOLA](../adr/0005-object-level-authorization-bola.md) · [ADR 0006 — Identity](../adr/0006-identity-and-authentication.md)
- [ADR 0029 — the lint rule](../adr/0029-bola-lint-fitness-function.md) · [ADR 0044 — Row-level security](../adr/0044-native-rls.md)

---

*Part of the [Seiva documentation](../index.md).*
