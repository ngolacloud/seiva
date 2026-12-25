//! The live in-app push: what a reader with a socket open sees arrive, and —
//! mostly — what never crosses the socket and whose topic it must not reach.
//!
//! ADR 0042's gap, in its own words: "A reader who comes back sees the
//! notification; a reader with a socket open does not see it arrive." These
//! prove the arrival, and they prove it over the **real** ADR 0031 hub as well
//! as over a double, because a double cannot show that two tenants are filed
//! apart.

#![cfg(all(feature = "notifications", feature = "testing", feature = "realtime"))]

use std::sync::Arc;

use seiva::identity::Principal;
use seiva::jobs::testing::InMemoryJobQueue;
use seiva::notifications::testing::{
    InMemoryNotificationStore, InMemoryPreferences, RecordingPublisher,
};
use seiva::notifications::{
    fan_out, fan_out_live, inbox_topic, Channel, ChannelDefaults, HubPublisher, InAppPublisher,
    LiveNotice, NewNotification, NoLivePush, NotificationError, NotificationPreferences,
    NotificationStore, SupportedChannels, INBOX_TOPIC_PREFIX,
};
use seiva::realtime::{Authenticated, Frame, Hub, HubConfig, NoBridge};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

const TOKEN: &str = "inv-7-secret-token";

fn tenant(name: &str) -> Scope {
    Scope::tenant(name).expect("a valid tenant id")
}

fn clock() -> FixedClock {
    FixedClock::at_unix_secs(1_000)
}

fn invitation(scope: Scope, recipient: &str) -> NewNotification {
    NewNotification::new(scope, recipient, "invitation.accepted")
        .actor("ana")
        .subject("Ana accepted your invitation")
        .data(serde_json::json!({ "invitation": TOKEN }))
}

fn identity(subject: &str, tenant_id: &str) -> Authenticated {
    Authenticated::new(
        Principal::in_tenant(subject, tenant_id, ["realtime.connect"]),
        Scope::tenant(tenant_id).expect("a valid tenant id"),
    )
}

struct Parts {
    store: InMemoryNotificationStore<FixedClock>,
    preferences: InMemoryPreferences,
    queue: InMemoryJobQueue<FixedClock>,
    defaults: ChannelDefaults,
}

fn parts() -> Parts {
    Parts {
        store: InMemoryNotificationStore::new(clock()),
        preferences: InMemoryPreferences::new(),
        queue: InMemoryJobQueue::new(clock()),
        defaults: ChannelDefaults::in_app_only(),
    }
}

// ---------------------------------------------------------------------------
// What the crate did before this slice.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_fan_out_that_takes_no_publisher_leaves_an_open_socket_silent() {
    // The gap ADR 0042 recorded, measured against the REAL hub rather than a
    // double: bob is connected and subscribed to his own inbox topic, and the
    // old entry point still leaves him hearing nothing. A double could not show
    // this, because the old entry point has no double to hand.
    let hub = Hub::tenant_scoped(HubConfig::default(), Arc::new(NoBridge));
    let mut bob = hub.register(identity("bob", "acme")).expect("register");
    hub.subscribe(bob.id, inbox_topic("bob"));

    let p = parts();
    fan_out(
        &p.store,
        &p.preferences,
        &p.queue,
        &p.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect("stored");

    assert_eq!(p.store.len(), 1, "the inbox is still the record");
    assert!(
        bob.rx.try_recv().is_err(),
        "a reader with a socket open does not see it arrive"
    );
    assert_eq!(
        hub.subscriber_count(&hub.scoped_topic(&tenant("acme"), inbox_topic("bob"))),
        1,
        "and that is not because nobody was listening"
    );
}

// ---------------------------------------------------------------------------
// The arrival.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_stored_notification_reaches_its_recipients_inbox_topic() {
    let p = parts();
    let seen = RecordingPublisher::new();

    let report = fan_out_live(
        &p.store,
        &p.preferences,
        &p.queue,
        &seen,
        &p.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect("stored and pushed");

    let pushed = seen.pushed();
    assert_eq!(pushed.len(), 1);
    let (topic, notice) = &pushed[0];
    assert_eq!(topic, "notifications:bob");
    assert_eq!(
        notice.id, report.notification,
        "the client upserts on the id"
    );
    assert_eq!(notice.kind, "invitation.accepted");
    assert_eq!(notice.subject, "Ana accepted your invitation");
    assert_eq!(notice.actor.as_deref(), Some("ana"));
    assert!(notice.unread, "it has not been read yet");
}

