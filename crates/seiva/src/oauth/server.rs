//! The endpoints of the authorization server (ADR 0038): `/oauth/authorize`, `/oauth/token`,
//! `/oauth/revoke` and `/oauth/jwks.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::extract::rejection::FormRejection;
use axum::extract::{Form, OriginalUri, Query, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, COOKIE, LOCATION, SET_COOKIE,
    WWW_AUTHENTICATE, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use seiva_core::ports::{BoxError, Clock, PortResult, RefreshTokenRecord, RefreshTokenStore};
use serde_json::json;

use crate::identity::{AccessTokenIssuer, RefreshError, RefreshPolicy, RefreshTokens};
use crate::oauth::sessions::OwnDigests;
use crate::oauth::{
    client_credentials, digest, parse_scope, random_hex32, ApprovedRequest, AuthorizationCodeStore,
    AuthorizationRequest, AuthorizationServer, AuthorizeError, Client, ClientCredentialsError,
    ClientKind, ClientStore, RedeemError, RefreshGrant, RefreshGrantStore, WorkloadTrust,
};

const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";
const JWT: &str = "urn:ietf:params:oauth:token-type:jwt";
const ID_TOKEN: &str = "urn:ietf:params:oauth:token-type:id_token";

/// `__Host-`: only this very host can have set it, over HTTPS.
const CONSENT_COOKIE: &str = "__Host-seiva-consent";

/// The person who is signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// Their stable identifier.
    pub subject: String,
    /// The tenant they are in, if any.
    pub tenant: Option<String>,
}

/// What the server asks the application about people.
#[async_trait]
pub trait Accounts: Send + Sync {
    /// Who the browser that sent `headers` is signed in as: usually the session cookie.
    ///
    /// # Errors
    ///
    /// When the session cannot be read.
    async fn signed_in(&self, headers: &HeaderMap) -> PortResult<Option<Owner>>;

    /// The answer when nobody is signed in: usually a redirect to the sign-in page, which sends
    /// the browser back to `return_to`, a path of this server.
    fn sign_in(&self, return_to: &str) -> Response;

    /// The permissions of a token with `scopes`: what they mean, and only what `owner` may
    /// **still** do. It is asked at each refresh, so a withdrawn permission ends with the
    /// access token. `None` when the account is closed, which ends the session.
    ///
    /// # Errors
    ///
    /// When the permissions cannot be read. Nothing is issued.
    async fn permissions(
        &self,
        owner: &Owner,
        scopes: &BTreeSet<String>,
    ) -> PortResult<Option<Vec<String>>>;

    /// The page that asks for consent. [`ConsentPage`] says what a page of yours needs.
    fn consent(&self, page: &ConsentPage<'_>) -> Response {
        Html(page.html()).into_response()
    }
}

/// What the consent page shows.
///
/// A page of your own has a form with `method="post"` and **no** `action`, so that it goes back
/// to the same address, with the hidden field `consent` holding [`token`](Self::token), and a
/// field `decision` that is `approve` when the person agrees. Escape every value.
#[derive(Debug)]
pub struct ConsentPage<'a> {
    /// The application that asks, and the scopes.
    pub request: &'a ApprovedRequest,
    /// Who is asked.
    pub owner: &'a Owner,
    /// Proves that the answer comes from this page and not from another site.
    pub token: &'a str,
}

impl ConsentPage<'_> {
    /// The page that [`Accounts::consent`] shows when the application has none.
    #[must_use]
    pub fn html(&self) -> String {
        let scopes: String = self
            .request
            .scopes
            .iter()
            .map(|scope| format!("<li>{}</li>", escape(scope)))
            .collect();
        format!(
            "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\"><title>Allow access</title>\
             <main><h1>Allow {client} to act for you?</h1><p>Signed in as {owner}. It asks for:</p>\
             <ul>{scopes}</ul><form method=\"post\">\
             <input type=\"hidden\" name=\"consent\" value=\"{token}\">\
             <button name=\"decision\" value=\"deny\">Deny</button> \
             <button name=\"decision\" value=\"approve\">Allow</button></form></main></html>",
            client = escape(&self.request.client_name),
            owner = escape(&self.owner.subject),
            token = escape(self.token),
        )
    }
}

