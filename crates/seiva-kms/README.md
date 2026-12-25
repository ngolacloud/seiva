# seiva-kms

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::kms` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["kms"] }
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

Envelope encryption for [Delonix Seiva](https://github.com/ngolacloud/seiva)
(ADR 0049): data keys wrapped by a key-encryption key that never leaves its
guardian, a key ring that seals secrets bound to their context, and rotation
with re-sealing.

```rust,ignore
use std::sync::Arc;
use std::time::Duration;
use seiva_kms::{Aad, LocalKek, RingKeeper};

let kek = Arc::new(LocalKek::from_file("/run/secrets/kek")?);
let keeper = RingKeeper::new(kek, Arc::new(my_postgres_ring_store));
let ring = keeper.boot("org-42", Duration::from_secs(60)).await?; // fails closed

let aad = Aad::new("org-42", "identity.totp", "user-7")?;
let sealed = ring.seal(&aad, b"JBSWY3DPEHPK3PXP")?;      // "sv1:local-…:…"
let plain = ring.open(&aad, &sealed)?;                    // wiped on drop
```

- **`KeyWrapper`** — the guardian port. `LocalKek` (feature `local`, default):
  one base64 32-byte key per line, the first wraps, the rest only unwrap.
  `VaultTransit` (feature `vault`): Vault/OpenBao transit with token, token file,
  AppRole or Kubernetes auth, an extra CA and `wait_ready(timeout)`.
  `GcpKms` (feature `gcp`): Google Cloud KMS with a token file, a
  service-account key or the metadata server. `AzureKms` (feature `azure`):
  Azure Key Vault / Managed HSM with a token file, workload identity, a client
  secret or a managed identity. `AwsKms` (feature `aws`): AWS KMS over the
  official SDK and its credential chain (the SDK sets its own MSRV). Every
  adapter but `local` is opt-in; the cloud ones write dxstorage's wrapped forms.
- **`KeyRing`** — pure: `seal(aad, plain)` → `sv1:<id>:<base64>`
  (XChaCha20-Poly1305 with associated data), `open(aad, sealed)`, and
  `open_kms1` for dxstorage's `kms1:` blobs (read only).
- **`RingStore` / `Reseal`** — you keep the wrapped ring (compare-and-swap) and
  re-seal your secrets; `MemoryRingStore` for tests.
- **`RingKeeper`** — `load` / `boot` (create, unwrap, re-wrap after a KEK
  rotation), `rotate`, `rotate_if_older`, `retire`.

The live Vault tests run with `SEIVA_KMS_TEST_VAULT_ADDR` and
`SEIVA_KMS_TEST_VAULT_TOKEN` set (see `tests/vault_live.rs`). The cloud adapters
are tested against in-process fakes of their APIs (`tests/cloud_*.rs`;
`cargo test -p seiva-kms --all-features`, `openssl` on the path for the GCP
service-account key).

License: MIT OR Apache-2.0.
