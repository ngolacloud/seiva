# Frequently asked questions

### Is Seiva a web framework or an ORM?

Seiva is the **framework** — the service, distribution and domain layers around a
data source. The scaffold's default data source is **sqlx**; **DORM** (the Delonix
ORM) is an experimental, independent product, wired in only through the optional `dorm` feature. The
framework core never depends on DORM.

### What does Seiva give me beyond routing and validation?

A thin service layer stops at routing + validation + auto-OpenAPI (no ORM, no
migrations, no auth system, no scaffolding, no admin). Seiva keeps the
auto-OpenAPI + validation developer experience and adds the batteries — a data
layer, verified-JWT auth and sessions, events and durable jobs, mail,
notifications, object storage, real time, project/module scaffolding,
security-by-default — as a **compiled, no-GC, single binary**. See
[Seiva at a glance](../getting-started/seiva-at-a-glance.md) and the
[competitive landscape](../competitive-landscape.md).

### Must a module be five crates?

No. Five crates is the default, because then the compiler enforces the layers.
`seiva module new <name> --shape lite` keeps the same five layers in one crate and
`seiva lint` checks the rule. `seiva module reshape` converts either way.

### Do I have to use DORM?

No. Every module's application layer codes against trait-only *ports*. A new
module starts on in-memory adapters and the default data layer is sqlx
([persist a module](../howto/persist-a-module.md)); you can back a repository with
any external data source. DORM is an experimental batteries-included option, not a lock-in.

### Why Rust, when Prisma just moved *off* Rust?

Prisma moved its *client* off Rust because the **Rust↔JavaScript FFI boundary** was
the bottleneck — not Rust itself. A native-Rust consumer (DORM, Seiva) has no such
boundary: no GC, no FFI, compile-time safety to the binary, single-binary deploy.
See [the data layer](../topics/data-layer/index.md).

### Is there a built-in admin console?

Yes, as an opt-in extension: `seiva ext add console-admin` mounts it at
`/admin`, and `seiva module new <name> --admin` lists a module in it. The base serves
no `/admin`. See [the tutorial](../getting-started/shop/part-10-admin-console.md).

### What works today vs what is planned?

Seiva is pre-1.0: what these pages describe is built and tested, and the API may
still change in a minor release ([stability](../stability.md)). This site follows
`main`; what is not released yet is under **Unreleased** in the
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md). What is
decided but not built is in the [ADRs](../internals/adrs.md) and the
[roadmap](../roadmap.md).

### Where do I report issues / contribute?

See [Contributing](../internals/contributing.md). An architectural change lands in
an [ADR](../internals/adrs.md) first.

---

*Part of the [Seiva documentation](../index.md).*