/// Where the server keeps its state.
#[derive(Clone)]
pub struct OAuthStores {
    /// The registered clients.
    pub clients: Arc<dyn ClientStore>,
    /// The authorization codes.
    pub codes: Arc<dyn AuthorizationCodeStore>,
    /// The sessions (ADR 0035). The application's own login may use the same store: neither
    /// accepts a token of the other, and logging a subject out everywhere ends both.
    pub sessions: Arc<dyn RefreshTokenStore>,
    /// The client and the scopes of each session.
    pub grants: Arc<dyn RefreshGrantStore>,
}

/// An OAuth 2.1 authorization server over HTTP.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use seiva::identity::AccessTokenIssuer;
/// # use seiva::oauth::{Accounts, OAuthServer, OAuthStores};
/// # fn build(stores: OAuthStores, issuer: AccessTokenIssuer, accounts: Arc<dyn Accounts>) {
/// let router = OAuthServer::new(stores, issuer, accounts).router();
/// # let _: axum::Router = router; }
/// ```
///
/// It serves `GET` and `POST /oauth/authorize`, `POST /oauth/token`, `POST /oauth/revoke` and
/// `GET /oauth/jwks.json`. The grants are `authorization_code` with PKCE, `refresh_token`,
/// `client_credentials` and, after [`trusting`](Self::trusting), token exchange (RFC 8693).
///
/// Errors have the shape of OAuth, `{"error": …}`, and not that of a problem document. An access
/// token cannot be revoked: it ends within [`RefreshPolicy::access_ttl`].
pub struct OAuthServer {
    stores: OAuthStores,
    issuer: AccessTokenIssuer,
    accounts: Arc<dyn Accounts>,
    workloads: Option<Arc<dyn WorkloadTrust>>,
    policy: RefreshPolicy,
    clock: Arc<dyn Clock>,
}

impl OAuthServer {
    /// A server that signs with `issuer`.
    #[must_use]
    pub fn new(
        stores: OAuthStores,
        issuer: AccessTokenIssuer,
        accounts: Arc<dyn Accounts>,
    ) -> Self {
        Self {
            stores,
            issuer,
            accounts,
            workloads: None,
            policy: RefreshPolicy::default(),
            clock: Arc::new(HostClock),
        }
    }

    /// Exchanges the tokens that `workloads` accepts. Without it the grant is refused.
    #[must_use]
    pub fn trusting(mut self, workloads: Arc<dyn WorkloadTrust>) -> Self {
        self.workloads = Some(workloads);
        self
    }

