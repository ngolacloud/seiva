//! ADR 0038's `client_credentials` grant: one service proving it is itself.
//!
//! Three properties carry the weight, and each has a test that fails without it:
//! a machine grant is not a user grant, a public client leaves by the same door
//! as a wrong secret, and a scope outside the registration is refused rather
//! than quietly dropped.

#![cfg(all(feature = "oauth", feature = "testing"))]

use std::collections::BTreeSet;

use seiva::oauth::testing::InMemoryClientStore;
use seiva::oauth::{
    client_credentials, new_client_secret, parse_scope, Client, ClientCredentialsError, ClientStore,
};

/// A registered secret: 256 bits as hex, the shape `new_client_secret` makes.
const SECRET: &str = "ff8e1b4c2a90d7e35f6418b2cd07a9e14f3b6d8259ac071e4b8d39f26a5c0e73";

fn scopes(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn gateway() -> Client {
    Client::confidential("gateway", "Edge Gateway", SECRET)
        .with_scope("invoices.read")
        .with_scope("invoices.write")
}

fn registry(client: Client) -> InMemoryClientStore {
    InMemoryClientStore::new().with(client)
}

// ---------------------------------------------------------------------------
// What the grant is.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_confidential_client_gets_exactly_the_scopes_it_asked_for() {
    let clients = registry(gateway());
    let grant = client_credentials(&clients, "gateway", SECRET, "invoices.read")
        .await
        .expect("granted");

    assert_eq!(grant.client_id, "gateway");
    assert_eq!(grant.scopes, scopes(&["invoices.read"]));
}

#[tokio::test]
async fn an_omitted_scope_grants_the_registration_and_not_everything() {
    let clients = registry(gateway());
    for asked in ["", "   ", "\t"] {
        let grant = client_credentials(&clients, "gateway", SECRET, asked)
            .await
            .expect("granted");
        assert_eq!(
            grant.scopes,
            scopes(&["invoices.read", "invoices.write"]),
            "RFC 6749 §3.3: the registration, which is still an allowlist"
        );
    }
}

#[tokio::test]
async fn a_machine_grant_is_not_a_user_grant() {
    // The property is in the type: `ClientGrant` has no `subject` field, so no
    // audit line and no authorization check downstream can read this machine as
    // a person. A test can only state it; the compiler enforces it.
    let clients = registry(gateway());
    let grant = client_credentials(&clients, "gateway", SECRET, "invoices.read")
        .await
        .expect("granted");

    let rendered = format!("{grant:?}");
    assert!(
        !rendered.contains("subject"),
        "a client grant must not carry a subject: {rendered}"
    );
    assert!(!rendered.contains("nonce"), "{rendered}");
}

// ---------------------------------------------------------------------------
// Who may use it.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_public_client_and_a_wrong_secret_leave_by_the_same_door() {
    let public = registry(Client::public("app", "Example App").with_scope("invoices.read"));
    let confidential = registry(gateway());
    let empty = InMemoryClientStore::new();

    let answers = [
        client_credentials(&public, "app", SECRET, "invoices.read").await,
        client_credentials(&public, "app", "", "invoices.read").await,
        client_credentials(&confidential, "gateway", "wrong", "invoices.read").await,
        client_credentials(&empty, "ghost", SECRET, "invoices.read").await,
    ];

    for answer in answers {
        let error = answer.expect_err("refused");
        assert!(
            matches!(error, ClientCredentialsError::ClientAuthFailed),
            "{error}"
        );
        assert_eq!(error.code(), "invalid_client");
        // An attacker probing client ids learns nothing about which are public,
        // which exist, or which secret was close.
        assert_eq!(error.to_string(), "client authentication failed");
    }
}

#[tokio::test]
async fn the_refusal_never_echoes_the_secret_it_was_given() {
    let clients = registry(gateway());
    let guess = "hunter2-the-attackers-guess";
    let error = client_credentials(&clients, "gateway", guess, "invoices.read")
        .await
        .expect_err("refused");
    let rendered = format!("{error}  {error:?}");
    assert!(!rendered.contains(guess), "{rendered}");
    assert!(!rendered.contains(SECRET), "{rendered}");
}

