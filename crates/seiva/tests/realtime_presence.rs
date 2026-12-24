//! ADR 0031's presence: who is on a topic, scoped, and without the roster
//! becoming an authorisation leak.
//!
//! Three properties carry the slice, and each has a probe:
//!
//! 1. A roster names **subjects**, never principals: a room must not tell its
//!    members which of them is an administrator.
//! 2. A roster is one row per **person**, not per socket.
//! 3. A roster is **scoped**: two tenants on the same room label do not see each
//!    other, and a departure in one is not a departure in the other.

#![cfg(feature = "realtime")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva::identity::Principal;
use seiva::realtime::{
    merge_rosters, Authenticated, Frame, Hub, HubConfig, NoPresence, PresenceBackend,
    PresenceEntry, PresenceError, Topic,
};
use seiva_core::ports::Scope;

fn identity(subject: &str, tenant: &str) -> Authenticated {
    Authenticated::new(
        // The permission is the point of test 1: it must not reach a roster.
        Principal::in_tenant(subject, tenant, ["realtime.connect", "tenant.admin"]),
        Scope::tenant(tenant).expect("non-empty tenant"),
    )
}

fn acme() -> Scope {
    Scope::tenant("acme").expect("non-empty tenant")
}

fn globex() -> Scope {
    Scope::tenant("globex").expect("non-empty tenant")
}

/// Records what the hub reported, and can be made to fail.
struct Recorder {
    reports: Mutex<Vec<(String, String, bool)>>,
    remote: Mutex<Vec<PresenceEntry>>,
    broken: bool,
}

impl Recorder {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            reports: Mutex::new(Vec::new()),
            remote: Mutex::new(Vec::new()),
            broken: false,
        })
    }

    fn broken() -> Arc<Self> {
        Arc::new(Self {
            reports: Mutex::new(Vec::new()),
            remote: Mutex::new(Vec::new()),
            broken: true,
        })
    }

    fn with_remote(entries: Vec<PresenceEntry>) -> Arc<Self> {
        Arc::new(Self {
            reports: Mutex::new(Vec::new()),
            remote: Mutex::new(entries),
            broken: false,
        })
    }

    /// Every report, as `(topic, subject, joined)`.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    fn reports(&self) -> Vec<(String, String, bool)> {
        self.reports.lock().expect("reports mutex").clone()
    }

    fn fail_if_broken(&self) -> Result<(), PresenceError> {
        if self.broken {
            return Err(PresenceError::Backend("presence store unreachable".into()));
        }
        Ok(())
    }
}

#[async_trait]
impl PresenceBackend for Recorder {
    async fn joined(&self, topic: &Topic, subject: &str) -> Result<(), PresenceError> {
        self.reports.lock().expect("reports mutex").push((
            topic.as_str().to_owned(),
            subject.to_owned(),
            true,
        ));
        self.fail_if_broken()
    }

    async fn departed(&self, topic: &Topic, subject: &str) -> Result<(), PresenceError> {
        self.reports.lock().expect("reports mutex").push((
            topic.as_str().to_owned(),
            subject.to_owned(),
            false,
        ));
        self.fail_if_broken()
    }

    async fn remote_roster(&self, _topic: &Topic) -> Result<Vec<PresenceEntry>, PresenceError> {
        self.fail_if_broken()?;
        Ok(self.remote.lock().expect("remote mutex").clone())
    }
}

// ---------------------------------------------------------------------------
// 1. What a roster carries.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_roster_names_the_subject_and_nothing_else_of_the_principal() {
    let hub = Hub::new();
    let a = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.subscribe(a.id, "room:1"));

    let roster = hub.local_roster(&Topic::new("room:1"));
    assert_eq!(roster, vec![PresenceEntry::new("ana", 1)]);

    // The roster is read by the other participants. A principal's permissions
    // travelling with it would tell a room which of its members is an
    // administrator — an authorisation surface nobody designed.
    let rendered = format!("{roster:?}");
    assert!(
        !rendered.contains("tenant.admin"),
        "a permission reached the roster: {rendered}"
    );
    assert!(
        !rendered.contains("realtime.connect"),
        "a permission reached the roster: {rendered}"
    );
}

