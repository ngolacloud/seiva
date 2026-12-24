//! The HTTP side of the framework request context.
//!
//! [`Ctx`] itself is transport-neutral data and lives in `seiva-core`, so a
//! module's `facade` can name it without depending on this crate or on axum
//! (ADR 0003, amended 2026-12-22). It is re-exported here, so
//! `seiva::http::Ctx` is the same type it always was.
//!
//! What stays here is the part that needs axum: [`RequestCtx`], the extractor that
//! builds a [`Ctx`] from a request — the authenticated principal the `authn` layer
//! left in the extensions (infallible: none in scope → [`Principal::anonymous`])
//! plus the method, path and optional `Idempotency-Key`. `#[seiva::controller]`
//! uses it in every generated handler; a hand-written handler takes
//! `RequestCtx(ctx): RequestCtx`.

use std::convert::Infallible;
use std::ops::Deref;
use std::sync::Arc;

use crate::identity::Principal;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;

pub use seiva_core::wire::Ctx;

use crate::http::idempotency::{IdempotencyKey, IDEMPOTENCY_HEADER};

/// The axum extractor for a [`Ctx`]. A newtype because [`Ctx`] lives in a crate
/// with no transport, and the orphan rule lets only this crate (or axum) give it
/// a `FromRequestParts`.
#[derive(Debug, Clone)]
pub struct RequestCtx(pub Ctx);

impl RequestCtx {
    /// The extracted context.
    #[must_use]
    pub fn into_inner(self) -> Ctx {
        self.0
    }
}

impl Deref for RequestCtx {
    type Target = Ctx;

    fn deref(&self) -> &Ctx {
        &self.0
    }
}

impl From<RequestCtx> for Ctx {
    fn from(extracted: RequestCtx) -> Self {
        extracted.0
    }
}

impl<S: Sync> FromRequestParts<S> for RequestCtx {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let principal = parts
            .extensions
            .get::<Arc<Principal>>()
            .cloned()
            .unwrap_or_else(|| Arc::new(Principal::anonymous()));
        // Best-effort key: a present-but-malformed key is treated as absent (a
        // plain create), never stored — the validation still guards the storage
        // key. A handler that wants a hard `400` on a bad key uses the
        // `OptionalIdempotencyKey` extractor directly instead.
        let idempotency_key = parts
            .headers
            .get(IDEMPOTENCY_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| IdempotencyKey::parse(raw).ok());
        Ok(RequestCtx(Ctx::from_shared(principal).with_request(
            parts.method.as_str().to_owned(),
            parts.uri.path().to_owned(),
            idempotency_key,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    #[tokio::test]
    async fn the_extractor_reads_principal_coordinates_and_key() {
        let mut parts = Request::post("/v1/notes")
            .header(IDEMPOTENCY_HEADER, "k-1")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        parts.extensions.insert(Arc::new(Principal::in_tenant(
            "u1",
            "acme",
            ["notes.create"],
        )));
        let RequestCtx(ctx) = RequestCtx::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        assert_eq!(ctx.tenant(), Some("acme"));
        assert!(ctx.has("notes.create"));
        assert_eq!(ctx.method(), "POST");
        assert_eq!(ctx.path(), "/v1/notes");
        assert_eq!(
            ctx.idempotency_key().map(IdempotencyKey::as_str),
            Some("k-1")
        );
    }

    #[tokio::test]
    async fn no_principal_in_scope_is_anonymous_and_a_bad_key_is_absent() {
        let mut parts = Request::get("/v1/notes")
            .header(IDEMPOTENCY_HEADER, "has space")
            .body(())
            .unwrap()
            .into_parts()
            .0;
        let ctx = RequestCtx::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        assert_eq!(ctx.subject(), "");
        assert_eq!(ctx.scope(), None);
        assert!(ctx.idempotency_key().is_none());
    }
}
