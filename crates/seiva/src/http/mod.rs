//! Delonix Seiva — the HTTP transport.
//!
//! This crate provides the transport-level pieces a module's generated
//! controller builds on. It is **demo-free**: it links no example
//! module and no data layer, so it is a publishable building block. A module's
//! `#[seiva::controller]` router and the composition root (`seiva::server` or a
//! project's `apps/<name>-api`) merge the module routes into [`router`].
//!
//! - [`problem`] — RFC 9457 `application/problem+json` errors ([`Problem`]).
//! - [`valid`] — a typed, validated JSON body extractor ([`Valid`], [`Validate`]).
//! - [`guard`] — a descriptor-driven permission guard ([`permission_guard`],
//!   [`Principal`], [`RequiredPermission`]) plus tenant-ownership checks.
//! - [`bus`] — the context-bound pipeline behaviors ([`Authorize`],
//!   [`Idempotent`]) that complete the ADR 0020 chain over the `seiva_core::cqrs`
//!   [`Validate`](seiva_core::cqrs::Validate)/[`Transactional`](seiva_core::cqrs::Transactional).
//! - [`security`] — secure-by-default response headers and configurable CORS.
//! - [`mod@rate_limit`] — a per-client request rate limiter.
//! - [`health`] — `/health/live` and `/health/ready` over a
//!   `Starting -> Ready -> Draining` lifecycle ([`Health`]).
//! - [`docs`] — an interactive `/docs` API reference over `/openapi.json`.
//! - [`mod@request_id`] — per-request correlation ([`RequestId`]).
//!
//! [`router`] assembles the framework surface — health, `/openapi.json`
//! (generated from every facade linked into the binary) and `/docs` — wrapped in
//! the security headers, optional CORS, the body-size limit, the rate limiter and
//! the request-id middleware. It mounts no module route itself; the composition
//! root merges those in.

#[doc(hidden)]
pub mod args;
pub mod audit;
pub mod auth_failures;
pub mod authn;
pub mod backpressure;
pub mod bus;
pub mod ctx;
pub mod docs;
pub mod error_format;
pub mod guard;
pub mod health;
pub mod idempotency;
pub mod metrics;
#[cfg(feature = "mtls")]
pub mod mtls;
pub mod problem;
pub mod rate_limit;
pub mod request_id;
pub mod scoped;
pub mod security;
#[cfg(feature = "tracing-otlp")]
pub mod trace;
pub mod valid;

use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, MethodFilter};
use axum::{Extension, Router};
use sha2::{Digest, Sha256};

pub use audit::audit;
pub use auth_failures::AuthFailures;
pub use authn::{authn, AuthConfig, Authn};
pub use backpressure::{with_route_controls, RouteControls, RouteLimit};
pub use bus::{Authorize, Idempotent, DEFAULT_IDEMPOTENCY_TTL};
pub use ctx::{Ctx, RequestCtx};
pub use docs::{docs_handler, redoc_handler, scalar_handler, DOCS_HTML};
pub use error_format::ErrorFormat;
pub use guard::{permission_guard, require_permission, PrincipalExt, RequiredPermission, Scoped};
pub use health::{
    health_router, health_router_with_dependency, Health, HealthState, ReadinessCheck,
};
pub use idempotency::{
    fingerprint, in_progress_problem, mismatch_problem, scoped_key, IdempotencyKey,
    OptionalIdempotencyKey, IDEMPOTENCY_HEADER, MAX_KEY_LEN,
};
pub use metrics::{
    track_metrics, MetricsLayer, REQUESTS_IN_FLIGHT, REQUESTS_REJECTED_TOTAL, REQUESTS_TOTAL,
    REQUEST_DURATION_SECONDS,
};
pub use problem::{Problem, ProblemResponse, PROBLEM_JSON};
pub use rate_limit::{
    rate_limit, rate_limit_with_store, DistributedRateLimit, RateLimit, RateLimiter,
};
pub use request_id::{request_id, RequestId, RequestIdLayer, REQUEST_ID_HEADER};
#[doc(hidden)]
pub use scoped::{route_guard, RouteGuard};
pub use scoped::{Parents, ScopedAccess, ScopedAuthorizer};
pub use security::{cors_layer, security_headers, HttpSecurity, SecurityHeadersLayer};
pub use seiva_core::ports::{AuditEntry, AuditSink};
pub use seiva_core::ports::{RateLimitDecision, RateLimitStore};
pub use valid::{Valid, Validate, ValidationError};
// The identity model is owned by `seiva::identity` (transport-free, shared with
// MCP); re-exported here so a `seiva::http::Principal` import keeps working.
#[cfg(feature = "jwt")]
pub use crate::identity::JwtAuthenticator;
pub use crate::identity::{
    ApiKeyAuthenticator, AuthError, Authenticator, Principal, TokenAuthenticator,
};