    /// Changes how long the tokens and the sessions live.
    #[must_use]
    pub fn with_policy(mut self, policy: RefreshPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Reads the time from `clock`, for a test.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The routes. Merge them beside the modules.
    #[must_use = "the routes serve nothing until they are merged"]
    pub fn router(self) -> Router {
        let OAuthStores {
            clients,
            codes,
            sessions,
            grants,
        } = self.stores;
        let server = Arc::new(Server {
            codes: AuthorizationServer::new(clients, codes, self.clock.clone()),
            sessions: RefreshTokens::new(OwnDigests(sessions), self.clock.clone(), self.policy),
            grants,
            issuer: self.issuer,
            accounts: self.accounts,
            workloads: self.workloads,
            clock: self.clock,
        });
        Router::new()
            .route("/oauth/authorize", get(ask).post(answer))
            .route("/oauth/token", post(token))
            .route("/oauth/revoke", post(revoke))
            .route("/oauth/jwks.json", get(jwks))
            .with_state(server)
    }
}

struct HostClock;

impl Clock for HostClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

struct Server {
    codes:
        AuthorizationServer<Arc<dyn ClientStore>, Arc<dyn AuthorizationCodeStore>, Arc<dyn Clock>>,
    sessions: RefreshTokens<OwnDigests, Arc<dyn Clock>>,
    grants: Arc<dyn RefreshGrantStore>,
    issuer: AccessTokenIssuer,
    accounts: Arc<dyn Accounts>,
    workloads: Option<Arc<dyn WorkloadTrust>>,
    clock: Arc<dyn Clock>,
}

type Pairs = Vec<(String, String)>;

/// The parameters by name. An empty one counts as absent, and one that repeats is refused
/// (RFC 6749, 3.1): two readers could each see another value.
struct Params(BTreeMap<String, String>);

impl Params {
    fn new(pairs: Pairs) -> Result<Self, Refusal> {
        let mut params = BTreeMap::new();
        for (name, value) in pairs {
            if params.insert(name, value).is_some() {
                return Err(Refusal::request("a parameter appears twice"));
            }
        }
        params.retain(|_, value| !value.is_empty());
        Ok(Self(params))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn need(&self, name: &'static str) -> Result<&str, Refusal> {
        self.get(name).ok_or(Refusal {
            status: StatusCode::BAD_REQUEST,
            error: "invalid_request",
            description: name,
        })
    }
}

/// An error of the token endpoint (RFC 6749, 5.2).
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    error: &'static str,
    description: &'static str,
}

impl Refusal {
    fn new(error: &'static str, description: &'static str) -> Self {
        let status = match error {
            "invalid_client" => StatusCode::UNAUTHORIZED,
            "server_error" => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        };
        Self {
            status,
            error,
            description,
        }
    }

    fn request(description: &'static str) -> Self {
        Self::new("invalid_request", description)
    }

    fn grant() -> Self {
        Self::new("invalid_grant", "the grant is not valid")
    }

    fn client() -> Self {
        Self::new("invalid_client", "the client did not authenticate")
    }

    /// The cause goes to the log, and the client learns only that it failed.
    fn server(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "the authorization server failed");
        Self::new("server_error", "the server failed")
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.error, "error_description": self.description });
        let mut response = (self.status, Json(body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            let basic = HeaderValue::from_static("Basic realm=\"oauth\"");
            response.headers_mut().insert(WWW_AUTHENTICATE, basic);
        }
        no_store(response)
    }
}

fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn form(form: Result<Form<Pairs>, FormRejection>) -> Result<Params, Refusal> {
    let Form(pairs) = form.map_err(|_| Refusal::request("the body is not a form"))?;
    Params::new(pairs)
}

// ---- /oauth/authorize ----

/// `GET /oauth/authorize`: asks the person.
async fn ask(
    State(server): State<Arc<Server>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(query): Query<Pairs>,
) -> Response {
    no_store(match server.request(query).await {
        Err(refused) => refused,
        Ok(request) => match server.accounts.signed_in(&headers).await {
            Err(error) => server.failed(&request, error),
            Ok(None) => {
                let here = uri.path_and_query().map_or("/", |here| here.as_str());
                server.accounts.sign_in(here)
            }
            Ok(Some(owner)) => server.consent(&request, &owner, &headers),
        },
    })
}

