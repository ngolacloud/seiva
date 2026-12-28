//! The endpoints of the authorization server (ADR 0038).

#![cfg(all(feature = "oauth-server", feature = "testing"))]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Router;
use base64::Engine as _;
use seiva::identity::{
    AccessTokenIssuer, Authenticator, JwtAuthenticator, Principal, RefreshPolicy, RefreshTokens,
};
use seiva::oauth::testing::{InMemoryClientStore, InMemoryCodeStore, InMemoryRefreshGrantStore};
use seiva::oauth::{
    challenge_for, Accounts, Client, ConsentPage, OAuthServer, OAuthStores, Owner, TrustedWorkloads,
};
use seiva_core::ports::{Clock, PortResult};
use seiva_core::testing::InMemoryRefreshTokenStore;
use serde_json::Value;
use tower::ServiceExt;

const KEY: &[u8] = include_bytes!("fixtures/identity/ec_private_key.pem");
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const BACK: &str = "https://app.example.com/back?x=1";
const FORM: &str = "application/x-www-form-urlencoded";

/// Ana is signed in with the cookie `who=ana`, and Bob with `who=bob`. `may` is what they may do
/// now. With `page`, the application has a consent page of its own.
struct People {
    page: bool,
    may: Mutex<Option<Vec<&'static str>>>,
}

#[async_trait::async_trait]
impl Accounts for People {
    async fn signed_in(&self, headers: &HeaderMap) -> PortResult<Option<Owner>> {
        let cookies = headers.get("cookie").and_then(|c| c.to_str().ok());
        let who = |name: &str| cookies.is_some_and(|cookies| cookies.contains(name));
        let subject = match (who("who=ana"), who("who=bob")) {
            (true, _) => "ana<b>",
            (_, true) => "bob",
            _ => return Ok(None),
        };
        Ok(Some(Owner {
            subject: subject.to_owned(),
            tenant: Some("acme".to_owned()),
        }))
    }
    fn sign_in(&self, return_to: &str) -> Response {
        assert!(return_to.starts_with("/oauth/authorize?"));
        Redirect::to("/login").into_response()
    }
    async fn permissions(
        &self,
        _: &Owner,
        scopes: &BTreeSet<String>,
    ) -> PortResult<Option<Vec<String>>> {
        let may = self.may.lock().unwrap().clone();
        let within = |may: Vec<&str>| {
            let may = may.into_iter().filter(|p| scopes.contains(*p));
            may.map(str::to_owned).collect()
        };
        Ok(may.map(within))
    }
    fn consent(&self, page: &ConsentPage<'_>) -> Response {
        if self.page {
            return format!("our page: {}", page.token).into_response();
        }
        Html(page.html()).into_response()
    }
}

