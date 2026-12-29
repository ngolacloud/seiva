//! Live proofs of the Postgres refresh token store (ADR 0035). Gated on
//! `SEIVA_SQLX_TEST_DSN`, like the other live tests of this crate.

#![cfg(feature = "sqlx")]

use std::time::{Duration, SystemTime};

use seiva::persistence::sqlx::{
    connect, refresh_token_migrations, SqlxConfig, SqlxRefreshTokenStore,
};
use seiva_core::ports::{Id, RefreshTokenRecord, RefreshTokenStore};

async fn store() -> Option<SqlxRefreshTokenStore> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the refresh token proofs");
        return None;
    };
    let pool = connect(&SqlxConfig { dsn, pool_max: 16 }).await.unwrap();
    // Tests run in parallel; concurrent `CREATE TABLE IF NOT EXISTS` collide.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(3501)")
        .execute(&mut *tx)
        .await
        .unwrap();
    for ddl in refresh_token_migrations() {
        sqlx::query(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    Some(SqlxRefreshTokenStore::new(pool))
}

/// A token of `subject`, unique across runs on one database.
fn token(subject: &str, family: Id) -> RefreshTokenRecord {
    let id = fresh();
    let now = SystemTime::UNIX_EPOCH + Duration::from_micros(1_800_000_000_123_456);
    RefreshTokenRecord {
        id,
        family_id: family,
        token_hash: format!("{:032x}", u128::from_be_bytes(id.0)),
        subject: subject.to_owned(),
        tenant: Some("acme".to_owned()),
        device: None,
        issued_at: now,
        expires_at: now + Duration::from_secs(60),
        family_expires_at: now + Duration::from_secs(600),
        rotated_to: None,
        revoked: false,
    }
}

fn fresh() -> Id {
    use std::hash::{BuildHasher, RandomState};
    let half = || RandomState::new().hash_one(SystemTime::now()).to_be_bytes();
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&half());
    bytes[8..].copy_from_slice(&half());
    Id(bytes)
}

