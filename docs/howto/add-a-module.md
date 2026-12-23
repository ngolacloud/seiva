# How to add a module

```console
$ seiva module new billing
```

That is the whole recipe. It:

1. generates `modules/billing/` as the five layer crates (facade, domain,
   application, infrastructure, interface);
2. registers them in the workspace `Cargo.toml`, `seiva.toml` and the project
   schema (a `namespace billing` block with a starter model);
3. **auto-wires** the module into the composition root — adds its
   interface/infrastructure deps to `apps/<name>-api/Cargo.toml` and merges its
   router in `main.rs` (at the managed anchors).

So the module's routes appear immediately — confirm with `seiva routes`.

For a small module, keep the same five layers in one crate:

```console
$ seiva module new billing --shape lite
$ seiva module reshape billing --to layered --dry-run   # later, when it outgrows one crate
```

Its files are `modules/billing/src/facade.rs`, `domain.rs` and so on, and `seiva lint`
checks the layer rule that the compiler checks between crates.

## Then

- Edit `modules/billing/facade/src/lib.rs` to shape the contract (methods, DTOs,
  `#[requires(...)]`). See [Facades](../topics/transport/facades.md).
- Add an operation through every layer at once:

  ```console
  $ seiva generate operation billing archive
  ```

- The repository starts in memory. To keep the data, author a migration with
  `seiva db dev <name>`, apply it with `seiva db migrate`, and write the adapter:
  [persist a module with Postgres](persist-a-module.md).

## Related

- [Migrations](../topics/data-layer/migrations.md) · [Tutorial part 1](../getting-started/shop/part-1-the-modular-monolith.md)

---

*Part of the [Seiva documentation](../index.md).*
