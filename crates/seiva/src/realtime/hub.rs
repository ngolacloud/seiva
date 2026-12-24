//! The connection registry and fan-out core.
//!
//! The [`Hub`] is a sharded ([`DashMap`]) registry of live connections grouped by
//! [`Topic`]. [`register`](Hub::register) admits a connection under the caps,
//! handing back a [`ConnectionSink`] the transport pumps to the socket;
//! [`subscribe`](Hub::subscribe)/[`unsubscribe`](Hub::unsubscribe) move a
//! connection in and out of a topic; [`publish`](Hub::publish) delivers a frame
//! to every local subscriber **and** hands it to the bridge for other pods.
//!
//! Backpressure is per connection: each socket owns a **bounded** queue, and a
//! consumer that fills it is **shed** (closed), never buffered without bound —
//! one stalled client cannot grow the process's memory (ADR 0031).
//!
//! # Tenant-scoped topics
//!
//! A hub built with [`Hub::tenant_scoped`] files every topic under the tenant of
//! the connection that subscribes to it: a connection of tenant `acme` that asks
//! for `changes:globex` is put on *acme's* `changes:globex`, never on globex's.
//! A tenant therefore cannot read another tenant's frames by naming its topic.
//! Publish with [`publish_to`](Hub::publish_to), naming the tenant. The default
//! hubs ([`Hub::new`], [`Hub::with_config`], [`Hub::with_bridge`]) keep topics
//! shared across tenants, as before; with them, the product must check that a
//! caller may subscribe to the topics it asks for.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use dashmap::DashMap;
use tokio::sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore};

use crate::realtime::auth::Authenticated;
use crate::realtime::bridge::{BroadcastBackend, NoBridge};
use crate::realtime::presence::{
    merge_rosters, NoPresence, PresenceBackend, PresenceEntry, PresenceError,
};
use crate::realtime::{ConnectionId, Frame, RealtimeError, Topic};

/// The sentinel tenant bucket for a [`Scope::Global`](seiva_core::ports::Scope::Global)
/// connection, kept out of any real tenant's namespace by a non-identifier prefix.
const GLOBAL_TENANT_KEY: &str = "\0global";

/// Resource limits for a [`Hub`]. A persistent connection is a different resource
/// than a request (ADR 0026/0031): these bound it over its whole life.
#[derive(Clone, Copy, Debug)]
pub struct HubConfig {
    /// The per-process connection cap: once reached, a new upgrade is refused
    /// with [`RealtimeError::TooManyConnections`] (the long-lived analogue of
    /// ADR 0026's request semaphore).
    pub max_connections: usize,
    /// The per-tenant connection cap: one tenant cannot exhaust the process.
    pub max_connections_per_tenant: usize,
    /// The bounded send-queue depth per connection. When a slow consumer fills
    /// it, the connection is shed rather than buffered unbounded.
    pub send_buffer: usize,
    /// The largest frame [`publish`](Hub::publish) accepts, in bytes.
    pub max_frame_size: usize,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            max_connections: 10_000,
            max_connections_per_tenant: 1_000,
            send_buffer: 64,
            max_frame_size: 1 << 20, // 1 MiB
        }
    }
}

/// What one [`publish`](Hub::publish) did locally: how many connections received
/// the frame and how many were shed as slow consumers in the process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delivery {
    /// Connections the frame was enqueued to.
    pub delivered: usize,
    /// Connections shed (closed) because their send queue was full or gone.
    pub shed: usize,
}

/// The transport's half of a connection: the outbound frame stream to pump to
/// the socket, plus the shed signal that asks the transport to close now.
///
/// Returned by [`Hub::register`]. The transport owns this; the hub keeps the
/// matching sender and shed handle in its registry.
pub struct ConnectionSink {
    /// The connection's id in the hub.
    pub id: ConnectionId,
    /// Outbound frames to write to the socket. Yields `None` when the hub has
    /// deregistered the connection (drain and close).
    pub rx: mpsc::Receiver<Frame>,
    /// Notified when the hub sheds this connection: the transport must close the
    /// socket immediately (slow-consumer shedding).
    pub shed: Arc<Notify>,
}

