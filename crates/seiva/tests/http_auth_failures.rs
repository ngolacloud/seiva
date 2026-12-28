//! A refused credential costs its sender: it is counted per client address and it
//! ends in a `429` (OWASP API2, API4). Its line in the log is `http_auth_failures_log.rs`.

#![cfg(feature = "http")]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use seiva::http::{
    router_with_modules, router_with_modules_distributed, ApiKeyAuthenticator, AuthConfig,
    DistributedRateLimit, Health, HttpSecurity, Principal, RateLimit, RateLimitDecision,
    RateLimitStore, TokenAuthenticator,
};
use seiva_core::testing::InMemoryRateLimitStore;
use tower::ServiceExt;

const GOOD: &str = "the-right-token";
const LIMIT: RateLimit = RateLimit {
    max_requests: 3,
    window: Duration::from_secs(60),
};

fn auth() -> AuthConfig {
    let ana = || Principal::in_tenant("ana", "acme", ["x"]);
    AuthConfig::bearer(Arc::new(TokenAuthenticator::new().with_token(GOOD, ana())))
        .with_api_key(Arc::new(ApiKeyAuthenticator::new().with_key(GOOD, ana())))
}

fn module() -> Router {
    Router::new().route("/x", get(|| async { "ok" }))
}

fn app(rate_limit: Option<RateLimit>, trust_forwarded_for: bool) -> Router {
    let security = HttpSecurity {
        rate_limit,
        trust_forwarded_for,
        ..HttpSecurity::default()
    };
    router_with_modules(Health::starting(), &security, auth(), module())
}

/// One request from `peer`, with the given headers.
async fn send(app: &Router, peer: &str, headers: &[(&str, &str)]) -> axum::response::Response {
    let peer: SocketAddr = format!("{peer}:1000").parse().unwrap();
    let mut request = Request::builder().uri("/x").extension(ConnectInfo(peer));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::empty()).unwrap();
    app.clone().oneshot(request).await.unwrap()
}

async fn statuses(app: &Router, peer: &str, headers: &[(&str, &str)], n: usize) -> Vec<u16> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(send(app, peer, headers).await.status().as_u16());
    }
    out
}

const WRONG_BEARER: &[(&str, &str)] = &[("authorization", "Bearer guess")];
const WRONG_KEY: &[(&str, &str)] = &[("x-api-key", "guess")];
const RIGHT: &[(&str, &str)] = &[("authorization", "Bearer the-right-token")];

#[tokio::test]
async fn guessing_a_credential_runs_out_of_attempts() {
    for wrong in [WRONG_BEARER, WRONG_KEY] {
        let app = app(Some(LIMIT), false);
        assert_eq!(
            statuses(&app, "198.51.100.1", wrong, 5).await,
            [401, 401, 401, 429, 429]
        );
        let refused = send(&app, "198.51.100.1", wrong).await;
        assert!(refused.headers().contains_key("retry-after"));

        // The right guess is not verified either: otherwise the limit would only
        // rename the answer, and guessing would go on.
        let right = send(&app, "198.51.100.1", RIGHT).await;
        assert_eq!(right.status(), StatusCode::TOO_MANY_REQUESTS);
    }
}

#[tokio::test]
async fn only_the_address_that_guessed_and_only_with_a_credential_is_refused() {
    let app = app(Some(LIMIT), false);
    statuses(&app, "198.51.100.1", WRONG_BEARER, 4).await;
    // Another address signs in.
    assert_eq!(statuses(&app, "198.51.100.2", RIGHT, 1).await, [200]);
    // With no credential there is nothing to guess: public routes keep serving.
    assert_eq!(statuses(&app, "198.51.100.1", &[], 1).await, [200]);
}

