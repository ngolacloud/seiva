//! ADR 0042's pipeline: one event, one stored notification, one job per opted-in
//! channel — and the email channel carried all the way to a delivered message.
//!
//! "Producers stay ignorant of channels." These prove that by driving the fan-out
//! and then the **real** `seiva::worker::run_worker` over both handlers, so the
//! notification job and the mail job it enqueues are both drained by the loop a
//! product already runs.

#![cfg(all(
    feature = "notifications",
    feature = "testing",
    feature = "mail",
    feature = "worker"
))]

use std::sync::Arc;
use std::time::Duration;

use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::{
    into_port_result, job_pass, Backoff, JobHandler, JobHandlers, JobPolicy, JobQueue, JobStatus,
    PassReport,
};
use seiva::mail::testing::MemoryMailer;
use seiva::mail::{Address, Mail, MailJobHandler, MailResult, MAIL_JOB_KIND};
use seiva::notifications::testing::{
    FailingPreferences, InMemoryNotificationStore, InMemoryPreferences,
};
use seiva::notifications::{
    fan_out, Channel, ChannelDefaults, DeliveryJob, EmailChannel, MailRenderer, NewNotification,
    Notification, NotificationError, NotificationPreferences, NotificationStore, SupportedChannels,
    DELIVERY_JOB_KIND,
};
use seiva::worker::{run_worker, WorkerConfig};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

fn acme() -> Scope {
    Scope::tenant("acme").expect("acme is a valid tenant id")
}

fn clock() -> FixedClock {
    FixedClock::at_unix_secs(1_000)
}

fn invitation(recipient: &str) -> NewNotification {
    NewNotification::new(acme(), recipient, "invitation.accepted")
        .actor("ana")
        .subject("Ana accepted your invitation")
        .data(serde_json::json!({ "invitation": "inv-7" }))
}

fn policy() -> JobPolicy {
    JobPolicy::new(10, Duration::from_secs(60), Backoff::default())
}

/// A product's renderer: the copy, the sender and the recipient's address are
/// all its policy, which is the whole reason this is a trait and not a function.
struct Renderer;

impl MailRenderer for Renderer {
    fn render(&self, notification: &Notification) -> MailResult<Mail> {
        Mail::builder(
            Address::named("Acme", "no-reply@acme.test")?,
            notification.scope().clone(),
            notification.subject().to_owned(),
        )
        .to(Address::new(format!(
            "{}@acme.test",
            notification.recipient()
        ))?)
        .text(format!(
            "{} ({})",
            notification.subject(),
            notification.kind()
        ))
        .build()
    }
}

/// A renderer for a recipient with no mailable address.
struct Unmailable;

impl MailRenderer for Unmailable {
    fn render(&self, notification: &Notification) -> MailResult<Mail> {
        Mail::builder(
            Address::named("Acme", "no-reply@acme.test")?,
            notification.scope().clone(),
            "x",
        )
        .to(Address::new("not an address")?)
        .text("x")
        .build()
    }
}

#[tokio::test]
async fn the_inbox_is_always_reached_and_never_enqueued() {
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());

    let report = fan_out(
        &store,
        &preferences,
        &queue,
        &ChannelDefaults::in_app_only(),
        SupportedChannels::in_app_only(),
        invitation("user-7"),
    )
    .await
    .expect("the fan-out runs");

    assert_eq!(store.len(), 1, "the notification IS stored");
    assert!(
        report.enqueued.is_empty(),
        "storing the in-app notification is delivering it; a job would show a duplicate"
    );
    assert_eq!(queue.len(), 0);
    assert_eq!(
        report.skipped,
        vec![Channel::Email, Channel::WebPush]
            .into_iter()
            .collect::<Vec<_>>()
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>(),
        "and the report says which channels a preference turned off"
    );
}