#[tokio::test]
async fn an_entry_cannot_be_widened_by_a_caller_into_carrying_more() {
    // `PresenceEntry` is `#[non_exhaustive]`, so a product cannot build one with
    // a literal and a future field cannot be a breaking change. The constructor
    // is the only way in, and it takes exactly a subject and a count.
    let entry = PresenceEntry::new("ana", 2);
    assert_eq!(entry.subject, "ana");
    assert_eq!(entry.connections, 2);
}

// ---------------------------------------------------------------------------
// 2. One row per person.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_devices_are_one_person_with_two_connections() {
    let hub = Hub::new();
    let phone = hub.register(identity("ana", "acme")).expect("register");
    let laptop = hub.register(identity("ana", "acme")).expect("register");
    let other = hub.register(identity("bruno", "acme")).expect("register");
    for id in [phone.id, laptop.id, other.id] {
        assert!(hub.subscribe(id, "room:1"));
    }

    assert_eq!(
        hub.subscriber_count(&Topic::new("room:1")),
        3,
        "three sockets"
    );
    assert_eq!(
        hub.local_roster(&Topic::new("room:1")),
        vec![PresenceEntry::new("ana", 2), PresenceEntry::new("bruno", 1)],
        "two people, sorted by subject"
    );
}

#[tokio::test]
async fn closing_one_of_two_tabs_does_not_read_as_leaving() {
    let hub = Hub::new();
    let phone = hub.register(identity("ana", "acme")).expect("register");
    let laptop = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.subscribe(phone.id, "room:1"));
    assert!(hub.subscribe(laptop.id, "room:1"));

    hub.deregister(laptop.id);

    // Still present, with one connection — not gone.
    assert_eq!(
        hub.local_roster(&Topic::new("room:1")),
        vec![PresenceEntry::new("ana", 1)]
    );
}

#[tokio::test]
async fn a_connection_subscribed_to_nothing_is_present_nowhere() {
    let hub = Hub::new();
    let _a = hub.register(identity("ana", "acme")).expect("register");
    assert_eq!(hub.connection_count(), 1, "connected");
    assert!(
        hub.local_roster(&Topic::new("room:1")).is_empty(),
        "being online is not being in a room"
    );
}

#[tokio::test]
async fn a_shed_slow_consumer_leaves_no_ghost_in_the_roster() {
    // The fan-out closes a connection whose queue is full. If that path left the
    // subject in the roster, a room would show somebody who is no longer there
    // and will never speak again.
    let hub = Hub::with_config(HubConfig {
        send_buffer: 1,
        ..HubConfig::default()
    });
    let slow = hub.register(identity("ana", "acme")).expect("register");
    let fast = hub.register(identity("bruno", "acme")).expect("register");
    assert!(hub.subscribe(slow.id, "room:1"));
    assert!(hub.subscribe(fast.id, "room:1"));
    // Never read `slow.rx`: its one slot fills and the next publish sheds it.
    let mut fast = fast;

    hub.publish("room:1", Frame::text("one"))
        .await
        .expect("publish");
    // Bruno drains his one slot; Ana never does, so hers stays full.
    assert_eq!(
        fast.rx.try_recv().expect("bruno read it"),
        Frame::text("one")
    );
    let second = hub
        .publish("room:1", Frame::text("two"))
        .await
        .expect("publish");
    assert_eq!(second.shed, 1, "the slow consumer was shed, and only her");
    assert_eq!(second.delivered, 1, "bruno still got it");

    assert_eq!(
        hub.local_roster(&Topic::new("room:1")),
        vec![PresenceEntry::new("bruno", 1)],
        "the shed connection is gone from the roster too"
    );
}

// ---------------------------------------------------------------------------
// 3. Scope.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn two_tenants_on_the_same_room_label_do_not_see_each_other() {
    let hub = Hub::builder().tenant_scoped(true).build();
    let theirs = hub.register(identity("ana", "globex")).expect("register");
    let ours = hub.register(identity("bruno", "acme")).expect("register");
    assert!(hub.subscribe(theirs.id, "room:1"));
    assert!(hub.subscribe(ours.id, "room:1"));

    assert_eq!(
        hub.roster_for(&acme(), "room:1"),
        vec![PresenceEntry::new("bruno", 1)]
    );
    assert_eq!(
        hub.roster_for(&globex(), "room:1"),
        vec![PresenceEntry::new("ana", 1)]
    );
}

