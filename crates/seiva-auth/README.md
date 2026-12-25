# seiva-auth

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::auth` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["auth"] }
> ```
>
> To move a whole project from `0.4`, run this at its root:
>
> ```sh
> cargo install seiva-cli --locked
> seiva upgrade --dry-run   # lists the changes and writes nothing
> seiva upgrade
> cargo update
> ```
>
> The [release notes](https://github.com/ngolacloud/seiva/releases/tag/v0.6.0) say what changed.

Credential primitives for the [Delonix Seiva](https://github.com/ngolacloud/seiva)
framework, moved out of DORM's CLI accounts (the brief's Parte DORM-A). It is
**DORM-free** and **data-layer-free**.

- `hash_password` / `verify_password` — Argon2id hashing producing and checking
  a PHC string (`$argon2id$v=19$m=...,t=...,p=...$<salt>$<hash>`), with a fresh
  random salt per hash.
- `prompt_password` — a thin no-echo console prompt.
- `Permission` / `PermissionSet` — a minimal named-permission value type and a
  set with membership checks.

```rust
use seiva_auth::{hash_password, verify_password};

let phc = hash_password("correct horse battery staple")?;
assert!(phc.starts_with("$argon2id$"));
assert!(verify_password("correct horse battery staple", &phc)?);
# Ok::<(), seiva_auth::AuthError>(())
```

Licensed under either of MIT or Apache-2.0 at your option.
