# How to switch a module to DORM

[DORM](../dorm/index.md) is an experimental data layer. The default is sqlx, and for a
service going to production start with
[how to persist a module](persist-a-module.md). Choose DORM when you want typed queries
and migrations generated from the schema, and accept that it is still changing.

1. **Choose the layer.** For a new project:

   ```console
   $ seiva new shop --data dorm
   ```

   In an existing project, change `seiva.toml`:

   ```toml
   [data]
   layer = "dorm"
   ```

2. **Set up the data layer and create the tables.** These commands need the `dorm`
   command (`cargo install dorm-cli`):

   ```console
   $ seiva db init                 # PostgreSQL; or --backend mysql | sqlite
   $ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
   $ seiva db dev initial
   ```

   `db dev` writes the migration from the module's `namespace` in
   `schema/<project>.schema`, and applies it. With `--backend mysql` or `sqlite`, use
   that engine's connection string.

3. **Write the repository and connect it.** The scaffold still generates the in-memory
   one: implement `RecordRepository` over the generated models in `infrastructure`. In
   the composition root, use it in place of `InMemoryRecordRepository`, and take the unit of
   work, the ids and the event publisher from `seiva-persistence`
   (`DormUnitOfWork`, `UuidIdGenerator`, `DormOutboxPublisher`).

4. **Run DORM's relay**, `seiva_persistence::dorm::relay`, to deliver the events.
   `SqlxOutboxRelay` does not read DORM's outbox.

The facade, the domain and the use case do not change: they code against the ports.

## Related

- [Using DORM from Seiva](../dorm/using-from-seiva.md) · [DORM's migrations](../dorm/migrations.md)
- [The data layer](../topics/data-layer/index.md) · [Multiple databases](../topics/data-layer/multiple-databases.md)

---

*Part of the [Seiva documentation](../index.md).*
