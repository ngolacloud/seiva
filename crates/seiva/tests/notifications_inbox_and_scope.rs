//! ADR 0042's inbox, and the tenant boundary it is read through.
//!
//! "The store is the in-app inbox: list, mark-read, unread-count, all
//! **tenant-scoped**." The scope is the part that is easy to write and easy to
//! forget, so most of these are about it.

#![cfg(all(feature = "notifications", feature = "testing"))]

use seiva::notifications::testing::InMemoryNotificationStore;
use seiva::notifications::{InboxQuery, NewNotification, NotificationStore, MAX_PAGE};
use seiva_core::ports::{Clock, Scope};
use seiva_core::testing::FixedClock;

fn acme() -> Scope {
    Scope::tenant("acme").expect("acme is a valid tenant id")
}

fn other() -> Scope {
    Scope::tenant("globex").expect("globex is a valid tenant id")
}

fn store() -> InMemoryNotificationStore<FixedClock> {
    InMemoryNotificationStore::new(FixedClock::at_unix_secs(1_000))
}

fn invitation(scope: Scope, recipient: &str) -> NewNotification {
    NewNotification::new(scope, recipient, "invitation.accepted")
        .actor("ana")
        .subject("Ana accepted your invitation")
        .data(serde_json::json!({ "invitation": "inv-7" }))
}

#[tokio::test]
async fn a_stored_notification_comes_back_with_an_id_and_a_timestamp() {
    let store = store();
    let stored = store
        .store(invitation(acme(), "user-7"))
        .await
        .expect("the store accepts it");

    assert_eq!(stored.kind(), "invitation.accepted");
    assert_eq!(stored.actor(), Some("ana"));
    assert_eq!(stored.recipient(), "user-7");
    assert!(stored.is_unread(), "a new notification is unread");
    assert_eq!(stored.read_at(), None);
    assert_eq!(
        stored.created_at(),
        FixedClock::at_unix_secs(1_000).now(),
        "the timestamp comes from the injected clock, not from the wall clock"
    );
}

#[tokio::test]
async fn a_notification_without_a_type_or_a_recipient_is_refused() {
    let store = store();
    assert!(
        store
            .store(NewNotification::new(acme(), "user-7", "   "))
            .await
            .is_err(),
        "a type nothing can be preferred by would be stored forever and never read"
    );
    assert!(store
        .store(NewNotification::new(acme(), "", "invitation.accepted"))
        .await
        .is_err());
    assert!(store.is_empty(), "neither reached the inbox");
}

#[tokio::test]
async fn another_tenant_cannot_read_the_inbox() {
    let store = store();
    store
        .store(invitation(acme(), "user-7"))
        .await
        .expect("store");

    let mine = store
        .list(&acme(), "user-7", InboxQuery::default())
        .await
        .expect("list");
    let theirs = store
        .list(&other(), "user-7", InboxQuery::default())
        .await
        .expect("list");

    assert_eq!(mine.len(), 1);
    assert!(
        theirs.is_empty(),
        "the same recipient id under another tenant is a different person"
    );
    assert_eq!(store.unread_count(&other(), "user-7").await.unwrap(), 0);
}

#[tokio::test]
async fn another_recipient_in_the_same_tenant_cannot_read_it_either() {
    let store = store();
    store
        .store(invitation(acme(), "user-7"))
        .await
        .expect("store");

    let someone_else = store
        .list(&acme(), "user-8", InboxQuery::default())
        .await
        .expect("list");

    assert!(
        someone_else.is_empty(),
        "scoping by tenant alone would show a colleague's inbox"
    );
}

#[tokio::test]
async fn marking_read_across_the_tenant_boundary_says_nothing_to_mark() {
    let store = store();
    let stored = store
        .store(invitation(acme(), "user-7"))
        .await
        .expect("store");

    let crossed = store
        .mark_read(
            &other(),
            "user-7",
            stored.id(),
            FixedClock::at_unix_secs(2_000).now(),
        )
        .await
        .expect("the call itself succeeds");

    assert!(
        !crossed,
        "another tenant's id must answer exactly what a missing id answers, so the \
         refusal is not an oracle for which ids exist"
    );
    assert_eq!(
        store.unread_count(&acme(), "user-7").await.unwrap(),
        1,
        "and it really was not marked"
    );
}

#[tokio::test]
async fn marking_read_is_idempotent() {
    let store = store();
    let stored = store
        .store(invitation(acme(), "user-7"))
        .await
        .expect("store");
    let first_at = FixedClock::at_unix_secs(2_000).now();
    let later = FixedClock::at_unix_secs(9_000).now();

    assert!(store
        .mark_read(&acme(), "user-7", stored.id(), first_at)
        .await
        .unwrap());
    assert!(
        !store
            .mark_read(&acme(), "user-7", stored.id(), later)
            .await
            .unwrap(),
        "the second tab must not report that it was the one that read it"
    );

    let page = store
        .list(&acme(), "user-7", InboxQuery::default())
        .await
        .expect("list");
    assert_eq!(
        page[0].read_at(),
        Some(first_at),
        "and the timestamp must not move, or an audit of when the user saw it \
         reports the second tab"
    );
    assert_eq!(store.unread_count(&acme(), "user-7").await.unwrap(), 0);
}