/// The axum filter of a contract verb. For the code `#[seiva::controller]` generates.
#[doc(hidden)]
#[must_use]
pub fn method_filter(verb: seiva_core::contract::Verb) -> MethodFilter {
    use seiva_core::contract::Verb;
    match verb {
        Verb::Get => MethodFilter::GET,
        Verb::Post => MethodFilter::POST,
        Verb::Put => MethodFilter::PUT,
        Verb::Patch => MethodFilter::PATCH,
        Verb::Delete => MethodFilter::DELETE,
    }
}

/// The default maximum request body size (1 MiB). Oversized bodies are rejected
/// before a handler runs. Mounted as [`DefaultBodyLimit`] in [`router`].
pub const DEFAULT_BODY_LIMIT_BYTES: usize = 1024 * 1024;

/// The default per-request timeout (30 s). A request whose handler (or whose slow
/// client streaming the body) outlives this is cut off with `408 Request Timeout`,
/// so a slowloris client cannot pin a worker indefinitely (OWASP API4). Mounted as
/// a [`tower_http::timeout::TimeoutLayer`] in the framework layers.
pub const DEFAULT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Builds the service's OpenAPI 3.1 document from **every facade linked into the
/// binary**, discovered through [`seiva::contract::registered_facades`]
/// (each `#[seiva::facade]` registers itself in a link-time inventory). Nothing
/// here is hand-written and no central list is kept: a module mounted into the
/// runtime contributes its operations automatically (OWASP API9). This crate
/// links no facade of its own, so a plain `seiva::http` binary documents nothing;
/// the full runtime (see `seiva::server`) documents every mounted module.
pub fn openapi_document() -> serde_json::Value {
    let facades = crate::contract::registered_facades();
    crate::openapi::openapi_document(
        crate::openapi::ApiInfo {
            title: "Delonix Seiva service".to_string(),
            version: crate::VERSION.to_string(),
        },
        &facades,
    )
}

/// `GET /openapi.json` — serves the generated [`openapi_document`].
///
/// The document is derived entirely from the link-time facade inventory, so it is
/// immutable for the life of the process. It is therefore generated and serialized
/// **once** (behind a [`OnceLock`](std::sync::OnceLock)) and every request serves
/// the cached bytes — an `O(1)` [`Bytes`] clone, with no regeneration and no
/// re-serialization. The response carries a strong `ETag` (SHA-256 of the body)
/// and `Cache-Control`, and a conditional request whose `If-None-Match` matches is
/// answered `304 Not Modified`. This keeps an unauthenticated route from being a
/// cheap regenerate-per-request DoS vector (OWASP API4).
async fn openapi_handler(format: Option<Extension<ErrorFormat>>, headers: HeaderMap) -> Response {
    let cached = match &format {
        Some(Extension(format)) => format.document(),
        None => cached_openapi(),
    };
    if let Some(inm) = headers.get(header::IF_NONE_MATCH) {
        if inm.as_bytes() == cached.etag.as_bytes() {
            return StatusCode::NOT_MODIFIED.into_response();
        }
    }
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::ETAG, cached.etag.as_str()),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        cached.body.clone(),
    )
        .into_response()
}