#[tokio::test]
async fn a_departure_in_one_tenant_is_not_a_departure_in_the_other() {
    let hub = Hub::builder().tenant_scoped(true).build();
    let theirs = hub.register(identity("ana", "globex")).expect("register");
    let ours = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.subscribe(theirs.id, "room:1"));
    assert!(hub.subscribe(ours.id, "room:1"));

    // Same subject in both tenants: a roster keyed on the subject alone, without
    // the tenant in the topic key, would merge them into one entry of two.
    assert_eq!(
        hub.roster_for(&acme(), "room:1"),
        vec![PresenceEntry::new("ana", 1)]
    );

    hub.deregister(ours.id);

    assert!(hub.roster_for(&acme(), "room:1").is_empty());
    assert_eq!(
        hub.roster_for(&globex(), "room:1"),
        vec![PresenceEntry::new("ana", 1)],
        "the other tenant's Ana is still there"
    );
}

// ---------------------------------------------------------------------------
// The backend seam.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_default_hub_reports_to_nobody_and_aggregates_nothing() {
    let hub = Hub::new();
    let a = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.join(a.id, "room:1").await.expect("join"));

    // `NoPresence` is the default, so the roster is simply this pod's and a
    // single-replica service pays nothing.
    assert_eq!(
        hub.roster(&acme(), "room:1").await.expect("roster"),
        vec![PresenceEntry::new("ana", 1)]
    );
    assert!(matches!(NoPresence.remote_roster(&Topic::new("x")).await, Ok(v) if v.is_empty()));
}

#[tokio::test]
async fn joining_and_leaving_are_reported_under_the_tenants_own_key() {
    let presence = Recorder::new();
    let hub = Hub::builder()
        .presence(Arc::clone(&presence) as Arc<dyn PresenceBackend>)
        .tenant_scoped(true)
        .build();
    let a = hub.register(identity("ana", "acme")).expect("register");

    assert!(hub.join(a.id, "room:1").await.expect("join"));
    assert!(hub.leave(a.id, "room:1").await.expect("leave"));

    let reports = presence.reports();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].1, "ana");
    assert!(reports[0].2, "the first report is an arrival");
    assert!(!reports[1].2, "the second is a departure");
    // The topic the other pods hear is the tenant's own, not the bare label:
    // otherwise two tenants' rooms are one room in the presence store.
    for (topic, _, _) in &reports {
        assert!(
            topic.contains("acme"),
            "the reported topic is not tenant-filed: {topic}"
        );
        assert!(topic.contains("room:1"), "{topic}");
    }
}

#[tokio::test]
async fn a_dropped_connection_is_reported_as_gone_from_every_room() {
    let presence = Recorder::new();
    let hub = Hub::builder()
        .presence(Arc::clone(&presence) as Arc<dyn PresenceBackend>)
        .build();
    let a = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.join(a.id, "room:1").await.expect("join"));
    assert!(hub.join(a.id, "room:2").await.expect("join"));

    hub.close(a.id).await.expect("close");

    let departures: Vec<String> = presence
        .reports()
        .into_iter()
        .filter(|(_, _, joined)| !joined)
        .map(|(topic, _, _)| topic)
        .collect();
    assert_eq!(
        departures.len(),
        2,
        "both rooms heard about it: {departures:?}"
    );
    assert!(departures.contains(&"room:1".to_owned()));
    assert!(departures.contains(&"room:2".to_owned()));
    assert_eq!(hub.connection_count(), 0);
}