#[tokio::test]
async fn an_opted_in_channel_gets_exactly_one_job() {
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());

    let report = fan_out(
        &store,
        &preferences,
        &queue,
        &ChannelDefaults::new([Channel::InApp, Channel::Email]),
        SupportedChannels::in_app_only().with_email(),
        invitation("user-7"),
    )
    .await
    .expect("the fan-out runs");

    assert_eq!(report.enqueued, vec![Channel::Email]);
    assert_eq!(queue.len(), 1);
}

#[tokio::test]
async fn a_users_override_beats_the_products_default_in_both_directions() {
    for (default_on, override_value, expect_enqueued) in [
        (true, Some(false), false),
        (false, Some(true), true),
        (true, None, true),
        (false, None, false),
    ] {
        let store = InMemoryNotificationStore::new(clock());
        let preferences = InMemoryPreferences::new();
        let queue = InMemoryJobQueue::new(clock());
        preferences
            .set_override(
                &acme(),
                "user-7",
                "invitation.accepted",
                Channel::Email,
                override_value,
            )
            .await
            .expect("set");

        let defaults = if default_on {
            ChannelDefaults::new([Channel::InApp, Channel::Email])
        } else {
            ChannelDefaults::in_app_only()
        };
        let report = fan_out(
            &store,
            &preferences,
            &queue,
            &defaults,
            SupportedChannels::in_app_only().with_email(),
            invitation("user-7"),
        )
        .await
        .expect("the fan-out runs");

        assert_eq!(
            report.enqueued.contains(&Channel::Email),
            expect_enqueued,
            "default_on={default_on}, override={override_value:?}: an unsubscribe a new \
             product default could silently undo is not an unsubscribe"
        );
    }
}

#[tokio::test]
async fn an_override_is_per_type_not_per_user() {
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());
    preferences
        .set_override(
            &acme(),
            "user-7",
            "invitation.accepted",
            Channel::Email,
            Some(false),
        )
        .await
        .expect("set");

    let defaults = ChannelDefaults::new([Channel::InApp, Channel::Email]);
    let supported = SupportedChannels::in_app_only().with_email();

    let muted = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7"),
    )
    .await
    .expect("fan-out");
    let other_type = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        NewNotification::new(acme(), "user-7", "security.sign_in").subject("New sign-in"),
    )
    .await
    .expect("fan-out");

    assert!(!muted.enqueued.contains(&Channel::Email));
    assert!(
        other_type.enqueued.contains(&Channel::Email),
        "muting invitations must not mute a sign-in alert"
    );
}

#[tokio::test]
async fn a_preference_lookup_that_fails_does_not_mail_everybody() {
    let store = InMemoryNotificationStore::new(clock());
    let queue = InMemoryJobQueue::new(clock());

    let outcome = fan_out(
        &store,
        &FailingPreferences,
        &queue,
        &ChannelDefaults::new([Channel::InApp, Channel::Email]),
        SupportedChannels::in_app_only().with_email(),
        invitation("user-7"),
    )
    .await;

    assert!(
        matches!(outcome, Err(NotificationError::Backend(_))),
        "a transient preference-store failure must not become a send to somebody \
         who unsubscribed, got {outcome:?}"
    );
    assert_eq!(queue.len(), 0, "and nothing was enqueued");
    assert_eq!(
        store.len(),
        1,
        "the notification is still in the inbox, so the user is not left with nothing"
    );
}

#[tokio::test]
async fn a_channel_with_no_adapter_is_refused_rather_than_skipped() {
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());

    let outcome = fan_out(
        &store,
        &preferences,
        &queue,
        &ChannelDefaults::new([Channel::InApp, Channel::WebPush]),
        SupportedChannels::in_app_only(),
        invitation("user-7"),
    )
    .await;

    let Err(NotificationError::UnsupportedChannel(channel)) = outcome else {
        panic!("a channel with no adapter must fail loudly, got {outcome:?}");
    };
    assert_eq!(channel, Channel::WebPush);
    assert!(
        channel.to_string().contains("web-push"),
        "and the error must name it, so the operator knows what is not wired"
    );
    assert_eq!(store.len(), 1, "the inbox copy still exists");
}