/// `POST /oauth/authorize`: the person answered.
async fn answer(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    Query(query): Query<Pairs>,
    body: Result<Form<Pairs>, FormRejection>,
) -> Response {
    // The page keeps the query, and nothing in it is trusted because it was shown once.
    let request = match server.request(query).await {
        Ok(request) => request,
        Err(refused) => return no_store(refused),
    };
    let params = match form(body) {
        Ok(params) => params,
        Err(refused) => return refused.into_response(),
    };
    let owner = match server.accounts.signed_in(&headers).await {
        Err(error) => return no_store(server.failed(&request, error)),
        Ok(owner) => owner,
    };
    // Another site can post this form with the cookies of the person. It can neither read the
    // page nor set the cookie, so it cannot make the two match.
    let shown = |owner: &Owner| {
        let expected = consent_cookie(&headers).map(|cookie| proof(cookie, owner));
        expected.is_some() && expected.as_deref() == params.get("consent")
    };
    let Some(owner) = owner.filter(shown) else {
        let refused = Refusal {
            status: StatusCode::FORBIDDEN,
            ..Refusal::request("the answer did not come from the consent page")
        };
        return refused.into_response();
    };
    if params.get("decision") != Some("approve") {
        return no_store(server.back(&request, &[("error", "access_denied")]));
    }
    let tenant = owner.tenant.as_deref();
    let code = server.codes.issue_code(&request, &owner.subject, tenant);
    no_store(match code.await {
        Ok(code) => server.back(&request, &[("code", &code)]),
        Err(error) => server.failed(&request, error),
    })
}

/// What the form carries: it is of this browser and of the person the page named, so a page
/// left open does not approve for whoever signed in after.
fn proof(cookie: &str, owner: &Owner) -> String {
    digest(&json!([cookie, owner.subject, owner.tenant]).to_string())
}

/// The cookie of an earlier page, so that two tabs do not undo each other.
fn consent_cookie(headers: &HeaderMap) -> Option<&str> {
    let cookies = headers.get_all(COOKIE).iter();
    cookies
        .filter_map(|cookies| cookies.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find(|(name, _)| *name == CONSENT_COOKIE)
        .map(|(_, value)| value)
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Server {
    /// The request, once its client and its redirect URI are proved. Before that an error is
    /// shown here, and never sent to an address that nobody registered.
    #[allow(clippy::result_large_err)] // The handler returns it as it is.
    async fn request(&self, query: Pairs) -> Result<ApprovedRequest, Response> {
        let params = Params::new(query).map_err(IntoResponse::into_response)?;
        let need = |name| params.need(name).map_err(IntoResponse::into_response);
        let request = AuthorizationRequest {
            client_id: need("client_id")?.to_owned(),
            redirect_uri: need("redirect_uri")?.to_owned(),
            scopes: parse_scope(params.get("scope").unwrap_or_default()),
            state: params.get("state").map(str::to_owned),
            code_challenge: params.get("code_challenge").unwrap_or_default().to_owned(),
            code_challenge_method: params.get("code_challenge_method").map(str::to_owned),
            nonce: params.get("nonce").map(str::to_owned),
        };
        let uri = &request.redirect_uri;
        let state = request.state.as_deref();
        let approved = match self.codes.validate(&request).await {
            Ok(approved) => approved,
            Err(AuthorizeError::Store(error)) => return Err(Refusal::server(error).into_response()),
            Err(error) if error.redirectable() => {
                return Err(self.redirect(uri, state, &[("error", error.code())]))
            }
            Err(error) => {
                let unknown = "the client or its redirect_uri is not registered";
                return Err(Refusal::new(error.code(), unknown).into_response());
            }
        };
        let error = match params.get("response_type") {
            Some("code") if !request.scopes.is_empty() => return Ok(approved),
            Some("code") => "invalid_scope",
            Some(_) => "unsupported_response_type",
            None => "invalid_request",
        };
        Err(self.redirect(uri, state, &[("error", error)]))
    }

    fn consent(&self, request: &ApprovedRequest, owner: &Owner, headers: &HeaderMap) -> Response {
        let cookie = match consent_cookie(headers) {
            Some(cookie) => cookie.to_owned(),
            None => match random_hex32() {
                Ok(cookie) => cookie,
                Err(error) => return self.failed(request, error),
            },
        };
        let page = ConsentPage {
            request,
            owner,
            token: &proof(&cookie, owner),
        };
        let mut response = self.accounts.consent(&page);
        let cookie = format!("{CONSENT_COOKIE}={cookie}; Path=/; Secure; HttpOnly; SameSite=Lax");
        let headers = response.headers_mut();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_str(&cookie).expect("hex and ASCII"),
        );
        // A page that another site frames can be clicked without being seen. A page of the
        // application keeps its own policy, and is not framed either.
        headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers
            .entry(CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_static(
                "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
            ));
        response
    }

    fn failed(&self, request: &ApprovedRequest, error: impl std::fmt::Display) -> Response {
        let Refusal { error, .. } = Refusal::server(error);
        self.back(request, &[("error", error)])
    }

    fn back(&self, request: &ApprovedRequest, params: &[(&str, &str)]) -> Response {
        self.redirect(&request.redirect_uri, request.state.as_deref(), params)
    }

    /// Back to the client, with who answered (RFC 9207) and its `state`.
    fn redirect(&self, uri: &str, state: Option<&str>, params: &[(&str, &str)]) -> Response {
        let mut to = uri.to_owned();
        let more = [("iss", Some(self.issuer.issuer())), ("state", state)];
        let more = more
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)));
        for (name, value) in params.iter().copied().chain(more) {
            to.push(if to.contains('?') { '&' } else { '?' });
            to.push_str(name);
            to.push('=');
            to.push_str(&encode(value));
        }
        match HeaderValue::from_str(&to) {
            Ok(to) => (StatusCode::SEE_OTHER, [(LOCATION, to)]).into_response(),
            Err(error) => Refusal::server(error).into_response(),
        }
    }
}

