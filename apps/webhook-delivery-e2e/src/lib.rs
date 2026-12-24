//! The real [`HttpSender`] adapter for the ADR 0033 delivery engine: a thin
//! binding of the one seam the DORM-free `seiva::webhooks::delivery` leaves open,
//! over the ADR 0045 guarded client.
//!
//! The engine hands the adapter an [`HttpRequest`] with the destination URL and
//! the three Standard Webhooks headers already computed (`webhook-id`,
//! `webhook-timestamp`, `webhook-signature`); the adapter only has to put them on
//! the wire. A transport failure (no response at all — a connection refused, a TLS
//! error, a DNS failure) becomes a [`SendError`] so the engine treats it as
//! transient; any HTTP status that *did* come back is returned as an
//! [`HttpResponse`] for the engine to classify.
//!
//! It is a near-copy of `webhook-delivery-service`'s adapter, and deliberately
//! so: importing that one would pull DORM and a Postgres client into an
//! end-to-end test that needs neither. The two must stay in step, and the thing
//! they must agree on — that a `3xx` comes back rather than being followed —
//! each gets from the same `never_follow()` on the same builder.

use async_trait::async_trait;
use reqwest::header::{HeaderName, HeaderValue};
use seiva::egress::client::GuardedClient;
use seiva::webhooks::delivery::{HttpRequest, HttpResponse, HttpSender, SendError};
use seiva::webhooks::{ID_HEADER, SIGNATURE_HEADER, TIMESTAMP_HEADER};

/// A [`HttpSender`] backed by the egress-guarded client of ADR 0045.
///
/// The client is injected rather than built here, so a deployment owns the TLS
/// roots, the policy and the lookup (and a test can point a hostname at its local
/// server). What it cannot own is the guard: the type takes no bare
/// `reqwest::Client`, so there is no way to hand this adapter one that resolves
/// a name twice and dials whatever the second answer was.
#[derive(Clone)]
pub struct ReqwestSender {
    client: GuardedClient,
}

impl ReqwestSender {
    /// Build an adapter over a configured [`GuardedClient`].
    #[must_use]
    pub fn new(client: GuardedClient) -> Self {
        Self { client }
    }
}

/// A header value the engine computed, as a wire value. Fallible rather than a
/// panic: a value that cannot go on the wire fails this delivery, not the process.
fn value(name: &str, raw: &str) -> Result<HeaderValue, SendError> {
    HeaderValue::from_str(raw).map_err(|_| SendError::new(format!("{name} is not a header value")))
}

#[async_trait]
impl HttpSender for ReqwestSender {
    async fn post(&self, request: HttpRequest<'_>) -> Result<HttpResponse, SendError> {
        let response = self
            .client
            .post(request.url)
            // The guard refused the URL the tenant registered; `validate_egress`
            // ran the same check earlier, so this arm is defence in depth.
            .map_err(|refusal| SendError::new(refusal.to_string()))?
            .header(
                HeaderName::from_static(ID_HEADER),
                value(ID_HEADER, request.id)?,
            )
            .header(
                HeaderName::from_static(TIMESTAMP_HEADER),
                value(TIMESTAMP_HEADER, &request.timestamp.to_string())?,
            )
            .header(
                HeaderName::from_static(SIGNATURE_HEADER),
                value(SIGNATURE_HEADER, request.signature)?,
            )
            .header(
                reqwest::header::CONTENT_TYPE,
                value("content-type", request.content_type)?,
            )
            .body(request.body.to_vec())
            .send()
            .await
            // No HTTP response at all: a transport-level failure the engine retries
            // and counts against the endpoint's breaker. The message carries no
            // payload or secret.
            .map_err(|error| SendError::new(error.to_string()))?;

        let status = response.status().as_u16();
        // A body the receiver returned is only for the ledger excerpt; the engine
        // truncates it. A body-read error is not itself a delivery failure — the
        // status already decided the outcome.
        let body_excerpt = response.text().await.unwrap_or_default();
        Ok(HttpResponse::new(status, body_excerpt))
    }
}
