//! A Redis pub/sub [`BroadcastBackend`] (behind the `realtime-redis` feature): the
//! multi-pod bridge that makes horizontal scaling correct instead of silently
//! lossy (ADR 0031).
//!
//! [`publish`](BroadcastBackend::publish) `PUBLISH`es a frame on a per-topic
//! channel; every pod's [`run`](RedisBridge::run) loop `PSUBSCRIBE`s the topic
//! namespace and delivers each arriving frame into its **local** hub with
//! [`Hub::deliver_local`](crate::realtime::Hub::deliver_local) — never back through
//! [`publish`](crate::realtime::Hub::publish), so a frame is not echoed around the cluster.
//! Same `redis` client as `seiva-ratelimit-redis` (proven in this workspace).
//!
//! # The publisher hears itself, and must not pass it on
//!
//! Redis delivers a `PUBLISH` to **every** matching pattern subscriber, the
//! publisher's own included. [`Hub::publish`](crate::realtime::Hub::publish) has already
//! delivered the frame to its local subscribers before it reaches the bridge — by
//! design, so a Redis outage never costs them their frame — so a pod that passed
//! the echo on would deliver every frame **twice** to its own sockets. In a chat
//! room, everybody sharing a pod with the sender sees each message doubled.
//!
//! Each bridge therefore stamps its own sixteen-byte id on what it publishes and
//! drops what comes back bearing it. The id belongs to the `RedisBridge`
//! instance, which is one per pod; a process that shared one bridge between two
//! hubs would already be broken, because [`run`](RedisBridge::run) delivers into
//! the one hub it was given.
//!
//! The stamp is **backward compatible**: a payload from a pod running an older
//! build carries no id, and is delivered rather than dropped, so a rolling
//! deployment doubles frames on the pods not yet updated instead of losing them
//! on the ones that are.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use redis::aio::{ConnectionManager, PubSub};
use sha2::{Digest, Sha256};

use crate::realtime::bridge::{BridgeError, BroadcastBackend};
use crate::realtime::{Frame, Hub, Topic};

/// The default Redis channel prefix: topic `room:1` → channel `seiva:rt:room:1`.
const DEFAULT_PREFIX: &str = "seiva:rt:";

/// First byte of a payload that carries a sender id. Never `T` or `B`, which are
/// the only first bytes an older build emits, so the two formats cannot be
/// confused for one another.
const SENDER_TAG: u8 = b'#';

/// How many bytes a sender id takes.
const SENDER_LEN: usize = 16;

/// A Redis pub/sub multi-pod bridge. Cloning shares the pooled publish connection.
#[derive(Clone)]
pub struct RedisBridge {
    conn: ConnectionManager,
    client: redis::Client,
    prefix: String,
    /// This pod's id, stamped on every publish and used to drop the echo.
    pod: [u8; SENDER_LEN],
}

impl RedisBridge {
    /// Connect to Redis at `url` (e.g. `redis://127.0.0.1:6379`).
    ///
    /// # Errors
    ///
    /// [`BridgeError`] if the URL is invalid or the initial connection fails.
    pub async fn connect(url: &str) -> Result<Self, BridgeError> {
        let client = redis::Client::open(url).map_err(bridge_err)?;
        let conn = ConnectionManager::new(client.clone())
            .await
            .map_err(bridge_err)?;
        Ok(Self {
            conn,
            client,
            prefix: DEFAULT_PREFIX.to_owned(),
            pod: mint_pod_id(),
        })
    }

    /// Override the channel prefix (default `seiva:rt:`). Every pod sharing a topic
    /// space must use the same prefix.
    #[must_use]
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// This pod's id, as it is stamped on every publish.
    #[must_use]
    pub fn pod_id(&self) -> [u8; SENDER_LEN] {
        self.pod
    }