struct Now;
impl Clock for Now {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

struct App {
    router: Router,
    people: Arc<People>,
    sessions: InMemoryRefreshTokenStore,
}

fn issuer(name: &str, audience: &str) -> AccessTokenIssuer {
    AccessTokenIssuer::from_ec_pem(KEY, name, audience).unwrap()
}

fn app() -> App {
    build(InMemoryClientStore::new(), false, true)
}

fn build(clients: InMemoryClientStore, page: bool, trusting: bool) -> App {
    let people = Arc::new(People {
        page,
        may: Mutex::new(Some(vec!["notes.read", "notes.write", "admin"])),
    });
    let client = |client: Client| {
        client
            .with_redirect_uri(BACK)
            .with_scope("notes.read")
            .with_scope("notes.write")
    };
    let clients = clients
        .with(client(Client::public("cli", "The <CLI>")))
        .with(client(Client::public("other", "Other")))
        .with(client(Client::confidential("web", "Web", "s3cret +%")))
        .with(Client::confidential("job", "Job", "s3cret +%").with_scope("notes.read"));
    let sessions = InMemoryRefreshTokenStore::default();
    let stores = OAuthStores {
        clients: Arc::new(clients),
        codes: Arc::new(InMemoryCodeStore::new()),
        sessions: Arc::new(sessions.clone()),
        grants: Arc::new(InMemoryRefreshGrantStore::default()),
    };
    let ci = Arc::new(issuer("https://ci.example", "https://id.example").authenticator());
    let trust = TrustedWorkloads::default().trust(
        ci,
        "repo:acme/shop:main",
        Principal::in_tenant("ci:shop", "acme", ["releases.create", "releases.read"]),
    );
    let mut server = OAuthServer::new(stores, issuer("https://id.example", "api"), people.clone());
    if trusting {
        server = server.trusting(Arc::new(trust));
    }
    let router = server.router();
    App {
        router,
        people,
        sessions,
    }
}

fn encode(pairs: &[(&str, &str)]) -> String {
    let byte = |b: u8| match b {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => char::from(b).to_string(),
        _ => format!("%{b:02X}"),
    };
    let text = |s: &str| s.bytes().map(byte).collect::<String>();
    let pairs = pairs
        .iter()
        .map(|(n, v)| format!("{}={}", text(n), text(v)));
    pairs.collect::<Vec<_>>().join("&")
}

fn verifier() -> JwtAuthenticator {
    issuer("https://id.example", "api").authenticator()
}

async fn text(response: Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    String::from_utf8(bytes.unwrap().to_vec()).unwrap()
}

impl App {
    async fn send(&self, request: axum::http::request::Builder, body: String) -> Response {
        let request = request.header("content-type", FORM);
        let request = request.body(Body::from(body)).unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn post(&self, path: &str, pairs: &[(&str, &str)]) -> (u16, Value) {
        let response = self.send(Request::post(path), encode(pairs)).await;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let status = response.status().as_u16();
        let body = text(response).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    /// The whole flow of a person: the page, the approval and the code.
    async fn code(&self, client: &str) -> String {
        let query = ask(client, &[]);
        let page = Request::get(&query).header("cookie", "who=ana");
        let page = self.send(page, String::new()).await;
        assert_eq!(page.status(), 200);
        let cookie = page.headers()["set-cookie"].to_str().unwrap().to_owned();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        let html = text(page).await;
        let (_, token) = html.split_once("name=\"consent\" value=\"").unwrap();
        let token = token[..64].to_owned();
        let answer = Request::post(&query).header("cookie", format!("who=ana; {cookie}"));
        let form = encode(&[("consent", &token), ("decision", "approve")]);
        let to = location(&self.send(answer, form).await);
        let rest = to.strip_prefix(&format!("{BACK}&code=")).expect(&to);
        let (code, rest) = rest.split_once('&').unwrap();
        assert_eq!(rest, "iss=https%3A%2F%2Fid.example&state=a%26b");
        code.to_owned()
    }

    async fn redeem(&self, client: &str, code: &str) -> (u16, Value) {
        self.redeem_with(client, code, VERIFIER).await
    }

    async fn redeem_with(&self, client: &str, code: &str, verifier: &str) -> (u16, Value) {
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", client),
            ("code", code),
            ("redirect_uri", BACK),
            ("code_verifier", verifier),
        ];
        self.post("/oauth/token", &form).await
    }

    async fn sign_in(&self, client: &str) -> (String, Value) {
        let code = self.code(client).await;
        let (status, tokens) = self.redeem(client, &code).await;
        assert_eq!(status, 200, "{tokens}");
        (code, tokens)
    }

    async fn refresh(&self, client: &str, tokens: &Value, scope: &str) -> (u16, Value) {
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
            ("scope", scope),
        ];
        self.post("/oauth/token", &form).await
    }
}

/// The authorization request of `client`, with some parameters changed.
fn ask(client: &str, change: &[(&str, &str)]) -> String {
    let challenge = challenge_for(VERIFIER);
    let mut pairs = vec![
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", BACK),
        ("scope", "notes.read notes.write"),
        ("state", "a&b"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    for (name, value) in change {
        pairs.retain(|(n, _)| n != name);
        pairs.push((name, value));
    }
    format!("/oauth/authorize?{}", encode(&pairs))
}

fn location(response: &Response) -> String {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()["location"].to_str().unwrap().to_owned()
}

fn who(tokens: &Value) -> Principal {
    let token = tokens["access_token"].as_str().unwrap();
    verifier().authenticate(token).unwrap()
}

fn error(answer: &(u16, Value)) -> (u16, &str) {
    (answer.0, answer.1["error"].as_str().unwrap_or_default())
}

#[tokio::test]
async fn a_person_signs_in_and_the_application_gets_a_token() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    let ana = who(&tokens);
    assert_eq!(ana.subject, "ana<b>");
    assert_eq!(ana.tenant.as_deref(), Some("acme"));
    // She may also do `admin`, and the application did not ask for it.
    assert!(ana.has("notes.write") && !ana.has("admin"));
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["scope"], "notes.read notes.write");
    assert!((899..=900).contains(&tokens["expires_in"].as_u64().unwrap()));
}

#[tokio::test]
async fn the_page_is_escaped_not_framed_and_for_people_who_signed_in() {
    let app = app();
    let nobody = app.send(Request::get(ask("cli", &[])), String::new()).await;
    assert_eq!(location(&nobody), "/login");
    let page = Request::get(ask("cli", &[])).header("cookie", "who=ana");
    let page = app.send(page, String::new()).await;
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'"));
    let cookie = page.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Lax"));
    let html = text(page).await;
    assert!(html.contains("The &lt;CLI&gt;") && html.contains("ana&lt;b&gt;"));
    assert!(!html.contains("<CLI>") && !html.contains("ana<b>"));
}

#[tokio::test]
async fn another_site_cannot_approve() {
    let app = app();
    let approve = |consent: &str| encode(&[("consent", consent), ("decision", "approve")]);
    let guess = "a".repeat(64);
    let cookie = format!("who=ana; __Host-seiva-consent={}", "b".repeat(64));
    for (cookie, form) in [
        ("who=ana", approve(&guess)),
        ("who=ana", encode(&[("decision", "approve")])),
        ("who=ana; __Host-seiva-consent=", approve("")),
        (&*cookie, approve(&guess)),
    ] {
        let request = Request::post(ask("cli", &[])).header("cookie", cookie);
        assert_eq!(app.send(request, form).await.status(), 403, "{cookie}");
    }
    let cookie = format!("who=ana; __Host-seiva-consent={guess}");
    let request = Request::post(ask("cli", &[])).header("cookie", cookie);
    let denied = app.send(request, encode(&[("consent", &guess)])).await;
    assert!(location(&denied).starts_with(&format!("{BACK}&error=access_denied&")));
}

#[tokio::test]
async fn an_error_goes_only_to_a_registered_address() {
    let app = app();
    let twice = format!("{}&scope=admin", ask("cli", &[]));
    for uri in [
        ask("nobody", &[]),
        ask("cli", &[("redirect_uri", "https://evil.example/")]),
        ask("cli", &[("redirect_uri", "")]),
        twice,
    ] {
        let answer = app.send(Request::get(&uri), String::new()).await;
        assert_eq!(answer.status(), 400, "{uri}");
        assert!(!answer.headers().contains_key("location"));
    }
    for (name, value, error) in [
        ("scope", "admin", "invalid_scope"),
        ("scope", "", "invalid_scope"),
        ("response_type", "token", "unsupported_response_type"),
        ("response_type", "", "invalid_request"),
        ("code_challenge_method", "plain", "invalid_request"),
    ] {
        let uri = ask("cli", &[(name, value)]);
        let to = location(&app.send(Request::get(uri), String::new()).await);
        assert!(to.starts_with(&format!("{BACK}&error={error}&")), "{to}");
    }
}

#[tokio::test]
async fn a_refresh_rotates_and_a_second_use_ends_the_session() {
    let app = app();
    let (_, first) = app.sign_in("cli").await;
    let (status, second) = app.refresh("cli", &first, "").await;
    assert_eq!(status, 200, "{second}");
    assert_ne!(first["refresh_token"], second["refresh_token"]);
    assert!(who(&second).has("notes.write"));
    let (_, less) = app.refresh("cli", &second, "notes.read").await;
    assert!(who(&less).has("notes.read") && !who(&less).has("notes.write"));
    // Less once is not less for ever, and more is never given.
    let more = app.refresh("cli", &less, "notes.read admin").await;
    assert_eq!(error(&more), (400, "invalid_scope"));
    let (_, all) = app.refresh("cli", &less, "").await;
    assert!(who(&all).has("notes.write"));
    let reused = app.refresh("cli", &first, "").await;
    assert_eq!(error(&reused), (400, "invalid_grant"));
    let ended = app.refresh("cli", &all, "").await;
    assert_eq!(error(&ended), (400, "invalid_grant"));
}

#[tokio::test]
async fn a_token_serves_only_the_client_it_was_issued_to() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    let stolen = app.refresh("other", &tokens, "").await;
    assert_eq!(error(&stolen), (400, "invalid_grant"));
    let token = tokens["refresh_token"].as_str().unwrap();
    let revoke = [("client_id", "other"), ("token", token)];
    assert_eq!(app.post("/oauth/revoke", &revoke).await.0, 200);
    // Neither attempt spent it, nor ended the session of its owner.
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 200);
}