#[tokio::test]
async fn marking_a_missing_id_read_is_not_an_error() {
    let store = store();
    let marked = store
        .mark_read(
            &acme(),
            "user-7",
            seiva_core::ports::Id([9; 16]),
            FixedClock::at_unix_secs(2_000).now(),
        )
        .await
        .expect("the call succeeds");
    assert!(!marked);
}

#[tokio::test]
async fn the_unread_filter_and_the_count_agree() {
    let store = store();
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(
            store
                .store(invitation(acme(), "user-7"))
                .await
                .expect("store")
                .id(),
        );
    }
    store
        .mark_read(
            &acme(),
            "user-7",
            ids[0],
            FixedClock::at_unix_secs(2_000).now(),
        )
        .await
        .expect("mark");

    assert_eq!(store.unread_count(&acme(), "user-7").await.unwrap(), 2);
    let unread = store
        .list(&acme(), "user-7", InboxQuery::default().unread_only())
        .await
        .expect("list");
    assert_eq!(unread.len(), 2);
    assert!(unread.iter().all(|n| n.is_unread()));

    let all = store
        .list(&acme(), "user-7", InboxQuery::default())
        .await
        .expect("list");
    assert_eq!(all.len(), 3, "the unfiltered page still shows the read one");
}

#[tokio::test]
async fn a_page_is_newest_first_and_bounded() {
    let store = store();
    for _ in 0..(MAX_PAGE + 10) {
        store
            .store(invitation(acme(), "user-7"))
            .await
            .expect("store");
    }

    let asked_for_too_many = store
        .list(&acme(), "user-7", InboxQuery::page(MAX_PAGE + 500))
        .await
        .expect("list");
    assert_eq!(
        asked_for_too_many.len(),
        MAX_PAGE,
        "a page nobody bounded loads a tenant's whole history into a response"
    );

    let asked_for_none = store
        .list(&acme(), "user-7", InboxQuery::page(0))
        .await
        .expect("list");
    assert_eq!(asked_for_none.len(), 1, "a page of zero is a caller's slip");

    let three = store
        .list(&acme(), "user-7", InboxQuery::page(3))
        .await
        .expect("list");
    let ids: Vec<_> = three.iter().map(|n| n.id().0).collect();
    let mut descending = ids.clone();
    descending.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(
        ids, descending,
        "newest first, even on a fixed clock where every created_at is equal"
    );
}

#[test]
fn the_debug_of_a_notification_does_not_print_the_product_payload() {
    // `data` is the product's: an invitation token, an invoice total, a document
    // title. All three would otherwise land in every log line.
    let new = NewNotification::new(acme(), "user-7", "invitation.accepted")
        .subject("Ana accepted your invitation")
        .data(serde_json::json!({ "token": "inv_live_do_not_log" }));
    let stored = new
        .into_notification(
            seiva_core::ports::Id([1; 16]),
            FixedClock::at_unix_secs(1).now(),
        )
        .expect("valid");

    let rendered = format!("{stored:?}");
    assert!(
        !rendered.contains("inv_live_do_not_log"),
        "the payload must not reach a log line: {rendered}"
    );
    assert!(
        rendered.contains("invitation.accepted"),
        "the type is what makes the line useful: {rendered}"
    );
    assert!(
        rendered.contains("Ana accepted your invitation"),
        "and so is the subject, which is already shown in a list: {rendered}"
    );
}

#[tokio::test]
async fn an_old_notification_is_still_reached_by_id_by_page_and_by_mark_all() {
    let store = store();
    let first = store.store(invitation(acme(), "user-7")).await.unwrap();
    for _ in 0..(MAX_PAGE + 10) {
        store.store(invitation(acme(), "user-7")).await.unwrap();
    }
    let found = store.get(&acme(), "user-7", first.id()).await.unwrap();
    assert_eq!(found, Some(first.clone()));
    assert_eq!(
        store.get(&other(), "user-7", first.id()).await.unwrap(),
        None
    );

    let page = InboxQuery::page(MAX_PAGE);
    let newest = store.list(&acme(), "user-7", page).await.unwrap();
    let rest = page.before(newest.last().unwrap().id());
    let rest = store.list(&acme(), "user-7", rest).await.unwrap();
    assert_eq!(rest.len(), 11);
    assert_eq!(rest.last(), Some(&first));

    // More unread ones than a page holds: the provided body has to go on.
    let now = FixedClock::at_unix_secs(2_000).now();
    let marked = store.mark_all_read(&acme(), "user-7", now).await.unwrap();
    assert_eq!(marked, MAX_PAGE as u64 + 11);
    assert_eq!(store.unread_count(&acme(), "user-7").await.unwrap(), 0);
}
