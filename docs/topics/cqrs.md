# CQRS dispatch

Seiva offers a statically-wired command/query mediator (`seiva::cqrs`) for the
application layer — with typed middleware — **when a module's complexity earns
it**. It is a tool, not a mandate.

## What it is

A command/query is a typed message; a handler processes it; a mediator dispatches
message → handler. Cross-cutting concerns (instrumentation, query caching) are
**typed middleware** in the dispatch pipeline, wired at compile time — no runtime
reflection, no service locator. It is data-layer-free: the dispatch is about the
application layer, independent of how data is stored.

```rust
// built once per use case; checks the command, then opens the transaction
let mediator = Mediator::new(Validate::new(Transactional::new(handler, uow, scope)));
let dto = mediator.send(CreateRecord { title }).await?;
```

## When to use it — and when not

Use CQRS when a module has **many** use cases, or read and write paths that differ
enough to want separate models or caching on reads. For a module that is plain
CRUD over one model, the facade method calling the application service directly is
simpler and clearer — forcing CQRS on trivial CRUD is an anti-pattern the
`seiva-pattern-fitness` catalogue flags.

Seiva does not impose CQRS: a module starts with a direct facade→service call, and
adopts the mediator only if its complexity justifies it.

## Middleware

A middleware is a handler that wraps another, so you nest the ones the module needs:

- **`Validate`** refuses a malformed message before anything runs;
- **`Transactional`** runs the handler inside one transaction;
- **`Instrument`** counts what is dispatched;
- **`CacheQueries`** remembers a query's result ([Caching](caching.md) has its limits);
- **`Authorize`** and **`Idempotent`**, in `seiva::http`, need the request: `Idempotent`
  answers a repeated `Idempotency-Key` with the first result.

The shop's `orders` module chains `Validate → Transactional → Idempotent → handler`:
see [the tutorial](../getting-started/shop/part-6-cqrs.md).

## Related

- [Facades](transport/facades.md) · [The architecture](../architecture.md)
- [Background workers](background-workers.md)

---

*Part of the [Seiva documentation](../index.md).*