/// The generated OpenAPI document, serialized once per process.
pub(crate) struct CachedOpenApi {
    /// The serialized `application/json` body. Cloning it per request is an `O(1)`
    /// reference-count bump, not a copy of the bytes.
    body: Bytes,
    /// A strong validator: the quoted SHA-256 hex of `body` (RFC 9110 §8.8.3).
    /// Deterministic across replicas running the same binary.
    etag: String,
}

/// Builds (once) and returns the cached `/openapi.json` payload. The document is
/// immutable after link time, so the initializer runs exactly once per process.
fn cached_openapi() -> &'static CachedOpenApi {
    static CACHE: std::sync::OnceLock<CachedOpenApi> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| CachedOpenApi::new(&openapi_document()))
}

impl CachedOpenApi {
    fn new(document: &serde_json::Value) -> Self {
        let body =
            serde_json::to_vec(document).expect("the generated OpenAPI document always serializes");
        let etag = format!("\"{}\"", idempotency::hex(Sha256::digest(&body).as_slice()));
        Self {
            body: Bytes::from(body),
            etag,
        }
    }
}

/// The routes that clash among **every facade linked into the binary**: two methods on
/// one verb and path, or two names for one position of a path, which make the router
/// panic at startup. Empty when they can all be mounted. A composition root calls this at boot to fail fast
/// with a clear message instead of a bare axum panic (see
/// [`seiva::contract::route_collisions`]).
#[must_use]
pub fn route_collisions() -> Vec<String> {
    crate::contract::route_collisions(&crate::contract::registered_facades())
}

/// The same collisions as [`route_collisions`], rendered as one actionable
/// message that **names the methods that clash**, or `None` when the linked
/// facades can all be mounted.
///
/// The composition root calls this **before** it merges the module routers:
/// `Router::merge` panics as the modules are mounted, so a check that runs
/// later — inside a serve function, which only sees the already-built router —
/// is never reached (see [`seiva::contract::route_collision_report`]).
#[must_use]
pub fn route_collision_report() -> Option<String> {
    crate::contract::route_collision_report(&crate::contract::registered_facades())
}

/// Builds the framework router with the **default** security posture
/// ([`HttpSecurity::default`]: secure response headers on, same-origin only — no
/// CORS). Equivalent to [`router_with_security`] with the default configuration;
/// the zero-config entrypoint.
pub fn router(health: Health) -> Router {
    router_with_security(health, &HttpSecurity::default())
}

/// Builds the framework router — the health endpoints, `/openapi.json` and
/// `/docs`. Request flows through the layers outermost-first:
/// [`request_id()`] → [`security_headers`] → the rate limiter → the optional CORS
/// layer → the body-size limit → the route.
///
/// `security_headers` and `request_id` are the **outermost** layers on purpose:
/// every response carries them even when an outer layer short-circuits before the
/// route runs — a rate-limiter `429` or a CORS preflight included. (With the
/// headers mounted inside the rate limiter, a `429` went out naked — no CSP, no
/// `nosniff`, no HSTS — measured end-to-end.)
///
/// It mounts no module route; the composition root merges each module's generated
/// controller router into the result. `security` controls the transport-level
/// API8 defences: the response headers are always applied, and CORS is mounted
/// only when [`HttpSecurity::cors_allowed_origins`] is non-empty (otherwise the
/// browser enforces same-origin).
pub fn router_with_security(health: Health, security: &HttpSecurity) -> Router {
    router_with_auth(health, security, AuthConfig::none())
}

/// Builds the framework router under `security` and an optional authentication
/// layer, described by `auth` (an [`AuthConfig`], or any `Option<Arc<dyn
/// Authenticator>>` which converts into a bearer-only one). When it carries any
/// authenticator, every request is authenticated (ADR 0006) ahead of any route's
/// [`permission_guard`] — a missing credential becomes [`Principal::anonymous`]
/// (public routes still serve, guarded routes `401`), a present-but-invalid one
/// is a `401`. [`AuthConfig::none`] mounts no authn layer (no caller is ever
/// authenticated, so guarded routes answer `401`): the composition root supplies
/// an [`Authenticator`] to actually admit callers. Pass
/// [`AuthConfig::with_api_key`] to also admit opaque `X-API-Key` callers.
///
/// Layer order, outermost-first: [`request_id()`] → [`security_headers`] →
/// [`authn()`] → the rate limiter → CORS → the body-size limit → the route.
/// `authn` sits inside the header layers (so a `401` still carries them) but
/// outside the routes (so it runs before each route's guard).
pub fn router_with_auth(
    health: Health,
    security: &HttpSecurity,
    auth: impl Into<AuthConfig>,
) -> Router {
    apply_framework_layers(
        framework_routes(health, security.expose_docs),
        security,
        auth.into(),
        None,
    )
}