#[tokio::test]
async fn replaying_the_same_event_notifies_once() {
    // A mapper that runs twice for the same event is the ordinary case, not the
    // exotic one: at-least-once delivery is what an event bus promises. This
    // calls the REAL fan-out twice — building the second job by hand would prove
    // the queue's idempotency and nothing about the fan-out's.
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());
    let defaults = ChannelDefaults::new([Channel::InApp, Channel::Email]);
    let supported = SupportedChannels::in_app_only().with_email();

    let first = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7").dedupe_key("orders.placed:evt-9"),
    )
    .await
    .expect("fan-out");
    let second = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7").dedupe_key("orders.placed:evt-9"),
    )
    .await
    .expect("the replay also succeeds, it just does nothing new");

    assert_eq!(
        second.notification, first.notification,
        "the store returns the FIRST notification, so the id is stable"
    );
    assert_eq!(store.len(), 1, "and the user sees one inbox entry, not two");
    assert_eq!(queue.len(), 1, "and one delivery job, not two");
    assert_eq!(
        store.unread_count(&acme(), "user-7").await.unwrap(),
        1,
        "so the unread badge says one"
    );
}

#[tokio::test]
async fn without_a_dedupe_key_two_fan_outs_are_two_notifications() {
    // The other side of the line: with no key, nothing says the two calls are the
    // same event, and a framework that guessed would silently swallow a second
    // genuine notification.
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());
    let defaults = ChannelDefaults::new([Channel::InApp, Channel::Email]);
    let supported = SupportedChannels::in_app_only().with_email();

    let first = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7"),
    )
    .await
    .expect("fan-out");
    let second = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7"),
    )
    .await
    .expect("fan-out");

    assert_ne!(second.notification, first.notification);
    assert_eq!(store.len(), 2);
    assert_eq!(queue.len(), 2);
}

#[tokio::test]
async fn a_dedupe_key_does_not_leak_across_tenants_or_recipients() {
    let store = InMemoryNotificationStore::new(clock());
    let preferences = InMemoryPreferences::new();
    let queue = InMemoryJobQueue::new(clock());
    let defaults = ChannelDefaults::in_app_only();
    let supported = SupportedChannels::in_app_only();

    let mine = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-7").dedupe_key("evt-9"),
    )
    .await
    .expect("fan-out");
    let colleague = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        invitation("user-8").dedupe_key("evt-9"),
    )
    .await
    .expect("fan-out");
    let other_tenant = fan_out(
        &store,
        &preferences,
        &queue,
        &defaults,
        supported,
        NewNotification::new(
            Scope::tenant("globex").expect("a valid tenant"),
            "user-7",
            "invitation.accepted",
        )
        .dedupe_key("evt-9"),
    )
    .await
    .expect("fan-out");

    assert_ne!(
        colleague.notification, mine.notification,
        "two people are notified of the same event separately"
    );
    assert_ne!(
        other_tenant.notification, mine.notification,
        "and a key is never global: one tenant's event id must not suppress another's"
    );
    assert_eq!(store.len(), 3);
}

#[tokio::test]
async fn the_delivery_payload_round_trips_the_id_as_hex() {
    let payload = DeliveryJob {
        notification: seiva_core::ports::Id([0xab; 16]),
        channel: Channel::Email,
        recipient: "user-7".to_owned(),
    };
    let json = serde_json::to_string(&payload).expect("serialise");

    assert!(
        json.contains("abababababababababababababababab"),
        "an operator holding an id must be able to grep a parked payload for it: {json}"
    );
    assert!(
        json.contains("\"email\""),
        "the channel is readable too: {json}"
    );

    let back: DeliveryJob = serde_json::from_str(&json).expect("deserialise");
    assert_eq!(back.notification, payload.notification);
    assert_eq!(back.channel, Channel::Email);

    for bad in [r#""abab""#, r#""zz","#, "\"\""] {
        let forged = json.replace("\"abababababababababababababababab\"", bad);
        assert!(
            serde_json::from_str::<DeliveryJob>(&forged).is_err(),
            "a short or non-hex id must be refused, not zero-filled: {forged}"
        );
    }
}

