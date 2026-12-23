# How to persist a module in PostgreSQL

A new module keeps its data in memory. This recipe moves one to PostgreSQL with sqlx,
the default data layer. It uses a project `shop` with a module `tags`, created with
`seiva module new tags --shape lite`; in a five-crate module the same code goes to the
`infrastructure` crate.

The facade, the domain and the use case do not change.

!!! note "Needs the version on `main`"
    `SqlxOutboxRelay` and `--shape lite` are not in the published 0.4.0. Until the next
    release, install the CLI from a checkout. The project it creates then uses the
    crates of that checkout, except `seiva-data-sqlx`, which you add yourself:

    ```toml
    # Cargo.toml, in the existing [patch.crates-io] table
    seiva-data-sqlx = { path = "<checkout>/crates/seiva-data-sqlx" }
    ```

## 1. Create the database and a migration

```console
$ docker run --rm -d -p 5432:5432 -e POSTGRES_USER=seiva -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB=shop postgres:17
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init
$ seiva db dev create_tags
```

`db init` and `db dev` use the `sqlx` command
(`cargo install sqlx-cli --no-default-features --features rustls,postgres`). Fill in the
two files that `db dev` created:

```sql
-- migrations/<timestamp>_create_tags.up.sql
CREATE TABLE tags_records (
    id    text PRIMARY KEY,
    title text NOT NULL
);

-- events waiting to be delivered
CREATE TABLE seiva_outbox (
    id              bigserial PRIMARY KEY,
    topic           text NOT NULL,
    payload         bytea NOT NULL,
    occurred_at     timestamptz NOT NULL DEFAULT now(),
    forwarded_at    timestamptz,
    attempts        integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz,
    last_error      text,
    dead_at         timestamptz
);
CREATE INDEX seiva_outbox_due ON seiva_outbox (id)
    WHERE forwarded_at IS NULL AND dead_at IS NULL;

-- which subscriber already handled which event
CREATE TABLE seiva_idempotency (
    key         text PRIMARY KEY,
    fingerprint text NOT NULL,
    response    bytea,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL
);
```

```sql
-- migrations/<timestamp>_create_tags.down.sql
DROP TABLE seiva_idempotency;
DROP TABLE seiva_outbox;
DROP TABLE tags_records;
```

The last two tables are the framework's. Their current definition comes from
`seiva_data_sqlx::outbox_migrations()` and `idempotency_migrations()`.

## 2. Add the dependencies

```toml
# modules/tags/Cargo.toml
seiva-data-sqlx = "0.4"
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "postgres"] }
uuid = { version = "1", features = ["v7"] }
```

```toml
# apps/shop-api/Cargo.toml
seiva = { version = "0.4", default-features = false, features = ["worker"] }
seiva-data-sqlx = "0.4"
seiva-events = "0.4"
seiva-ports = "0.4"
```

## 3. Write the adapter

At the end of `modules/tags/src/infrastructure.rs`:

```rust
/// The Postgres [`RecordRepository`].
#[derive(Clone)]
pub struct SqlxRecordRepository {
    pool: sqlx::PgPool,
}

impl SqlxRecordRepository {
    /// Reads go through `pool`; writes join the use case's transaction.
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError(error.to_string())
}

impl RecordRepository for SqlxRecordRepository {
    async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
        // A u128 does not fit a bigint, so the id is stored as text.
        let (id, title) = (record.id.to_string(), record.title.clone());
        seiva_data_sqlx::with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO tags_records (id, title) VALUES ($1, $2) \
                     ON CONFLICT (id) DO UPDATE SET title = excluded.title",
                )
                .bind(id)
                .bind(title)
                .execute(&mut **tx)
                .await?;
                Ok(())
            })
        })
        .await
        .map_err(failed)
    }

    async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, title FROM tags_records ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
        rows.into_iter()
            .map(|(id, title)| Record::new(id.parse().map_err(failed)?, title).map_err(failed))
            .collect()
    }
}

/// Random 128-bit ids: unlike the counter, they survive a restart.
#[derive(Clone, Default)]
pub struct UuidGenerator;

impl IdGenerator for UuidGenerator {
    fn new_id(&self) -> Id {
        Id(uuid::Uuid::now_v7().into_bytes())
    }
}
```

