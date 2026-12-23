# Como persistir um módulo em PostgreSQL

Um módulo novo guarda os seus dados em memória. Esta receita leva um para o PostgreSQL com
o sqlx, a camada de dados por omissão. Usa um projecto `shop` com um módulo `tags`, criado
com `seiva module new tags --shape lite`; num módulo de cinco crates o mesmo código vai
para o crate `infrastructure`.

A fachada, o domínio e o caso de uso não mudam.

!!! note "Precisa da versão em `main`"
    O `SqlxOutboxRelay` e o `--shape lite` não estão na 0.4.0 publicada. Até à próxima
    versão, instala o CLI a partir de um checkout. O projecto que ele cria usa então os
    crates desse checkout, excepto o `seiva-data-sqlx`, que acrescentas tu:

    ```toml
    # Cargo.toml, in the existing [patch.crates-io] table
    seiva-data-sqlx = { path = "<checkout>/crates/seiva-data-sqlx" }
    ```

## 1. Cria a base de dados e uma migração

```console
$ docker run --rm -d -p 5432:5432 -e POSTGRES_USER=seiva -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB=shop postgres:17
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init
$ seiva db dev create_tags
```

O `db init` e o `db dev` usam o comando `sqlx`
(`cargo install sqlx-cli --no-default-features --features rustls,postgres`). Preenche os
dois ficheiros que o `db dev` criou:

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

As duas últimas tabelas são do framework. A sua definição actual vem de
`seiva_data_sqlx::outbox_migrations()` e `idempotency_migrations()`.

## 2. Acrescenta as dependências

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

## 3. Escreve o adaptador

No fim de `modules/tags/src/infrastructure.rs`:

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

As escritas passam por `with_current_tx`, que entra na transacção do caso de uso. O gerador
de ids do scaffold é um contador que recomeça em cada arranque, por isso com uma base de
dados real também tem de ser trocado.

O carregador do seed está escrito para o tipo em memória. Deixa-o receber qualquer
repositório, mudando a sua assinatura:

```rust
pub async fn load_seed<R: RecordRepository>(repo: &R) -> usize {
```

## 4. Liga-o na raiz de composição

Em `apps/shop-api/src/main.rs`, acrescenta os imports:

```rust
use seiva::worker::{run_worker, WorkerConfig};
use seiva_data_sqlx::{SqlxConfig, SqlxOutboxPublisher, SqlxOutboxRelay, SqlxUnitOfWork};
use seiva_events::{RelayPolicy, SubscriberRegistry};
use seiva_ports::{Scope, UnitOfWork};
use std::time::Duration;
```

Depois substitui as linhas que constroem o repositório e o controlador de `tags`:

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

O seed corre dentro de uma transacção porque o repositório recusa escrever fora de uma.

## 5. Entrega os eventos

O caso de uso publica um evento na sua transacção. Arranca o relay que o entrega, mesmo
antes de `let app = router_with_modules(..)`:

```rust
let registry = SubscriberRegistry::new(); // registry.register("tags.record.created", ..)
let relay = SqlxOutboxRelay::new(pool, "shop-api", registry, RelayPolicy::default());
let outbox = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(outbox, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

O `registry` está vazio, por isso os eventos são marcados como entregues e ninguém reage.
Acrescenta subscritores como em
[Mensageria e eventos](../topics/messaging-and-events.md).

## 6. Corre-o

```console
$ seiva db migrate
$ seiva start
$ psql "$DATABASE_URL" -c 'SELECT * FROM tags_records' -c 'SELECT topic, forwarded_at FROM seiva_outbox'
```

Vês o seed e, em desenvolvimento, os registos de demonstração, cada um destes com o seu
evento e uma hora de entrega. Reinicia o serviço: os dados continuam lá. Em desenvolvimento
cada arranque volta também a acrescentar os registos de demonstração, porque são criados
pelo caso de uso e recebem ids novos.

## Antes da produção

- Filtra por inquilino em cada consulta, e liga a
  [segurança ao nível da linha](../topics/data-layer/transactions.md#seguranca-ao-nivel-da-linha).
- Corre `seiva db migrate` como um passo do deploy, antes de a nova versão arrancar.
- Apaga de vez em quando os eventos entregues, com `relay.purge_delivered(age)`.

## Relacionado

- [A camada de dados](../topics/data-layer/index.md) · [Migrações](../topics/data-layer/migrations.md)
- [Como fazer deploy de uma imagem distroless](deploy-distroless.md)

---

*Parte da [documentação do Seiva](../index.md).*