#[tokio::test]
async fn the_email_channel_refuses_a_delivery_for_another_channel() {
    let store = Arc::new(InMemoryNotificationStore::new(clock()));
    let mail_queue = Arc::new(InMemoryJobQueue::new(clock()));
    let notifications = InMemoryJobQueue::new(clock());
    let stored = store.store(invitation("user-7")).await.expect("store");

    let payload = DeliveryJob {
        notification: stored.id(),
        channel: Channel::WebPush,
        recipient: "user-7".to_owned(),
    };
    notifications
        .enqueue(seiva::jobs::NewJob::new(
            DELIVERY_JOB_KIND,
            serde_json::to_vec(&payload).expect("serialise"),
            acme(),
        ))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new().with(
        DELIVERY_JOB_KIND,
        Arc::new(EmailChannel::new(
            Arc::clone(&store),
            Renderer,
            Arc::clone(&mail_queue),
        )) as Arc<dyn JobHandler>,
    );
    let report = job_pass(&notifications, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(
        report.dead, 1,
        "one kind serves every channel, so a handler must refuse the channels it does not do"
    );
    assert_eq!(mail_queue.len(), 0);
}

#[tokio::test]
async fn the_email_channel_will_not_read_another_tenants_notification() {
    // The scope comes from the JOB, which the queue stamped — not from the
    // payload. A payload an operator edited must not be able to name another
    // tenant's notification and have it mailed out.
    let store = Arc::new(InMemoryNotificationStore::new(clock()));
    let mail_queue = Arc::new(InMemoryJobQueue::new(clock()));
    let notifications = InMemoryJobQueue::new(clock());
    let stored = store.store(invitation("user-7")).await.expect("store");

    let payload = DeliveryJob {
        notification: stored.id(),
        channel: Channel::Email,
        recipient: "user-7".to_owned(),
    };
    notifications
        .enqueue(seiva::jobs::NewJob::new(
            DELIVERY_JOB_KIND,
            serde_json::to_vec(&payload).expect("serialise"),
            Scope::tenant("globex").expect("a valid tenant"),
        ))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new().with(
        DELIVERY_JOB_KIND,
        Arc::new(EmailChannel::new(
            Arc::clone(&store),
            Renderer,
            Arc::clone(&mail_queue),
        )) as Arc<dyn JobHandler>,
    );
    let report = job_pass(&notifications, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(report.dead, 1);
    assert_eq!(
        mail_queue.len(),
        0,
        "above all, no message was enqueued for another tenant's notification"
    );
}

#[tokio::test]
async fn an_unmailable_recipient_dead_letters_instead_of_burning_five_attempts() {
    let store = Arc::new(InMemoryNotificationStore::new(clock()));
    let mail_queue = Arc::new(InMemoryJobQueue::new(clock()));
    let notifications = InMemoryJobQueue::new(clock());
    let stored = store.store(invitation("user-7")).await.expect("store");

    let payload = DeliveryJob {
        notification: stored.id(),
        channel: Channel::Email,
        recipient: "user-7".to_owned(),
    };
    let id = notifications
        .enqueue(seiva::jobs::NewJob::new(
            DELIVERY_JOB_KIND,
            serde_json::to_vec(&payload).expect("serialise"),
            acme(),
        ))
        .await
        .expect("enqueue")
        .id();

    let handlers = JobHandlers::new().with(
        DELIVERY_JOB_KIND,
        Arc::new(EmailChannel::new(
            Arc::clone(&store),
            Unmailable,
            Arc::clone(&mail_queue),
        )) as Arc<dyn JobHandler>,
    );
    let report = job_pass(&notifications, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(report.dead, 1);
    assert_eq!(report.retried, 0, "a bad address will be bad next time too");
    assert_eq!(notifications.status(id), Some(JobStatus::Dead));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_real_loop_carries_an_event_all_the_way_to_a_delivered_message() {
    // ADR 0042 end to end over ADR 0041 and ADR 0034: fan out, let the real
    // `run_worker` drain the notification job, which enqueues a mail job, which
    // the same loop drains into the mailer.
    let store = Arc::new(InMemoryNotificationStore::new(clock()));
    let preferences = InMemoryPreferences::new();
    let queue = Arc::new(InMemoryJobQueue::new(clock()));
    let mailer = MemoryMailer::new();

    for n in 0..3_u8 {
        fan_out(
            &*store,
            &preferences,
            &*queue,
            &ChannelDefaults::new([Channel::InApp, Channel::Email]),
            SupportedChannels::in_app_only().with_email(),
            NewNotification::new(acme(), format!("user-{n}"), "invitation.accepted")
                .subject(format!("Invitation {n}")),
        )
        .await
        .expect("the fan-out runs");
    }
    assert_eq!(queue.len(), 3);
    assert_eq!(
        mailer.count(),
        0,
        "nothing has been sent in the request path"
    );

    // ONE registry with BOTH handlers: the mail job the email channel enqueues is
    // claimed by the same pass, which is what a product's worker actually looks
    // like.
    let handlers = JobHandlers::new()
        .with(
            DELIVERY_JOB_KIND,
            Arc::new(EmailChannel::new(
                Arc::clone(&store),
                Renderer,
                Arc::clone(&queue),
            )) as Arc<dyn JobHandler>,
        )
        .with(
            MAIL_JOB_KIND,
            Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn JobHandler>,
        );
    let policy = JobPolicy::new(2, Duration::from_secs(60), Backoff::default());

    let delivered = mailer.clone();
    let shutdown = async move {
        loop {
            if delivered.count() == 3 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    let pass_queue = Arc::clone(&queue);
    let report = run_worker(
        WorkerConfig::new("notifications", Duration::from_millis(50)).drain_fast_at(2),
        shutdown,
        || {
            let queue = Arc::clone(&pass_queue);
            let handlers = handlers.clone();
            async move {
                into_port_result(job_pass(&*queue, &handlers, &policy).await)
                    .map(PassReport::processed)
            }
        },
    )
    .await;

    assert_eq!(report.errors, 0);
    assert_eq!(
        report.processed, 6,
        "three notification jobs and the three mail jobs they enqueued: {report:?}"
    );
    assert_eq!(mailer.count(), 3);
    let subjects: Vec<String> = mailer
        .sent()
        .iter()
        .map(|m| m.subject().to_owned())
        .collect();
    assert!(subjects.contains(&"Invitation 0".to_owned()));
    assert!(subjects.contains(&"Invitation 2".to_owned()));
    assert_eq!(
        store.unread_count(&acme(), "user-0").await.unwrap(),
        1,
        "and the inbox copy is still there, unread, for the reader who comes back"
    );
}

/// The job may wait behind a queue while the inbox goes on filling up: the notification
/// it names is then no longer on the newest page, and its email still has to leave.
#[tokio::test]
async fn an_email_still_leaves_when_newer_notifications_buried_its_own() {
    let store = Arc::new(InMemoryNotificationStore::new(clock()));
    let queue = InMemoryJobQueue::new(clock());
    let defaults = ChannelDefaults::new([Channel::Email]);
    fan_out(
        &store,
        &InMemoryPreferences::new(),
        &queue,
        &defaults,
        SupportedChannels::in_app_only().with_email(),
        invitation("user-7"),
    )
    .await
    .expect("fan out");
    for _ in 0..seiva::notifications::MAX_PAGE {
        store.store(invitation("user-7")).await.expect("store");
    }

    let mail_queue = Arc::new(InMemoryJobQueue::new(clock()));
    let handlers = JobHandlers::new().with(
        DELIVERY_JOB_KIND,
        Arc::new(EmailChannel::new(
            Arc::clone(&store),
            Renderer,
            Arc::clone(&mail_queue),
        )) as Arc<dyn JobHandler>,
    );
    let report = job_pass(&queue, &handlers, &policy())
        .await
        .expect("the pass runs");
    assert_eq!((report.acked, mail_queue.len()), (1, 1));
}
