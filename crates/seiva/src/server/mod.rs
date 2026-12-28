//! Delonix Seiva — the service runtime ("the main a module installs").
//!
//! This crate is the runtime that boots a Seiva service. It is the piece a
//! module's binary installs instead of writing its own `main`; it does four things, each delegated to a focused
//! framework crate so nothing is re-implemented here:
//!
//! - **Mounts the framework HTTP surface** — `/openapi.json` and the
//!   `/health/{live,ready}` endpoints — through [`seiva::http::router`]. It is
//!   **demo-free**: it mounts no example module, so it is publishable. A real
//!   service's `apps/<name>-api` composition root merges its modules' generated
//!   controllers and calls [`serve_router`]; the `accounts` composition is
//!   exercised in this crate's tests. See [`serve`].
//! - **Runs a background worker host** on the framework's worker runtime
//!   ([`seiva::worker::run_worker`]). See [`run_workers`].
//! - **Reads 12-factor configuration** from the environment with [`seiva::config`],
//!   validated at startup and guarded against dev shortcuts in production. See
//!   [`ServerConfig`].
//! - **Shuts down gracefully**: on a shutdown signal it flips the process to
//!   [`HealthState::Draining`](seiva::http::HealthState) — so a load balancer takes
//!   it out of rotation — keeps serving for a configurable drain delay
//!   ([`ServerConfig::shutdown_drain`]) while the orchestrator stops routing to
//!   it, then stops accepting and drains in-flight requests before exiting.
//!
//! It is a LIBRARY (so each piece is testable without a live port or a running
//! clock) plus a thin binary (`seiva::server`) that wires the pieces together.
//!
//! # No data layer
//!
//! The runtime names no data layer, so [`run_workers`] ships a no-op demonstration pass. A
//! composition root over a database runs its relay beside [`serve`].
//!
//! # Example
//!
//! ```no_run
//! use seiva::server::{run_workers, serve, ServerConfig};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let config = ServerConfig::from_process_env()?;
//! // A resolved shutdown future would stop both at once; a real binary feeds a
//! // Ctrl-C / SIGTERM future to each (see `src/main.rs`).
//! let (served, _reports) = tokio::join!(serve(config, async {}), run_workers(async {}));
//! served?;
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]

use std::fmt;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU64;
use std::time::Duration;

use crate::ports::PortResult;
use crate::worker::{run_worker, WorkerConfig};
use axum::Router;
use std::sync::Arc;

use crate::config::{EnvReader, FromEnv};
use crate::http::{
    router_with_auth, AuthConfig, Authenticator, Health, HttpSecurity, JwtAuthenticator, RateLimit,
};
use tokio::net::TcpListener;

pub use crate::config::{AppEnv, ConfigError};
pub use crate::worker::WorkerReport;

/// Structured logging for a Seiva service (12-factor: logs are an event stream
/// written to stdout, for the platform to collect).
pub mod observability {
    use tracing_subscriber::{fmt, EnvFilter};

    /// Installs the global JSON tracing subscriber, writing one JSON object per
    /// event to **stdout**. The level filter comes from `RUST_LOG` (e.g.
    /// `RUST_LOG=info,seiva::server=debug`), defaulting to `info`.
    ///
    /// Idempotent and panic-free: a second call (or a test that already set a
    /// subscriber) is a no-op, so binaries and tests can both call it.
    pub fn init() {
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
        let _ = fmt()
            .json()
            .with_current_span(false)
            .with_env_filter(filter)
            .try_init();
    }
}

/// The environment variable holding the full HTTP bind address (`host:port`).
/// Highest precedence; see [`ServerConfig`].
pub const HTTP_ADDR_VAR: &str = "SEIVA_HTTP_ADDR";

/// The environment variable holding a bare port, the convention many hosting
/// platforms (Heroku, Cloud Run, …) set. Used only when [`HTTP_ADDR_VAR`] is
/// unset; see [`ServerConfig`].
pub const PORT_VAR: &str = "PORT";

/// The environment variable for the development-only "expose internal error
/// details to clients" shortcut. Guarded: it must not be enabled in production.
pub const EXPOSE_ERROR_DETAILS_VAR: &str = "SEIVA_EXPOSE_ERROR_DETAILS";

/// The default HTTP bind address when neither [`HTTP_ADDR_VAR`] nor [`PORT_VAR`]
/// is set: loopback only, so an unconfigured service is not exposed off-box.
pub const DEFAULT_HTTP_ADDR: &str = "127.0.0.1:8080";

/// The environment variable holding the Prometheus `/metrics` bind address
/// (`host:port`) — the **separate** admin scrape surface (ADR 0027), kept off the
/// public API port. Unset (or empty) means no metrics exporter. Honoured only when
/// the binary is built with the `metrics` feature; see `Server::with_metrics`.
pub const METRICS_ADDR_VAR: &str = "SEIVA_METRICS_ADDR";

/// Comma-separated allowlist of cross-origin (CORS) origins, e.g.
/// `https://app.example.com,https://admin.example.com`. Unset or empty means
/// same-origin only (no CORS layer). See [`HttpSecurity::cors_allowed_origins`].
pub const CORS_ALLOWED_ORIGINS_VAR: &str = "SEIVA_CORS_ALLOWED_ORIGINS";

/// Whether the rate limiter keys on the trusted `X-Forwarded-For` client IP
/// instead of the raw TCP peer. Set to `true` **only** behind a single trusted
/// reverse proxy; defaults to `false`. See [`HttpSecurity::trust_forwarded_for`].
pub const TRUST_FORWARDED_FOR_VAR: &str = "SEIVA_TRUST_FORWARDED_FOR";

/// Whether to serve `/openapi.json` and the interactive reference (`/docs`,
/// `/redoc`, `/scalar`). Defaults to `false` in production, which an unset `APP_ENV`
/// is, and to `true` in development and staging (OWASP API9). See
/// [`HttpSecurity::expose_docs`].
pub const EXPOSE_DOCS_VAR: &str = "SEIVA_EXPOSE_DOCS";

/// The per-client rate-limit budget per window. Defaults to
/// [`RateLimit::DEFAULT_MAX_REQUESTS`]; `0` disables rate limiting entirely.
pub const RATE_LIMIT_MAX_REQUESTS_VAR: &str = "SEIVA_RATE_LIMIT_MAX_REQUESTS";

/// The rate-limit window length in seconds. Defaults to
/// [`RateLimit::DEFAULT_WINDOW`] (60s); a `0` is clamped to 1s.
pub const RATE_LIMIT_WINDOW_SECS_VAR: &str = "SEIVA_RATE_LIMIT_WINDOW_SECS";

/// How long, in whole seconds, a request may take until its response starts. Defaults to
/// [`DEFAULT_REQUEST_TIMEOUT`](seiva::http::DEFAULT_REQUEST_TIMEOUT) (30s); `0` is refused.
/// See [`HttpSecurity::request_timeout`].
pub const REQUEST_TIMEOUT_SECS_VAR: &str = "SEIVA_REQUEST_TIMEOUT_SECS";

/// How long, in whole seconds, the service keeps serving after a shutdown signal
/// with `/health/ready` already answering `503`, before it stops accepting
/// connections and drains in-flight requests. `0` disables the delay. Defaults to
/// [`DEFAULT_SHUTDOWN_DRAIN`] (5s) outside development and to `0` when
/// `APP_ENV=development`. See [`ServerConfig::shutdown_drain`].
pub const SHUTDOWN_DRAIN_SECS_VAR: &str = "SEIVA_SHUTDOWN_DRAIN_SECS";

