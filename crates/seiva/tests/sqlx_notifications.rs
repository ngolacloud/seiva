//! Live proofs of the Postgres notification inbox (ADR 0042). Gated on
//! `SEIVA_SQLX_TEST_DSN`, like the other live tests of this crate.

#![cfg(all(feature = "sqlx", feature = "notifications"))]

use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, SystemTime};

use seiva::notifications::{
    resolve_channels, Channel, ChannelDefaults, InboxQuery, NewNotification, Notification,
    NotificationPreferences, NotificationStore,
};
use seiva::persistence::sqlx::{
    connect, notification_migrations, SqlxConfig, SqlxNotificationPreferences,
    SqlxNotificationStore,
};
use seiva_core::ports::{Id, Scope};
use sqlx::PgPool;

async fn pool() -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the notification proofs");
        return None;
    };
    let pool = connect(&SqlxConfig { dsn, pool_max: 16 }).await.unwrap();
    // Tests run in parallel; concurrent `CREATE TABLE IF NOT EXISTS` collide.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(4201)")
        .execute(&mut *tx)
        .await
        .unwrap();
    for ddl in notification_migrations() {
        sqlx::query(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    Some(pool)
}

/// A tenant of this test alone, also across runs on one database.
fn tenant(name: &str) -> Scope {
    let unique = RandomState::new().hash_one(SystemTime::now());
    Scope::tenant(format!("{name}-{unique:x}")).unwrap()
}

fn news(scope: &Scope, recipient: &str) -> NewNotification {
    NewNotification::new(scope.clone(), recipient, "video.published")
        .actor("ana")
        .subject("Ana published a video")
        .data(serde_json::json!({ "video": "v7" }))
}

async fn fill(store: &SqlxNotificationStore, scope: &Scope, how_many: usize) -> Vec<Id> {
    let mut ids = Vec::new();
    for _ in 0..how_many {
        ids.push(store.store(news(scope, "bia")).await.unwrap().id());
    }
    ids.reverse(); // newest first, as the inbox gives them
    ids
}

fn ids(page: &[Notification]) -> Vec<Id> {
    page.iter().map(Notification::id).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_stored_comes_back_whole() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool);
    for scope in [tenant("whole"), Scope::Global] {
        let stored = store.store(news(&scope, "dora").dedupe_key(format!("{:?}", tenant("k"))));
        let stored = stored.await.unwrap();
        assert_eq!(stored.data()["video"], "v7");
        assert_eq!((stored.actor(), stored.is_unread()), (Some("ana"), true));
        let found = store.get(&scope, "dora", stored.id()).await.unwrap();
        assert_eq!(found.as_ref(), Some(&stored));
    }
    let nameless = NewNotification::new(Scope::Global, " ", "kind");
    assert!(store.store(nameless).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_delivered_many_times_at_once_notifies_once() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool);
    let scope = tenant("once");
    let deliveries = (0..12).map(|_| {
        let (store, new) = (store.clone(), news(&scope, "bia").dedupe_key("event-1"));
        tokio::spawn(async move { store.store(new).await.unwrap().id() })
    });
    let mut seen = std::collections::HashSet::new();
    for delivery in deliveries.collect::<Vec<_>>() {
        seen.insert(delivery.await.unwrap().0);
    }
    assert_eq!(seen.len(), 1);
    // The key is one recipient's: the same event may tell somebody else too.
    store
        .store(news(&scope, "carla").dedupe_key("event-1"))
        .await
        .unwrap();
    assert_eq!(store.unread_count(&scope, "bia").await.unwrap(), 1);
    assert_eq!(store.unread_count(&scope, "carla").await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_reach_the_oldest_without_repeating_or_missing_one() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool.clone());
    let scope = tenant("pages");
    let all = fill(&store, &scope, 7).await;
    // One instant for all of them: the id has to break the tie the same way always.
    sqlx::query("UPDATE seiva_notification SET created_at = 4000000000000000 WHERE id = ANY($1)")
        .bind(all[2..5].iter().map(|id| id.0.to_vec()).collect::<Vec<_>>())
        .execute(&pool)
        .await
        .unwrap();
    let mut read = Vec::new();
    let mut query = InboxQuery::page(2);
    loop {
        let page = store.list(&scope, "bia", query).await.unwrap();
        let Some(last) = page.last() else { break };
        query = InboxQuery::page(2).before(last.id());
        read.extend(ids(&page));
    }
    let mut unique = read.clone();
    unique.sort_by_key(|id| id.0);
    unique.dedup();
    assert_eq!((read.len(), unique.len()), (7, 7));
    let unknown = InboxQuery::page(2).before(Id([9; 16]));
    assert!(store.list(&scope, "bia", unknown).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reading_one_and_reading_all_count_what_they_changed() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool);
    let scope = tenant("read");
    let all = fill(&store, &scope, 4).await;
    let now = SystemTime::now();
    assert!(store.mark_read(&scope, "bia", all[1], now).await.unwrap());
    assert!(!store.mark_read(&scope, "bia", all[1], now).await.unwrap());
    let unread = InboxQuery::default().unread_only();
    let page = store.list(&scope, "bia", unread).await.unwrap();
    assert_eq!(ids(&page), [all[0], all[2], all[3]]);
    assert_eq!(store.mark_all_read(&scope, "bia", now).await.unwrap(), 3);
    assert_eq!(store.mark_all_read(&scope, "bia", now).await.unwrap(), 0);
    assert_eq!(store.unread_count(&scope, "bia").await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_reaches_an_inbox_that_is_not_theirs() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool);
    let (mine, theirs) = (tenant("mine"), tenant("theirs"));
    let id = fill(&store, &mine, 1).await[0];
    let now = SystemTime::now();
    for (scope, who) in [(&theirs, "bia"), (&Scope::Global, "bia"), (&mine, "carla")] {
        assert_eq!(store.get(scope, who, id).await.unwrap(), None);
        assert_eq!(store.unread_count(scope, who).await.unwrap(), 0);
        assert!(!store.mark_read(scope, who, id, now).await.unwrap());
        assert_eq!(store.mark_all_read(scope, who, now).await.unwrap(), 0);
        let page = store.list(scope, who, InboxQuery::default()).await.unwrap();
        assert!(page.is_empty());
        let after = InboxQuery::default().before(id);
        assert!(store.list(scope, who, after).await.unwrap().is_empty());
    }
    assert_eq!(store.unread_count(&mine, "bia").await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_what_is_old_is_purged() {
    let Some(pool) = pool().await else { return };
    let store = SqlxNotificationStore::new(pool.clone());
    let scope = tenant("purge");
    let all = fill(&store, &scope, 2).await;
    sqlx::query("UPDATE seiva_notification SET created_at = 1000 WHERE id = $1")
        .bind(all[1].0.as_slice())
        .execute(&pool)
        .await
        .unwrap();
    let early = SystemTime::UNIX_EPOCH + Duration::from_micros(1001);
    assert_eq!(store.purge_before(early).await.unwrap(), 1);
    let left = store
        .list(&scope, "bia", InboxQuery::default())
        .await
        .unwrap();
    assert_eq!(ids(&left), [all[0]]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_preference_is_kept_changed_and_forgotten() {
    let Some(pool) = pool().await else { return };
    let preferences = SqlxNotificationPreferences::new(pool);
    let scope = tenant("prefer");
    let defaults = ChannelDefaults::in_app_only();
    let on = |kind: &'static str| {
        let (preferences, scope, defaults) = (&preferences, &scope, &defaults);
        async move {
            let channels = resolve_channels(preferences, defaults, scope, "bia", kind);
            channels.await.unwrap().contains(&Channel::Email)
        }
    };
    assert!(!on("video").await);
    for (enabled, expected) in [(Some(false), false), (Some(true), true)] {
        let set = preferences.set_override(&scope, "bia", "video", Channel::Email, enabled);
        set.await.unwrap();
        assert_eq!(on("video").await, expected);
    }
    assert!(!on("comment").await, "one kind says nothing about another");
    let clear = preferences.set_override(&scope, "bia", "video", Channel::Email, None);
    clear.await.unwrap();
    assert!(!on("video").await);
}
