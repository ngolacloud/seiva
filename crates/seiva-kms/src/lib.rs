//! `seiva-kms` — envelope encryption with a key-encryption key held by a
//! guardian (ADR 0049).
//!
//! ```text
//!   secret ──seal(aad)──▶ sv1:<key-id>:…        (KeyRing: data keys in memory)
//!                              ▲
//!          data keys ── wrapped by the KEK ──▶ WrappedRing (stored by RingStore)
//!                              ▲
//!   KeyWrapper: LocalKek (file) · VaultTransit · GcpKms · AzureKms · AwsKms
//! ```
//!
//! - **Envelope.** The key-encryption key (KEK) never leaves its guardian: in
//!   Vault it is the transit key; with [`LocalKek`] it lives only in the
//!   process's memory, read from a mounted file. Data keys are 32 random bytes,
//!   stored only wrapped by the KEK ([`WrappedRing`]).
//! - **Bound to context.** [`KeyRing::seal`] takes [`Aad`] —
//!   `<org>|<purpose>|<record>` — and the blob opens only with the same bytes.
//!   Copied to another row, account or organisation, it does not open.
//! - **Rotation without downtime.** The current data key seals, earlier keys
//!   only open; [`RingKeeper::rotate`] adds a key and asks every [`Reseal`] to
//!   re-seal, [`RingKeeper::retire`] drops the earlier keys once nothing needs
//!   them. A KEK rotated in the guardian is picked up by re-wrapping the ring
//!   ([`KeyWrapper::rewrap`]) at the next [`RingKeeper::load`].
//! - **Fails closed.** A ring that does not parse, a key that is not unwrapped,
//!   a blob that does not authenticate: each is an error, never a fallback.
//!   [`RingKeeper::boot`] retries an unreachable guardian until a deadline, then
//!   fails.
//! - **dxstorage compatible.** [`KeyRing::open_kms1`] opens dxstorage's
//!   `kms1:` blobs and [`WrappedRing::from_dxstorage_json`] reads its stored
//!   ring, so it can move to this crate without re-sealing everything at once.
//!
//! The caller decides where rings live ([`RingStore`], compare-and-swap) and how
//! its secrets are re-sealed ([`Reseal`]). [`MemoryRingStore`] is the in-memory
//! store for tests.
//!
//! Features, one adapter each behind the same [`KeyWrapper`] port:
//!
//! - `local` (default) — [`LocalKek`]: the KEK in a mounted file.
//! - `vault` — `VaultTransit`: Vault/OpenBao transit (token, AppRole or
//!   Kubernetes auth, an extra CA, a start-up deadline).
//! - `gcp` — `GcpKms`: Google Cloud KMS (token file, service-account key or the
//!   metadata server), the data key encrypted with associated data.
//! - `azure` — `AzureKms`: Azure Key Vault or Managed HSM (token file,
//!   workload identity, client secret or managed identity).
//! - `aws` — `AwsKms`: AWS KMS over the official SDK and its credential chain,
//!   the data key bound to an encryption context.
//!
//! Every adapter but `local` is opt-in, so the default build links no HTTP
//! client. The cloud adapters write dxstorage's wrapped forms (`gcp:v<n>:…`,
//! `azure:<alg>:<version>:…`, `aws:…`), so its rings open as they are.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(feature = "aws")]
mod aws;
#[cfg(feature = "azure")]
mod azure;
mod error;
mod format;
#[cfg(feature = "gcp")]
mod gcp;
#[cfg(any(feature = "vault", feature = "gcp", feature = "azure"))]
mod http;
mod keeper;
mod key;
#[cfg(feature = "local")]
mod local;
mod ring;
mod store;
#[cfg(feature = "vault")]
mod vault;
mod wrapper;

#[cfg(feature = "aws")]
pub use aws::{AwsKms, AwsKmsConfig, AWS_DEFAULT_CONTEXT};
#[cfg(feature = "azure")]
pub use azure::{AzureAuth, AzureConfig, AzureKms, AZURE_ALGORITHMS, AZURE_AUTHORITY, AZURE_IMDS};
pub use error::KmsError;
pub use format::{valid_key_id, Aad, SealedFormat, KMS1_PREFIX, SV1_PREFIX};
#[cfg(feature = "gcp")]
pub use gcp::{GcpAuth, GcpConfig, GcpKms, GCE_METADATA_HOST, GCP_DATA_KEY_AAD, GCP_KMS_ENDPOINT};
pub use keeper::{retry_until, Retirement, RingKeeper, Rotation};
pub use key::DataKey;
#[cfg(feature = "local")]
pub use local::LocalKek;
pub use ring::{KeyRing, WrappedKey, WrappedRing, RING_FORMAT};
pub use store::{MemoryRingStore, Reseal, RingStore, StoredRing};
#[cfg(feature = "vault")]
pub use vault::{wrap_version, VaultAuth, VaultConfig, VaultTransit, K8S_TOKEN_FILE};
pub use wrapper::{GeneratedKey, KeyWrapper};

/// The AWS SDK crates `AwsKms` is built on (feature `aws`), at the versions it
/// uses: to build an `aws_sdk_kms::Client` for [`AwsKms::from_client`].
#[cfg(feature = "aws")]
pub use {aws_config, aws_sdk_kms};

/// The plaintext an open returns: wiped from memory when dropped.
pub use zeroize::Zeroizing;