/// The default drain delay outside development (`APP_ENV` `staging`, `production` or
/// unset): 5 seconds.
///
/// When Kubernetes terminates a pod it removes it from the Service endpoints
/// *asynchronously*: kube-proxy, ingress controllers and service meshes keep
/// routing new connections to it for a few seconds after `SIGTERM`. Five seconds
/// is the usual `preStop` sleep recommended for that propagation and fits well
/// inside the default 30s `terminationGracePeriodSeconds`, leaving room for
/// in-flight requests to finish. Raise it if a load balancer only learns of the
/// drain through `/health/ready` (allow `periodSeconds × failureThreshold`).
pub const DEFAULT_SHUTDOWN_DRAIN: Duration = Duration::from_secs(5);

/// Path to a JWKS (JSON Web Key Set) file whose keys verify inbound bearer JWTs.
/// Setting it (with the issuer and audience below) turns on the authentication
/// layer; leaving all three unset means no authn layer (every caller anonymous).
pub const OIDC_JWKS_FILE_VAR: &str = "SEIVA_OIDC_JWKS_FILE";
/// The expected JWT `iss` (issuer). Required when [`OIDC_JWKS_FILE_VAR`] is set.
pub const OIDC_ISSUER_VAR: &str = "SEIVA_OIDC_ISSUER";
/// The expected JWT `aud` (audience). Required when [`OIDC_JWKS_FILE_VAR`] is set.
pub const OIDC_AUDIENCE_VAR: &str = "SEIVA_OIDC_AUDIENCE";
/// The claim carrying the caller's tenant (default `tenant`). Optional.
pub const OIDC_TENANT_CLAIM_VAR: &str = "SEIVA_OIDC_TENANT_CLAIM";
/// The claim carrying the caller's permissions (default `permissions`, `scope`
/// fallback). Optional.
pub const OIDC_PERMISSION_CLAIM_VAR: &str = "SEIVA_OIDC_PERMISSION_CLAIM";
/// Accepted spelling of [`OIDC_PERMISSION_CLAIM_VAR`]: the documentation named the
/// variable this way up to 0.4, and a deployment that followed it had its setting
/// silently ignored. Setting both to different values fails the boot.
pub const OIDC_PERMISSIONS_CLAIM_ALIAS_VAR: &str = "SEIVA_OIDC_PERMISSIONS_CLAIM";

/// The `SEIVA_TLS_*` variables `mtls::MtlsFiles` reads (feature `mtls`, ADR 0047).
/// Listed here because a build *without* the feature must still notice them: see
/// [`ServeError::Tls`].
const TLS_VARS: [&str; 5] = [
    "SEIVA_TLS_CERT_FILE",
    "SEIVA_TLS_KEY_FILE",
    "SEIVA_TLS_CLIENT_CA_FILE",
    "SEIVA_TLS_CLIENT_AUTH",
    "SEIVA_TLS_CRL_FILE",
];

/// Set once the application has read `SEIVA_TLS_*` through
/// `MtlsFiles::from_process_env`: from then on it owns the decision, and a plain
/// listener next to the mutual-TLS one is deliberate.
static TLS_ENV_READ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Refuses to serve plain HTTP when `SEIVA_TLS_*` is set and nothing read it: the
/// operator asked for TLS, and a cleartext listener is the one answer that must
/// not be silent. Pure over its inputs, so the rule is tested without touching the
/// process environment.
fn refuse_ignored_tls(tls_env_read: bool, is_set: impl Fn(&str) -> bool) -> Result<(), ServeError> {
    if tls_env_read {
        return Ok(());
    }
    let ignored: Vec<&str> = TLS_VARS.into_iter().filter(|name| is_set(name)).collect();
    if ignored.is_empty() {
        return Ok(());
    }
    Err(ServeError::Tls(format!(
        "{} is set, but this service is about to serve plain HTTP and nothing read it; \
         enable the `mtls` feature of `seiva::server`, load `MtlsFiles::from_process_env()` \
         and serve with `serve_router_mtls_with_drain`, or unset it if a proxy terminates TLS",
        ignored.join(", ")
    )))
}

/// The runtime configuration of a Seiva service, read from the environment.
///
/// It is small but real. Build it with [`from_process_env`](ServerConfig::from_process_env)
/// (the 12-factor path) or, in tests, with [`seiva::config::load_from`] over an
/// explicit map (deterministic, never racing on the process-global environment).
///
/// # HTTP address precedence
///
/// The bind address is resolved in this order, highest first:
///
/// 1. [`SEIVA_HTTP_ADDR`](HTTP_ADDR_VAR) — a full `host:port` (e.g.
///    `0.0.0.0:8080`). Wins whenever it is set.
/// 2. [`PORT`](PORT_VAR) — a bare port, the convention hosting platforms set.
///    Bound on `0.0.0.0` (all interfaces), since a platform that sets `PORT`
///    routes external traffic to the container.
/// 3. [`DEFAULT_HTTP_ADDR`] — `127.0.0.1:8080`, loopback only.
///
/// # Production-safety guard
///
/// [`EXPOSE_ERROR_DETAILS_VAR`] is a development convenience. Through
/// [`AppEnv::reject_dev_shortcut`] it is a *startup error* to enable it when
/// `APP_ENV=production`, so the mistake fails the boot rather than leaking
/// internals on the first error in production.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The runtime environment (`APP_ENV`), defaulting to
    /// [`Production`](AppEnv::Production).
    pub env: AppEnv,
    /// The resolved HTTP bind address (see the precedence on [`ServerConfig`]).
    pub http_addr: SocketAddr,
    /// Whether internal error details are exposed to clients. A development-only
    /// shortcut, refused in production by the guard.
    pub expose_error_details: bool,
    /// The transport-level security posture ([`HttpSecurity`]) read from the
    /// environment: the CORS allowlist, the trusted-proxy switch and the rate
    /// limit. [`Default`](HttpSecurity::default) (same-origin only, rate limiting
    /// on) when none of the variables are set.
    pub security: HttpSecurity,
    /// The OIDC/JWT authentication configuration, or `None` when the
    /// `SEIVA_OIDC_*` variables are unset (no authn layer — every caller
    /// anonymous). Built into a `JwtAuthenticator` at [`serve`] time.
    pub oidc: Option<OidcConfig>,
    /// The drain delay ([`SHUTDOWN_DRAIN_SECS_VAR`]): on a shutdown signal the
    /// service flips `/health/ready` to `503` but keeps accepting and serving for
    /// this long, so the orchestrator can take it out of rotation before the
    /// listener closes. [`DEFAULT_SHUTDOWN_DRAIN`] outside development, zero in
    /// development (no load balancer, and `Ctrl-C` should stop at once). Applied
    /// by [`serve`] and [`serve_router_with_drain`].
    pub shutdown_drain: Duration,
}

/// The inbound-JWT verification configuration read from the environment. Present
/// only when [`OIDC_JWKS_FILE_VAR`], [`OIDC_ISSUER_VAR`] and [`OIDC_AUDIENCE_VAR`]
/// are all set; a partial set fails the boot.
#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// Path to the JWKS file whose keys verify bearer tokens.
    pub jwks_file: String,
    /// The expected `iss`.
    pub issuer: String,
    /// The expected `aud`.
    pub audience: String,
    /// The claim carrying the tenant (default `tenant`).
    pub tenant_claim: Option<String>,
    /// The claim carrying the permissions (default `permissions`, `scope` fallback).
    pub permission_claim: Option<String>,
}

