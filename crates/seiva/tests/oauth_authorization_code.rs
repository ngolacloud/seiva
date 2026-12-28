//! ADR 0038, first slice: the client registry, PKCE and the single-use code.

#![cfg(all(feature = "oauth", feature = "testing"))]

use std::collections::BTreeSet;
use std::time::Duration;

use seiva::oauth::testing::{InMemoryClientStore, InMemoryCodeStore};
use seiva::oauth::{
    challenge_for, AuthorizationRequest, AuthorizationServer, AuthorizeError, Client,
    PkceChallenge, PkceError, RedeemError,
};
use seiva_core::testing::FixedClock;

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const REDIRECT: &str = "https://app.example.com/callback";

fn scopes(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn public_client() -> Client {
    Client::public("app", "Example App")
        .with_redirect_uri(REDIRECT)
        .with_scope("profile")
        .with_scope("invoices.read")
}

type Server = AuthorizationServer<InMemoryClientStore, InMemoryCodeStore, FixedClock>;

fn server(client: Client) -> (Server, InMemoryCodeStore, FixedClock) {
    let codes = InMemoryCodeStore::new();
    let clock = FixedClock::at_unix_secs(1_700_000_000);
    let srv = AuthorizationServer::new(
        InMemoryClientStore::new().with(client),
        codes.clone(),
        clock.clone(),
    );
    (srv, codes, clock)
}

fn request() -> AuthorizationRequest {
    AuthorizationRequest {
        client_id: "app".to_owned(),
        redirect_uri: REDIRECT.to_owned(),
        scopes: scopes(&["profile"]),
        state: Some("xyz".to_owned()),
        code_challenge: challenge_for(VERIFIER),
        code_challenge_method: Some("S256".to_owned()),
        nonce: None,
    }
}

#[test]
fn pkce_s256_is_the_only_method() {
    let challenge = challenge_for(VERIFIER);
    assert!(PkceChallenge::new(&challenge, Some("S256")).is_ok());
    assert_eq!(
        PkceChallenge::new(&challenge, Some("plain")).unwrap_err(),
        PkceError::MethodNotS256,
        "OAuth 2.1 removed `plain`, and `plain` is replayable by anyone who sees the request"
    );
    assert_eq!(
        PkceChallenge::new(&challenge, None).unwrap_err(),
        PkceError::MethodNotS256
    );
    assert_eq!(
        PkceChallenge::new("", Some("S256")).unwrap_err(),
        PkceError::ChallengeMissing
    );
    assert_eq!(
        PkceChallenge::new("not-a-digest", Some("S256")).unwrap_err(),
        PkceError::ChallengeMalformed
    );
}

#[test]
fn a_verifier_outside_rfc_7636_is_refused_rather_than_hashed() {
    let challenge = PkceChallenge::new(&challenge_for(VERIFIER), Some("S256")).unwrap();

    assert_eq!(
        challenge.verify("short").unwrap_err(),
        PkceError::VerifierLength(5)
    );
    assert_eq!(
        challenge.verify(&"a".repeat(129)).unwrap_err(),
        PkceError::VerifierLength(129)
    );
    assert_eq!(
        challenge.verify(&format!("{VERIFIER}/")).unwrap_err(),
        PkceError::VerifierCharset,
        "`/` is outside the unreserved set"
    );
    // Well-formed but wrong is `Ok(false)`, not an error: the difference matters
    // because only one of them is a client bug.
    assert!(!challenge.verify(&"a".repeat(43)).unwrap());
    assert!(challenge.verify(VERIFIER).unwrap());
}

#[tokio::test]
async fn the_happy_path_binds_everything_into_the_code() {
    let (srv, codes, _clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();

    assert_eq!(
        approved.client_name, "Example App",
        "for the consent screen"
    );
    assert_eq!(
        approved.state.as_deref(),
        Some("xyz"),
        "carried back unchanged"
    );
    assert_eq!(approved.scopes, scopes(&["profile"]));

    let code = srv
        .issue_code(&approved, "alice", Some("luanda"))
        .await
        .unwrap();
    assert_eq!(code.len(), 64, "256 bits as lowercase hex");

    let record = codes.records().pop().unwrap();
    assert_ne!(
        record.code_hash, code,
        "the store holds the digest, not the code"
    );
    assert_eq!(record.client_id, "app");
    assert_eq!(record.redirect_uri, REDIRECT);
    assert_eq!(record.subject, "alice");
    assert_eq!(record.tenant.as_deref(), Some("luanda"));
    assert!(!record.redeemed);

    let grant = srv
        .redeem(&code, "app", None, REDIRECT, VERIFIER)
        .await
        .unwrap();
    assert_eq!(grant.subject, "alice");
    assert_eq!(grant.tenant.as_deref(), Some("luanda"));
    assert_eq!(grant.scopes, scopes(&["profile"]));
    assert_eq!(grant.client_id, "app");
}

#[tokio::test]
async fn an_unknown_client_and_a_wrong_redirect_uri_must_not_redirect() {
    let (srv, codes, _clock) = server(public_client());

    let mut unknown = request();
    unknown.client_id = "ghost".to_owned();
    let err = srv.validate(&unknown).await.unwrap_err();
    assert!(matches!(err, AuthorizeError::UnknownClient), "{err:?}");
    assert!(
        !err.redirectable(),
        "redirecting to an unvalidated URI makes this an open redirector"
    );
    assert_eq!(err.code(), "unauthorized_client");

    let mut elsewhere = request();
    elsewhere.redirect_uri = "https://app.example.com.attacker.test/callback".to_owned();
    let err = srv.validate(&elsewhere).await.unwrap_err();
    assert!(
        matches!(err, AuthorizeError::RedirectUriMismatch),
        "{err:?}"
    );
    assert!(!err.redirectable());

    assert_eq!(codes.len(), 0, "no code was issued either way");
}

#[tokio::test]
async fn a_redirect_uri_is_matched_exactly_and_not_by_prefix() {
    let (srv, _codes, _clock) = server(public_client());
    for near_miss in [
        "https://app.example.com/callback/",
        "https://app.example.com/callback?x=1",
        "https://app.example.com/Callback",
        "http://app.example.com/callback",
        "https://app.example.com/callback#f",
    ] {
        let mut req = request();
        req.redirect_uri = near_miss.to_owned();
        let err = srv.validate(&req).await.unwrap_err();
        assert!(
            matches!(err, AuthorizeError::RedirectUriMismatch),
            "{near_miss} must not match: {err:?}"
        );
    }
}

#[tokio::test]
async fn a_scope_outside_the_allowlist_is_refused_not_dropped() {
    let (srv, _codes, _clock) = server(public_client());
    let mut req = request();
    req.scopes = scopes(&["profile", "invoices.write", "admin"]);

    let err = srv.validate(&req).await.unwrap_err();
    match err {
        AuthorizeError::ScopeNotAllowed(ref refused) => {
            assert_eq!(*refused, scopes(&["invoices.write", "admin"]));
        }
        other => panic!("expected a scope refusal, got {other:?}"),
    }
    assert_eq!(err.code(), "invalid_scope");
    assert!(
        err.redirectable(),
        "the URI was validated, so the error goes back the normal way"
    );
}

#[tokio::test]
async fn pkce_is_mandatory_even_for_a_confidential_client() {
    let client = Client::confidential("svc", "Service", "s3cret")
        .with_redirect_uri(REDIRECT)
        .with_scope("profile");
    let (srv, _codes, _clock) = server(client);

    let mut req = request();
    req.client_id = "svc".to_owned();
    req.code_challenge = String::new();
    let err = srv.validate(&req).await.unwrap_err();
    assert!(
        matches!(err, AuthorizeError::Pkce(PkceError::ChallengeMissing)),
        "OAuth 2.1 requires PKCE of every client: {err:?}"
    );
}

#[tokio::test]
async fn a_code_is_spent_once_and_the_second_try_is_reported_as_reuse() {
    let (srv, _codes, clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    srv.redeem(&code, "app", None, REDIRECT, VERIFIER)
        .await
        .expect("the first redemption succeeds");
    // A stolen code may be tried after it expired, and is still a reuse.
    clock.advance(Duration::from_secs(61));

    let err = srv
        .redeem(&code, "app", None, REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RedeemError::CodeReused),
        "a second presentation means the code leaked: {err:?}"
    );
    assert_eq!(
        err.code(),
        "invalid_grant",
        "the client is never told which kind of failure it was"
    );
}

#[tokio::test]
async fn a_code_cannot_be_redeemed_by_another_client_or_to_another_uri() {
    let (srv, _codes, _clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    let err = srv
        .redeem(&code, "other", None, REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::ClientMismatch), "{err:?}");

    let err = srv
        .redeem(&code, "app", None, "https://elsewhere.test/cb", VERIFIER)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::RedirectUriMismatch), "{err:?}");

    // Both refusals left the code live, so the legitimate client still works.
    srv.redeem(&code, "app", None, REDIRECT, VERIFIER)
        .await
        .expect("the code was not spent by the failed attempts");
}