fn unique(name: &str) -> String {
    format!("{name}-{:x}", u128::from_be_bytes(fresh().0))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_survives_a_new_connection_unchanged() {
    let Some(store) = store().await else { return };
    let first = token(&unique("alice"), fresh());
    store.insert(&first).await.unwrap();
    let reopened = self::store().await.unwrap();
    let found = reopened.find_by_hash(&first.token_hash).await.unwrap();
    assert_eq!(found.as_ref(), Some(&first));
    assert!(store.insert(&first).await.is_err(), "a duplicate hash");
    assert_eq!(store.find_by_hash("unknown").await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_live_token_presented_many_times_at_once_is_spent_once() {
    let Some(store) = store().await else { return };
    let subject = unique("alice");
    let first = token(&subject, fresh());
    store.insert(&first).await.unwrap();
    let racers: Vec<_> = (0..12)
        .map(|_| {
            let (store, next) = (store.clone(), token(&subject, first.family_id));
            let id = first.id;
            tokio::spawn(async move { (store.rotate(id, &next).await.unwrap(), next) })
        })
        .collect();
    let mut winners = Vec::new();
    for racer in racers {
        let (won, next) = racer.await.unwrap();
        let stored = store.find_by_hash(&next.token_hash).await.unwrap();
        assert_eq!(stored.is_some(), won, "only the winner's successor exists");
        if won {
            winners.push(next.id);
        }
    }
    assert_eq!(winners.len(), 1);
    let spent = store
        .find_by_hash(&first.token_hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(spent.rotated_to, Some(winners[0]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_token_outlives_a_logout_that_races_a_rotation() {
    let Some(store) = store().await else { return };
    for round in 0..60 {
        let subject = unique("alice");
        let first = token(&subject, fresh());
        let next = token(&subject, first.family_id);
        store.insert(&first).await.unwrap();
        let rotate = {
            let (store, next, id) = (store.clone(), next.clone(), first.id);
            tokio::spawn(async move { store.rotate(id, &next).await.unwrap() })
        };
        let logout = {
            let (store, family) = (store.clone(), first.family_id);
            tokio::spawn(async move {
                if round % 2 == 0 {
                    store.revoke_family(family).await.unwrap()
                } else {
                    store.revoke_all_for_subject(&subject).await.unwrap()
                }
            })
        };
        let (rotated, revoked) = (rotate.await.unwrap(), logout.await.unwrap());
        assert_eq!(revoked, if rotated { 2 } else { 1 }, "round {round}");
        if let Some(next) = store.find_by_hash(&next.token_hash).await.unwrap() {
            assert!(next.revoked, "round {round}: the successor is still live");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_is_scoped_idempotent_and_final_and_ended_sessions_are_purged() {
    let Some(store) = store().await else { return };
    let (alice, bob) = (unique("alice"), unique("bob"));
    let (phone, laptop, other) = (
        token(&alice, fresh()),
        token(&alice, fresh()),
        token(&bob, fresh()),
    );
    for record in [&phone, &laptop, &other] {
        store.insert(record).await.unwrap();
    }
    assert_eq!(store.revoke_family(phone.family_id).await.unwrap(), 1);
    assert_eq!(store.revoke_family(phone.family_id).await.unwrap(), 0);
    assert_eq!(store.revoke_family(fresh()).await.unwrap(), 0);
    assert_eq!(store.revoke_all_for_subject(&alice).await.unwrap(), 1);
    let after = token(&alice, phone.family_id);
    assert!(!store.rotate(phone.id, &after).await.unwrap());
    let live = store
        .find_by_hash(&other.token_hash)
        .await
        .unwrap()
        .unwrap();
    assert!(!live.revoked, "another user's session is untouched");

    // A session of its own, long over, so no other test's rows are purged.
    let mut old = token(&bob, fresh());
    old.family_expires_at = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
    store.insert(&old).await.unwrap();
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
    assert_eq!(store.purge_ended(at).await.unwrap(), 1);
    assert_eq!(store.find_by_hash(&old.token_hash).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unused_successor_is_replaced_once_for_each_retry_and_keeps_its_instant() {
    let Some(store) = store().await else { return };
    let subject = unique("ana");
    let first = token(&subject, fresh());
    let lost = token(&subject, first.family_id);
    store.insert(&first).await.unwrap();
    let find = |t: &RefreshTokenRecord| {
        let (store, hash) = (store.clone(), t.token_hash.clone());
        async move { store.find_by_hash(&hash).await.unwrap() }
    };
    let since = lost.issued_at;
    let early = token(&subject, first.family_id);
    let live = store.replace_unused(first.id, &early, since).await.unwrap();
    assert!(!live, "a token that was not spent has no successor");
    assert!(store.rotate(first.id, &lost).await.unwrap());

    let late = since + Duration::from_micros(1);
    let refused = store.replace_unused(first.id, &early, late).await.unwrap();
    assert!(!refused, "issued before the window");
    assert_eq!(find(&early).await, None);

    // Retries at the same moment: each replaces the one before, and one token is live.
    let racers: Vec<_> = (0..8)
        .map(|_| {
            let mut next = token(&subject, first.family_id);
            next.issued_at += Duration::from_secs(5);
            let (store, id) = (store.clone(), first.id);
            tokio::spawn(async move {
                assert!(store.replace_unused(id, &next, since).await.unwrap());
                next
            })
        })
        .collect();
    let mut replaced = Vec::new();
    for racer in racers {
        replaced.push(racer.await.unwrap());
    }
    let mut live = Vec::new();
    for next in &replaced {
        let stored = find(next).await.unwrap();
        assert_eq!(stored.issued_at, since);
        live.extend((!stored.revoked).then_some(stored.id));
    }
    assert!(find(&lost).await.unwrap().revoked);
    assert_eq!(find(&first).await.unwrap().rotated_to, Some(live[0]));
    assert_eq!(live.len(), 1);

    // Once it was used, there is nothing left to replace; nor after a logout.
    let used = token(&subject, first.family_id);
    assert!(store.rotate(live[0], &used).await.unwrap());
    assert!(!store.replace_unused(first.id, &early, since).await.unwrap());
    let end = token(&subject, first.family_id);
    store.revoke_family(first.family_id).await.unwrap();
    assert!(!store.replace_unused(live[0], &end, since).await.unwrap());
}