/// Builds the full application router: the framework routes **plus the caller's
/// `modules`**, wrapped in the framework layers — the composition a real
/// `apps/<name>-api` needs.
///
/// Why this exists: axum's [`Router::layer`](axum::Router::layer) wraps only the
/// routes already present, so `router_with_auth(..).merge(modules)` would leave
/// the module routes **outside** every middleware — no authn, no security
/// headers, no rate limit. Merging the modules *before* layering (what this does)
/// is the only order that applies the framework's guarantees to module routes.
/// Mount each module's generated controller router into `modules` and pass it here.
///
/// `auth` is an [`AuthConfig`] (or any `Option<Arc<dyn Authenticator>>`, which
/// converts into a bearer-only one): pass [`AuthConfig::with_api_key`] to also
/// admit opaque `X-API-Key` callers against the module routes.
pub fn router_with_modules(
    health: Health,
    security: &HttpSecurity,
    auth: impl Into<AuthConfig>,
    modules: Router,
) -> Router {
    apply_framework_layers(
        framework_routes(health, security.expose_docs).merge(modules),
        security,
        auth.into(),
        None,
    )
}

/// Like [`router_with_modules`], but enforces the per-client rate limit with a
/// **distributed** store ([`DistributedRateLimit`], ADR 0015) instead of the
/// per-process limiter — the form that holds ONE budget across replicas behind a
/// load balancer. The distributed limiter takes the in-process one's exact layer
/// position (inside the security headers, so a `429` still carries them), so a
/// `429` keeps its correlation id and headers; `security.rate_limit` is ignored
/// when a distributed limiter is supplied. Set `security.trust_forwarded_for`
/// (and pass it through on the limiter) only behind a single trusted proxy.
pub fn router_with_modules_distributed(
    health: Health,
    security: &HttpSecurity,
    auth: impl Into<AuthConfig>,
    modules: Router,
    distributed: DistributedRateLimit,
) -> Router {
    apply_framework_layers(
        framework_routes(health, security.expose_docs).merge(modules),
        security,
        auth.into(),
        Some(distributed),
    )
}

/// The framework's own routes, unlayered: health, `/openapi.json`, and the three
/// interactive reference pages (`/docs` = Swagger UI, `/redoc` = ReDoc,
/// `/scalar` = Scalar) — the FastAPI `/docs` + `/redoc` parity, with no annotations
/// from the developer (see [`docs`]).
///
/// There is deliberately **no** `/admin` here: the admin console is an optional
/// extension (`seiva::console_admin`, ADR 0008), not part of the base. A backend
/// built without that crate answers `404` for `/admin`; a composition root that
/// wants it calls `seiva::console_admin::mount(router)` before serving.
fn framework_routes(health: Health, expose_docs: bool) -> Router {
    let mut router = Router::new().merge(health_router(health));
    // The contract is for the developers of the API. Read from the environment,
    // `expose_docs` is off in production (OWASP API9) and these answer `404`.
    if expose_docs {
        router = router
            .route("/openapi.json", get(openapi_handler))
            .route("/docs", get(docs::docs_handler))
            .route("/redoc", get(docs::redoc_handler))
            .route("/scalar", get(docs::scalar_handler));
    }
    router
}

/// Wraps `app` in the transport middleware ([`apply_transport_layers`]) and, with
/// the `trace-context` feature, in the W3C trace-context span outermost of all, so
/// a short-circuited response (a `429`, a `401`) is traced too (ADR 0027). Without
/// the feature no span is opened and nothing is added per request.
fn apply_framework_layers(
    app: Router,
    security: &HttpSecurity,
    auth: AuthConfig,
    distributed: Option<DistributedRateLimit>,
) -> Router {
    traced(apply_transport_layers(app, security, auth, distributed))
}

