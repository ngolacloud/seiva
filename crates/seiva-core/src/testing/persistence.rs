//! The behaviour every data layer owes the persistence ports, as one suite (ADR 0062).
//!
//! A module is written against [`UnitOfWork`], [`EventPublisher`], [`IdempotencyStore`],
//! [`AuditSink`] and [`AuditLog`], and the composition root picks sqlx, SeaORM or DORM.
//! That choice is free only if the three behave alike, so each adapter runs **these**
//! functions against its own database instead of a copy of them. An adapter outside this
//! repository can run them too.
//!
//! Every function panics with the broken promise, as an assertion does. `run` is a name
//! no other run uses: it keeps two runs over one database apart.
//!
//! ```
//! # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
//! use seiva_core::testing::{persistence, InMemoryIdempotencyStore, InMemoryUnitOfWork};
//!
//! let uow = InMemoryUnitOfWork::new();
//! persistence::idempotency(&uow, &InMemoryIdempotencyStore::new(), "run-1").await;
//! # });
//! ```

use std::future::Future;
use std::time::Duration;

use crate::ports::{
    AuditEntry, AuditLog, AuditQuery, AuditSink, BoxError, EventPublisher, IdempotencyOutcome,
    IdempotencyStore, PortResult, Scope, UnitOfWork,
};

const TTL: Duration = Duration::from_secs(3600);

/// The error a body fails with, to see whether it comes back as itself.
#[derive(Debug, PartialEq, Eq)]
struct Refused(u16);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "refused with {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// Claims `key` in a transaction of its own.
async fn begin<U: UnitOfWork, S: IdempotencyStore>(
    uow: &U,
    store: &S,
    key: &str,
    fingerprint: &str,
    ttl: Duration,
) -> IdempotencyOutcome {
    uow.transaction(Scope::Global, || store.begin(key, fingerprint, ttl))
        .await
        .expect("`begin` answers with an outcome, not an error")
}

/// The [`IdempotencyStore`] contract, each call in a transaction of `uow`.
///
/// - the first claim is `Fresh`, a second one `InProgress`;
/// - another fingerprint is `Mismatch`, before and after `finish`;
/// - a finished key replays the very bytes it was given, text or not;
/// - `abort` frees a claim in flight, and leaves a finished key alone;
/// - `purge_expired` frees a key whose time has passed, and only such a key.
///
/// # Panics
///
/// When the store breaks one of them.
pub async fn idempotency<U: UnitOfWork, S: IdempotencyStore>(uow: &U, store: &S, run: &str) {
    let key = format!("{run}:claim");
    assert_eq!(
        begin(uow, store, &key, "a", TTL).await,
        IdempotencyOutcome::Fresh,
        "the first claim of a key is Fresh"
    );
    assert_eq!(
        begin(uow, store, &key, "a", TTL).await,
        IdempotencyOutcome::InProgress,
        "a claim that is not finished is InProgress"
    );
    assert_eq!(
        begin(uow, store, &key, "b", TTL).await,
        IdempotencyOutcome::Mismatch,
        "a key in flight refuses another fingerprint"
    );

    // Not UTF-8 and not JSON: the port promises opaque bytes.
    let response: &[u8] = &[0x00, 0xff, b'{', 0x80];
    uow.transaction(Scope::Global, || store.finish(&key, response))
        .await
        .expect("`finish` stores the response");
    assert_eq!(
        begin(uow, store, &key, "a", TTL).await,
        IdempotencyOutcome::Replay(response.to_vec()),
        "a finished key replays its bytes unchanged"
    );
    assert_eq!(
        begin(uow, store, &key, "b", TTL).await,
        IdempotencyOutcome::Mismatch,
        "a finished key refuses another fingerprint"
    );

    uow.transaction(Scope::Global, || store.abort(&key))
        .await
        .expect("`abort` of a finished key is not an error");
    assert_eq!(
        begin(uow, store, &key, "a", TTL).await,
        IdempotencyOutcome::Replay(response.to_vec()),
        "`abort` leaves a finished key alone"
    );

    let released = format!("{run}:abort");
    begin(uow, store, &released, "a", TTL).await;
    uow.transaction(Scope::Global, || store.abort(&released))
        .await
        .expect("`abort` releases a claim");
    assert_eq!(
        begin(uow, store, &released, "a", TTL).await,
        IdempotencyOutcome::Fresh,
        "`abort` frees a claim in flight, so a redelivery runs the effect"
    );

    let expired = format!("{run}:expired");
    begin(uow, store, &expired, "a", Duration::ZERO).await;
    uow.transaction(Scope::Global, || store.purge_expired())
        .await
        .expect("`purge_expired` runs");
    assert_eq!(
        begin(uow, store, &expired, "a", TTL).await,
        IdempotencyOutcome::Fresh,
        "`purge_expired` frees a key whose time has passed"
    );
    assert_eq!(
        begin(uow, store, &key, "a", TTL).await,
        IdempotencyOutcome::Replay(response.to_vec()),
        "`purge_expired` keeps a key that is still valid"
    );
}

