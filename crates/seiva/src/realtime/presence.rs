//! Who is present on a topic — the `PresenceBackend` seam of ADR 0031.
//!
//! # What a roster carries, and what it must never carry
//!
//! A roster is read by the **other participants**: it is how a client renders
//! "Ana and Bruno are in this room". So it carries a [`PresenceEntry`] with a
//! subject and a connection count, and **not** the [`Principal`] the connection
//! authenticated as. Handing the whole principal out would publish every
//! member's permission set to every other member — a room full of people would
//! learn which of them is an administrator, from a feature nobody thought of as
//! an authorisation surface.
//!
//! [`Principal`]: seiva::identity::Principal
//!
//! # One person, several devices
//!
//! Presence is keyed on the **subject**, not the connection: a person with a
//! phone and a laptop is one entry whose `connections` is two. A client that
//! rendered one row per connection would show the same person twice, and worse,
//! would announce "Ana left" when she closed one of her two tabs.
//!
//! # Local truth and aggregated truth
//!
//! [`Hub::local_roster`](crate::realtime::Hub::local_roster) answers for **this pod**. A
//! deployment with several replicas aggregates: each pod reports joins and
//! departures through a [`PresenceBackend`], and a roster is the local view
//! merged with [`PresenceBackend::remote_roster`]. The default,
//! [`NoPresence`], reports nothing and aggregates nothing — a single-replica
//! service pays nothing for machinery it does not need, exactly as [`NoBridge`]
//! does for fan-out.
//!
//! [`NoBridge`]: crate::realtime::NoBridge

use async_trait::async_trait;

use crate::realtime::Topic;

/// One person present on a topic.
///
/// Carries the authenticated **subject** and nothing else from the principal:
/// see the module documentation for why the permissions must not travel with it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct PresenceEntry {
    /// The stable, loggable identity of the person present — the token's
    /// subject, never the token.
    pub subject: String,
    /// How many of this subject's connections are on the topic. A person with
    /// two devices is **one** entry with `connections == 2`, so closing one tab
    /// does not read as leaving.
    pub connections: usize,
}

impl PresenceEntry {
    /// One subject, present on `connections` connections.
    #[must_use]
    pub fn new(subject: impl Into<String>, connections: usize) -> Self {
        Self {
            subject: subject.into(),
            connections,
        }
    }
}

/// Why a presence operation failed.
///
/// Transport-free, so the trait drags no backend type into its callers; each
/// adapter boxes its own error, exactly as [`BridgeError`](crate::realtime::BridgeError)
/// does.
#[derive(Debug)]
#[non_exhaustive]
pub enum PresenceError {
    /// The underlying backend (Redis/NATS/…) failed.
    Backend(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for PresenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PresenceError::Backend(e) => write!(f, "presence backend error: {e}"),
        }
    }
}

impl std::error::Error for PresenceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PresenceError::Backend(e) => Some(&**e),
        }
    }
}

/// Aggregates presence across pods.
///
/// The hub reports its own joins and departures here and reads the **other**
/// pods' view back from [`remote_roster`](PresenceBackend::remote_roster); it
/// never asks a backend about its own connections, which it already knows. A
/// backend that reported this pod's own subjects back would double every
/// `connections` count, so an adapter excludes its own pod's rows.
#[async_trait]
pub trait PresenceBackend: Send + Sync {
    /// Report that `subject` gained a connection on `topic` in this pod.
    ///
    /// Called once per (connection, topic), so an adapter counts rather than
    /// sets: the same subject may join from two devices.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend rejects the write. The local roster is
    /// already correct by the time the hub calls this, so the failure costs the
    /// other pods their view of this one, not this pod its own.
    async fn joined(&self, topic: &Topic, subject: &str) -> Result<(), PresenceError>;

    /// Report that `subject` lost a connection on `topic` in this pod.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend rejects the write.
    async fn departed(&self, topic: &Topic, subject: &str) -> Result<(), PresenceError>;

    /// Who the **other** pods see on `topic`.
    ///
    /// # Errors
    ///
    /// [`PresenceError`] if the backend cannot be read.
    async fn remote_roster(&self, topic: &Topic) -> Result<Vec<PresenceEntry>, PresenceError>;
}

/// The default: presence is local to this pod, at no cost.
///
/// A single-replica service uses this and the roster is simply its own hub's.
/// It is also the honest answer for a multi-pod deployment that has not wired a
/// backend yet: the roster is this pod's, and the ADR's "aggregated presence" is
/// not in force.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPresence;

#[async_trait]
impl PresenceBackend for NoPresence {
    async fn joined(&self, _topic: &Topic, _subject: &str) -> Result<(), PresenceError> {
        Ok(())
    }

    async fn departed(&self, _topic: &Topic, _subject: &str) -> Result<(), PresenceError> {
        Ok(())
    }

    async fn remote_roster(&self, _topic: &Topic) -> Result<Vec<PresenceEntry>, PresenceError> {
        Ok(Vec::new())
    }
}

/// Merge a local roster with the other pods', summing one subject's connections.
///
/// The same person on two pods is one entry: a client rendering the roster shows
/// one row, and a count of two.
#[must_use]
pub fn merge_rosters(local: Vec<PresenceEntry>, remote: Vec<PresenceEntry>) -> Vec<PresenceEntry> {
    let mut by_subject: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for entry in local.into_iter().chain(remote) {
        *by_subject.entry(entry.subject).or_insert(0) += entry.connections;
    }
    by_subject
        .into_iter()
        .map(|(subject, connections)| PresenceEntry {
            subject,
            connections,
        })
        .collect()
}