/// The trace-context span around the whole stack (feature `trace-context`).
#[cfg(feature = "tracing-otlp")]
fn traced(app: Router) -> Router {
    app.layer(axum::middleware::from_fn(trace::trace_context))
}

/// Without the `trace-context` feature the stack is returned as it is.
#[cfg(not(feature = "tracing-otlp"))]
fn traced(app: Router) -> Router {
    app
}

/// Wraps `app` (framework routes, and any merged module routes) in the transport
/// middleware. Layer order, outermost-first: [`request_id()`] →
/// [`security_headers`] → [`authn()`] → the rate limiter → CORS → the body-size
/// limit → the route. `authn` sits inside the header layers (so a `401` still
/// carries them) but outside the routes (so it runs before each route's guard).
fn apply_transport_layers(
    app: Router,
    security: &HttpSecurity,
    auth: AuthConfig,
    distributed: Option<DistributedRateLimit>,
) -> Router {
    // Every `Router::layer` call re-boxes each route (`Route::new`), and every
    // request then clones that box and boxes its future — a cost per CALL, whatever
    // the layer. So the always-on layers are composed into tuples (outermost
    // first) and mounted with as few calls as the optional layers allow: one call
    // when none is configured, two otherwise.
    //
    // Inner, always on: the timeout bounds the lifetime of every request so a slow
    // or stuck handler (or a slowloris client) cannot hold a worker forever (a
    // breach returns `408 Request Timeout`); the body limit sits inside it.
    let inner = (
        tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            security.request_timeout,
        ),
        DefaultBodyLimit::max(DEFAULT_BODY_LIMIT_BYTES),
    );
    // Outer, always on, outermost first. Metrics wraps everything, so its latency
    // histogram and in-flight gauge measure the WHOLE handling (rate limit, auth,
    // route); it reads the matched route TEMPLATE for a low-cardinality label, is
    // a no-op until a recorder is installed at the root (ADR 0027), and exempts
    // health probes. The request id and the security headers come next, so a
    // short-circuited response (a 429, a 401, a CORS preflight) still gets a
    // correlation id and leaves through the security headers. These are
    // hand-written tower layers, the same behaviour as the `track_metrics`,
    // `request_id` and `security_headers` functions without `from_fn`'s boxing.
    let outer = (MetricsLayer, RequestIdLayer, SecurityHeadersLayer);

    let cors = cors_layer(security);
    let authn_state = auth.into_authn();
    if cors.is_none()
        && distributed.is_none()
        && security.rate_limit.is_none()
        && authn_state.is_none()
    {
        let (metrics, request_id, headers) = outer;
        let (timeout, body_limit) = inner;
        return app.layer((metrics, request_id, headers, timeout, body_limit));
    }

    // `authn` runs outside the rate limiter, so it carries the limit on refused
    // credentials itself.
    let failures = match &distributed {
        Some(dist) => Some(dist.auth_failures()),
        None => security.rate_limit.map(|limit| {
            AuthFailures::new(limit).trusting_forwarded_for(security.trust_forwarded_for)
        }),
    };

    let mut app = app.layer(inner);

    if let Some(cors) = cors {
        app = app.layer(cors);
    }

    // The distributed limiter, when supplied, takes the in-process one's place at
    // this exact layer position; otherwise the per-process limiter runs if the
    // security config enables it.
    if let Some(dist) = distributed {
        app = app.layer(from_fn_with_state(dist, rate_limit_with_store));
    } else if let Some(limit) = security.rate_limit {
        let limiter = RateLimiter::new(limit).trusting_forwarded_for(security.trust_forwarded_for);
        app = app.layer(from_fn_with_state(limiter, rate_limit));
    }

    if let Some(mut authn_state) = authn_state {
        if let Some(failures) = failures {
            authn_state = authn_state.limiting_failures(failures);
        }
        app = app.layer(from_fn_with_state(authn_state, authn));
    }

    app.layer(outer)
}