#[tokio::test]
async fn the_wrong_verifier_is_refused_and_does_not_spend_the_code() {
    let (srv, codes, _clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    let other = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    let err = srv
        .redeem(&code, "app", None, REDIRECT, other)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::PkceMismatch), "{err:?}");
    assert!(
        !codes.records()[0].redeemed,
        "a failed exchange must not burn the code: the real client has not used it yet"
    );
}

#[tokio::test]
async fn a_code_past_its_short_expiry_is_refused() {
    let (srv, _codes, clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    clock.advance(Duration::from_secs(61));
    let err = srv
        .redeem(&code, "app", None, REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::CodeExpired), "{err:?}");
}

#[tokio::test]
async fn the_code_lifetime_cannot_be_widened_past_the_specification() {
    let (srv, _c, _k) = server(public_client());
    let srv = srv.with_code_ttl(Duration::from_secs(86_400));
    assert_eq!(
        srv.code_ttl(),
        Duration::from_secs(600),
        "RFC 6749 allows ten minutes at most, so a caller cannot ask for a day"
    );
}

#[tokio::test]
async fn client_authentication_matches_the_registration() {
    let client = Client::confidential("svc", "Service", "s3cret")
        .with_redirect_uri(REDIRECT)
        .with_scope("profile");
    let (srv, _codes, _clock) = server(client);

    let mut req = request();
    req.client_id = "svc".to_owned();
    let approved = srv.validate(&req).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    // No secret, or the wrong one: refused.
    let err = srv
        .redeem(&code, "svc", None, REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::ClientAuthFailed), "{err:?}");
    assert_eq!(err.code(), "invalid_client");

    let err = srv
        .redeem(&code, "svc", Some("wrong"), REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(matches!(err, RedeemError::ClientAuthFailed), "{err:?}");

    srv.redeem(&code, "svc", Some("s3cret"), REDIRECT, VERIFIER)
        .await
        .expect("the registered secret authenticates");
}

#[tokio::test]
async fn a_public_client_cannot_authenticate_by_inventing_a_secret() {
    let (srv, _codes, _clock) = server(public_client());
    let approved = srv.validate(&request()).await.unwrap();
    let code = srv.issue_code(&approved, "alice", None).await.unwrap();

    let err = srv
        .redeem(&code, "app", Some("anything"), REDIRECT, VERIFIER)
        .await
        .unwrap_err();
    assert!(
        matches!(err, RedeemError::ClientAuthFailed),
        "a client registered without a secret must not pass by sending one: {err:?}"
    );
}

#[tokio::test]
async fn an_empty_registry_refuses_everything() {
    let codes = InMemoryCodeStore::new();
    let srv = AuthorizationServer::new(
        InMemoryClientStore::new(),
        codes.clone(),
        FixedClock::at_unix_secs(1_700_000_000),
    );
    let err = srv.validate(&request()).await.unwrap_err();
    assert!(matches!(err, AuthorizeError::UnknownClient), "{err:?}");
    assert_eq!(codes.len(), 0);
}