/// Reads the OIDC configuration: `None` when the `SEIVA_OIDC_*` trio is unset
/// (no authn). If any of the three is set, all three are required — a partial
/// configuration records a problem and fails the boot, so a typo cannot silently
/// leave the service unauthenticated.
fn resolve_oidc(reader: &mut EnvReader) -> Option<Option<OidcConfig>> {
    let present = reader.optional_var(OIDC_JWKS_FILE_VAR).is_some()
        || reader.optional_var(OIDC_ISSUER_VAR).is_some()
        || reader.optional_var(OIDC_AUDIENCE_VAR).is_some();
    if !present {
        return Some(None);
    }
    // require_var records a "missing" problem for any of the three left unset.
    let jwks_file = reader.require_var(OIDC_JWKS_FILE_VAR);
    let issuer = reader.require_var(OIDC_ISSUER_VAR);
    let audience = reader.require_var(OIDC_AUDIENCE_VAR);
    let tenant_claim = reader.optional_var(OIDC_TENANT_CLAIM_VAR);
    let permission_claim = match (
        reader.optional_var(OIDC_PERMISSION_CLAIM_VAR),
        reader.optional_var(OIDC_PERMISSIONS_CLAIM_ALIAS_VAR),
    ) {
        (Some(claim), Some(alias)) if claim != alias => {
            reader.guard(Err(ConfigError::single(format!(
                "{OIDC_PERMISSION_CLAIM_VAR} and {OIDC_PERMISSIONS_CLAIM_ALIAS_VAR} name \
                 different claims; set only {OIDC_PERMISSION_CLAIM_VAR}"
            ))));
            None
        }
        (claim, alias) => claim.or(alias),
    };
    Some(Some(OidcConfig {
        jwks_file: jwks_file?,
        issuer: issuer?,
        audience: audience?,
        tenant_claim,
        permission_claim,
    }))
}

impl ServerConfig {
    /// Loads and validates the configuration from the live process environment.
    ///
    /// This is what a `main` calls: on success it holds a fully typed, fully
    /// validated configuration; on failure every problem is reported together.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when `APP_ENV` is unrecognised, when an address
    /// variable fails to parse, or when the production guard rejects a dev
    /// shortcut.
    pub fn from_process_env() -> Result<Self, ConfigError> {
        crate::config::load::<Self>()
    }

    /// The [`DEFAULT_HTTP_ADDR`] parsed into a [`SocketAddr`].
    #[must_use]
    pub fn default_http_addr() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, 8080))
    }
}

/// Resolves the HTTP bind address from the reader, honouring the precedence
/// documented on [`ServerConfig`]. A present-but-unparseable value records a
/// problem (and yields `None`) so a typo fails the boot.
fn resolve_http_addr(reader: &mut EnvReader) -> Option<SocketAddr> {
    if reader.optional_var(HTTP_ADDR_VAR).is_some() {
        reader.optional_parsed::<SocketAddr>(HTTP_ADDR_VAR, ServerConfig::default_http_addr())
    } else if reader.optional_var(PORT_VAR).is_some() {
        let port = reader.optional_parsed::<u16>(PORT_VAR, 0)?;
        Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
    } else {
        Some(ServerConfig::default_http_addr())
    }
}

/// Builds the [`HttpSecurity`] posture from the environment, honouring the
/// secure-by-default baseline: an unset variable leaves [`HttpSecurity::default`]
/// (same-origin only, rate limiting on), except the API reference, which is
/// closed in production. A present-but-unparseable numeric or
/// boolean records a problem (and yields `None`) so a typo fails the boot.
fn resolve_security(reader: &mut EnvReader, env: AppEnv) -> Option<HttpSecurity> {
    let cors_allowed_origins = reader
        .optional_var(CORS_ALLOWED_ORIGINS_VAR)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let trust_forwarded_for = reader.optional_bool(TRUST_FORWARDED_FOR_VAR, false)?;
    // The full contract is for the developers of the API, not for whoever finds
    // the address: open outside production, and in production only when asked for.
    let expose_docs = reader.optional_bool(EXPOSE_DOCS_VAR, !env.is_production())?;
    let max_requests = reader
        .optional_parsed::<u32>(RATE_LIMIT_MAX_REQUESTS_VAR, RateLimit::DEFAULT_MAX_REQUESTS)?;
    let window_secs = reader.optional_parsed::<u64>(
        RATE_LIMIT_WINDOW_SECS_VAR,
        RateLimit::DEFAULT_WINDOW.as_secs(),
    )?;
    let request_timeout = match reader.optional_var(REQUEST_TIMEOUT_SECS_VAR) {
        // Zero would answer `408` to everything, so it is a mistake, not an off switch.
        Some(_) => reader
            .optional_parsed::<NonZeroU64>(REQUEST_TIMEOUT_SECS_VAR, NonZeroU64::MIN)
            .map(|secs| Duration::from_secs(secs.get()))?,
        None => crate::http::DEFAULT_REQUEST_TIMEOUT,
    };

    // `0 requests` is the explicit off switch; otherwise the window is clamped to
    // at least a second so a `0` can never degenerate into an always-exhausted budget.
    let rate_limit = (max_requests > 0).then(|| RateLimit {
        max_requests,
        window: Duration::from_secs(window_secs.max(1)),
    });

    Some(HttpSecurity {
        cors_allowed_origins,
        rate_limit,
        trust_forwarded_for,
        expose_docs,
        request_timeout,
    })
}

/// Reads the drain delay: [`SHUTDOWN_DRAIN_SECS_VAR`] when set (`0` allowed),
/// otherwise zero in development and [`DEFAULT_SHUTDOWN_DRAIN`] elsewhere. A
/// present-but-unparseable value records a problem (and yields `None`).
fn resolve_shutdown_drain(reader: &mut EnvReader, env: AppEnv) -> Option<Duration> {
    let default = if env.is_development() {
        Duration::ZERO
    } else {
        DEFAULT_SHUTDOWN_DRAIN
    };
    reader
        .optional_parsed::<u64>(SHUTDOWN_DRAIN_SECS_VAR, default.as_secs())
        .map(Duration::from_secs)
}

impl FromEnv for ServerConfig {
    fn from_env(reader: &mut EnvReader) -> Option<Self> {
        // Read every field up front so each problem is collected, not just the
        // first; the `?`s below only decide whether to assemble.
        let env = reader.app_env();
        let http_addr = resolve_http_addr(reader);
        let expose_error_details = reader.optional_bool(EXPOSE_ERROR_DETAILS_VAR, false);
        let security = resolve_security(reader, env);
        let oidc = resolve_oidc(reader);
        let shutdown_drain = resolve_shutdown_drain(reader, env);

        let config = Self {
            env,
            http_addr: http_addr?,
            expose_error_details: expose_error_details?,
            security: security?,
            oidc: oidc?,
            shutdown_drain: shutdown_drain?,
        };

        reader.guard(
            config
                .env
                .reject_dev_shortcut(EXPOSE_ERROR_DETAILS_VAR, config.expose_error_details),
        );

        Some(config)
    }
}