/// One live connection as the hub holds it.
struct ConnEntry {
    tx: mpsc::Sender<Frame>,
    /// The authenticated subject this connection belongs to. `register` already
    /// received it; keeping it is what lets the hub answer *who* is on a topic
    /// and not merely how many sockets are.
    subject: String,
    shed: Arc<Notify>,
    /// The topics this connection is in, so deregistration cleans the reverse map.
    topics: Mutex<HashSet<Topic>>,
    /// The tenant bucket this connection counts against.
    tenant_key: String,
    /// The global connection permit, released when the entry is dropped.
    _permit: OwnedSemaphorePermit,
}

struct Inner {
    config: HubConfig,
    connections: DashMap<ConnectionId, ConnEntry>,
    /// topic → the ids subscribed to it.
    topics: DashMap<Topic, HashSet<ConnectionId>>,
    /// tenant bucket → live connection count, for the per-tenant cap.
    tenants: DashMap<String, usize>,
    bridge: Arc<dyn BroadcastBackend>,
    presence: Arc<dyn PresenceBackend>,
    permits: Arc<Semaphore>,
    next_id: AtomicU64,
    /// Topics are filed per tenant ([`Hub::tenant_scoped`]).
    tenant_scoped: bool,
}

/// The connection registry and topic fan-out core (ADR 0031). Cheap to clone —
/// every clone shares one registry.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    /// A local-only hub with [`HubConfig::default`] limits and no bridge.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(HubConfig::default())
    }

    /// A local-only hub with explicit limits.
    #[must_use]
    pub fn with_config(config: HubConfig) -> Self {
        Self::build(config, Arc::new(NoBridge), false)
    }

    /// A multi-pod hub: `bridge` fans a published frame out to the other pods.
    #[must_use]
    pub fn with_bridge(config: HubConfig, bridge: Arc<dyn BroadcastBackend>) -> Self {
        Self::build(config, bridge, false)
    }

    /// A hub whose topics are filed **per tenant**: a connection only ever joins
    /// its own tenant's copy of a topic, whatever topic name it asks for, so one
    /// tenant cannot subscribe to another's frames. Publish with
    /// [`publish_to`](Hub::publish_to). Pass [`NoBridge`] as `bridge` for a
    /// local-only hub; with a bridge, every pod must run a tenant-scoped hub.
    #[must_use]
    pub fn tenant_scoped(config: HubConfig, bridge: Arc<dyn BroadcastBackend>) -> Self {
        Self::build(config, bridge, true)
    }

    /// Whether topics are filed per tenant ([`Hub::tenant_scoped`]).
    #[must_use]
    pub fn is_tenant_scoped(&self) -> bool {
        self.inner.tenant_scoped
    }

    /// The key the hub files `topic` under for `scope`: `topic` itself on a
    /// shared hub, the tenant's own copy of it on a [tenant-scoped](Hub::tenant_scoped)
    /// one. Use it with [`subscriber_count`](Hub::subscriber_count) and
    /// [`deliver_local`](Hub::deliver_local) on a tenant-scoped hub.
    #[must_use]
    pub fn scoped_topic(&self, scope: &seiva_core::ports::Scope, topic: impl Into<Topic>) -> Topic {
        self.file_under(&tenant_key(scope), topic.into())
    }

    fn file_under(&self, tenant_key: &str, topic: Topic) -> Topic {
        if !self.inner.tenant_scoped {
            return topic;
        }
        // Length-prefixed, so no tenant id or topic name can spell another
        // tenant's key: `4#acme#x` is acme's `x`, whatever `x` contains.
        Topic::from(format!(
            "{}#{}#{}",
            tenant_key.len(),
            tenant_key,
            topic.as_str()
        ))
    }

    fn build(config: HubConfig, bridge: Arc<dyn BroadcastBackend>, tenant_scoped: bool) -> Self {
        HubBuilder {
            config,
            bridge,
            presence: Arc::new(NoPresence),
            tenant_scoped,
        }
        .build()
    }

    /// Build a hub a piece at a time: the bridge, the presence backend and
    /// whether topics are filed per tenant.
    ///
    /// The named constructors above are the common shorthands. The builder
    /// exists because the options multiply: with a bridge and a presence backend
    /// and the tenant switch there is no sensible set of constructors, and a
    /// deployment that wants cross-pod presence but no cross-pod fan-out — a
    /// dashboard showing who is online, with the frames staying local — is not a
    /// strange thing to want.
    #[must_use]
    pub fn builder() -> HubBuilder {
        HubBuilder {
            config: HubConfig::default(),
            bridge: Arc::new(NoBridge),
            presence: Arc::new(NoPresence),
            tenant_scoped: false,
        }
    }

    /// The hub's limits.
    #[must_use]
    pub fn config(&self) -> &HubConfig {
        &self.inner.config
    }

    /// Admit a connection under the caps, binding it to `identity`.
    ///
    /// Returns the [`ConnectionSink`] the transport pumps to the socket. The
    /// connection is registered but subscribed to nothing yet — call
    /// [`subscribe`](Hub::subscribe) for each topic it should receive.
    ///
    /// # Errors
    ///
    /// - [`RealtimeError::TooManyConnections`] if the per-process cap is reached;
    /// - [`RealtimeError::TenantQuotaExceeded`] if the caller's tenant is at its cap.
    pub fn register(&self, identity: Authenticated) -> Result<ConnectionSink, RealtimeError> {
        // The global cap first: the permit is released automatically if we bail
        // out below (it is dropped on the early return) or when the entry drops.
        let permit = Arc::clone(&self.inner.permits)
            .try_acquire_owned()
            .map_err(|_| RealtimeError::TooManyConnections)?;

        let tenant_key = tenant_key(&identity.scope);

        // The per-tenant cap: check-and-increment under the shard's write guard so
        // two concurrent upgrades for one tenant cannot both slip past the cap.
        {
            let mut slot = self.inner.tenants.entry(tenant_key.clone()).or_insert(0);
            if *slot >= self.inner.config.max_connections_per_tenant {
                return Err(RealtimeError::TenantQuotaExceeded);
            }
            *slot += 1;
        }

        // From here on registration is infallible, so the reserved tenant slot and
        // the permit are never leaked.
        let id = ConnectionId::new(self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel(self.inner.config.send_buffer.max(1));
        let shed = Arc::new(Notify::new());

        self.inner.connections.insert(
            id,
            ConnEntry {
                tx,
                subject: identity.principal.subject.clone(),
                shed: Arc::clone(&shed),
                topics: Mutex::new(HashSet::new()),
                tenant_key,
                _permit: permit,
            },
        );

        Ok(ConnectionSink { id, rx, shed })
    }

    /// Remove a connection: drop it from every topic, release its tenant slot and
    /// its global permit. Idempotent — deregistering an unknown id is a no-op.
    pub fn deregister(&self, id: ConnectionId) {
        let Some((_, entry)) = self.inner.connections.remove(&id) else {
            return;
        };
        let topics = {
            let guard = entry.topics.lock().expect("topics mutex poisoned");
            guard.iter().cloned().collect::<Vec<_>>()
        };
        for topic in topics {
            let now_empty = match self.inner.topics.get_mut(&topic) {
                Some(mut set) => {
                    set.remove(&id);
                    set.is_empty()
                }
                None => false,
            };
            if now_empty {
                // Drop the guard above before touching the same shard again.
                self.inner.topics.remove_if(&topic, |_, set| set.is_empty());
            }
        }
        if let Some(mut count) = self.inner.tenants.get_mut(&entry.tenant_key) {
            *count = count.saturating_sub(1);
        }
        self.inner
            .tenants
            .remove_if(&entry.tenant_key, |_, c| *c == 0);
        // `entry` drops here: its `_permit` returns to the semaphore and its `tx`
        // closes, so a transport still holding the `rx` sees `None` and closes.
    }

    /// Subscribe a registered connection to `topic`. Returns `false` if the id is
    /// unknown (e.g. already deregistered). Idempotent per (connection, topic).
    /// On a [tenant-scoped](Hub::tenant_scoped) hub the connection joins its own
    /// tenant's copy of `topic`.
    pub fn subscribe(&self, id: ConnectionId, topic: impl Into<Topic>) -> bool {
        let topic = {
            let Some(entry) = self.inner.connections.get(&id) else {
                return false;
            };
            let topic = self.file_under(&entry.tenant_key, topic.into());
            entry
                .topics
                .lock()
                .expect("topics mutex poisoned")
                .insert(topic.clone());
            topic
        };
        self.inner.topics.entry(topic).or_default().insert(id);
        true
    }

    /// Unsubscribe a connection from `topic`. Returns `false` if the id is unknown.
    pub fn unsubscribe(&self, id: ConnectionId, topic: impl Into<Topic>) -> bool {
        let topic = {
            let Some(entry) = self.inner.connections.get(&id) else {
                return false;
            };
            let topic = self.file_under(&entry.tenant_key, topic.into());
            entry
                .topics
                .lock()
                .expect("topics mutex poisoned")
                .remove(&topic);
            topic
        };
        let now_empty = match self.inner.topics.get_mut(&topic) {
            Some(mut set) => {
                set.remove(&id);
                set.is_empty()
            }
            None => false,
        };
        if now_empty {
            self.inner.topics.remove_if(&topic, |_, set| set.is_empty());
        }
        true
    }

    /// Publish `frame` to every local subscriber of `topic` **and** hand it to the
    /// bridge for the other pods.
    ///
    /// Local delivery is non-blocking: a connection whose bounded queue is full
    /// (or already gone) is **shed** — the slow-consumer policy of ADR 0031 — and
    /// counted in the returned [`Delivery`]. A bridge error is logged, not raised:
    /// local subscribers keep their frame.
    ///
    /// On a [tenant-scoped](Hub::tenant_scoped) hub this publishes as
    /// [`Scope::Global`](seiva_core::ports::Scope::Global), reaching only connections
    /// registered with the global scope; publish to a tenant with
    /// [`publish_to`](Hub::publish_to).
    ///
    /// # Errors
    ///
    /// [`RealtimeError::FrameTooLarge`] if the frame exceeds `max_frame_size`.
    pub async fn publish(
        &self,
        topic: impl Into<Topic>,
        frame: Frame,
    ) -> Result<Delivery, RealtimeError> {
        let topic = self.file_under(GLOBAL_TENANT_KEY, topic.into());
        self.publish_filed(topic, frame).await
    }

    /// Publish `frame` on `scope`'s `topic`: on a [tenant-scoped](Hub::tenant_scoped)
    /// hub only that tenant's subscribers (here and, through the bridge, on the
    /// other pods) receive it. On a shared hub it is the same as
    /// [`publish`](Hub::publish).
    ///
    /// # Errors
    ///
    /// [`RealtimeError::FrameTooLarge`] if the frame exceeds `max_frame_size`.
    pub async fn publish_to(
        &self,
        scope: &seiva_core::ports::Scope,
        topic: impl Into<Topic>,
        frame: Frame,
    ) -> Result<Delivery, RealtimeError> {
        let topic = self.scoped_topic(scope, topic);
        self.publish_filed(topic, frame).await
    }

    async fn publish_filed(&self, topic: Topic, frame: Frame) -> Result<Delivery, RealtimeError> {
        if frame.len() > self.inner.config.max_frame_size {
            return Err(RealtimeError::FrameTooLarge {
                size: frame.len(),
                max: self.inner.config.max_frame_size,
            });
        }
        let delivery = self.deliver_local(&topic, &frame);
        if let Err(e) = self.inner.bridge.publish(&topic, &frame).await {
            tracing::warn!(topic = %topic, error = %e, "realtime bridge publish failed");
        }
        Ok(delivery)
    }

    /// Deliver `frame` to the **local** subscribers of `topic` only, without
    /// touching the bridge. This is the entry point a bridge's receive loop uses
    /// for a frame arriving from another pod, so a remote frame is not echoed back
    /// onto the bridge (no cross-pod loop). `topic` is the filed key, as the bridge
    /// carries it; on a tenant-scoped hub build it with
    /// [`scoped_topic`](Hub::scoped_topic).
    #[must_use]
    pub fn deliver_local(&self, topic: &Topic, frame: &Frame) -> Delivery {
        // Snapshot the member ids and drop the topic shard guard before sending,
        // so a `try_send` (or a shed → deregister) never runs under a map lock.
        let members: Vec<ConnectionId> = match self.inner.topics.get(topic) {
            Some(set) => set.iter().copied().collect(),
            None => return Delivery::default(),
        };

        let mut delivered = 0;
        let mut to_shed = Vec::new();
        for id in members {
            // Snapshot the sender + shed handle, then release the shard guard.
            let handle = self
                .inner
                .connections
                .get(&id)
                .map(|e| (e.tx.clone(), Arc::clone(&e.shed)));
            let Some((tx, shed)) = handle else {
                continue;
            };
            match tx.try_send(frame.clone()) {
                Ok(()) => delivered += 1,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // Slow consumer: close now, do not grow memory.
                    shed.notify_one();
                    to_shed.push(id);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => to_shed.push(id),
            }
        }

        let shed = to_shed.len();
        for id in to_shed {
            self.deregister(id);
        }
        Delivery { delivered, shed }
    }

    /// The number of live connections (across all tenants and topics).
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.inner.connections.len()
    }

    /// The number of connections subscribed to `topic` (the filed key: see
    /// [`scoped_topic`](Hub::scoped_topic) on a tenant-scoped hub).
    #[must_use]
    pub fn subscriber_count(&self, topic: &Topic) -> usize {
        self.inner.topics.get(topic).map_or(0, |set| set.len())
    }

    /// Subscribe `id` to `topic` **and** tell the presence backend, so the other
    /// pods see this person arrive.
    ///
    /// The synchronous [`subscribe`](Hub::subscribe) is the local-only form and
    /// stays the cheap path for a single-replica service; this is the one to call
    /// when a [`PresenceBackend`] is wired. Returns `false` if the id is unknown,
    /// in which case nothing is reported: a connection that is not here is not
    /// present anywhere.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend rejects the write. The local
    /// subscription has already happened and is **kept**: the frames are the
    /// point and the roster is the decoration, so a presence backend being down
    /// must not cost a client its messages. The caller logs the error; the
    /// other pods' view of this person is what was lost.
    pub async fn join(
        &self,
        id: ConnectionId,
        topic: impl Into<Topic>,
    ) -> Result<bool, PresenceError> {
        let topic = topic.into();
        if !self.subscribe(id, topic.clone()) {
            return Ok(false);
        }
        let Some((subject, filed)) = self.filed_for(id, topic) else {
            return Ok(false);
        };
        self.inner.presence.joined(&filed, &subject).await?;
        Ok(true)
    }

    /// Unsubscribe `id` from `topic` **and** tell the presence backend.
    ///
    /// The synchronous [`unsubscribe`](Hub::unsubscribe) is the local-only form.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend rejects the write. The local
    /// unsubscription has already happened: a departure the other pods did not
    /// hear about leaves a ghost in **their** roster, not in this one.
    pub async fn leave(
        &self,
        id: ConnectionId,
        topic: impl Into<Topic>,
    ) -> Result<bool, PresenceError> {
        let topic = topic.into();
        // Read the subject and the filed key first. Either order works today —
        // `unsubscribe` drops the topic membership and leaves the connection
        // entry standing — so this is not load-bearing, and a probe that swaps
        // the two kills no test. It is written this way because the thing being
        // reported is the state as it was, and reading it after the change would
        // start depending on `unsubscribe` never touching the entry.
        let before = self.filed_for(id, topic.clone());
        if !self.unsubscribe(id, topic) {
            return Ok(false);
        }
        if let Some((subject, filed)) = before {
            self.inner.presence.departed(&filed, &subject).await?;
        }
        Ok(true)
    }

    /// Close `id` **and** report its departure from every topic it was in.
    ///
    /// The synchronous [`deregister`](Hub::deregister) is the local-only form,
    /// and is what the slow-consumer path uses: shedding happens inside a
    /// synchronous fan-out and cannot await.
    ///
    /// # Errors
    ///
    /// The **first** [`PresenceError`] a topic's report produced. Every topic is
    /// reported before the error is returned, so one unreachable write does not
    /// leave the rest of this person's rooms showing them as present.
    pub async fn close(&self, id: ConnectionId) -> Result<(), PresenceError> {
        let was = self.inner.connections.get(&id).map(|entry| {
            let topics = entry
                .topics
                .lock()
                .expect("topics mutex poisoned")
                .iter()
                .cloned()
                .collect::<Vec<_>>();
            (entry.subject.clone(), topics)
        });
        self.deregister(id);
        let Some((subject, topics)) = was else {
            return Ok(());
        };
        let mut first_error = None;
        for topic in topics {
            if let Err(e) = self.inner.presence.departed(&topic, &subject).await {
                first_error.get_or_insert(e);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// The connection's subject and the key `topic` is filed under for it.
    fn filed_for(&self, id: ConnectionId, topic: Topic) -> Option<(String, Topic)> {
        let entry = self.inner.connections.get(&id)?;
        let filed = self.file_under(&entry.tenant_key, topic);
        Some((entry.subject.clone(), filed))
    }

    /// Who **this pod** sees on `topic` (the filed key: see
    /// [`scoped_topic`](Hub::scoped_topic) on a tenant-scoped hub).
    ///
    /// One entry per subject, not per connection: a person on two devices is one
    /// entry with `connections == 2`. The entries carry the subject and the
    /// count and nothing else of the principal — see the
    /// [presence module](crate::realtime::presence) for why.
    ///
    /// Sorted by subject, so two reads of an unchanged topic give the same
    /// answer and a client is not asked to re-sort a roster it just rendered.
    #[must_use]
    pub fn local_roster(&self, topic: &Topic) -> Vec<PresenceEntry> {
        let Some(members) = self.inner.topics.get(topic) else {
            return Vec::new();
        };
        let mut by_subject: BTreeMap<String, usize> = BTreeMap::new();
        for id in members.iter() {
            if let Some(entry) = self.inner.connections.get(id) {
                *by_subject.entry(entry.subject.clone()).or_insert(0) += 1;
            }
        }
        drop(members);
        by_subject
            .into_iter()
            .map(|(subject, connections)| PresenceEntry::new(subject, connections))
            .collect()
    }

    /// Who `scope` sees on its own `topic`: the tenant-aware form of
    /// [`local_roster`](Hub::local_roster), as
    /// [`publish_to`](Hub::publish_to) is of [`publish`](Hub::publish).
    ///
    /// On a [tenant-scoped](Hub::tenant_scoped) hub two tenants using the same
    /// room label have **separate** rosters. On a shared hub they do not, which
    /// is the same caveat the module already documents for subscription: a shared
    /// hub needs globally unique topics.
    #[must_use]
    pub fn roster_for(
        &self,
        scope: &seiva_core::ports::Scope,
        topic: impl Into<Topic>,
    ) -> Vec<PresenceEntry> {
        let topic = self.scoped_topic(scope, topic);
        self.local_roster(&topic)
    }

    /// Who the whole fleet sees on `scope`'s `topic`: this pod's roster merged
    /// with the presence backend's view of the others, one entry per subject.
    ///
    /// With the default [`NoPresence`] backend this is
    /// [`roster_for`](Hub::roster_for) — a single-replica service pays nothing.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend cannot be read. The local roster is not
    /// returned instead: a partial roster presented as the whole one tells a
    /// client that somebody is absent, which is worse than telling it the
    /// question could not be answered.
    pub async fn roster(
        &self,
        scope: &seiva_core::ports::Scope,
        topic: impl Into<Topic>,
    ) -> Result<Vec<PresenceEntry>, PresenceError> {
        let topic = self.scoped_topic(scope, topic);
        let local = self.local_roster(&topic);
        let remote = self.inner.presence.remote_roster(&topic).await?;
        Ok(merge_rosters(local, remote))
    }

    /// The number of distinct topics with at least one subscriber.
    #[must_use]
    pub fn topic_count(&self) -> usize {
        self.inner.topics.len()
    }

    /// The number of live connections for `tenant` (the per-tenant cap's counter).
    #[must_use]
    pub fn tenant_connection_count(&self, tenant: &str) -> usize {
        self.inner.tenants.get(tenant).map_or(0, |c| *c)
    }
}

/// Assembles a [`Hub`] one option at a time.
///
/// See [`Hub::builder`]. Every option has a default that costs nothing: no
/// bridge, no presence backend, topics shared rather than filed per tenant.
pub struct HubBuilder {
    config: HubConfig,
    bridge: Arc<dyn BroadcastBackend>,
    presence: Arc<dyn PresenceBackend>,
    tenant_scoped: bool,
}

impl HubBuilder {
    /// Set the limits.
    #[must_use]
    pub fn config(mut self, config: HubConfig) -> Self {
        self.config = config;
        self
    }

    /// Fan a published frame out to the other pods.
    #[must_use]
    pub fn bridge(mut self, bridge: Arc<dyn BroadcastBackend>) -> Self {
        self.bridge = bridge;
        self
    }

    /// Aggregate presence across pods.
    #[must_use]
    pub fn presence(mut self, presence: Arc<dyn PresenceBackend>) -> Self {
        self.presence = presence;
        self
    }

    /// File every topic under the connection's tenant, so naming another
    /// tenant's topic reads nothing. **Required** when a bridge is set: a shared
    /// topic key crossing the pod boundary crosses the tenant boundary with it.
    #[must_use]
    pub fn tenant_scoped(mut self, tenant_scoped: bool) -> Self {
        self.tenant_scoped = tenant_scoped;
        self
    }

    /// Build the hub.
    #[must_use]
    pub fn build(self) -> Hub {
        let permits = Arc::new(Semaphore::new(self.config.max_connections));
        Hub {
            inner: Arc::new(Inner {
                config: self.config,
                connections: DashMap::new(),
                topics: DashMap::new(),
                tenants: DashMap::new(),
                bridge: self.bridge,
                presence: self.presence,
                permits,
                next_id: AtomicU64::new(1),
                tenant_scoped: self.tenant_scoped,
            }),
        }
    }
}

/// The tenant bucket a scope counts against: the tenant id, or a reserved
/// sentinel for a global (cross-tenant) connection.
fn tenant_key(scope: &seiva_core::ports::Scope) -> String {
    scope
        .tenant_id()
        .map_or_else(|| GLOBAL_TENANT_KEY.to_owned(), |t| t.to_string())
}