/// Percent-encodes everything but the unreserved characters (RFC 3986).
fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ---- /oauth/token and /oauth/revoke ----

async fn token(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    body: Result<Form<Pairs>, FormRejection>,
) -> Response {
    match server.token(&headers, body).await {
        Ok(issued) => no_store(Json(issued).into_response()),
        Err(refused) => refused.into_response(),
    }
}

async fn revoke(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    body: Result<Form<Pairs>, FormRejection>,
) -> Response {
    match server.revoke(&headers, body).await {
        Ok(()) => no_store(StatusCode::OK.into_response()),
        Err(refused) => refused.into_response(),
    }
}

async fn jwks(State(server): State<Arc<Server>>) -> Response {
    Json(server.issuer.jwks()).into_response()
}

/// Who an access token is for.
struct Bearer<'a> {
    subject: &'a str,
    tenant: Option<&'a str>,
    client_id: Option<&'a str>,
    permissions: &'a [String],
    scopes: &'a BTreeSet<String>,
    expires_at: SystemTime,
}

impl Server {
    async fn token(
        &self,
        headers: &HeaderMap,
        body: Result<Form<Pairs>, FormRejection>,
    ) -> Result<serde_json::Value, Refusal> {
        let params = form(body)?;
        match params.need("grant_type")? {
            "authorization_code" => self.redeem(headers, &params).await,
            "refresh_token" => self.refresh(headers, &params).await,
            "client_credentials" => self.machine(headers, &params).await,
            TOKEN_EXCHANGE => self.exchange(&params).await,
            _ => Err(Refusal::new(
                "unsupported_grant_type",
                "this grant is not served",
            )),
        }
    }

