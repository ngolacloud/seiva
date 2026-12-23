# The release process

## Versioning

The crates version together on one line, `0.4` today. `seiva-ports` — the
trait-only boundary the application layer codes against — is kept SemVer-stable by
policy, so a module's `application` can depend on it without churn; breaking the
ports is a deliberate, documented major change.

## Publishing the crates

A generated project depends on the framework by version (`seiva = "0.4"`,
…) and builds from crates.io alone. A CLI built from a checkout is the exception: it
writes a `[patch.crates-io]` that points at that checkout, or at its git revision when it
was installed with `cargo install --git`. Publishing is done by the
owner, by hand, with `cargo publish` in dependency order. The order, what is on the
registry and what a version bump must touch are in [publishing](../publishing.md).

## Release notes

Changes are recorded as they land (the engineering log is [progress.md](../progress.md));
what each release holds is in the
[CHANGELOG](https://github.com/ngolacloud/seiva/blob/main/CHANGELOG.md) and under
[releases](../releases/index.md). Work that is not released yet sits under
**Unreleased**, and this site already describes it. An architectural change is also captured in an [ADR](adrs.md).

## Related

- [Publishing status](../publishing.md) · [Release notes](../releases/index.md) · [ADRs](adrs.md)

---

*Part of the [Seiva documentation](../index.md).*
