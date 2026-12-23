# Testing

Seiva is built so the **important things are testable without a server or a
database**, and so the **architecture itself is tested** — not just the behaviour.

## Unit-testing a use case (no server, no DB)

The application layer codes against trait-only ports, so you test a use case with
in-memory fakes from `seiva-core`:

```rust
#[tokio::test]
async fn create_persists_commits_and_emits() {
    let service = RecordService {
        repository: FakeRepo::default(),   // your fake of the module's own port
        ids: SequenceIdGenerator::new(),
        uow: InMemoryUnitOfWork::new(),
        events: RecordingEventPublisher::new(),
    };
    let dto = service.create(CreateRecord { title: "hello".into() }).await.unwrap();
    assert_eq!(dto.title, "hello");
    assert_eq!(service.uow.outcomes(), [TxOutcome::Committed]);
    assert_eq!(service.events.topics(), ["catalog.record.created"]);
}
```

A generated module comes with this test. The double shows that the use case committed
one transaction and published its event, not only that it returned a value.

No HTTP, no axum, no framework runtime leaks into the application layer — that is
the whole point of the [layering](../architecture.md).

## Controller / HTTP tests

`crates/seiva/tests/controller` proves a `#[seiva::controller]` generates a working,
facade-driven router end to end: guarded routes, versioned paths, RFC 9457 errors,
and that authentication actually applies to merged module routes.

## Architecture fitness functions

The architecture is guarded by tests that fail the build if an invariant is
broken — run them with `seiva lint`, and see the `seiva-pattern-fitness` skill for
the anti-pattern catalogue. Examples in the tree:

- the `interface` layer must **not** depend on `infrastructure` (the layering rule), in
  a five-crate module and in a one-crate (lite) module alike;
- a generated project must **compile standalone** (`cargo build` → 0) — a fitness
  test actually compiles a scaffolded project + module;
- the generated OpenAPI body must be the DTO directly, not a `cmd` envelope.

A fitness function that *compiles or runs* the thing beats one that only asserts on
strings — it catches drift a text check cannot.

## Tests that need a database

The adapters are the part a fake cannot prove. Test your repository against a real
Postgres, inside `SqlxUnitOfWork::transaction` as the use case runs it, with the database
URL in a variable the test reads. `seiva-jobs`, `seiva-events`, `seiva-notifications` and
others have a `testing` feature with in-memory stores for everything above the adapter.

`seiva check` runs format, clippy, the architecture rules, OpenAPI drift and the tests
in one pass: what a pull request should pass.

## Contract fidelity tests

Because the OpenAPI/proto documents are generated, they are tested against the real
facade descriptors and the real `WireSchema` DTOs — so the published contract
cannot silently diverge from what the server accepts (see
[API documents](api-documents.md) and [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md)).

## Related

- [Architecture](../architecture.md) · [Tutorial part 8](../getting-started/shop/part-8-testing.md)
- [Contributing](../internals/contributing.md)

---

*Part of the [Seiva documentation](../index.md).*