    async fn redeem(
        &self,
        headers: &HeaderMap,
        params: &Params,
    ) -> Result<serde_json::Value, Refusal> {
        let (client_id, secret) = credentials(headers, params)?;
        let code = params.need("code")?;
        let redirect_uri = params.need("redirect_uri")?;
        let verifier = params.need("code_verifier")?;
        let redeemed = self
            .codes
            .redeem(code, &client_id, secret.as_deref(), redirect_uri, verifier)
            .await;
        let grant = match redeemed {
            Ok(grant) => grant,
            Err(RedeemError::Store(error)) => return Err(Refusal::server(error)),
            Err(RedeemError::ClientAuthFailed) => return Err(Refusal::client()),
            Err(RedeemError::CodeReused) => {
                // Two parties held the code, so the session it opened may be the thief's.
                let opened = self.grants.find_by_code(&digest(code)).await;
                if let Some(grant) = opened.map_err(Refusal::server)? {
                    tracing::warn!(client_id, "an authorization code was used twice");
                    let ended = self.sessions.revoke(grant.family_id).await;
                    ended.map_err(Refusal::server)?;
                }
                return Err(Refusal::grant());
            }
            Err(error) => {
                tracing::info!(client_id, %error, "an authorization code was refused");
                return Err(Refusal::grant());
            }
        };
        let owner = Owner {
            subject: grant.subject,
            tenant: grant.tenant,
        };
        let permissions = self.permissions(&owner, &grant.scopes).await?;
        let permissions = permissions.ok_or_else(Refusal::grant)?;
        let pair = self
            .sessions
            .issue(&owner.subject, owner.tenant.as_deref(), None)
            .await
            .map_err(Refusal::server)?;
        let session = RefreshGrant {
            family_id: pair.family_id,
            client_id: grant.client_id,
            scopes: grant.scopes,
            code_hash: digest(code),
            expires_at: self.clock.now() + self.sessions.policy().session_lifetime,
        };
        // Without its grant the session is of no use to anybody: no refresh finds it.
        let kept = self.grants.insert(&session).await;
        kept.map_err(Refusal::server)?;
        let mut issued = self.mint(&Bearer {
            subject: &owner.subject,
            tenant: owner.tenant.as_deref(),
            client_id: Some(&session.client_id),
            permissions: &permissions,
            scopes: &session.scopes,
            expires_at: pair.access_expires_at,
        })?;
        issued["refresh_token"] = pair.refresh_token.into();
        Ok(issued)
    }

    async fn refresh(
        &self,
        headers: &HeaderMap,
        params: &Params,
    ) -> Result<serde_json::Value, Refusal> {
        let client = self.client(headers, params).await?;
        let presented = params.need("refresh_token")?;
        // Everything that can refuse comes before the rotation, which spends the token.
        let (session, grant) = self
            .session(presented, &client)
            .await?
            .ok_or_else(Refusal::grant)?;
        let mut scopes = parse_scope(params.get("scope").unwrap_or_default());
        if !scopes.is_subset(&grant.scopes) {
            return Err(Refusal::new("invalid_scope", "more than was granted"));
        }
        if scopes.is_empty() {
            scopes = grant.scopes;
        }
        // A scope taken from the client since then is taken from its sessions too.
        scopes.retain(|scope| client.scopes.contains(scope));
        let owner = Owner {
            subject: session.subject,
            tenant: session.tenant,
        };
        let Some(permissions) = self.permissions(&owner, &scopes).await? else {
            let ended = self.sessions.revoke(session.family_id).await;
            ended.map_err(Refusal::server)?;
            return Err(Refusal::grant());
        };
        let pair = match self.sessions.rotate(presented).await {
            Ok(pair) => pair,
            Err(error @ (RefreshError::Store(_) | RefreshError::Entropy)) => {
                return Err(Refusal::server(error))
            }
            Err(error) => {
                tracing::warn!(client_id = client.client_id, %error, "a refresh was refused");
                return Err(Refusal::grant());
            }
        };
        let mut issued = self.mint(&Bearer {
            subject: &owner.subject,
            tenant: owner.tenant.as_deref(),
            client_id: Some(&client.client_id),
            permissions: &permissions,
            scopes: &scopes,
            expires_at: pair.access_expires_at,
        })?;
        issued["refresh_token"] = pair.refresh_token.into();
        Ok(issued)
    }