/// One store, two doors: a token of one must not open the other.
#[tokio::test]
async fn the_login_of_the_application_and_oauth_do_not_take_each_others_tokens() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    let login = RefreshTokens::new(app.sessions.clone(), Now, RefreshPolicy::default());
    let token = tokens["refresh_token"].as_str().unwrap();
    assert!(login.rotate(token).await.is_err());
    let session = login.issue("ana<b>", Some("acme"), None).await.unwrap();
    let session = serde_json::json!({ "refresh_token": session.refresh_token });
    let refused = app.refresh("cli", &session, "").await;
    assert_eq!(error(&refused), (400, "invalid_grant"));
    // Signing her out everywhere ends both.
    assert_eq!(login.revoke_all("ana<b>").await.unwrap(), 2);
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 400);
}

#[tokio::test]
async fn a_withdrawn_permission_ends_at_the_next_refresh() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    *app.people.may.lock().unwrap() = Some(vec!["notes.read"]);
    let (_, tokens) = app.refresh("cli", &tokens, "").await;
    assert!(!who(&tokens).has("notes.write"));
    *app.people.may.lock().unwrap() = None;
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 400);
    *app.people.may.lock().unwrap() = Some(vec!["notes.read"]);
    // The account was closed, and the session with it.
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 400);
}

