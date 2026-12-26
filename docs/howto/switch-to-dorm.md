# How to switch a module to DORM

[DORM](../dorm/index.md) is the native ORM, `seiva::orm`. It runs on the pool and in the transaction of
sqlx, so a module can change its repository and nothing else: the tables, the migrations, the events
and the use cases stay. It is experimental.

For a new module there is nothing to switch: `seiva module new <name> --data dorm`.

## From SQL of your own

For a module created with `--persist`, here `tags`:

1. **Turn the ORM on.** In the manifest of `infrastructure`, add `orm` to the features of `seiva`.

2. **Generate the structs.** The model of the module in `schema/<project>.schema` must describe the
   table as it is, which for a module made with `--persist` it does:

   ```console
   $ seiva schema sync
   ```

   It writes `models.rs` beside the repository. Add `mod models;` to `lib.rs`.

3. **Change the repository, one query at a time.** Give it a `seiva::orm::Database` made from the same
   pool:

   ```rust
   let database = seiva::orm::Database::new(pool.clone());
   ```

   SQL and the ORM work in the same transaction, so the module runs at every step. See
   [the repository](../dorm/using-from-seiva.md#the-repository).

4. **Run the tests of the module**, against PostgreSQL.

The repository that `seiva module new` writes is a good model to copy: create a module in a temporary
project with `--data dorm`, and look at its `lib.rs`.

## From memory

Follow [a module that already exists](persist-a-module.md#a-module-that-already-exists), with
`--data dorm` in place of `--persist`.

## From the published DORM

A project with the file `data/dorm.schema` uses the DORM that was a separate product. Seiva no longer
has a layer for it, so `seiva db`, `seiva schema` and `seiva module new --data dorm` refuse to run there.
Until you move, two things keep it working:

- **the migrations**: its own command, `dorm migrate`, inside `data/`, with the database in
  `DELONIX_ORM_DSN`;
- **the code**: `seiva_persistence::dorm` from the last revision that has it. In `Cargo.toml`, take the
  framework from git with `rev = "6019baf"`.

The two keep separate histories of migrations, and no command moves one to the other. By hand:

1. Read the tables as they are, with `pg_dump --schema-only`.
2. Make `schema/<project>.schema` describe them, and move `data/` out of the project.
3. Record it with `seiva schema sync --baseline`.
4. Create the tables `seiva_outbox` and `seiva_idempotency`, from
   [the framework's own tables](../topics/data-layer/migrations.md#the-frameworks-own-tables).
5. Change `dorm_core::prelude` to `seiva::orm::prelude`, `DormUnitOfWork` to `SqlxUnitOfWork`,
   `DormOutboxPublisher` to `SqlxOutboxPublisher`, and the relay to `SqlxOutboxRelay`.

Deliver what is left in the old outbox before the change: the new relay does not read it. SQLite and
MySQL have no path, because `seiva::orm` speaks PostgreSQL only.

## Related

- [DORM in a module](../dorm/using-from-seiva.md) · [Migrations](../topics/data-layer/migrations.md)
- [The data layer](../topics/data-layer/index.md) · [How to persist a module](persist-a-module.md)

---

*Part of the [Seiva documentation](../index.md).*