    /// `client_credentials`: a service as itself. Its subject starts with `client:`, so it is
    /// never taken for a person. A client that signs people in has a redirect URI, and its
    /// scopes are what **they** may approve: it does not get them for itself.
    async fn machine(
        &self,
        headers: &HeaderMap,
        params: &Params,
    ) -> Result<serde_json::Value, Refusal> {
        let (client_id, secret) = credentials(headers, params)?;
        let secret = secret.ok_or_else(Refusal::client)?;
        if !self.client(headers, params).await?.redirect_uris.is_empty() {
            let refused = "a client with a redirect_uri acts for people";
            return Err(Refusal::new("unauthorized_client", refused));
        }
        let scope = params.get("scope").unwrap_or_default();
        let granted = client_credentials(self.codes.clients(), &client_id, &secret, scope).await;
        let grant = granted.map_err(|error| match error {
            ClientCredentialsError::Store(error) => Refusal::server(error),
            ClientCredentialsError::ClientAuthFailed => Refusal::client(),
            error => Refusal::new(error.code(), "the client is not registered for it"),
        })?;
        let permissions: Vec<String> = grant.scopes.iter().cloned().collect();
        self.mint(&Bearer {
            subject: &format!("client:{}", grant.client_id),
            tenant: None,
            client_id: Some(&grant.client_id),
            permissions: &permissions,
            scopes: &grant.scopes,
            expires_at: self.access_expiry(),
        })
    }

    /// Token exchange (RFC 8693). The presented token is the credential, so there is no client.
    async fn exchange(&self, params: &Params) -> Result<serde_json::Value, Refusal> {
        let unsupported = Refusal::new("unsupported_grant_type", "this grant is not served");
        let workloads = self.workloads.as_ref().ok_or(unsupported)?;
        if !matches!(params.need("subject_token_type")?, JWT | ID_TOKEN) {
            return Err(Refusal::request("subject_token_type is not a JWT"));
        }
        if !matches!(
            params.get("requested_token_type"),
            None | Some(ACCESS_TOKEN | JWT)
        ) {
            return Err(Refusal::request("only an access token is issued"));
        }
        if params.get("actor_token").is_some() {
            return Err(Refusal::request("actor_token is not supported"));
        }
        let other = |audience| audience != self.issuer.audience();
        if params.get("audience").is_some_and(other) || params.get("resource").is_some() {
            return Err(Refusal::new("invalid_target", "no token for that target"));
        }
        let verified = workloads.verify(params.need("subject_token")?).await;
        let workload = verified.map_err(Refusal::server)?;
        // RFC 8693, 2.2.2: a token that is not acceptable is an `invalid_request`.
        let workload = workload.ok_or(Refusal::request("the subject token is not trusted"))?;
        let principal = workload.principal;
        let mut scopes = parse_scope(params.get("scope").unwrap_or_default());
        if scopes.is_empty() {
            scopes = principal.permissions.iter().cloned().collect();
        }
        if !scopes.iter().all(|scope| principal.has(scope)) {
            return Err(Refusal::new("invalid_scope", "more than the trust gives"));
        }
        let permissions: Vec<String> = scopes.iter().cloned().collect();
        let mut issued = self.mint(&Bearer {
            subject: &principal.subject,
            tenant: principal.tenant.as_deref(),
            client_id: None,
            permissions: &permissions,
            scopes: &scopes,
            expires_at: self.access_expiry().min(workload.expires_at),
        })?;
        issued["issued_token_type"] = ACCESS_TOKEN.into();
        Ok(issued)
    }

    /// RFC 7009. A token that nobody knows is a success: it is not valid, which was the wish.
    async fn revoke(
        &self,
        headers: &HeaderMap,
        body: Result<Form<Pairs>, FormRejection>,
    ) -> Result<(), Refusal> {
        let params = form(body)?;
        let client = self.client(headers, &params).await?;
        let presented = params.need("token")?;
        if presented.contains('.') {
            let refused = "an access token is not revoked: it expires";
            return Err(Refusal::new("unsupported_token_type", refused));
        }
        if let Some((session, _)) = self.session(presented, &client).await? {
            let ended = self.sessions.revoke(session.family_id).await;
            ended.map_err(Refusal::server)?;
        }
        Ok(())
    }

