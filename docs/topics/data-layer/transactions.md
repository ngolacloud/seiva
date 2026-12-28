# Transactions and the unit of work

A use case that changes data runs inside **one transaction**, through the
`UnitOfWork` port, so the application says what is atomic without naming a database.

## The `UnitOfWork` port

```rust
unit_of_work
    .transaction(scope, || async {
        repository.save(&record).await?;                // the change
        events.publish("notes.created", &data).await?;  // its event, same transaction
        Ok(())
    })
    .await?;
```

`Ok` commits; `Err` rolls everything back, the event included.

## The scope

The first argument says whose data the transaction touches:

- `Scope::tenant("acme")` — one tenant. It returns `None` for an empty name.
- `Scope::Global` — no tenant: a system table, a job over everything.

In a request, take it from the caller: `ctx.scope()` is the tenant of the
authenticated principal, and `None` when there is no tenant. Refuse the request in
that case, rather than falling back to `Global`. `seiva lint` rejects a literal
`Scope::Global` in a use case unless the line carries `// seiva:allow-global`.

## On sqlx

`SqlxUnitOfWork::new(pool)` opens a real transaction and makes it available to the
repository through `with_current_tx` ([making queries](queries.md)). The repository
receives no transaction handle, so its port stays free of database types.

**A failed statement loses the whole transaction, even if you ignore its error.** PostgreSQL
keeps nothing after it, so `transaction` answers with an error and not with `Ok`. When a
failure is expected, run the statement in a savepoint:

```rust
let mut savepoint = sqlx::Acquire::begin(&mut **tx).await?;
let saved = sqlx::query(INSERT).bind(id).execute(&mut *savepoint).await;
match saved {
    Ok(_) => savepoint.commit().await?,
    Err(_) => savepoint.rollback().await?, // the rest of the transaction goes on
}
```

The same holds on SeaORM, where the savepoint is `txn.begin()`.

## The transactional outbox

`SqlxOutboxPublisher` writes the event to the `seiva_outbox` table in the same
transaction: the change and its event are saved together, or neither is. Publishing
outside a transaction is an error. `SqlxOutboxRelay` delivers the events afterwards;
without it they stay in the table. See
[messaging and events](../messaging-and-events.md).

## Row-level security

A forgotten `WHERE tenant_id` shows one tenant's rows to another. PostgreSQL can
refuse that itself:

```rust
use seiva::persistence::sqlx::rls::{tenant_policy_sql, BypassAccess, RlsConfig, RlsUnitOfWork};

let config = RlsConfig::new();
// paste these statements into a migration
for statement in tenant_policy_sql("orders", "tenant_id", None, BypassAccess::None, &config)? {
    println!("{statement};");
}
// and use this unit of work instead of `SqlxUnitOfWork`
let unit_of_work = RlsUnitOfWork::new(pool, config)?;
```

`RlsUnitOfWork` tells the database which tenant each transaction belongs to, and the
policy hides every other tenant's rows. A superuser, or a role with `BYPASSRLS`,
ignores the policies: connect as an ordinary role, or name one with
`RlsConfig::role`. Reads must go through the unit of
work too, because a read straight from the pool carries no tenant and finds nothing.

## Keep the transaction short

Do not call another service or send mail inside it: the row locks last as long as the
slowest call. Publish an event and react to it, or
[queue a job](../durable-jobs.md).

## When the network or the primary goes away

`connect` waits 30 seconds for a connection, and for as long as the operating system does for
an answer. `connect_with` takes both limits:

```rust
let limits = PoolLimits::default()
    .acquire_timeout(Duration::from_secs(5))
    .network_timeout(Duration::from_secs(10));
let pool = connect_with(&config, limits).await?;
```

The network limit closes a connection whose server stopped answering, and its statement ends
in an error. A slow statement on a server that answers is not cut. The connections then pass
through a relay inside the process, so set it where losing the network is a real case.

- A commit that got no answer is a `CommitOutcomeUnknown`: the data may be there or not. Look
  before you repeat the work. Any other error of the unit of work means that nothing was kept.
- After a switchover, the pool closes the connections to the old primary, which accept no
  writes. A pool on a read replica keeps its own.

## Related

- [Making queries](queries.md) · [Messaging and events](../messaging-and-events.md)
- [The data layer](index.md) · [ADR 0044 — native RLS](../../adr/0044-native-rls.md)

---

*Part of the [Seiva documentation](../../index.md).*