Writes go through `with_current_tx`, which joins the transaction of the use case. The
scaffold's id generator is a counter that starts again on every boot, so with a real
database it must be replaced too.

The seed loader is written for the in-memory type. Let it take any repository, by
changing its signature:

```rust
pub async fn load_seed<R: RecordRepository>(repo: &R) -> usize {
```

## 4. Connect it in the composition root

In `apps/shop-api/src/main.rs`, add the imports:

```rust
use seiva::worker::{run_worker, WorkerConfig};
use seiva_data_sqlx::{SqlxConfig, SqlxOutboxPublisher, SqlxOutboxRelay, SqlxUnitOfWork};
use seiva_events::{RelayPolicy, SubscriberRegistry};
use seiva_ports::{Scope, UnitOfWork};
use std::time::Duration;
```

Then replace the lines that build the `tags` repository and controller:

```rust
let dsn = match std::env::var("DATABASE_URL") {
    Ok(dsn) => dsn,
    Err(_) => {
        tracing::error!("DATABASE_URL is not set");
        return ExitCode::FAILURE;
    }
};
let pool = match seiva_data_sqlx::connect(&SqlxConfig { dsn, pool_max: 10 }).await {
    Ok(pool) => pool,
    Err(error) => {
        tracing::error!(%error, "cannot reach the database");
        return ExitCode::FAILURE;
    }
};
let tags_repo = tags::infrastructure::SqlxRecordRepository::new(pool.clone());
let seeded = SqlxUnitOfWork::new(pool.clone())
    .transaction(Scope::Global, || async {
        Ok(tags::infrastructure::load_seed(&tags_repo).await)
    })
    .await;
if let Err(error) = seeded {
    tracing::error!(%error, "seeding `tags` failed");
    return ExitCode::FAILURE;
}
let tags_controller = tags::interface::TagsController::new(
    tags_repo,
    tags::infrastructure::UuidGenerator,
    SqlxUnitOfWork::new(pool.clone()),
    SqlxOutboxPublisher,
);
```

The seed runs inside a transaction because the repository refuses to write outside one.

## 5. Deliver the events

The use case publishes an event in its transaction. Start the relay that delivers it,
just before `let app = router_with_modules(..)`:

```rust
let registry = SubscriberRegistry::new(); // registry.register("tags.record.created", ..)
let relay = SqlxOutboxRelay::new(pool, "shop-api", registry, RelayPolicy::default());
let outbox = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(outbox, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

`registry` is empty, so events are marked as delivered and nobody reacts. Add
subscribers as in [Messaging and events](../topics/messaging-and-events.md).

## 6. Run it

```console
$ seiva db migrate
$ seiva start
$ psql "$DATABASE_URL" -c 'SELECT * FROM tags_records' -c 'SELECT topic, forwarded_at FROM seiva_outbox'
```

You see the seed and, in development, the demo records, the latter each with an
event and its delivery time. Restart the service: the data is still there. In development each start
also adds the demo records again, because they are created through the use case and get
new ids.

## Before production

- Filter by tenant in every query, and turn on
  [row-level security](../topics/data-layer/transactions.md#row-level-security).
- Run `seiva db migrate` as a step of the deploy, before the new version starts.
- Delete delivered events now and then, with `relay.purge_delivered(age)`.

## Related

- [The data layer](../topics/data-layer/index.md) · [Migrations](../topics/data-layer/migrations.md)
- [How to deploy a distroless image](deploy-distroless.md)

---

*Part of the [Seiva documentation](../index.md).*