/// The [`UnitOfWork`] contract, seen through the ports that join its transaction.
///
/// `published` answers how many events of a topic the outbox holds. Only the adapter
/// knows its table, so only the adapter can count.
///
/// - what the body did through the ports is there after `Ok` and gone after `Err`;
/// - the claim and the event of one body share its fate;
/// - the error of the body comes back as the type it was, so a `404` stays a `404`;
/// - a publish or a claim outside a transaction is refused, never done on its own.
///
/// This one needs a real database: the in-memory doubles roll nothing back.
///
/// # Panics
///
/// When the adapter breaks one of them.
pub async fn transactions<U, S, P, C, F>(uow: &U, store: &S, publisher: &P, published: C, run: &str)
where
    U: UnitOfWork,
    S: IdempotencyStore,
    P: EventPublisher,
    C: Fn(String) -> F,
    F: Future<Output = i64>,
{
    let scope = Scope::tenant(run).expect("`run` names a tenant");
    let topic = format!("{run}.happened.v1");

    let kept = format!("{run}:kept");
    uow.transaction(scope.clone(), || async {
        store.begin(&kept, "a", TTL).await?;
        publisher.publish(&topic, br#"{"n":1}"#).await
    })
    .await
    .expect("a body that succeeds commits");
    assert_eq!(
        published(topic.clone()).await,
        1,
        "the event of a committed body is in the outbox"
    );
    assert_eq!(
        begin(uow, store, &kept, "a", TTL).await,
        IdempotencyOutcome::InProgress,
        "the claim of a committed body is kept"
    );

    let undone = format!("{run}:undone");
    let failed: PortResult<()> = uow
        .transaction(scope, || async {
            store.begin(&undone, "a", TTL).await?;
            publisher.publish(&topic, br#"{"n":2}"#).await?;
            Err(Box::new(Refused(404)) as BoxError)
        })
        .await;
    let error = failed.expect_err("a body that fails fails the transaction");
    assert_eq!(
        error.downcast_ref::<Refused>(),
        Some(&Refused(404)),
        "the error of the body comes back as itself, not as `{error}`"
    );
    assert_eq!(
        published(topic.clone()).await,
        1,
        "the event of a body that failed is rolled back"
    );
    assert_eq!(
        begin(uow, store, &undone, "a", TTL).await,
        IdempotencyOutcome::Fresh,
        "the claim of a body that failed is rolled back"
    );

    assert!(
        publisher.publish(&topic, br#"{"n":3}"#).await.is_err(),
        "a publish outside a transaction is refused"
    );
    assert_eq!(
        published(topic).await,
        1,
        "a refused publish writes nothing"
    );
    let outside = format!("{run}:outside");
    assert!(
        store.begin(&outside, "a", TTL).await.is_err(),
        "a claim outside a transaction is refused"
    );
}

/// The [`AuditSink`] and [`AuditLog`] contract, both over one trail.
///
/// - an entry reads back whole;
/// - entries come newest first;
/// - filters combine, and another tenant's entries never appear;
/// - an answer is never longer than the limit asked for.
///
/// # Panics
///
/// When the trail breaks one of them.
pub async fn audit<S: AuditSink, L: AuditLog>(sink: &S, log: &L, run: &str) {
    let tenant = format!("{run}-tenant");
    let entry = |object: &str, outcome: &str| {
        AuditEntry::new("ana", "POST /v1/orders", outcome)
            .in_tenant(Some(&tenant))
            .on_object(Some(object))
            .with_request_id(Some("req-1"))
            .with_detail("title", "a \"quoted\" title")
    };
    let first = entry("1", "201");
    let second = entry("2", "403");
    let third = entry("3", "201");
    let foreign = entry("4", "201").in_tenant(Some(format!("{run}-other")));
    for written in [&first, &second, &third, &foreign] {
        sink.record(written).await.expect("an entry is recorded");
    }

    let of_tenant = AuditQuery {
        tenant: Some(tenant.clone()),
        ..AuditQuery::default()
    };
    assert_eq!(
        log.query(&of_tenant).await.expect("the trail reads back"),
        [third.clone(), second, first],
        "a tenant reads its own entries, whole and newest first"
    );
    let created = AuditQuery {
        outcome: Some("201".to_owned()),
        limit: 1,
        ..of_tenant
    };
    assert_eq!(
        log.query(&created).await.expect("the trail reads back"),
        [third],
        "filters combine and the limit holds"
    );
}
