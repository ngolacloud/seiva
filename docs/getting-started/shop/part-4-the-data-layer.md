# Part 4: The data layer

So far every module keeps its data in memory. In this part a module gets a real
Postgres table, through sqlx, the default data layer. The code in `examples/shop`
stays in memory, so that it runs with nothing installed; what follows is what you add
to your own project. The complete path, from an empty table to a running service, is in
[persist a module with Postgres](../../howto/persist-a-module.md).

## Set up and migrate

```console
$ cargo install sqlx-cli --no-default-features --features rustls,postgres   # once
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init                    # creates the database
$ seiva db dev create_products     # writes an empty up/down pair in migrations/
```

Fill in the pair by hand. Each module keeps to its own tables, here with the module's
name as a prefix:

```sql
-- the up file
CREATE TABLE catalog_products (
  id          text   PRIMARY KEY,   -- a u128 does not fit a bigint
  name        text   NOT NULL,
  price_cents bigint NOT NULL CHECK (price_cents > 0)
);
```

Then apply it, and check:

```console
$ seiva db migrate
$ seiva db status
```

A module reads and writes only its own tables; it refers to another module's data **by
id** (`product_id`), never by a join or a foreign key into the other module's tables.
That is the same boundary the code enforces — carried down to the data layer.

## Write the adapter

The domain already defines the port, `ProductRepository`. The adapter goes in the
module's `infrastructure`, and a write joins the transaction the use case opened:

```rust
impl ProductRepository for SqlxProductRepository {
    async fn save_product(&self, product: &Product) -> Result<(), RepositoryError> {
        let (id, name) = (product.id.to_string(), product.name.clone());
        let price = i64::try_from(product.price_cents).map_err(failed)?;
        with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query("INSERT INTO catalog_products (id, name, price_cents) VALUES ($1, $2, $3)")
                    .bind(id)
                    .bind(name)
                    .bind(price)
                    .execute(&mut **tx)
                    .await?;
                Ok(())
            })
        })
        .await
        .map_err(failed)
    }
    // list_products and get_product read through the pool
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}
```

`with_current_tx` finds that transaction by itself, and fails if there is none, so a
write cannot slip outside it.

## One transaction, one outbox

Each use case runs in one `UnitOfWork::transaction` and publishes its event inside it
(Part 3). `SqlxOutboxPublisher` writes the event to the `seiva_outbox` table in that
same transaction, so `orders.placed.v1` can never be published for an order that did
not commit. (Its table comes from `seiva::persistence::sqlx::outbox_migrations()`; put those
statements in a migration of your own.) A worker then delivers it to the subscribers you registered:

```rust
let relay = SqlxOutboxRelay::new(pool.clone(), "shop-api", registry, RelayPolicy::default());
let worker = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(worker, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

An event that keeps failing is retried with a growing delay, and then set aside where
you can inspect and replay it. See
[Messaging and events](../../topics/messaging-and-events.md).

## Swap the adapter

In the composition root, pass `SqlxProductRepository`, `SqlxUnitOfWork` and
`SqlxOutboxPublisher` where the in-memory ones were. The use cases do not change —
they already code against their **ports**.

Prefer another data layer? SeaORM and the experimental [DORM](../../dorm/index.md) plug
into the same ports; see [the data layer](../../topics/data-layer/index.md).

## Next

[Part 5: Authorization across modules](part-5-authorization.md).

---

*Part of the [Seiva documentation](../../index.md).*
