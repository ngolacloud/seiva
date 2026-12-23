//! Facade layer of the `accounts` module: the versioned public contract and the
//! wire DTOs.
//!
//! This is what other modules and the HTTP/gRPC transports see. The
//! `#[seiva_core::facade]` macro keeps the trait as the source of truth and generates
//! the `AccountsFacade` descriptor (ADR 0001). The DTOs crossing this boundary
//! carry **no secrets**: neither the plaintext password nor the stored hash ever
//! appears in a response type.
//!
//! The generated `#[seiva_core::controller]` (wired in `accounts-interface`) uses the
//! facade's OWN DTOs as the wire types, so — mirroring the scaffold-generated
//! module and `examples/notes` — the write DTOs derive `serde` and implement
//! [`seiva_core::wire::Validate`], the response DTO derives [`serde::Serialize`], and
//! the error maps to an RFC 9457 [`Problem`] here. Hence this layer depends on
//! `seiva`, `serde` and `seiva-http`.

#![forbid(unsafe_code)]
#![allow(async_fn_in_trait)]

use seiva_core::wire::Ctx;
use seiva_core::wire::{Problem, Validate, ValidationError};
use seiva_core::{facade, WireSchema};
use serde::{Deserialize, Serialize};

/// Command DTO: the input to [`Accounts::create_user`] and the JSON body of the
/// generated `create_user` route, validated by the controller's `Valid<T>`
/// extractor.
///
/// Carries the plaintext `password` inbound only. It is hashed in the
/// application layer (Argon2id) and never stored or echoed back; nothing
/// returned from this facade exposes it.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct CreateUser {
    /// The desired, unique username.
    pub username: String,
    /// The plaintext password. Hashed by the application layer; never persisted
    /// or returned.
    pub password: String,
}

impl Validate for CreateUser {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.username.trim().is_empty() {
            return Err(ValidationError::new("username must not be empty"));
        }
        if self.password.is_empty() {
            return Err(ValidationError::new("password must not be empty"));
        }
        Ok(())
    }
}

/// Query DTO: the input to [`Accounts::get_user`] and the JSON body of the
/// generated `get_user` route.
///
/// The read takes a DTO (not a bare `String`) so the controller's `Valid<T>`
/// extractor can deserialise and validate it: `seiva_core::wire::Validate` cannot be
/// implemented for `String` (the orphan rule), so a bare-`String` parameter
/// could not be mounted as an HTTP route. See the module docs on the generated
/// routes for the resulting path shape.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct GetUser {
    /// The username to look up.
    pub username: String,
}

impl Validate for GetUser {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.username.trim().is_empty() {
            return Err(ValidationError::new("username must not be empty"));
        }
        Ok(())
    }
}

/// Response DTO: what `create_user`/`get_user` return. Never a domain type, and
/// deliberately **without** any password or hash field — a secret cannot leak
/// through this type because it has nowhere to sit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct UserDto {
    /// The account's stable identifier.
    pub id: u128,
    /// The account's username.
    pub username: String,
}

/// The facade's error type: one variant per way the contract can fail, so the
/// type — not a message — decides the HTTP status. The controller maps it to an
/// RFC 9457 problem through this `Into<Problem>`, so the module owns how its
/// failures surface, and a caller (another module, a test) can `match` on the
/// failure instead of parsing text.
///
/// Kept distinct from the application layer's internal errors: an
/// infrastructure failure becomes [`UserError::Internal`], which carries no
/// detail, so a database or hashing message never reaches the client (OWASP
/// API8); the application logs it server-side.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UserError {
    /// The command broke a domain rule (an empty or over-long username). `422`.
    #[error("{0}")]
    Invalid(String),
    /// No user with that username exists in the caller's tenant. `404`.
    #[error("user not found")]
    NotFound,
    /// The username is already taken in the caller's tenant. `409`.
    #[error("username already taken")]
    UsernameTaken,
    /// The caller is authenticated but carries no tenant, so no tenant `Scope`
    /// can be derived and nothing runs (fail-closed, SG1). `403`.
    #[error("caller has no tenant")]
    NoTenant,
    /// An infrastructure failure (database, hashing). `500`, with a generic
    /// detail: the cause is logged server-side, never sent.
    #[error("an internal error occurred")]
    Internal,
}

impl From<UserError> for Problem {
    fn from(error: UserError) -> Self {
        let detail = error.to_string();
        match error {
            UserError::Invalid(_) => Problem::unprocessable_entity(detail),
            UserError::NotFound => Problem::not_found(detail),
            UserError::UsernameTaken => Problem::conflict(detail),
            UserError::NoTenant => Problem::forbidden(detail),
            UserError::Internal => Problem::internal(detail),
        }
    }
}

/// The `accounts` module's public contract.
///
/// Each method takes the framework request context `&Ctx` (the authenticated
/// caller: tenant + permissions). The `#[seiva_core::controller]` macro **skips it from
/// the wire** (ADR 0006) and injects it from the request, so it never appears in a
/// DTO; the interface derives the tenant [`Scope`](seiva_core::wire::Ctx::scope) from it **server-side**
/// — the tenant is never read from the request body (OWASP API1). The application
/// stays HTTP-free: it receives a `Scope`, not a `Ctx`.
#[facade(version = "v1")]
pub trait Accounts {
    /// Creates a user from a [`CreateUser`] command, under the caller's tenant,
    /// returning the new account's public [`UserDto`]. Rejects a duplicate
    /// username **within that tenant**.
    #[requires("accounts.create")]
    async fn create_user(&self, ctx: &Ctx, cmd: CreateUser) -> Result<UserDto, UserError>;

    /// Looks a user up by username (carried in a [`GetUser`] query) **within the
    /// caller's tenant**, returning its public [`UserDto`].
    #[requires("accounts.read")]
    async fn get_user(&self, ctx: &Ctx, query: GetUser) -> Result<UserDto, UserError>;
}