/// An error raised while binding or serving the HTTP application.
///
/// It wraps the pointer-sized [`std::io::Error`] from the failing stage, so it is
/// cheap to return by value (it does not trip clippy's `result_large_err`).
#[derive(Debug)]
#[non_exhaustive]
pub enum ServeError {
    /// Binding the [`TcpListener`] to the configured address failed (the address
    /// is in use, not permitted, or unavailable).
    Bind(std::io::Error),
    /// The server itself failed while accepting or draining connections.
    Serve(std::io::Error),
    /// The configured OIDC identity could not be built (the JWKS file is missing
    /// or is not a valid key set). A startup error — the service refuses to boot
    /// claiming to authenticate when it cannot.
    Identity(String),
    /// Two or more mounted facades pluralise to the same `(version, resource)`
    /// route prefix, which would panic `Router::merge`. Carries the colliding
    /// `"<version>/<resource>"` prefixes so the operator can rename a facade.
    RouteCollision(Vec<String>),
    /// An opt-in observability exporter (ADR 0027) could not be installed — the
    /// Prometheus recorder (already installed, or a bad bucket config) or the OTLP
    /// tracing pipeline. A startup error: a service that asked for metrics/tracing
    /// refuses to boot silently blind. Only constructed under the `metrics` /
    /// `tracing-otlp` features.
    Observability(String),
    /// The mutual-TLS configuration could not be loaded (a `SEIVA_TLS_*` file is
    /// unreadable, or rustls refused the certificate, key, CA or CRL), or it is set
    /// and the service was about to serve plain HTTP without anything having read
    /// it. A startup error: the service refuses to boot with a half-configured
    /// listener, or a cleartext one the operator did not ask for (ADR 0047).
    Tls(String),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Bind(e) => write!(f, "failed to bind the HTTP listener: {e}"),
            ServeError::Serve(e) => write!(f, "the HTTP server failed: {e}"),
            ServeError::Identity(m) => write!(f, "failed to build the OIDC authenticator: {m}"),
            ServeError::RouteCollision(clashes) => write!(
                f,
                "the routes of the linked facades clash ({}); one verb and path is one \
                 method, and one position in a path has one name",
                clashes.join(", ")
            ),
            ServeError::Observability(m) => {
                write!(f, "failed to install an observability exporter: {m}")
            }
            ServeError::Tls(m) => write!(f, "invalid mutual-TLS configuration: {m}"),
        }
    }
}

impl std::error::Error for ServeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ServeError::Bind(e) | ServeError::Serve(e) => Some(e),
            ServeError::Identity(_)
            | ServeError::RouteCollision(_)
            | ServeError::Observability(_)
            | ServeError::Tls(_) => None,
        }
    }
}

/// Builds the inbound-JWT authenticator from [`ServerConfig::oidc`], or `None`
/// when no OIDC configuration is set (every caller then anonymous). The JWKS file
/// is read once at startup — a missing or malformed key set fails the boot rather
/// than leaving the service silently unauthenticated.
fn build_authenticator(
    config: &ServerConfig,
) -> Result<Option<Arc<dyn Authenticator>>, ServeError> {
    let Some(oidc) = &config.oidc else {
        return Ok(None);
    };
    let jwks_json = std::fs::read_to_string(&oidc.jwks_file)
        .map_err(|e| ServeError::Identity(format!("reading JWKS file {}: {e}", oidc.jwks_file)))?;
    let mut auth = JwtAuthenticator::from_jwks_json(&jwks_json, &oidc.issuer, &oidc.audience)
        .map_err(|e| ServeError::Identity(format!("parsing JWKS {}: {e}", oidc.jwks_file)))?;
    if let Some(claim) = &oidc.tenant_claim {
        auth = auth.with_tenant_claim(claim);
    }
    if let Some(claim) = &oidc.permission_claim {
        auth = auth.with_permission_claim(claim);
    }
    Ok(Some(Arc::new(auth)))
}

/// The [`AuthConfig`] a composition root hands to
/// [`router_with_modules`](seiva::http::router_with_modules), built from
/// [`ServerConfig::oidc`] exactly as [`serve`] builds its own: with the
/// `SEIVA_OIDC_*` variables set, bearer JWTs are verified against the JWKS file;
/// unset, no caller is authenticated (guarded routes `403`, public routes serve).
///
/// A generated `main` calls this instead of hard-coding
/// [`AuthConfig::none`], so configuring OIDC in the environment actually turns
/// authentication on. Chain [`AuthConfig::with_api_key`] to admit API keys too.
///
/// # Errors
///
/// [`ServeError::Identity`] if the JWKS file cannot be read or parsed — the boot
/// fails rather than serving unauthenticated.
pub fn auth_from_config(config: &ServerConfig) -> Result<AuthConfig, ServeError> {
    Ok(build_authenticator(config)?.into())
}

/// Serves the framework HTTP surface until `shutdown` resolves, then drains.
///
/// It serves the module-free framework router (health, `/openapi.json`, `/docs`)
/// under the [`HttpSecurity`] posture read from the environment into
/// [`ServerConfig::security`] (CORS allowlist, trusted-proxy switch, rate limit),
/// and — when [`ServerConfig::oidc`] is set — the OIDC/JWT authentication layer.
/// A real service does not call this — its `apps/<name>-api` composition root
/// builds its own router (merging its modules' generated controllers) and calls
/// [`serve_router`] directly. This entrypoint is the module-free skeleton the
/// binary runs; the example composition (`accounts`) lives in this crate's tests.
///
/// The lifecycle, in order:
///
/// 1. A fresh [`Health`] in [`Starting`](seiva::http::HealthState::Starting), so
///    `/health/ready` answers `503` until the socket is live.
/// 2. Binds a [`TcpListener`] to [`ServerConfig::http_addr`]; a bind failure is
///    [`ServeError::Bind`].
/// 3. Flips `Health` [`Starting -> Ready`](seiva::http::Health::set_ready) once the
///    socket is listening.
/// 4. Serves with a graceful-shutdown future that, once `shutdown` resolves, flips
///    `Health` to [`Draining`](seiva::http::Health::set_draining), keeps serving
///    for [`ServerConfig::shutdown_drain`] so the orchestrator takes the process
///    out of rotation, and only then stops accepting and lets in-flight requests
///    finish (see [`serve_router_with_drain`]).
///
/// # Errors
///
/// Returns [`ServeError::Bind`] if the listener cannot bind, or
/// [`ServeError::Serve`] if serving fails.
pub async fn serve(
    config: ServerConfig,
    // `'static` is required by `axum::serve(..).with_graceful_shutdown(..)`: the
    // graceful-shutdown future is held by the server task for its whole life.
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    // Apply the validated error-detail policy process-wide before serving, so a
    // `500` honours `SEIVA_EXPOSE_ERROR_DETAILS` (off in production — the config
    // guard above enforces it). Fail-closed by default: a composition root that
    // drives `serve_router` directly and forgets this still hides internal errors.
    crate::http::problem::set_expose_error_details(config.expose_error_details);
    let health = Health::starting();
    let authenticator = build_authenticator(&config)?;
    let app = router_with_auth(health.clone(), &config.security, authenticator);
    serve_router_with_drain(
        config.http_addr,
        app,
        health,
        config.shutdown_drain,
        shutdown,
    )
    .await
}

/// [`serve_router_with_drain`] with **no** drain delay: on `shutdown` the
/// readiness probe turns `503` and the listener closes at the same instant.
///
/// Kept for compatibility and for callers that never sit behind a load
/// balancer. A service deployed behind one (Kubernetes, a cloud LB) should call
/// [`serve_router_with_drain`] with [`ServerConfig::shutdown_drain`] instead —
/// otherwise every rollout refuses the requests the orchestrator still routes to
/// the pod while it removes it from the endpoints.
///
/// # Errors
///
/// As [`serve_router_with_drain`].
pub async fn serve_router(
    addr: SocketAddr,
    router: Router,
    health: Health,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    serve_router_with_drain(addr, router, health, Duration::ZERO, shutdown).await
}