    /// The receive loop: subscribe to the topic namespace and deliver every frame
    /// arriving **from another pod** into `hub` locally. Spawn this once per pod.
    ///
    /// A connection that drops afterwards is made again, waiting from one second up
    /// to thirty between attempts, so a Redis restart costs the frames published
    /// meanwhile and not every frame from then on. It never returns `Ok`.
    ///
    /// A frame this bridge published itself is dropped here: `Hub::publish`
    /// delivered it to the local subscribers already, and Redis echoes a publish
    /// back to the publisher's own pattern subscription. See the module
    /// documentation.
    ///
    /// # Errors
    ///
    /// [`BridgeError`] if the first subscription cannot be established: a wrong
    /// address fails where somebody is looking.
    pub async fn run(&self, hub: Hub) -> Result<(), BridgeError> {
        let mut pubsub = self.listen().await?;
        loop {
            self.deliver(pubsub, &hub).await;
            tracing::warn!("realtime bridge lost its subscription; subscribing again");
            let mut wait = Duration::from_secs(1);
            pubsub = loop {
                tokio::time::sleep(wait).await;
                match self.listen().await {
                    Ok(pubsub) => break pubsub,
                    Err(error) => tracing::warn!(%error, "realtime bridge cannot subscribe"),
                }
                wait = (wait * 2).min(Duration::from_secs(30));
            };
            tracing::info!("realtime bridge subscribed again");
        }
    }

    async fn listen(&self) -> Result<PubSub, BridgeError> {
        let mut pubsub = self.client.get_async_pubsub().await.map_err(bridge_err)?;
        pubsub
            .psubscribe(format!("{}*", self.prefix))
            .await
            .map_err(bridge_err)?;
        Ok(pubsub)
    }

    /// Delivers until the connection drops.
    async fn deliver(&self, mut pubsub: PubSub, hub: &Hub) {
        let mut messages = pubsub.on_message();
        while let Some(msg) = messages.next().await {
            let channel = msg.get_channel_name().to_owned();
            let topic = channel
                .strip_prefix(self.prefix.as_str())
                .unwrap_or(&channel);
            let Ok(payload) = msg.get_payload::<Vec<u8>>() else {
                continue;
            };
            let Some((sender, frame)) = decode_frame(&payload) else {
                continue;
            };
            if sender == Some(self.pod) {
                continue;
            }
            let _ = hub.deliver_local(&Topic::new(topic), &frame);
        }
    }
}

#[async_trait]
impl BroadcastBackend for RedisBridge {
    async fn publish(&self, topic: &Topic, frame: &Frame) -> Result<(), BridgeError> {
        let channel = format!("{}{}", self.prefix, topic.as_str());
        let payload = encode_frame(self.pod, frame);
        let mut conn = self.conn.clone();
        let _: () = redis::cmd("PUBLISH")
            .arg(channel)
            .arg(payload)
            .query_async(&mut conn)
            .await
            .map_err(bridge_err)?;
        Ok(())
    }
}

fn bridge_err(e: redis::RedisError) -> BridgeError {
    BridgeError::Backend(Box::new(e))
}