// ---------------------------------------------------------------------------
// What it may ask for.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_scope_outside_the_registration_is_refused_and_not_dropped() {
    let clients = registry(gateway());
    let error = client_credentials(&clients, "gateway", SECRET, "invoices.read admin")
        .await
        .expect_err("refused");

    match &error {
        ClientCredentialsError::ScopeNotAllowed(refused) => {
            // Named to the operator, who has to fix a registration...
            assert_eq!(refused, &scopes(&["admin"]));
            assert!(error.to_string().contains("admin"), "{error}");
        }
        other => panic!("expected ScopeNotAllowed, got {other}"),
    }
    // ...and `invalid_scope` to the client, which is all the RFC gives it.
    assert_eq!(error.code(), "invalid_scope");
}

#[tokio::test]
async fn a_client_whose_registration_grants_nothing_is_refused_loudly() {
    let clients = registry(Client::confidential("mute", "Mute Service", SECRET));
    let error = client_credentials(&clients, "mute", SECRET, "")
        .await
        .expect_err("refused");
    assert!(
        matches!(error, ClientCredentialsError::NothingGranted),
        "{error}"
    );
    // A token that permits nothing is a token somebody debugs for an afternoon.
    assert_eq!(error.code(), "invalid_scope");
}

#[tokio::test]
async fn one_client_cannot_borrow_another_clients_allowlist() {
    let clients = InMemoryClientStore::new()
        .with(gateway())
        .with(Client::confidential("reports", "Reports", SECRET).with_scope("reports.read"));

    let error = client_credentials(&clients, "reports", SECRET, "invoices.write")
        .await
        .expect_err("refused");
    assert!(
        matches!(&error, ClientCredentialsError::ScopeNotAllowed(s) if s == &scopes(&["invoices.write"])),
        "{error}"
    );
}

// ---------------------------------------------------------------------------
// The scope parameter itself.
// ---------------------------------------------------------------------------

#[test]
fn the_scope_parameter_is_space_delimited_and_never_yields_an_empty_scope() {
    assert_eq!(parse_scope("a b"), scopes(&["a", "b"]));
    // A doubled separator is two scopes, not two scopes and an empty string: an
    // empty scope is not a scope anybody registered, and an allowlist check that
    // met one would refuse a request that is really asking for two valid scopes.
    assert_eq!(parse_scope("a  b"), scopes(&["a", "b"]));
    assert_eq!(parse_scope(" a\tb\n"), scopes(&["a", "b"]));
    assert_eq!(
        parse_scope("a a b"),
        scopes(&["a", "b"]),
        "a set, so no duplicates"
    );
    assert!(parse_scope("").is_empty());
    assert!(parse_scope("   ").is_empty());
}

#[tokio::test]
async fn a_duplicated_scope_is_granted_once() {
    let clients = registry(gateway());
    let grant = client_credentials(&clients, "gateway", SECRET, "invoices.read invoices.read")
        .await
        .expect("granted");
    assert_eq!(grant.scopes, scopes(&["invoices.read"]));
}

// ---------------------------------------------------------------------------
// The store.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_registry_that_cannot_be_read_is_a_server_error_and_not_a_refusal() {
    // The distinction matters to the caller: `invalid_client` tells a gateway to
    // check its credentials, `server_error` tells it to retry.
    struct Down;

    #[async_trait::async_trait]
    impl ClientStore for Down {
        async fn find(&self, _client_id: &str) -> seiva_core::ports::PortResult<Option<Client>> {
            Err("the client registry is down".into())
        }
    }

    let error = client_credentials(&Down, "gateway", SECRET, "invoices.read")
        .await
        .expect_err("refused");
    assert!(matches!(error, ClientCredentialsError::Store(_)), "{error}");
    assert_eq!(error.code(), "server_error");
}

#[test]
fn a_generated_client_secret_is_not_guessable_by_shape() {
    let secret = new_client_secret().expect("entropy");
    assert_eq!(secret.len(), 64, "256 bits as hex");
    assert!(secret.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(secret, new_client_secret().expect("entropy"));
}