#[tokio::test]
async fn a_code_used_twice_ends_the_session_it_opened() {
    let app = app();
    let (code, tokens) = app.sign_in("cli").await;
    // Whoever only read the code, in a log or in the history of a browser, ends nothing.
    let guess = "a".repeat(43);
    for (client, verifier) in [("cli", &*guess), ("other", VERIFIER)] {
        let refused = app.redeem_with(client, &code, verifier).await;
        assert_eq!(error(&refused), (400, "invalid_grant"));
    }
    let (_, tokens) = app.refresh("cli", &tokens, "").await;
    assert!(tokens["refresh_token"].is_string(), "the session ended");
    let again = app.redeem("cli", &code).await;
    assert_eq!(error(&again), (400, "invalid_grant"));
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 400);
}

#[tokio::test]
async fn a_revoked_session_is_over() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    let revoke = |token: &Value| {
        let token = token.as_str().unwrap().to_owned();
        let app = &app;
        async move {
            let form = [("client_id", "cli"), ("token", &*token)];
            app.post("/oauth/revoke", &form).await
        }
    };
    assert_eq!(revoke(&tokens["refresh_token"]).await.0, 200);
    assert_eq!(app.refresh("cli", &tokens, "").await.0, 400);
    assert_eq!(revoke(&Value::from("unknown")).await.0, 200);
    let access = revoke(&tokens["access_token"]).await;
    assert_eq!(error(&access), (400, "unsupported_token_type"));
}

