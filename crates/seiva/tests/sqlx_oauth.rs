//! Live proofs of the Postgres stores of the authorization server (ADR 0038). Gated on
//! `SEIVA_SQLX_TEST_DSN`, like the other live tests of this crate.

#![cfg(all(feature = "sqlx", feature = "oauth"))]

use std::time::{Duration, SystemTime};

use seiva::oauth::{
    challenge_for, new_client_secret, AuthorizationCodeRecord, AuthorizationCodeStore, Client,
    ClientStore, PkceChallenge, RefreshGrant, RefreshGrantStore,
};
use seiva::persistence::sqlx::{connect, oauth_migrations, SqlxConfig, SqlxOAuthStore};
use seiva_core::ports::Id;

async fn store() -> Option<SqlxOAuthStore> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the OAuth proofs");
        return None;
    };
    let pool = connect(&SqlxConfig { dsn, pool_max: 8 }).await.unwrap();
    // Tests run in parallel; concurrent `CREATE TABLE IF NOT EXISTS` collide.
    let mut tx = pool.begin().await.unwrap();
    let lock = sqlx::query("SELECT pg_advisory_xact_lock(3801)");
    lock.execute(&mut *tx).await.unwrap();
    for ddl in oauth_migrations() {
        let ddl = sqlx::query(sqlx::AssertSqlSafe(ddl));
        ddl.execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    Some(SqlxOAuthStore::new(pool))
}

/// A name and an id that no other run uses.
fn fresh() -> (String, Id) {
    let name = new_client_secret().unwrap();
    let id = u128::from_str_radix(&name[..32], 16).unwrap();
    (name, Id(id.to_be_bytes()))
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_micros(seconds * 1_000_000 + 123_456)
}

#[tokio::test]
async fn a_client_comes_back_as_it_was_registered() {
    let Some(store) = store().await else { return };
    let (name, _) = fresh();
    let public = Client::public(&name, "The CLI")
        .with_redirect_uri("http://127.0.0.1/back")
        .with_scope("notes.read")
        .with_scope("notes.write");
    store.register(&public).await.unwrap();
    assert_eq!(
        ClientStore::find(&store, &name).await.unwrap(),
        Some(public)
    );
    let secret = Client::confidential(&name, "The web", "s3cret");
    store.register(&secret).await.unwrap();
    assert_eq!(
        ClientStore::find(&store, &name).await.unwrap(),
        Some(secret)
    );
    assert_eq!(ClientStore::find(&store, "nobody").await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_code_is_spent_once_however_many_ask() {
    let Some(store) = store().await else { return };
    let (code_hash, id) = fresh();
    let mut code = AuthorizationCodeRecord {
        id,
        code_hash: code_hash.clone(),
        client_id: "cli".to_owned(),
        redirect_uri: "https://app.example.com/back".to_owned(),
        challenge: PkceChallenge::new(&challenge_for(&code_hash), Some("S256")).unwrap(),
        subject: "ana".to_owned(),
        tenant: Some("acme".to_owned()),
        scopes: ["notes.read".to_owned()].into(),
        nonce: Some("n".to_owned()),
        issued_at: at(4_000_000_000),
        expires_at: at(4_000_000_060),
        redeemed: false,
    };
    AuthorizationCodeStore::insert(&store, &code).await.unwrap();
    let found = store.find_by_hash(&code_hash).await.unwrap();
    assert_eq!(found.as_ref(), Some(&code));
    let asks: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            tokio::spawn(async move { store.mark_redeemed(id).await.unwrap() })
        })
        .collect();
    let mut spent = 0;
    for ask in asks {
        spent += usize::from(ask.await.unwrap());
    }
    assert_eq!(spent, 1);
    code.redeemed = true;
    assert_eq!(store.find_by_hash(&code_hash).await.unwrap(), Some(code));
}

#[tokio::test]
async fn a_grant_is_found_by_its_session_and_by_its_code_until_it_ends() {
    let Some(store) = store().await else { return };
    // Far in the past, so that the purge touches nothing of another test.
    let grants = [at(1_000), at(2_000)].map(|expires_at| {
        let (code_hash, family_id) = fresh();
        RefreshGrant {
            family_id,
            client_id: "cli".to_owned(),
            scopes: ["notes.read".to_owned()].into(),
            code_hash,
            expires_at,
        }
    });
    for grant in &grants {
        RefreshGrantStore::insert(&store, grant).await.unwrap();
        let found = RefreshGrantStore::find(&store, grant.family_id).await;
        assert_eq!(found.unwrap().as_ref(), Some(grant));
    }
    assert!(store.purge_ended(at(1_500)).await.unwrap() >= 1);
    let [ended, open] = grants;
    assert_eq!(store.find_by_code(&ended.code_hash).await.unwrap(), None);
    let found = store.find_by_code(&open.code_hash).await.unwrap();
    assert_eq!(found, Some(open));
    store.purge_ended(at(3_000)).await.unwrap();
}