/// Serves an arbitrary application `router` on `addr` with the framework's
/// lifecycle:
///
/// 1. Bind, and flip `health` [`Starting -> Ready`](seiva::http::Health::set_ready)
///    once the socket is live.
/// 2. When `shutdown` resolves, flip to [`Draining`](seiva::http::Health::set_draining):
///    `/health/ready` answers `503` (`/health/live` stays `200`).
/// 3. Keep accepting and serving for `drain` — normally
///    [`ServerConfig::shutdown_drain`] — so the orchestrator removes the process
///    from rotation while it still answers the requests already routed to it.
/// 4. Stop accepting and let in-flight requests finish (graceful shutdown), for
///    [`SHUTDOWN_GRACE_SECS_VAR`] at most (default 20 s). A connection still open
///    then, such as a stream of events, is closed.
///
/// A zero `drain` skips step 3 (the behaviour of [`serve_router`]).
///
/// This is the loop a generated project's `apps/<name>-api` composition root
/// calls: it builds its own router (`seiva::http::router(health.clone())` merged
/// with its modules' routers) and hands it here, instead of writing its own
/// `main`. The demo [`serve`] is exactly this over the built-in application.
///
/// A connection whose request head does not arrive within
/// [`HEADER_TIMEOUT_SECS_VAR`] (default 75 s) is closed, so half a request
/// cannot hold a socket for ever (OWASP API4).
///
/// The peer `SocketAddr` is installed as a request extension
/// (axum's `ConnectInfo`), so `seiva::http`'s rate limiter keys
/// on the real client IP.
///
/// # Errors
///
/// Returns [`ServeError::RouteCollision`] if the routes of the linked facades
/// clash, [`ServeError::Bind`] if the listener cannot bind, or
/// [`ServeError::Serve`] if serving fails.
pub async fn serve_router_with_drain(
    addr: SocketAddr,
    router: Router,
    health: Health,
    drain: Duration,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    refuse_ignored_tls(
        TLS_ENV_READ.load(std::sync::atomic::Ordering::Relaxed),
        |name| std::env::var_os(name).is_some_and(|value| !value.is_empty()),
    )?;
    // Last line of defence on routes that clash (see `contract::route_collisions`). It
    // is only ever reached for a router built
    // WITHOUT merging the colliding facades' routers — `Router::merge` panics
    // while mounting them, long before this function receives the router — so the
    // composition root checks `seiva::http::route_collision_report()` before the
    // merges; this check stands for the hand-written roots that do not.
    let collisions = crate::http::route_collisions();
    if !collisions.is_empty() {
        return Err(ServeError::RouteCollision(collisions));
    }

    let limits = connections::Limits::from_process_env().map_err(ServeError::Serve)?;
    let listener = TcpListener::bind(addr).await.map_err(ServeError::Bind)?;

    // The socket is live: Starting -> Ready, so /health/ready passes.
    health.set_ready();

    connections::serve(
        listener,
        connections::plain(router),
        limits,
        drain_then_stop(health, drain, shutdown),
    )
    .await;

    Ok(())
}

/// The graceful-shutdown future shared by every serve loop: wait for `shutdown`,
/// flip `health` to Draining (readiness `503`), then keep serving for `drain`
/// before resolving — resolving is what makes axum stop accepting and drain the
/// in-flight connections. Without the wait, readiness and the listener would
/// close at the same instant and an orchestrator still routing to the process
/// would see connections refused.
pub(crate) async fn drain_then_stop(
    health: Health,
    drain: Duration,
    shutdown: impl Future<Output = ()>,
) {
    shutdown.await;
    health.set_draining();
    if !drain.is_zero() {
        tracing::info!(
            drain_ms = u64::try_from(drain.as_millis()).unwrap_or(u64::MAX),
            "shutdown requested: readiness is 503, still serving for the drain delay"
        );
        tokio::time::sleep(drain).await;
    }
    tracing::info!("no longer accepting connections; finishing in-flight requests");
}

mod connections;
pub use connections::{
    DEFAULT_HEADER_TIMEOUT, DEFAULT_SHUTDOWN_GRACE, HEADER_TIMEOUT_SECS_VAR,
    SHUTDOWN_GRACE_SECS_VAR,
};

#[cfg(feature = "mtls")]
pub mod mtls;
#[cfg(feature = "mtls")]
pub use mtls::{serve_router_mtls, serve_router_mtls_with_drain, MtlsFiles};

/// A Seiva service with **opt-in observability** (ADR 0027).
///
/// [`serve`] is the zero-config path; this builder adds the exporters a service
/// opts into, wired **only here at the composition root** so the default build
/// links none. A `Server` with neither hook set behaves exactly like [`serve`]:
/// today's JSON logs, no exporter.
///
/// - `with_metrics` (feature `metrics`) serves a Prometheus `/metrics` scrape
///   surface on a **separate** bind — an admin port, off the public API surface
///   and exempt from auth/rate-limiting like the health probes. The library crates
///   already record against the `metrics` facade (`seiva::http::track_metrics`);
///   this installs the recorder that gives those records a backend.
/// - `with_tracing` (feature `tracing-otlp`) installs the OpenTelemetry OTLP span
///   exporter and the W3C trace-context propagator.
///
/// # Example
///
/// ```no_run
/// # #[cfg(feature = "metrics")]
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// use seiva::server::{Server, ServerConfig};
///
/// let config = ServerConfig::from_process_env()?;
/// Server::new(config)
///     .with_metrics("127.0.0.1:9090".parse()?)
///     .serve(async {})
///     .await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Server {
    config: ServerConfig,
    /// The Prometheus `/metrics` bind, when metrics are opted in.
    #[cfg(feature = "metrics")]
    metrics_addr: Option<SocketAddr>,
    /// The OTLP tracing configuration, when tracing is opted in.
    #[cfg(feature = "tracing-otlp")]
    tracing: Option<crate::observability::tracing::TracingConfig>,
}

impl Server {
    /// A server over `config` with no observability exporter opted in (equivalent
    /// to [`serve`] until a hook is added).
    #[must_use]
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config,
            #[cfg(feature = "metrics")]
            metrics_addr: None,
            #[cfg(feature = "tracing-otlp")]
            tracing: None,
        }
    }

    /// Opt in to the Prometheus `/metrics` exporter, served on `addr` — a
    /// **separate** bind from the public API (ADR 0027). Installs the process-wide
    /// recorder at [`serve`](Server::serve) time.
    #[cfg(feature = "metrics")]
    #[must_use]
    pub fn with_metrics(mut self, addr: SocketAddr) -> Self {
        self.metrics_addr = Some(addr);
        self
    }

    /// Opt in to OpenTelemetry OTLP tracing (ADR 0027). The exporter endpoint,
    /// protocol and sampling come from the standard `OTEL_*` environment; `config`
    /// carries only the in-code overrides (the service name).
    ///
    /// When tracing is opted in, the OTLP subscriber is installed at
    /// [`serve`](Server::serve) time, so the binary must **not** also call
    /// [`observability::init`] (the first global subscriber wins).
    #[cfg(feature = "tracing-otlp")]
    #[must_use]
    pub fn with_tracing(mut self, config: crate::observability::tracing::TracingConfig) -> Self {
        self.tracing = Some(config);
        self
    }

    /// Serves the framework HTTP surface until `shutdown` resolves, alongside the
    /// opted-in exporters, then drains.
    ///
    /// The one `shutdown` is fanned out to the main server and the (optional)
    /// metrics server, so a single signal stops both. The main server is exactly
    /// [`serve`]; the metrics server runs on its own task and bind.
    ///
    /// # Errors
    ///
    /// Returns [`ServeError::Observability`] if an opted-in exporter cannot be
    /// installed, or the same errors as [`serve`] for the main server.
    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), ServeError> {
        // Fan one shutdown out to every server. `watch` holds the latch; a task
        // flips it when `shutdown` resolves.
        let (tx, rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            shutdown.await;
            let _ = tx.send(true);
        });

        // Install the OTLP tracing pipeline before serving, replacing the default
        // JSON-only subscriber. Held until after serving so its batch exporter can
        // flush the span tail on shutdown.
        #[cfg(feature = "tracing-otlp")]
        let tracing_provider = match self.tracing {
            Some(config) => Some(
                crate::observability::tracing::init(config)
                    .map_err(|e| ServeError::Observability(e.to_string()))?,
            ),
            None => None,
        };

        // The Prometheus exporter on its own bind, sharing the shutdown latch. The
        // recorder is process-global and install-once; a failure (already present,
        // or a bad bucket config) fails the boot rather than serving blind.
        #[cfg(feature = "metrics")]
        if let Some(metrics_addr) = self.metrics_addr {
            let handle = crate::observability::metrics::install_recorder().map_err(|e| {
                ServeError::Observability(format!("installing the Prometheus recorder: {e}"))
            })?;
            let mut metrics_rx = rx.clone();
            let metrics_shutdown = async move {
                let _ = metrics_rx.wait_for(|stop| *stop).await;
            };
            tokio::spawn(async move {
                if let Err(error) = crate::observability::metrics::serve_metrics(
                    metrics_addr,
                    handle,
                    metrics_shutdown,
                )
                .await
                {
                    tracing::error!(%error, "the Prometheus /metrics exporter failed");
                }
            });
            tracing::info!(addr = %metrics_addr, "serving Prometheus /metrics on a separate bind");
        }

        // The main server derives its shutdown from the same latch.
        let mut main_rx = rx;
        let main_shutdown = async move {
            let _ = main_rx.wait_for(|stop| *stop).await;
        };
        let result = serve(self.config, main_shutdown).await;

        // Flush and shut the span exporter down so the trailing spans are exported.
        #[cfg(feature = "tracing-otlp")]
        if let Some(provider) = tracing_provider {
            let _ = provider.shutdown();
        }

        result
    }
}