#[tokio::test]
async fn a_confidential_client_proves_its_secret() {
    let app = app();
    let ask = |secret: Option<&'static str>, basic: Option<&'static str>| {
        let mut form = vec![
            ("grant_type", "client_credentials"),
            ("scope", "notes.read"),
        ];
        let mut request = Request::post("/oauth/token");
        if let Some(basic) = basic {
            let encoded = base64::engine::general_purpose::STANDARD.encode(basic);
            request = request.header("authorization", format!("Basic {encoded}"));
        } else {
            form.push(("client_id", "job"));
        }
        form.extend(secret.map(|secret| ("client_secret", secret)));
        let app = &app;
        async move {
            let response = app.send(request, encode(&form)).await;
            let challenge = response.headers().contains_key("www-authenticate");
            let status = response.status().as_u16();
            assert_eq!(challenge, status == 401);
            (
                status,
                serde_json::from_str::<Value>(&text(response).await).unwrap(),
            )
        }
    };
    for (secret, basic) in [(Some("s3cret +%"), None), (None, Some("job:s3cret+%2B%25"))] {
        let (status, tokens) = ask(secret, basic).await;
        assert_eq!(status, 200, "{tokens}");
        let job = who(&tokens);
        // A machine is never taken for a person called `job`.
        assert_eq!((job.subject.as_str(), job.tenant), ("client:job", None));
        assert!(tokens.get("refresh_token").is_none());
    }
    for (secret, basic, status) in [
        (Some("wrong"), None, 401),
        (None, None, 401),
        (None, Some("job:wrong"), 401),
        (Some("s3cret +%"), Some("job:s3cret+%2B%25"), 400),
    ] {
        assert_eq!(ask(secret, basic).await.0, status, "{secret:?} {basic:?}");
    }
    // `web` signs people in: what they may approve is not for itself.
    let (status, refused) = ask(None, Some("web:s3cret+%2B%25")).await;
    assert_eq!(error(&(status, refused)), (400, "unauthorized_client"));
    let public = [("grant_type", "client_credentials"), ("client_id", "cli")];
    let public = app.post("/oauth/token", &public).await;
    assert_eq!(error(&public), (401, "invalid_client"));
}

#[tokio::test]
async fn a_ci_job_exchanges_its_token_for_a_short_one() {
    let app = app();
    let theirs = |name: &str, audience: &str, subject: &str, seconds: u64| {
        let mut pair = seiva::identity::IssuedPair {
            refresh_token: String::new(),
            refresh_id: seiva_core::ports::Id([0; 16]),
            family_id: seiva_core::ports::Id([0; 16]),
            refresh_expires_at: SystemTime::now(),
            access_expires_at: SystemTime::now() + Duration::from_secs(seconds),
            subject: subject.to_owned(),
            tenant: Some("evil".to_owned()),
            retried: false,
        };
        pair.tenant = Some("evil".to_owned());
        issuer(name, audience)
            .mint(&pair, &["admin".to_owned()])
            .unwrap()
    };
    let exchange = |token: String, more: Vec<(&'static str, &'static str)>| {
        let app = &app;
        async move {
            let mut form = vec![
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:token-exchange",
                ),
                (
                    "subject_token_type",
                    "urn:ietf:params:oauth:token-type:id_token",
                ),
                ("subject_token", &*token),
            ];
            form.extend(more);
            app.post("/oauth/token", &form).await
        }
    };
    let (ci, us, main) = (
        "https://ci.example",
        "https://id.example",
        "repo:acme/shop:main",
    );
    let (status, tokens) = exchange(theirs(ci, us, main, 120), vec![]).await;
    assert_eq!(status, 200, "{tokens}");
    // Who it is and what it may do come from the trust, and not from the token.
    let job = who(&tokens);
    assert_eq!(
        (job.subject.as_str(), job.tenant.as_deref()),
        ("ci:shop", Some("acme"))
    );
    assert!(job.has("releases.create") && !job.has("admin"));
    assert!(tokens["expires_in"].as_u64().unwrap() <= 120);
    assert!(tokens.get("refresh_token").is_none());
    let less = exchange(theirs(ci, us, main, 120), vec![("scope", "releases.read")]).await;
    assert!(!who(&less.1).has("releases.create"));
    for token in [
        theirs(ci, us, "repo:acme/shop:main2", 120),
        theirs(ci, us, "repo:evil/shop:main", 120),
        theirs(ci, "https://other.example", main, 120),
        theirs("https://evil.example", us, main, 120),
    ] {
        let refused = exchange(token, vec![]).await;
        assert_eq!(error(&refused), (400, "invalid_request"));
    }
    for (more, wanted) in [
        (("scope", "admin"), "invalid_scope"),
        (("audience", "elsewhere"), "invalid_target"),
        (("actor_token", "x"), "invalid_request"),
    ] {
        let refused = exchange(theirs(ci, us, main, 120), vec![more]).await;
        assert_eq!(error(&refused), (400, wanted));
    }
}