#[tokio::test]
async fn an_unreachable_presence_store_does_not_cost_a_client_its_frames() {
    // The frames are the point; the roster is the decoration. A presence store
    // that is down must not stop a subscription, or a chat outage becomes a
    // presence outage.
    let hub = Hub::builder()
        .presence(Recorder::broken() as Arc<dyn PresenceBackend>)
        .build();
    let a = hub.register(identity("ana", "acme")).expect("register");

    let err = hub
        .join(a.id, "room:1")
        .await
        .expect_err("the store is down");
    assert!(format!("{err}").contains("presence store unreachable"));

    // Subscribed anyway, and the frame arrives.
    let mut a = a;
    let delivery = hub
        .publish("room:1", Frame::text("hello"))
        .await
        .expect("publish");
    assert_eq!(delivery.delivered, 1);
    assert_eq!(a.rx.try_recv().expect("delivered"), Frame::text("hello"));
}

#[tokio::test]
async fn a_roster_that_cannot_be_read_is_an_error_and_not_a_half_answer() {
    // Returning the local half would tell a client that the people on the other
    // pods are absent. "I could not answer" is the truth; "they are not here" is
    // a lie a client will render.
    let hub = Hub::builder()
        .presence(Recorder::broken() as Arc<dyn PresenceBackend>)
        .build();
    let a = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.subscribe(a.id, "room:1"));
    assert_eq!(
        hub.local_roster(&Topic::new("room:1")),
        vec![PresenceEntry::new("ana", 1)],
        "the local view is fine"
    );

    hub.roster(&acme(), "room:1")
        .await
        .expect_err("the aggregated roster is not answerable");
}

#[tokio::test]
async fn the_same_person_on_two_pods_is_one_row_with_both_connections() {
    let presence = Recorder::with_remote(vec![
        PresenceEntry::new("ana", 1),
        PresenceEntry::new("carla", 3),
    ]);
    let hub = Hub::builder()
        .presence(presence as Arc<dyn PresenceBackend>)
        .build();
    let here = hub.register(identity("ana", "acme")).expect("register");
    assert!(hub.join(here.id, "room:1").await.expect("join"));

    assert_eq!(
        hub.roster(&acme(), "room:1").await.expect("roster"),
        vec![PresenceEntry::new("ana", 2), PresenceEntry::new("carla", 3)],
        "Ana is one person on two pods, not two people"
    );
}

#[test]
fn merging_sums_one_subject_and_keeps_the_order_stable() {
    let merged = merge_rosters(
        vec![PresenceEntry::new("bruno", 1), PresenceEntry::new("ana", 2)],
        vec![PresenceEntry::new("ana", 1), PresenceEntry::new("carla", 1)],
    );
    assert_eq!(
        merged,
        vec![
            PresenceEntry::new("ana", 3),
            PresenceEntry::new("bruno", 1),
            PresenceEntry::new("carla", 1),
        ]
    );
    // Sorted, so two reads of an unchanged fleet give the same answer and a
    // client is not asked to re-sort a roster it just rendered.
    let subjects: Vec<&str> = merged.iter().map(|e| e.subject.as_str()).collect();
    let mut sorted = subjects.clone();
    sorted.sort_unstable();
    assert_eq!(subjects, sorted);
}

#[tokio::test]
async fn joining_an_unknown_connection_reports_nothing() {
    let presence = Recorder::new();
    let hub = Hub::builder()
        .presence(Arc::clone(&presence) as Arc<dyn PresenceBackend>)
        .build();
    let a = hub.register(identity("ana", "acme")).expect("register");
    let id = a.id;
    hub.deregister(id);

    assert!(!hub.join(id, "room:1").await.expect("join"));
    assert!(!hub.leave(id, "room:1").await.expect("leave"));
    hub.close(id).await.expect("close");
    assert!(
        presence.reports().is_empty(),
        "a connection that is not here is not present anywhere: {:?}",
        presence.reports()
    );
}

#[tokio::test]
async fn an_empty_room_has_an_empty_roster_rather_than_a_missing_one() {
    let hub = Hub::new();
    let counts: BTreeMap<&str, usize> = [("room:1", hub.local_roster(&Topic::new("room:1")).len())]
        .into_iter()
        .collect();
    assert_eq!(counts["room:1"], 0);
    assert!(hub.roster_for(&acme(), "nobody-here").is_empty());
    assert!(hub
        .roster(&acme(), "nobody-here")
        .await
        .expect("roster")
        .is_empty());
}