/// Sixteen bytes identifying this bridge instance.
///
/// Hashed from the process id, the nanosecond it was minted and a per-process
/// counter, so two pods — and two bridges in one process — never agree. `sha2` is
/// already a dependency of this module, so this costs no new one; the id is not a
/// secret and nothing authenticates with it, so OS entropy would buy nothing here.
fn mint_pod_id() -> [u8; SENDER_LEN] {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let mut hasher = Sha256::new();
    hasher.update(u64::from(std::process::id()).to_be_bytes());
    hasher.update(nanos.to_be_bytes());
    hasher.update(NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    let digest = hasher.finalize();
    let mut id = [0u8; SENDER_LEN];
    id.copy_from_slice(&digest[..SENDER_LEN]);
    id
}

/// Wire format: [`SENDER_TAG`], the sender's sixteen bytes, a one-byte frame tag
/// (`T`ext / `B`inary), then the raw payload.
fn encode_frame(sender: [u8; SENDER_LEN], frame: &Frame) -> Vec<u8> {
    let (tag, body): (u8, &[u8]) = match frame {
        Frame::Text(text) => (b'T', text.as_bytes()),
        Frame::Binary(bytes) => (b'B', bytes),
    };
    let mut buf = Vec::with_capacity(2 + SENDER_LEN + body.len());
    buf.push(SENDER_TAG);
    buf.extend_from_slice(&sender);
    buf.push(tag);
    buf.extend_from_slice(body);
    buf
}

/// The sender (`None` from a pod running a build without the stamp) and the
/// frame, or `None` for a payload this build cannot read.
fn decode_frame(payload: &[u8]) -> Option<(Option<[u8; SENDER_LEN]>, Frame)> {
    let (tag, rest) = payload.split_first()?;
    if *tag == SENDER_TAG {
        let (sender, tagged) = rest.split_at_checked(SENDER_LEN)?;
        let mut id = [0u8; SENDER_LEN];
        id.copy_from_slice(sender);
        let (_, frame) = decode_tagged(tagged)?;
        return Some((Some(id), frame));
    }
    decode_tagged(payload)
}

/// The older format: a one-byte frame tag then the raw payload, with no sender.
fn decode_tagged(payload: &[u8]) -> Option<(Option<[u8; SENDER_LEN]>, Frame)> {
    let (tag, rest) = payload.split_first()?;
    let frame = match tag {
        b'T' => String::from_utf8(rest.to_vec()).ok().map(Frame::Text)?,
        b'B' => Frame::Binary(Bytes::copy_from_slice(rest)),
        _ => return None,
    };
    Some((None, frame))
}

#[cfg(test)]
mod tests {
    use super::{decode_frame, encode_frame, mint_pod_id, SENDER_LEN, SENDER_TAG};
    use crate::realtime::Frame;

    const POD: [u8; SENDER_LEN] = [7u8; SENDER_LEN];

    #[test]
    fn frame_round_trips_through_the_wire_format() {
        for frame in [
            Frame::text("offer:{...}"),
            Frame::binary(vec![0u8, 1, 2, 255]),
            Frame::text(""),
            // Opens with the text tag's own byte: a decoder that guessed by
            // content instead of reading the tag would hand this back as text.
            Frame::binary(vec![b'T', 0xff, 0x00]),
        ] {
            let bytes = encode_frame(POD, &frame);
            assert_eq!(decode_frame(&bytes), Some((Some(POD), frame)));
        }
        // A payload with an unknown tag or no tag decodes to nothing.
        assert_eq!(decode_frame(b"Zxyz"), None);
        assert_eq!(decode_frame(b""), None);
    }

    /// A rolling deployment has pods on both builds at once.
    #[test]
    fn a_payload_from_a_pod_without_the_stamp_still_decodes() {
        // What an older build emits: the frame tag and nothing else.
        assert_eq!(
            decode_frame(b"Thello"),
            Some((None, Frame::text("hello"))),
            "an un-stamped payload must be delivered, not dropped: during a \
             rolling deploy it is the only thing the older pods send"
        );
        assert_eq!(
            decode_frame(b"B\x00\xff"),
            Some((None, Frame::binary(vec![0x00, 0xff])))
        );
        // And a stamped payload truncated inside its sender id is not read as a
        // frame whose body happens to start where the id was cut.
        assert_eq!(decode_frame(&[SENDER_TAG, 1, 2, 3]), None);
        assert_eq!(decode_frame(&[SENDER_TAG]), None);
        // A stamp with no frame tag after it is not a frame either.
        let mut bare = vec![SENDER_TAG];
        bare.extend_from_slice(&POD);
        assert_eq!(decode_frame(&bare), None);
    }

    /// The id is the pod's, and two pods never share one.
    #[test]
    fn each_bridge_mints_its_own_id() {
        let ids: Vec<_> = (0..64).map(|_| mint_pod_id()).collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            ids.len(),
            "two bridges sharing an id would each drop the other's frames as its \
             own echo, which is a silent, total loss between those two pods"
        );
    }
}
