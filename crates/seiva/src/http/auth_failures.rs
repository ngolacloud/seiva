//! The limit on refused credentials (OWASP API2, API4).
//!
//! The rate limiter runs inside [`authn`](fn@crate::http::authn), because it keys on the
//! tenant that `authn` finds. So a request whose credential is refused never reaches it,
//! and guessing a token would cost its sender nothing. [`AuthFailures`] closes that: it
//! counts the refusals per client address, and once an address has spent its budget its
//! credentials are refused with a `429`, **without being verified**, until the window
//! rolls over.
//!
//! Only refusals are counted, in a budget of their own. Accepted credentials do not
//! spend it, and a request with no credential is never refused here: there is nothing
//! to guess.
//!
//! Clients that share an address (a NAT, or a proxy whose `X-Forwarded-For` is not
//! trusted) share the budget too, so one of them can lock the others out for a window.
//! Behind a proxy, turn [`AuthFailures::trusting_forwarded_for`] on. A router served
//! without [`ConnectInfo`](axum::extract::ConnectInfo) has one budget for everybody;
//! `seiva::server` installs it. The count is per
//! process, also with the distributed limiter, and requests already being verified when
//! the budget runs out still get their answer.
//!
//! Each refusal is a `WARN` on the target `seiva::auth`, with the address, the path and
//! the request id, and never the credential (OWASP A09).

use std::net::IpAddr;
use std::time::Duration;

use axum::extract::Request;

use crate::http::rate_limit::{client_ip, RateLimit, RateLimiter};
use crate::http::request_id::RequestIdExt;

/// Counts the refused credentials of each client address. See the [module](self).
#[derive(Clone)]
pub struct AuthFailures {
    limiter: RateLimiter,
}

impl Default for AuthFailures {
    fn default() -> Self {
        Self::new(RateLimit::default())
    }
}

impl AuthFailures {
    /// At most `limit.max_requests` refusals per `limit.window` from one address.
    #[must_use]
    pub fn new(limit: RateLimit) -> Self {
        Self {
            limiter: RateLimiter::new(limit),
        }
    }

    /// Counts the rightmost `X-Forwarded-For` entry instead of the peer. Same rule as
    /// [`RateLimiter::trusting_forwarded_for`]: only behind one trusted proxy.
    #[must_use]
    pub fn trusting_forwarded_for(mut self, trust: bool) -> Self {
        self.limiter = self.limiter.trusting_forwarded_for(trust);
        self
    }

    /// How long this client has to wait, when it has no refusals left.
    pub(crate) fn exhausted(&self, client: IpAddr) -> Option<Duration> {
        self.limiter.exhausted(&client.into())
    }

    /// The address this request is counted under.
    pub(crate) fn client(&self, request: &Request) -> IpAddr {
        client_ip(request, self.limiter.trusts_forwarded_for())
    }

    /// Counts and logs one refusal.
    pub(crate) fn refused(&self, client: IpAddr, scheme: &str, path: &str, request_id: &str) {
        log_refused(client, scheme, path, request_id);
        // `check` counts it. The refusal that spends the last of the budget says so once.
        let counted = self.limiter.check(client.into()).is_ok();
        if counted && self.exhausted(client).is_some() {
            tracing::warn!(
                target: "seiva::auth", %client,
                "too many refused credentials; refusing this client's credentials unverified",
            );
        }
    }
}

/// The log line of a refused credential. The credential itself is never in it.
pub(crate) fn log_refused(client: IpAddr, scheme: &str, path: &str, request_id: &str) {
    tracing::warn!(target: "seiva::auth", %client, scheme, path, request_id, "credential refused");
}

/// Whether the request carries a credential that a server could refuse.
#[cfg(any(feature = "mcp-server", feature = "ai-gateway-server"))]
fn presents_credential(request: &Request) -> bool {
    let headers = request.headers();
    headers.contains_key("authorization") || headers.contains_key("x-api-key")
}

/// For a router that authenticates in its handlers (the MCP server, the AI gateway):
/// refuses an exhausted client with what `too_many` renders, and counts a `401`
/// answered to a request that carried a credential.
#[cfg(any(feature = "mcp-server", feature = "ai-gateway-server"))]
pub(crate) async fn guard_handlers(
    failures: &AuthFailures,
    request: Request,
    next: axum::middleware::Next,
    too_many: impl FnOnce(&Request, Duration) -> axum::response::Response,
) -> axum::response::Response {
    if !presents_credential(&request) {
        return next.run(request).await;
    }
    let client = failures.client(&request);
    if let Some(wait) = failures.exhausted(client) {
        return too_many(&request, wait);
    }
    let path = request.uri().path().to_owned();
    let request_id = request_id_of(&request);
    let response = next.run(request).await;
    if response.status() == axum::http::StatusCode::UNAUTHORIZED {
        failures.refused(client, "Bearer", &path, &request_id);
    }
    response
}

/// The request id for the log, empty when no layer set one.
pub(crate) fn request_id_of(request: &Request) -> String {
    request.extensions().request_id().unwrap_or_default()
}