/// Resolves once the process is asked to shut down: Ctrl-C (SIGINT) on every
/// platform, or `SIGTERM` on unix (the signal an orchestrator sends to stop a
/// container). A generated `apps/<name>-api` feeds this to
/// [`serve_router`] so its service drains gracefully on `delonix`/Kubernetes
/// termination without reimplementing signal handling.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        let mut term = signal(SignalKind::terminate()).expect("install a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// The default interval between background worker passes. A pass that drains a
/// backlog could poll faster; the demonstration pass has no backlog, so it idles
/// at this cadence until shutdown.
pub const DEFAULT_WORKER_INTERVAL: Duration = Duration::from_secs(30);

/// The demonstration worker pass: a no-op that processes nothing and never fails.
///
/// It exists so the worker host has a real pass to drive with no database.
///
/// # Errors
///
/// Never errors; the [`PortResult`] return type matches the shape
/// [`run_worker`] drives.
pub async fn demo_pass() -> PortResult<u64> {
    Ok(0)
}

/// Runs the background worker host until `shutdown` resolves, returning one
/// [`WorkerReport`] per worker.
///
/// Today it drives a single worker over [`demo_pass`] through
/// [`seiva::worker::run_worker`], which owns the loop, the interval, the
/// shutdown check and the metrics. A resolved `shutdown` ends the host within one
/// pass.
///
/// To add real passes (the outbox relay, say), fan a single shutdown out to each worker over a `watch` channel and
/// collect their reports — the host shape is otherwise unchanged.
pub async fn run_workers(shutdown: impl Future<Output = ()> + Send) -> Vec<WorkerReport> {
    let config = WorkerConfig::new("demo-noop", DEFAULT_WORKER_INTERVAL);
    let report = run_worker(config, shutdown, demo_pass).await;
    vec![report]
}

