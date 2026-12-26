# Migrations

DORM has no migrator of its own. The schema writes ordinary sqlx migrations, and `seiva db migrate`
applies them, in one history with the ones you write by hand.

## Change the schema, then the database

Add a column to the model in `schema/<project>.schema`, and then:

```console
$ seiva schema sync --name add_views     # writes migrations/<timestamp>_<module>_add_views.{up,down}.sql
$ seiva db migrate                       # applies it, after you have read it
```

In a project whose layer is `dorm`, `seiva db dev add_views` does the same.

The command writes three things: the pair of SQL files, the `models.rs` of the modules that use the
ORM, and `schema/<project>.lock`, which remembers the schema for the next time. Commit them
together. It compiles nothing and reaches no database.

A new column that is not in the constructor of the domain is yours to add there, and in the repository.

## Names and losses

A change that looks like a rename, or that loses data, is refused until you say what it is. Renames,
losses, databases that already have the tables, and large tables are in
[Migrations: from the schema](../topics/data-layer/migrations.md#from-the-schema).

## A migration of your own

`seiva db dev backfill` on a project whose layer is `sqlx` writes an empty pair for you to fill in.
Use it to move data. When it changes a table, change the schema too and record it with
`seiva schema sync --baseline`, so that the next one does not repeat it.

## Related

- [Schema and models](schema-and-models.md) · [Migrations](../topics/data-layer/migrations.md)

---

*Part of the [Seiva documentation](../index.md).*