#[tokio::test]
async fn the_notice_carries_the_envelope_and_never_the_payload() {
    let p = parts();
    let seen = RecordingPublisher::new();

    fan_out_live(
        &p.store,
        &p.preferences,
        &p.queue,
        &seen,
        &p.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect("pushed");

    // The whole frame, as it would go on the wire. `data` is the product's: an
    // invitation token, an invoice total, a one-time code. The inbox is the
    // record and the client fetches from it.
    let wire = serde_json::to_string(&seen.pushed()[0].1).expect("serialises");
    assert!(
        !wire.contains(TOKEN),
        "the payload must not cross the socket: {wire}"
    );
    assert!(!wire.contains("invitation\":\""), "no `data` object at all");
    assert!(
        wire.contains("invitation.accepted"),
        "the kind is the envelope"
    );
}

#[tokio::test]
async fn the_notice_round_trips_as_the_client_will_read_it() {
    let p = parts();
    let seen = RecordingPublisher::new();
    fan_out_live(
        &p.store,
        &p.preferences,
        &p.queue,
        &seen,
        &p.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect("pushed");

    let notice = seen.pushed()[0].1.clone();
    let wire = serde_json::to_string(&notice).expect("serialises");
    let back: LiveNotice = serde_json::from_str(&wire).expect("a client parses it");
    assert_eq!(back, notice);
    // The same thirty-two hex digits a delivery job carries, so a client that
    // already keys on a notification id does not learn a second spelling.
    let id_field = serde_json::from_str::<serde_json::Value>(&wire).expect("json")["id"]
        .as_str()
        .expect("a string")
        .to_owned();
    assert_eq!(id_field.len(), 32, "{id_field}");
    assert!(id_field.chars().all(|c| c.is_ascii_hexdigit()));
}

// ---------------------------------------------------------------------------
// Whose topic it reaches. The part that is not a nicety.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_recipients_in_one_tenant_do_not_share_a_topic() {
    let p = parts();
    let seen = RecordingPublisher::new();

    for recipient in ["bob", "carol"] {
        fan_out_live(
            &p.store,
            &p.preferences,
            &p.queue,
            &seen,
            &p.defaults,
            SupportedChannels::in_app_only(),
            invitation(tenant("acme"), recipient),
        )
        .await
        .expect("pushed");
    }

    assert_eq!(
        seen.topics(),
        vec![
            "notifications:bob".to_string(),
            "notifications:carol".to_string()
        ]
    );
}

#[test]
fn the_recipient_is_the_last_and_only_variable_segment_of_the_topic() {
    assert_eq!(inbox_topic("bob"), "notifications:bob");
    assert!(inbox_topic("bob").starts_with(INBOX_TOPIC_PREFIX));
    // A recipient carrying a colon cannot be read as another recipient's topic,
    // because everything before the first colon is fixed and everything after it
    // is one recipient.
    assert_eq!(inbox_topic("acme:bob"), "notifications:acme:bob");
    assert_ne!(inbox_topic("acme:bob"), inbox_topic("acme"));
}

#[tokio::test]
async fn a_tenant_scoped_hub_keeps_two_tenants_inboxes_apart() {
    // The real hub, two tenants, two sockets, and both subscribed to the SAME
    // unscoped label — which is the shape a recipient-id collision takes.
    let hub = Hub::tenant_scoped(HubConfig::default(), Arc::new(NoBridge));
    let publisher = HubPublisher::new(hub.clone()).expect("a tenant-scoped hub");

    let mut acme_bob = hub.register(identity("bob", "acme")).expect("register");
    let mut globex_bob = hub.register(identity("bob", "globex")).expect("register");
    hub.subscribe(acme_bob.id, inbox_topic("bob"));
    hub.subscribe(globex_bob.id, inbox_topic("bob"));

    let p = parts();
    let stored = p
        .store
        .store(invitation(tenant("acme"), "bob"))
        .await
        .expect("stored");
    publisher.publish(&stored).await.expect("pushed");

    let frame = acme_bob.rx.try_recv().expect("acme's bob hears it");
    assert!(
        matches!(&frame, Frame::Text(body) if body.contains("invitation.accepted")),
        "{frame:?}"
    );
    assert!(
        globex_bob.rx.try_recv().is_err(),
        "globex's bob, with the same user id, must hear nothing"
    );
}

#[tokio::test]
async fn a_shared_hub_refuses_a_tenants_notice_instead_of_filing_it() {
    let hub = Hub::new();
    assert!(!hub.is_tenant_scoped());

    // Refused at construction: a deployment that wired a shared hub finds out
    // where somebody is looking, not at the first notification of the quarter.
    let refused = HubPublisher::new(hub.clone()).expect_err("not tenant-scoped");
    assert!(
        matches!(refused, NotificationError::UnscopedHub),
        "{refused}"
    );

    // And if the product says "single tenant" by name, a notice that turns out
    // to carry a tenant is still refused rather than filed on the shared topic.
    let publisher = HubPublisher::single_tenant(hub);
    let p = parts();
    let stored = p
        .store
        .store(invitation(tenant("acme"), "bob"))
        .await
        .expect("stored");
    let error = publisher.publish(&stored).await.expect_err("refused");
    assert!(matches!(error, NotificationError::UnscopedHub), "{error}");
}

#[tokio::test]
async fn a_single_tenant_product_pushes_on_the_shared_hub() {
    let hub = Hub::new();
    let publisher = HubPublisher::single_tenant(hub.clone());

    let mut bob = hub
        .register(Authenticated::new(
            Principal::new("bob", ["realtime.connect"]),
            Scope::Global,
        ))
        .expect("register");
    hub.subscribe(bob.id, inbox_topic("bob"));

    let p = parts();
    let stored = p
        .store
        .store(invitation(Scope::Global, "bob"))
        .await
        .expect("stored");
    publisher.publish(&stored).await.expect("pushed");
    assert!(
        bob.rx.try_recv().is_ok(),
        "the global scope reaches its socket"
    );
}

// ---------------------------------------------------------------------------
// What a failing push costs, and what it must not cost.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_push_that_fails_loses_neither_the_notification_nor_the_email() {
    let p = parts();
    p.preferences
        .set_override(
            &tenant("acme"),
            "bob",
            "invitation.accepted",
            Channel::Email,
            Some(true),
        )
        .await
        .expect("preference set");
    let dead = RecordingPublisher::failing("the hub is gone");

    let error = fan_out_live(
        &p.store,
        &p.preferences,
        &p.queue,
        &dead,
        &p.defaults,
        SupportedChannels::in_app_only().with_email(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect_err("the push failed");
    assert!(matches!(error, NotificationError::Backend(_)), "{error}");

    // The push is LAST on purpose. The reader who comes back still sees it, and
    // the email is already on the queue: what the failure costs is the arrival.
    assert_eq!(p.store.len(), 1, "the inbox kept it");
    assert_eq!(p.queue.len(), 1, "the email job was already enqueued");
}

#[tokio::test]
async fn a_replay_pushes_the_same_id_rather_than_a_second_notification() {
    let p = parts();
    let seen = RecordingPublisher::new();

    for _ in 0..2 {
        fan_out_live(
            &p.store,
            &p.preferences,
            &p.queue,
            &seen,
            &p.defaults,
            SupportedChannels::in_app_only(),
            invitation(tenant("acme"), "bob").dedupe_key("orders.placed:77"),
        )
        .await
        .expect("pushed");
    }

    // An event bus promises at least once, so this is the ordinary case. The
    // store returns the FIRST notification, so the second push carries the same
    // id — which is what makes a client that upserts on the id show one entry.
    assert_eq!(p.store.len(), 1, "one notification, not two");
    let pushed = seen.pushed();
    assert_eq!(pushed.len(), 2, "best-effort, so it is sent again");
    assert_eq!(pushed[0].1.id, pushed[1].1.id, "the same id both times");
    assert_eq!(pushed[0].1, pushed[1].1, "and the same notice");
}

// ---------------------------------------------------------------------------
// The surface.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_two_entry_points_are_one_code_path() {
    // `fan_out` is `fan_out_live` with a `NoLivePush`, so the reports match
    // field for field; a second implementation would drift.
    let a = parts();
    let b = parts();
    let left = fan_out(
        &a.store,
        &a.preferences,
        &a.queue,
        &a.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob").dedupe_key("e:1"),
    )
    .await
    .expect("stored");
    let right = fan_out_live(
        &b.store,
        &b.preferences,
        &b.queue,
        &NoLivePush,
        &b.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob").dedupe_key("e:1"),
    )
    .await
    .expect("stored");
    assert_eq!(left.enqueued, right.enqueued);
    assert_eq!(left.skipped, right.skipped);
}

#[tokio::test]
async fn a_publisher_is_usable_behind_an_arc() {
    // A product holds `Arc<dyn InAppPublisher>`; without the blanket impl the
    // composition root has to reach inside it at every call.
    let seen = RecordingPublisher::new();
    let shared: Arc<dyn InAppPublisher> = Arc::new(seen.clone());
    let p = parts();
    fan_out_live(
        &p.store,
        &p.preferences,
        &p.queue,
        shared.as_ref(),
        &p.defaults,
        SupportedChannels::in_app_only(),
        invitation(tenant("acme"), "bob"),
    )
    .await
    .expect("pushed");
    assert_eq!(seen.len(), 1);
}

#[test]
fn the_unscoped_hub_refusal_says_what_to_change() {
    let text = NotificationError::UnscopedHub.to_string();
    assert!(text.contains("tenant-scoped"), "{text}");
    // And it does not name a tenant, a recipient or an id: a refusal that
    // printed them would put them in every log line that printed it.
    assert!(!text.contains("acme") && !text.contains("bob"), "{text}");
}

#[test]
fn a_notice_is_cheap_enough_to_push_on_every_notification() {
    // Sanity on the shape rather than on a timing: the notice is five fields and
    // no payload, so a frame is bounded by the subject the product wrote.
    let json = serde_json::to_string(&LiveNotice {
        id: seiva_core::ports::Id([0; 16]),
        kind: "invitation.accepted".to_owned(),
        subject: "Ana accepted your invitation".to_owned(),
        actor: Some("ana".to_owned()),
        unread: true,
    })
    .expect("serialises");
    assert!(json.len() < 256, "{} bytes: {json}", json.len());
}