/// Runs a background worker that purges expired idempotency records (ADR 0011) on
/// `config.interval` until `shutdown` resolves. Each pass runs
/// [`IdempotencyStore::purge_expired`](seiva::ports::IdempotencyStore::purge_expired)
/// inside a [`UnitOfWork`](seiva::ports::UnitOfWork) transaction — a
/// store's purge may need an open transaction — and reports how many it removed.
///
/// The composition root wires it next to [`serve`]; both share one `shutdown`.
/// The `store` and `uow` are shared (`Arc`) so each pass owns its own clones and
/// the loop never borrows across awaits.
pub async fn run_idempotency_purge<U, St, Sh>(
    uow: std::sync::Arc<U>,
    store: std::sync::Arc<St>,
    config: WorkerConfig,
    shutdown: Sh,
) -> WorkerReport
where
    U: crate::ports::UnitOfWork + 'static,
    St: crate::ports::IdempotencyStore + 'static,
    Sh: Future<Output = ()>,
{
    run_worker(config, shutdown, move || {
        let uow = std::sync::Arc::clone(&uow);
        let store = std::sync::Arc::clone(&store);
        async move {
            uow.transaction(crate::ports::Scope::Global, move || async move {
                store.purge_expired().await
            })
            .await
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_from;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::collections::HashMap;
    use tower::ServiceExt; // for `oneshot`

    /// The composition a real `apps/<name>-api` performs, exercised here with the
    /// `accounts` example (a dev-dependency, so it never enters a release build or
    /// blocks publishing): the framework router merged with the module's generated
    /// controller router wired to the in-memory repository.
    fn application(health: Health) -> Router {
        let accounts =
            accounts_interface::accounts_router(accounts_interface::AccountsController::new(
                accounts_infrastructure::InMemoryCredentialRepository::new(),
            ));
        crate::http::router(health).merge(accounts)
    }

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    // --- Config: parsing from an explicit map (no env races) ----------------

    #[test]
    fn config_defaults_to_loopback_8080_and_production() {
        let cfg: ServerConfig = load_from(map(&[])).expect("empty env is a valid config");
        assert_eq!(cfg.http_addr, ServerConfig::default_http_addr());
        assert_eq!(cfg.http_addr.to_string(), "127.0.0.1:8080");
        assert!(cfg.env.is_production());
        assert!(!cfg.expose_error_details);
    }

    #[test]
    fn config_http_addr_var_wins_over_port() {
        // Both set: SEIVA_HTTP_ADDR takes precedence.
        let cfg: ServerConfig =
            load_from(map(&[(HTTP_ADDR_VAR, "0.0.0.0:9000"), (PORT_VAR, "1234")]))
                .expect("valid address");
        assert_eq!(cfg.http_addr.to_string(), "0.0.0.0:9000");
    }

    #[test]
    fn config_port_fallback_binds_all_interfaces() {
        let cfg: ServerConfig = load_from(map(&[(PORT_VAR, "8081")])).expect("valid port fallback");
        assert_eq!(cfg.http_addr.to_string(), "0.0.0.0:8081");
    }

    #[test]
    fn config_rejects_unparseable_address() {
        let err = load_from::<ServerConfig>(map(&[(HTTP_ADDR_VAR, "not-an-addr")])).unwrap_err();
        assert!(err.problems()[0].contains(HTTP_ADDR_VAR));
    }

    #[test]
    fn config_production_guard_rejects_expose_error_details() {
        let err = load_from::<ServerConfig>(map(&[
            ("APP_ENV", "production"),
            (EXPOSE_ERROR_DETAILS_VAR, "true"),
        ]))
        .unwrap_err();
        assert_eq!(err.problems().len(), 1);
        assert!(err.problems()[0].contains(EXPOSE_ERROR_DETAILS_VAR));
        assert!(err.problems()[0].contains("production"));
    }

    #[test]
    fn config_development_allows_the_same_shortcut() {
        let cfg: ServerConfig = load_from(map(&[
            ("APP_ENV", "development"),
            (EXPOSE_ERROR_DETAILS_VAR, "true"),
        ]))
        .expect("dev permits the shortcut");
        assert!(cfg.expose_error_details);
        assert!(cfg.env.is_development());
    }

    #[test]
    fn the_docs_are_closed_in_production_and_open_where_the_environment_says_so() {
        let exposed = |vars: &[(&str, &str)]| {
            load_from::<ServerConfig>(map(vars))
                .expect("valid env")
                .security
                .expose_docs
        };
        assert!(!exposed(&[("APP_ENV", "production")]));
        assert!(!exposed(&[]), "an unset APP_ENV is production");
        assert!(exposed(&[("APP_ENV", "development")]));
        assert!(exposed(&[("APP_ENV", "staging")]));

        // The variable always wins, both ways.
        assert!(exposed(&[
            ("APP_ENV", "production"),
            (EXPOSE_DOCS_VAR, "true")
        ]));
        assert!(!exposed(&[
            ("APP_ENV", "development"),
            (EXPOSE_DOCS_VAR, "false")
        ]));
    }

    /// The routes themselves, not only the flag that closes them.
    #[tokio::test]
    async fn the_four_reference_routes_answer_404_in_production() {
        let statuses = |vars: &[(&str, &str)]| {
            let config: ServerConfig = load_from(map(vars)).expect("valid env");
            let app = crate::http::router_with_modules(
                Health::starting(),
                &config.security,
                None,
                axum::Router::new(),
            );
            async move {
                let mut statuses = Vec::new();
                for path in ["/openapi.json", "/docs", "/redoc", "/scalar"] {
                    let request = Request::builder().uri(path).body(Body::empty()).unwrap();
                    let response = app.clone().oneshot(request).await.unwrap();
                    statuses.push(response.status().as_u16());
                }
                statuses
            }
        };
        assert_eq!(statuses(&[]).await, [404; 4], "APP_ENV unset");
        assert_eq!(statuses(&[("APP_ENV", "production")]).await, [404; 4]);
        assert_eq!(statuses(&[("APP_ENV", "development")]).await, [200; 4]);
        let asked = [("APP_ENV", "production"), (EXPOSE_DOCS_VAR, "true")];
        assert_eq!(statuses(&asked).await, [200; 4]);
    }

    #[test]
    fn an_unset_app_env_gets_the_production_guard() {
        let cfg: ServerConfig = load_from(map(&[])).expect("empty env is valid");
        assert!(cfg.env.is_production());

        let err = load_from::<ServerConfig>(map(&[(EXPOSE_ERROR_DETAILS_VAR, "true")]))
            .expect_err("error details need a stated environment");
        assert!(err.problems()[0].contains(EXPOSE_ERROR_DETAILS_VAR));
    }

    #[test]
    fn security_defaults_to_the_secure_baseline() {
        let cfg: ServerConfig = load_from(map(&[])).expect("empty env is valid");
        assert!(cfg.security.cors_allowed_origins.is_empty());
        assert!(!cfg.security.trust_forwarded_for);
        assert_eq!(cfg.security.rate_limit, Some(RateLimit::default()));
    }

    #[test]
    fn security_reads_cors_trust_proxy_and_rate_limit_from_env() {
        let cfg: ServerConfig = load_from(map(&[
            (
                CORS_ALLOWED_ORIGINS_VAR,
                " https://app.example.com , https://admin.example.com ,",
            ),
            (TRUST_FORWARDED_FOR_VAR, "true"),
            (RATE_LIMIT_MAX_REQUESTS_VAR, "100"),
            (RATE_LIMIT_WINDOW_SECS_VAR, "30"),
        ]))
        .expect("valid security config");

        // Trimmed, and the trailing empty segment dropped.
        assert_eq!(
            cfg.security.cors_allowed_origins,
            vec![
                "https://app.example.com".to_string(),
                "https://admin.example.com".to_string()
            ]
        );
        assert!(cfg.security.trust_forwarded_for);
        assert_eq!(
            cfg.security.rate_limit,
            Some(RateLimit {
                max_requests: 100,
                window: Duration::from_secs(30)
            })
        );
    }

    #[test]
    fn oidc_is_absent_by_default_and_parsed_when_fully_set() {
        let none: ServerConfig = load_from(map(&[])).expect("empty env");
        assert!(none.oidc.is_none());

        let cfg: ServerConfig = load_from(map(&[
            (OIDC_JWKS_FILE_VAR, "/etc/seiva/jwks.json"),
            (OIDC_ISSUER_VAR, "https://id.example.com/"),
            (OIDC_AUDIENCE_VAR, "seiva-api"),
            (OIDC_TENANT_CLAIM_VAR, "org_id"),
        ]))
        .expect("full oidc config");
        let oidc = cfg.oidc.expect("present");
        assert_eq!(oidc.jwks_file, "/etc/seiva/jwks.json");
        assert_eq!(oidc.issuer, "https://id.example.com/");
        assert_eq!(oidc.audience, "seiva-api");
        assert_eq!(oidc.tenant_claim.as_deref(), Some("org_id"));
        assert!(oidc.permission_claim.is_none());
    }

    #[test]
    fn the_permission_claim_is_read_under_both_spellings() {
        let load = |extra: &[(&str, &str)]| {
            let mut vars = HashMap::from([
                (OIDC_JWKS_FILE_VAR.to_owned(), "/jwks.json".to_owned()),
                (OIDC_ISSUER_VAR.to_owned(), "https://id/".to_owned()),
                (OIDC_AUDIENCE_VAR.to_owned(), "api".to_owned()),
            ]);
            vars.extend(
                extra
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
            );
            load_from::<ServerConfig>(vars).map(|c| c.oidc.expect("present").permission_claim)
        };
        let claim = Some("roles".to_owned());
        assert_eq!(
            load(&[(OIDC_PERMISSION_CLAIM_VAR, "roles")]).unwrap(),
            claim
        );
        // The spelling the documentation carried up to 0.4.
        let alias = OIDC_PERMISSIONS_CLAIM_ALIAS_VAR;
        assert_eq!(load(&[(alias, "roles")]).unwrap(), claim);
        let both = [(OIDC_PERMISSION_CLAIM_VAR, "roles"), (alias, "perms")];
        assert!(load(&both).unwrap_err().to_string().contains(alias));
    }

    #[test]
    fn tls_variables_nobody_read_refuse_a_plain_listener() {
        let cert_only = |name: &str| name == "SEIVA_TLS_CERT_FILE";
        let refused = refuse_ignored_tls(false, cert_only)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("SEIVA_TLS_CERT_FILE") && refused.contains("plain HTTP"));
        assert!(refuse_ignored_tls(false, |_| false).is_ok());
        // Read by the application: a plain listener beside the TLS one is its call.
        assert!(refuse_ignored_tls(true, cert_only).is_ok());
    }

    #[test]
    fn a_partial_oidc_config_fails_the_boot() {
        // Only the issuer set: the service must not boot half-authenticated.
        let err = load_from::<ServerConfig>(map(&[(OIDC_ISSUER_VAR, "https://id.example.com/")]))
            .unwrap_err();
        let problems = err.problems().join(" ");
        assert!(problems.contains(OIDC_JWKS_FILE_VAR));
        assert!(problems.contains(OIDC_AUDIENCE_VAR));
    }

    #[test]
    fn rate_limit_is_disabled_by_a_zero_budget() {
        let cfg: ServerConfig =
            load_from(map(&[(RATE_LIMIT_MAX_REQUESTS_VAR, "0")])).expect("zero disables");
        assert_eq!(cfg.security.rate_limit, None);
    }

    #[test]
    fn config_rejects_unparseable_rate_limit() {
        let err =
            load_from::<ServerConfig>(map(&[(RATE_LIMIT_MAX_REQUESTS_VAR, "lots")])).unwrap_err();
        assert!(err.problems()[0].contains(RATE_LIMIT_MAX_REQUESTS_VAR));
    }

    #[test]
    fn shutdown_drain_is_zero_in_development_and_five_seconds_elsewhere() {
        let dev: ServerConfig =
            load_from(map(&[("APP_ENV", "development")])).expect("a valid dev config");
        assert_eq!(dev.shutdown_drain, Duration::ZERO);

        for env in ["staging", "production"] {
            let cfg: ServerConfig = load_from(map(&[("APP_ENV", env)])).expect("valid env");
            assert_eq!(cfg.shutdown_drain, DEFAULT_SHUTDOWN_DRAIN, "{env}");
        }
        assert_eq!(DEFAULT_SHUTDOWN_DRAIN, Duration::from_secs(5));
    }

    #[test]
    fn shutdown_drain_is_read_from_env_and_zero_is_allowed_in_production() {
        let cfg: ServerConfig = load_from(map(&[(SHUTDOWN_DRAIN_SECS_VAR, "12")])).expect("valid");
        assert_eq!(cfg.shutdown_drain, Duration::from_secs(12));

        let cfg: ServerConfig = load_from(map(&[
            ("APP_ENV", "production"),
            (SHUTDOWN_DRAIN_SECS_VAR, "0"),
        ]))
        .expect("0 disables the drain, even in production");
        assert_eq!(cfg.shutdown_drain, Duration::ZERO);
    }

    #[test]
    fn the_request_timeout_is_read_from_env_and_zero_fails_the_boot() {
        let read = |value: &str| -> Result<Duration, _> {
            load_from::<ServerConfig>(map(&[(REQUEST_TIMEOUT_SECS_VAR, value)]))
                .map(|cfg| cfg.security.request_timeout)
        };
        assert_eq!(read("120").expect("valid"), Duration::from_secs(120));
        for bad in ["0", "-1", "soon"] {
            let err = read(bad).unwrap_err();
            assert!(
                err.problems()[0].contains(REQUEST_TIMEOUT_SECS_VAR),
                "{bad}"
            );
        }
        let cfg: ServerConfig = load_from(map(&[])).expect("defaults");
        assert_eq!(
            cfg.security.request_timeout,
            crate::http::DEFAULT_REQUEST_TIMEOUT
        );
    }

    #[test]
    fn config_rejects_unparseable_shutdown_drain() {
        for bad in ["soon", "-1", "2.5"] {
            let err =
                load_from::<ServerConfig>(map(&[(SHUTDOWN_DRAIN_SECS_VAR, bad)])).unwrap_err();
            assert!(err.problems()[0].contains(SHUTDOWN_DRAIN_SECS_VAR), "{bad}");
        }
    }

    // --- HTTP surface: driven via the router, no live port -----------------

    #[tokio::test]
    async fn health_live_is_ok_and_ready_tracks_the_lifecycle() {
        let health = Health::starting();
        let app = crate::http::router(health.clone());

        // /health/live is 200 in every state.
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // /health/ready is 503 while Starting...
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health/ready")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);

        // ...and 200 once Ready (the clone shares the atomic serve() flips).
        health.set_ready();
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/health/ready")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    // --- accounts module: the merged app serves the real use case ----------

    /// The merged application serves the `accounts` create route: an anonymous
    /// caller is denied with an RFC 9457 `401`, and a tenanted caller holding
    /// `accounts.create` with a valid body succeeds (`200`, the generic write
    /// branch) with a secret-free user. The caller carries a tenant so the
    /// use case can derive its `Scope` (SG1 fail-closed). This proves `serve`
    /// mounts the real module, not just the demo.
    #[tokio::test]
    async fn merged_app_serves_the_accounts_create_route() {
        let app = application(Health::starting());

        // No credential: 401 problem.
        let denied = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/accounts/create_user")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"username":"alice","password":"correct horse battery staple"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        // With the permission and a valid body: 200 and a secret-free user.
        let ok = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/accounts/create_user")
                    .header("content-type", "application/json")
                    .extension(std::sync::Arc::new(crate::http::Principal::in_tenant(
                        "user",
                        "acme",
                        ["accounts.create"],
                    )))
                    .body(Body::from(
                        r#"{"username":"alice","password":"correct horse battery staple"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(ok.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["username"], "alice");
        let rendered = body.to_string();
        assert!(
            !rendered.contains("correct horse battery staple") && !rendered.contains("$argon2id$"),
            "no secret must appear in the response: {rendered}"
        );
    }

    // --- facade discovery: /openapi.json lists every mounted module ---------

    /// The served `/openapi.json` documents the mounted `accounts` module,
    /// proving link-time discovery (`registered_facades`) picks up every
    /// `#[seiva::facade]` linked into the binary with no hand-maintained list
    /// (OWASP API9). The runtime itself is demo-free, so `accounts` is the only
    /// facade here (it comes from the test's dev-dependency composition).
    #[tokio::test]
    async fn openapi_discovers_the_mounted_facade() {
        let app = application(Health::starting());
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/openapi.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let paths = doc["paths"].as_object().expect("paths object");
        assert!(
            paths.keys().any(|p| p.contains("/accounts")),
            "the mounted accounts module must be discovered and documented: {:?}",
            paths.keys().collect::<Vec<_>>()
        );
    }

    // --- serve: binds an ephemeral port, drains on a resolved shutdown ------

    #[tokio::test]
    async fn serve_binds_ephemeral_and_returns_on_resolved_shutdown() {
        let config = ServerConfig {
            env: AppEnv::Development,
            // Port 0: the OS assigns a free ephemeral port, so the test never
            // races another on a fixed port.
            http_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            expose_error_details: false,
            security: HttpSecurity::default(),
            oidc: None,
            shutdown_drain: Duration::ZERO,
        };
        // An already-resolved shutdown: serve binds, flips Ready, immediately
        // drains and returns Ok — no fixed port, no running clock.
        serve(config, async {})
            .await
            .expect("serve binds and drains cleanly");
    }

    #[tokio::test]
    async fn serve_honours_the_configured_shutdown_drain() {
        let drain = Duration::from_millis(300);
        let config = ServerConfig {
            env: AppEnv::Production,
            http_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            expose_error_details: false,
            security: HttpSecurity::default(),
            oidc: None,
            shutdown_drain: drain,
        };
        // Shutdown resolves at once, yet serve keeps the listener for the drain.
        let started = std::time::Instant::now();
        serve(config, async {})
            .await
            .expect("serve binds and drains cleanly");
        assert!(
            started.elapsed() >= drain,
            "serve returned after {:?}, before the {drain:?} drain",
            started.elapsed()
        );
    }

    // --- worker host: stops on a resolved shutdown, reports zero processed --

    #[tokio::test]
    async fn run_workers_stops_and_reports_the_demo_pass() {
        let reports = run_workers(async {}).await;
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert!(report.passes >= 1, "at least one pass runs before shutdown");
        assert_eq!(report.processed, 0, "the demo pass processes nothing");
        assert_eq!(report.errors, 0, "the demo pass never fails");
    }

    #[tokio::test]
    async fn idempotency_purge_worker_runs_passes_and_never_fails() {
        use seiva_core::testing::{InMemoryIdempotencyStore, InMemoryUnitOfWork};
        use std::sync::Arc;

        let uow = Arc::new(InMemoryUnitOfWork::new());
        let store = Arc::new(InMemoryIdempotencyStore::new());
        // Zero interval + immediate shutdown: it runs a pass, then stops.
        let config = WorkerConfig::new("idempotency-purge", std::time::Duration::ZERO);
        let report = run_idempotency_purge(uow, store, config, async {}).await;
        assert!(report.passes >= 1, "the purge worker ran at least one pass");
        assert_eq!(report.errors, 0, "purge must not fail");
    }
}