#[tokio::test]
async fn the_keys_verify_the_tokens() {
    let app = app();
    let (_, tokens) = app.sign_in("cli").await;
    let keys = app
        .send(Request::get("/oauth/jwks.json"), String::new())
        .await;
    let keys = text(keys).await;
    assert!(!keys.contains("\"d\""), "a private key");
    let keys = serde_json::from_str(&keys).unwrap();
    let verifier = JwtAuthenticator::new(keys, "https://id.example", "api");
    let token = tokens["access_token"].as_str().unwrap();
    assert!(verifier.authenticate(token).is_ok());
}

/// Tab 1 shows Ana's page, and then Bob signs in on tab 2.
#[tokio::test]
async fn a_page_left_open_does_not_approve_for_the_next_person() {
    let app = app();
    let page = Request::get(ask("cli", &[])).header("cookie", "who=ana");
    let page = app.send(page, String::new()).await;
    let cookie = page.headers()["set-cookie"].to_str().unwrap().to_owned();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let html = text(page).await;
    let (_, token) = html.split_once("name=\"consent\" value=\"").unwrap();
    let form = encode(&[("consent", &token[..64]), ("decision", "approve")]);
    for (who, status) in [("bob", 403), ("ana", 303)] {
        let cookies = format!("who={who}; {cookie}");
        let answer = Request::post(ask("cli", &[])).header("cookie", cookies);
        let answer = app.send(answer, form.clone()).await;
        assert_eq!(answer.status(), status, "{who}");
    }
}

#[tokio::test]
async fn a_scope_taken_from_the_client_is_taken_from_its_sessions() {
    let clients = InMemoryClientStore::new();
    let app = build(clients.clone(), false, true);
    let (_, tokens) = app.sign_in("cli").await;
    let less = Client::public("cli", "The CLI").with_scope("notes.read");
    let _ = clients.with(less);
    let (_, tokens) = app.refresh("cli", &tokens, "").await;
    assert_eq!(tokens["scope"], "notes.read");
    assert!(!who(&tokens).has("notes.write"));
}

#[tokio::test]
async fn a_page_of_the_application_is_not_framed_either() {
    let app = build(InMemoryClientStore::new(), true, true);
    let page = Request::get(ask("cli", &[])).header("cookie", "who=ana");
    let page = app.send(page, String::new()).await;
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'"));
    assert!(text(page).await.starts_with("our page: "));
}

#[tokio::test]
async fn nothing_is_exchanged_until_somebody_is_trusted() {
    let app = build(InMemoryClientStore::new(), false, false);
    let form = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token_type", "urn:ietf:params:oauth:token-type:jwt"),
        ("subject_token", "x"),
    ];
    let refused = app.post("/oauth/token", &form).await;
    assert_eq!(error(&refused), (400, "unsupported_grant_type"));
}