#[tokio::test]
async fn an_accepted_credential_is_never_counted_as_a_failure() {
    let generous = RateLimit {
        max_requests: 100,
        ..LIMIT
    };
    let app = app(Some(generous), false);
    assert!(statuses(&app, "198.51.100.1", RIGHT, 100)
        .await
        .iter()
        .all(|status| *status == 200));
    assert_eq!(
        statuses(&app, "198.51.100.1", WRONG_BEARER, 1).await,
        [401],
        "a hundred good requests spent none of the failure budget"
    );
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_client_is_counted_and_not_the_proxy() {
    let app = app(Some(LIMIT), true);
    let from =
        |ip: &'static str, token: &'static str| [("x-forwarded-for", ip), ("authorization", token)];
    let guess = from("203.0.113.7", "Bearer guess");
    assert_eq!(
        statuses(&app, "10.0.0.1", &guess, 4).await,
        [401, 401, 401, 429]
    );
    let other = from("203.0.113.8", "Bearer the-right-token");
    assert_eq!(statuses(&app, "10.0.0.1", &other, 1).await, [200]);
}

#[tokio::test]
async fn turning_the_rate_limit_off_turns_this_off_too() {
    let app = app(None, false);
    assert_eq!(
        statuses(&app, "198.51.100.1", WRONG_BEARER, 5).await,
        [401; 5]
    );
}

struct AlwaysPermits;

#[async_trait::async_trait]
impl RateLimitStore for AlwaysPermits {
    async fn check(
        &self,
        _: &str,
        _: u32,
        _: Duration,
    ) -> seiva_core::ports::PortResult<RateLimitDecision> {
        Ok(RateLimitDecision::Permitted)
    }
}

#[tokio::test]
async fn the_distributed_limiter_does_not_leave_guessing_unlimited() {
    let app = router_with_modules_distributed(
        Health::starting(),
        &HttpSecurity::default(),
        auth(),
        module(),
        DistributedRateLimit::new(Arc::new(AlwaysPermits), LIMIT),
    );
    assert_eq!(
        statuses(&app, "198.51.100.1", WRONG_BEARER, 4).await,
        [401, 401, 401, 429]
    );
}

fn distributed(store: Arc<dyn RateLimitStore>) -> Router {
    router_with_modules_distributed(
        Health::starting(),
        &HttpSecurity::default(),
        auth(),
        module(),
        DistributedRateLimit::new(store, LIMIT),
    )
}

#[tokio::test]
async fn replicas_share_one_budget_of_refused_credentials() {
    let store = Arc::new(InMemoryRateLimitStore::new());
    let (a, b) = (distributed(store.clone()), distributed(store));
    assert_eq!(
        statuses(&a, "198.51.100.1", WRONG_BEARER, 2).await,
        [401, 401]
    );
    assert_eq!(
        statuses(&b, "198.51.100.1", WRONG_BEARER, 2).await,
        [401, 429]
    );
    // Neither replica verifies the right guess, and another address signs in on both.
    for replica in [&a, &b] {
        let right = send(replica, "198.51.100.1", RIGHT).await;
        assert_eq!(right.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(right.headers().contains_key("retry-after"));
        assert_eq!(statuses(replica, "198.51.100.2", RIGHT, 1).await, [200]);
    }
}

struct Down;

#[async_trait::async_trait]
impl RateLimitStore for Down {
    async fn check(
        &self,
        _: &str,
        _: u32,
        _: Duration,
    ) -> seiva_core::ports::PortResult<RateLimitDecision> {
        Err("down".into())
    }
    async fn peek(
        &self,
        _: &str,
        _: u32,
        _: Duration,
    ) -> seiva_core::ports::PortResult<Option<RateLimitDecision>> {
        Err("down".into())
    }
}

#[tokio::test]
async fn while_the_store_is_down_each_process_still_counts() {
    let app = distributed(Arc::new(Down));
    assert_eq!(
        statuses(&app, "198.51.100.1", WRONG_BEARER, 4).await,
        [401, 401, 401, 429]
    );
}