    /// The session of a refresh token of `client`. `None` for the token of another client, and
    /// that attempt changes nothing: it must not spend or end what is not its own.
    async fn session(
        &self,
        presented: &str,
        client: &Client,
    ) -> Result<Option<(RefreshTokenRecord, RefreshGrant)>, Refusal> {
        let found = self.sessions.find(presented).await;
        let Some(session) = found.map_err(Refusal::server)? else {
            return Ok(None);
        };
        let grant = self.grants.find(session.family_id).await;
        let grant = grant.map_err(Refusal::server)?;
        let grant = grant.filter(|grant| grant.client_id == client.client_id);
        Ok(grant.map(|grant| (session, grant)))
    }

    /// The client that sent the request, authenticated as its registration asks.
    async fn client(&self, headers: &HeaderMap, params: &Params) -> Result<Client, Refusal> {
        let (client_id, secret) = credentials(headers, params)?;
        let client = self.codes.clients().find(&client_id).await;
        let client = client.map_err(Refusal::server)?;
        let proved = |client: &Client| match (&client.kind, &secret) {
            (ClientKind::Confidential { .. }, Some(secret)) => client.authenticates_with(secret),
            (ClientKind::Public, None) => true,
            _ => false,
        };
        client.filter(proved).ok_or_else(Refusal::client)
    }

    async fn permissions(
        &self,
        owner: &Owner,
        scopes: &BTreeSet<String>,
    ) -> Result<Option<Vec<String>>, Refusal> {
        let permissions = self.accounts.permissions(owner, scopes).await;
        permissions.map_err(|error: BoxError| Refusal::server(error))
    }

    fn access_expiry(&self) -> SystemTime {
        self.clock.now() + self.sessions.policy().access_ttl
    }

    fn mint(&self, bearer: &Bearer<'_>) -> Result<serde_json::Value, Refusal> {
        let scope: Vec<&str> = bearer.scopes.iter().map(String::as_str).collect();
        let scope = scope.join(" ");
        let access_token = self
            .issuer
            .sign(
                bearer.subject,
                bearer.tenant,
                bearer.permissions,
                bearer.expires_at,
                &[("client_id", bearer.client_id), ("scope", Some(&scope))],
            )
            .map_err(Refusal::server)?;
        let left = bearer.expires_at.duration_since(self.clock.now());
        Ok(json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": left.unwrap_or(Duration::ZERO).as_secs(),
            "scope": scope,
        }))
    }
}

/// The client and its secret, from `Authorization: Basic` or the form, but not from both
/// (RFC 6749, 2.3).
fn credentials(headers: &HeaderMap, params: &Params) -> Result<(String, Option<String>), Refusal> {
    let Some(header) = headers.get(AUTHORIZATION) else {
        let secret = params.get("client_secret").map(str::to_owned);
        return Ok((params.need("client_id")?.to_owned(), secret));
    };
    if params.get("client_secret").is_some() {
        return Err(Refusal::request("the client authenticated in two ways"));
    }
    let (id, secret) = basic(header).ok_or_else(Refusal::client)?;
    if params.get("client_id").is_some_and(|named| named != id) {
        return Err(Refusal::request(
            "client_id is not the one that authenticated",
        ));
    }
    Ok((id, Some(secret)))
}

fn basic(header: &HeaderValue) -> Option<(String, String)> {
    let (scheme, encoded) = header.to_str().ok()?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim());
    let decoded = String::from_utf8(decoded.ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    Some((decode(id)?, decode(secret)?))
}

/// The form encoding of the two halves of `Basic` (RFC 6749, 2.3.1).
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = char::from(rest.next()?).to_digit(16)?;
                let low = char::from(rest.next()?).to_digit(16)?;
                u8::try_from(high * 16 + low).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(bytes).ok()
}
