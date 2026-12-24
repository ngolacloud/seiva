//! Messaging for Seiva: a CloudEvents 1.0 envelope, a [`Publisher`] trait, and
//! broker backends — the framework's cross-service communication layer, moved
//! out of DORM (ADR 0054 of DORM; the brief's Parte DORM-A). This module is
//! **data-layer-free**: it carries bytes to a broker and knows nothing of the
//! database.
//!
//! The envelope is [CloudEvents 1.0](https://cloudevents.io): every message
//! carries `id`, `source`, `type`, `specversion`, an optional `time` and the W3C
//! trace-context extension (`traceparent` + `tracestate`), plus a JSON `data`
//! body. The trace-context attributes are injected by the publisher and extracted
//! by the consumer so a choreography reads as one distributed trace across the
//! outbox→broker→subscriber hop (ADR 0027).
//!
//! Broker backends implement [`Publisher`] behind Cargo features: **NATS**
//! (`messaging-nats`, ADR 0051), **AMQP/RabbitMQ** (`messaging-amqp`, ADR 0052) and **Kafka**
//! (`messaging-kafka`, ADR 0053). A build that uses none pulls no client library.
//!
//! The transactional-outbox → broker relay (the old `OutboxBus`) is **not** here:
//! consuming the in-database outbox is DORM's (`dorm-outbox`), and the relay loop
//! that drives it and publishes through a [`Publisher`] is a Seiva worker over
//! that crate — the boundary the ORM/framework split draws.

use std::future::Future;

/// What messaging can refuse.
#[derive(Debug)]
pub enum Error {
    /// A malformed CloudEvent envelope — a required attribute is missing.
    Config(String),
    /// A broker operation failed (connect, publish, flush, confirm).
    Broker(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Config(m) => write!(f, "{m}"),
            Error::Broker(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

/// The messaging result type.
pub type Result<T> = std::result::Result<T, Error>;

/// A CloudEvents 1.0 envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudEvent {
    /// Unique per `(source, id)` — the idempotency key the inbox dedupes on.
    pub id: String,
    pub source: String,
    /// The event type, e.g. `com.ngolacloud.app.deployed`. (`type` is reserved in
    /// Rust, hence `ty`.)
    pub ty: String,
    /// RFC3339, optional.
    pub time: Option<String>,
    /// W3C `traceparent`, carried end to end for distributed tracing — the parent
    /// span id of the use case that emitted the event. Set by the publisher from
    /// the current context; read by the consumer to parent its handling span.
    pub traceparent: Option<String>,
    /// W3C `tracestate`, the vendor trace-context extension that rides alongside
    /// `traceparent`. Carried verbatim so no vendor's trace metadata is lost across
    /// the hop; only meaningful when `traceparent` is set.
    pub tracestate: Option<String>,
    /// The event body.
    pub data: serde_json::Value,
}

impl CloudEvent {
    /// A new event with the required attributes; `time`/`traceparent`/`tracestate`
    /// unset.
    pub fn new(
        id: impl Into<String>,
        source: impl Into<String>,
        ty: impl Into<String>,
        data: serde_json::Value,
    ) -> Self {
        CloudEvent {
            id: id.into(),
            source: source.into(),
            ty: ty.into(),
            time: None,
            traceparent: None,
            tracestate: None,
            data,
        }
    }

    pub fn with_traceparent(mut self, traceparent: impl Into<String>) -> Self {
        self.traceparent = Some(traceparent.into());
        self
    }

    /// Set the W3C `tracestate` (the vendor trace-context extension). Only
    /// meaningful alongside a `traceparent`.
    pub fn with_tracestate(mut self, tracestate: impl Into<String>) -> Self {
        self.tracestate = Some(tracestate.into());
        self
    }

    pub fn with_time(mut self, time: impl Into<String>) -> Self {
        self.time = Some(time.into());
        self
    }

    /// The structured-mode JSON of the envelope (CloudEvents JSON format).
    pub fn to_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("specversion".into(), "1.0".into());
        map.insert("id".into(), self.id.clone().into());
        map.insert("source".into(), self.source.clone().into());
        map.insert("type".into(), self.ty.clone().into());
        if let Some(t) = &self.time {
            map.insert("time".into(), t.clone().into());
        }
        if let Some(tp) = &self.traceparent {
            map.insert("traceparent".into(), tp.clone().into());
        }
        if let Some(ts) = &self.tracestate {
            map.insert("tracestate".into(), ts.clone().into());
        }
        map.insert("data".into(), self.data.clone());
        serde_json::Value::Object(map)
    }

    /// Parse an envelope from its JSON, checking the required attributes.
    pub fn from_json(v: &serde_json::Value) -> Result<Self> {
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .map(str::to_string)
                .ok_or_else(|| Error::Config(format!("CloudEvent is missing `{k}`")))
        };
        Ok(CloudEvent {
            id: s("id")?,
            source: s("source")?,
            ty: s("type")?,
            time: v.get("time").and_then(|x| x.as_str()).map(str::to_string),
            traceparent: v
                .get("traceparent")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            tracestate: v
                .get("tracestate")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            data: v.get("data").cloned().unwrap_or(serde_json::Value::Null),
        })
    }
}

/// Publish a [`CloudEvent`] to a topic. The outbox-backed implementation requires
/// a transaction; a broker implementation does not.
pub trait Publisher {
    fn publish(&self, topic: &str, event: &CloudEvent) -> impl Future<Output = Result<()>>;
}

/// The NATS broker backend (ADR 0031/0051), behind the `messaging-nats` feature.
///
/// A [`NatsPublisher`](nats::NatsPublisher) carries [`CloudEvent`]s to a NATS subject in
/// CloudEvents **structured** JSON (the whole envelope is the message body). It has
/// two delivery modes, chosen at construction — see [`NatsDelivery`](nats::NatsDelivery):
///
/// - [`NatsPublisher::connect`](nats::NatsPublisher::connect) publishes on **core
///   NATS**, which is **at-most-once**: the flush proves only that the server
///   received the bytes. Core NATS stores nothing, so a message with no subscriber
///   listening at that instant is dropped, and the outbox relay has already advanced
///   its cursor past it. Use it for fire-and-forget fan-out, not for the outbox path.
/// - [`NatsPublisher::connect_jetstream`](nats::NatsPublisher::connect_jetstream)
///   publishes through **JetStream** and waits for the stream's `PubAck`, which is
///   **at-least-once**: [`Publisher::publish`] returns `Ok` only once a stream has
///   durably stored the message, so the relay advances its cursor only past a stored
///   event. A stream whose subjects cover the topic must exist (the publisher does
///   not create one); with none, the publish is an error and the relay retries, then
///   dead-letters, rather than losing the event.
#[cfg(feature = "messaging-nats")]
pub mod nats {
    use super::{CloudEvent, Error, Publisher, Result};

    /// The delivery guarantee a [`NatsPublisher`] gives.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum NatsDelivery {
        /// Core NATS publish + flush: **at-most-once**. Nothing is stored, so a
        /// message no subscriber is listening for is dropped.
        Core,
        /// JetStream publish awaiting the stream's `PubAck`: **at-least-once**. A
        /// publish succeeds only once a stream has stored the message.
        JetStream,
    }

    /// A [`Publisher`] that publishes to a NATS server, on core NATS or through
    /// JetStream (see [`NatsDelivery`]).
    pub struct NatsPublisher {
        client: async_nats::Client,
        /// The JetStream context when publishing at-least-once; `None` on core NATS.
        jetstream: Option<async_nats::jetstream::Context>,
    }

    impl NatsPublisher {
        /// Connect to a NATS server (`nats://host:port`) and publish on **core
        /// NATS** — at-most-once ([`NatsDelivery::Core`]). For the outbox relay's
        /// at-least-once path use [`connect_jetstream`](Self::connect_jetstream).
        pub async fn connect(url: &str) -> Result<Self> {
            let client = async_nats::connect(url)
                .await
                .map_err(|e| Error::Broker(format!("NATS connect failed: {e}")))?;
            Ok(NatsPublisher {
                client,
                jetstream: None,
            })
        }

        /// Connect to a NATS server (`nats://host:port`) and publish through
        /// **JetStream**, awaiting each message's `PubAck` — at-least-once
        /// ([`NatsDelivery::JetStream`]). A JetStream stream whose subjects cover
        /// the topics published to must already exist; a publish to a subject no
        /// stream captures fails instead of being dropped.
        pub async fn connect_jetstream(url: &str) -> Result<Self> {
            let client = async_nats::connect(url)
                .await
                .map_err(|e| Error::Broker(format!("NATS connect failed: {e}")))?;
            let jetstream = async_nats::jetstream::new(client.clone());
            Ok(NatsPublisher {
                client,
                jetstream: Some(jetstream),
            })
        }

        /// The delivery guarantee this publisher gives.
        pub fn delivery(&self) -> NatsDelivery {
            if self.jetstream.is_some() {
                NatsDelivery::JetStream
            } else {
                NatsDelivery::Core
            }
        }

        /// The underlying client, for a subscription or JetStream context the
        /// caller wants to drive directly.
        pub fn client(&self) -> &async_nats::Client {
            &self.client
        }
    }

    impl Publisher for NatsPublisher {
        /// Publish the CloudEvents-JSON envelope to `topic` (the NATS subject).
        ///
        /// On JetStream this awaits the stream's `PubAck`, so `Ok` means the
        /// message is stored. On core NATS it flushes, so a connection failure
        /// surfaces here, but `Ok` does **not** mean any subscriber received it
        /// (at-most-once; see [`NatsDelivery::Core`]).
        async fn publish(&self, topic: &str, event: &CloudEvent) -> Result<()> {
            let bytes = serde_json::to_vec(&event.to_json())
                .map_err(|e| Error::Broker(format!("CloudEvent serialize failed: {e}")))?;
            if let Some(jetstream) = &self.jetstream {
                let ack = jetstream
                    .publish(topic.to_string(), bytes.into())
                    .await
                    .map_err(|e| Error::Broker(format!("NATS JetStream publish failed: {e}")))?
                    .await
                    .map_err(|e| {
                        Error::Broker(format!(
                            "NATS JetStream publish to `{topic}` not acknowledged: {e}"
                        ))
                    })?;
                tracing::trace!(
                    target: "seiva::messaging",
                    stream = %ack.stream,
                    sequence = ack.sequence,
                    "NATS JetStream publish acknowledged"
                );
                return Ok(());
            }
            self.client
                .publish(topic.to_string(), bytes.into())
                .await
                .map_err(|e| Error::Broker(format!("NATS publish failed: {e}")))?;
            self.client
                .flush()
                .await
                .map_err(|e| Error::Broker(format!("NATS flush failed: {e}")))?;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        fn event() -> CloudEvent {
            CloudEvent::new("e-1", "/test", "t", serde_json::json!({}))
        }

        /// The at-least-once mode must not report success for a message no stream
        /// acknowledged. Offline: a client pointed at a dead address never gets a
        /// `PubAck`, so the publish must fail (within the context's ack timeout)
        /// instead of returning `Ok` the way a core-NATS publish of an unread
        /// message does.
        #[tokio::test]
        async fn a_jetstream_publish_the_server_never_acknowledges_is_an_error() {
            let client = async_nats::ConnectOptions::new()
                .retry_on_initial_connect()
                .connect("nats://127.0.0.1:9")
                .await
                .expect("a lazily-connecting client");
            let jetstream = async_nats::jetstream::ContextBuilder::new()
                .timeout(Duration::from_millis(200))
                .build(client.clone());
            let publisher = NatsPublisher {
                client,
                jetstream: Some(jetstream),
            };
            assert_eq!(publisher.delivery(), NatsDelivery::JetStream);
            let outcome = tokio::time::timeout(
                Duration::from_secs(10),
                publisher.publish("orders.placed", &event()),
            )
            .await
            .expect("the publish settles instead of hanging");
            assert!(outcome.is_err(), "no PubAck, no success: {outcome:?}");
        }

        /// Live proof against a real NATS server with JetStream enabled
        /// (`nats-server -js`): on core NATS a message nobody stores still
        /// "succeeds" (at-most-once, as documented), while the JetStream publisher
        /// refuses it — and once a stream captures the subject, the JetStream
        /// publish succeeds and the message is stored. Gated on
        /// `SEIVA_NATS_TEST_URL` (`nats://host:4222`); it skips cleanly when unset,
        /// so the default `cargo test` stays offline.
        #[tokio::test(flavor = "multi_thread")]
        async fn live_jetstream_publish_succeeds_only_once_a_stream_stores_it() {
            let Ok(url) = std::env::var("SEIVA_NATS_TEST_URL") else {
                eprintln!("skipping: set SEIVA_NATS_TEST_URL to run the live NATS proof");
                return;
            };
            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let subject = format!("seiva.test.{suffix}");

            let core = NatsPublisher::connect(&url).await.expect("connect core");
            assert_eq!(core.delivery(), NatsDelivery::Core);
            core.publish(&subject, &event())
                .await
                .expect("core NATS reports success for a message nobody stores");

            let js = NatsPublisher::connect_jetstream(&url)
                .await
                .expect("connect jetstream");
            js.publish(&subject, &event())
                .await
                .expect_err("no stream captures the subject, so nothing stored it");

            let ctx = async_nats::jetstream::new(js.client().clone());
            let name = format!("SEIVA_TEST_{suffix}");
            let mut stream = ctx
                .create_stream(async_nats::jetstream::stream::Config {
                    name: name.clone(),
                    subjects: vec![subject.clone()],
                    ..Default::default()
                })
                .await
                .expect("create the stream");
            js.publish(&subject, &event())
                .await
                .expect("a stream stores it, so the publish is acknowledged");
            let stored = stream.info().await.expect("stream info").state.messages;
            ctx.delete_stream(&name).await.expect("delete the stream");
            assert_eq!(stored, 1, "exactly the acknowledged message is stored");
        }
    }
}

/// The AMQP broker backend (ADR 0052), behind the `messaging-amqp` feature.
///
/// An [`AmqpPublisher`](amqp::AmqpPublisher) carries [`CloudEvent`]s to an AMQP 0-9-1 broker (RabbitMQ)
/// as CloudEvents **structured** JSON, on the default exchange with the topic as
/// the routing key (so a queue of the topic's name receives it). It is
/// **at-least-once** for the outbox relay: [`Publisher::publish`] returns `Ok`
/// only when the broker has taken responsibility for the message, so the relay
/// never advances its cursor past an event the broker did not accept:
///
/// - publisher **confirms** are on, and only a broker `ack` is success — a `nack`
///   is an error;
/// - every message is published **`mandatory`**, so a message no queue is bound to
///   receive is returned by the broker and reported as an error instead of being
///   silently discarded;
/// - every message is **persistent** (`delivery_mode = 2`), so a durable queue
///   keeps it across a broker restart (a non-durable queue still loses it — declare
///   the queues the relay feeds as durable).
#[cfg(feature = "messaging-amqp")]
pub mod amqp {
    use super::{CloudEvent, Error, Publisher, Result};
    use lapin::options::{BasicPublishOptions, ConfirmSelectOptions};
    use lapin::{BasicProperties, Channel, Confirmation, Connection, ConnectionProperties};

    /// The AMQP `delivery_mode` of a persistent message.
    const PERSISTENT: u8 = 2;

    /// A [`Publisher`] that publishes to an AMQP 0-9-1 broker. Holds the connection
    /// so the channel stays open for the publisher's lifetime.
    pub struct AmqpPublisher {
        _connection: Connection,
        channel: Channel,
    }

    impl AmqpPublisher {
        /// Connect to an AMQP broker (`amqp://user:pass@host:port/vhost`) and put
        /// the channel into publisher-confirm mode.
        pub async fn connect(uri: &str) -> Result<Self> {
            let connection = Connection::connect(uri, ConnectionProperties::default())
                .await
                .map_err(|e| Error::Broker(format!("AMQP connect failed: {e}")))?;
            let channel = connection
                .create_channel()
                .await
                .map_err(|e| Error::Broker(format!("AMQP channel failed: {e}")))?;
            channel
                .confirm_select(ConfirmSelectOptions::default())
                .await
                .map_err(|e| Error::Broker(format!("AMQP confirm_select failed: {e}")))?;
            Ok(AmqpPublisher {
                _connection: connection,
                channel,
            })
        }

        /// The underlying channel, for a caller that wants to declare a queue, set
        /// up a consumer, or publish to a named exchange directly.
        pub fn channel(&self) -> &Channel {
            &self.channel
        }
    }

    /// The publish options: `mandatory`, so the broker returns a message no queue
    /// receives instead of discarding it.
    fn publish_options() -> BasicPublishOptions {
        BasicPublishOptions {
            mandatory: true,
            ..BasicPublishOptions::default()
        }
    }

    /// The message properties: persistent (`delivery_mode = 2`), so a durable
    /// queue keeps the message across a broker restart.
    fn publish_properties() -> BasicProperties {
        BasicProperties::default().with_delivery_mode(PERSISTENT)
    }

    /// Settle a publish on the broker's confirmation: success is an `ack` with no
    /// returned message, and nothing else. A `nack`, a returned (unroutable)
    /// message, or a channel not in confirm mode is an error, so the relay keeps
    /// its cursor and retries rather than losing the event.
    fn settle(topic: &str, confirmation: Confirmation) -> Result<()> {
        match confirmation {
            Confirmation::Ack(None) => Ok(()),
            Confirmation::Ack(Some(returned)) | Confirmation::Nack(Some(returned)) => {
                Err(Error::Broker(format!(
                    "AMQP message to `{topic}` was unroutable and returned by the broker: \
                     {} {}",
                    returned.reply_code, returned.reply_text
                )))
            }
            Confirmation::Nack(None) => Err(Error::Broker(format!(
                "AMQP publish to `{topic}` was nacked by the broker"
            ))),
            Confirmation::NotRequested => Err(Error::Broker(format!(
                "AMQP publish to `{topic}` was not confirmed: the channel is not in \
                 publisher-confirm mode"
            ))),
        }
    }

    impl Publisher for AmqpPublisher {
        /// Publish the CloudEvents-JSON envelope with `topic` as the routing key on
        /// the default exchange — `mandatory` and persistent — and **await the
        /// broker's confirm**. `Ok` only on an `ack` of a routed message; a `nack`
        /// or a returned (unroutable) message is an error.
        async fn publish(&self, topic: &str, event: &CloudEvent) -> Result<()> {
            let bytes = serde_json::to_vec(&event.to_json())
                .map_err(|e| Error::Broker(format!("CloudEvent serialize failed: {e}")))?;
            let confirmation = self
                .channel
                .basic_publish(
                    // lapin 4 takes `ShortString` for the exchange and routing key.
                    "".into(),
                    topic.into(),
                    publish_options(),
                    &bytes,
                    publish_properties(),
                )
                .await
                .map_err(|e| Error::Broker(format!("AMQP publish failed: {e}")))?
                .await
                .map_err(|e| Error::Broker(format!("AMQP publish not confirmed: {e}")))?;
            settle(topic, confirmation)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use lapin::message::{BasicReturnMessage, Delivery};

        fn returned() -> BasicReturnMessage {
            BasicReturnMessage {
                delivery: Delivery::mock(1, "".into(), "orders.placed".into(), false, vec![]),
                reply_code: 312,
                reply_text: "NO_ROUTE".into(),
            }
        }

        #[test]
        fn only_an_ack_of_a_routed_message_settles_the_publish() {
            assert!(settle("orders.placed", Confirmation::Ack(None)).is_ok());
        }

        #[test]
        fn a_nack_is_an_error_so_the_relay_does_not_advance() {
            let err = settle("orders.placed", Confirmation::Nack(None)).unwrap_err();
            assert!(err.to_string().contains("nacked"), "{err}");
        }

        #[test]
        fn a_returned_unroutable_message_is_an_error_even_when_acked() {
            // RabbitMQ acks a mandatory message it could not route, after returning
            // it — the ack alone must not count as delivery.
            let err = settle("orders.placed", Confirmation::Ack(Some(returned()))).unwrap_err();
            assert!(err.to_string().contains("unroutable"), "{err}");
            assert!(err.to_string().contains("NO_ROUTE"), "{err}");
            assert!(settle("orders.placed", Confirmation::Nack(Some(returned()))).is_err());
        }

        #[test]
        fn a_channel_without_confirms_is_an_error() {
            assert!(settle("orders.placed", Confirmation::NotRequested).is_err());
        }

        #[test]
        fn messages_are_published_mandatory_and_persistent() {
            assert!(
                publish_options().mandatory,
                "an unroutable message must come back"
            );
            assert_eq!(
                *publish_properties().delivery_mode(),
                Some(2),
                "a durable queue must keep the message across a restart"
            );
        }

        /// Live proof against a real AMQP broker: a message no queue receives is an
        /// error (it was silently "confirmed" before), and a routed one arrives
        /// persistent. Gated on `SEIVA_AMQP_TEST_URL` (`amqp://guest:guest@host:5672/%2f`);
        /// it skips cleanly when unset, so the default `cargo test` stays offline.
        #[tokio::test(flavor = "multi_thread")]
        async fn live_unroutable_is_an_error_and_routed_is_persistent() {
            let Ok(url) = std::env::var("SEIVA_AMQP_TEST_URL") else {
                eprintln!("skipping: set SEIVA_AMQP_TEST_URL to run the live AMQP proof");
                return;
            };
            let publisher = AmqpPublisher::connect(&url).await.expect("connect");
            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let event = CloudEvent::new("e-1", "/test", "t", serde_json::json!({}));

            let nowhere = format!("seiva.test.nowhere.{suffix}");
            let err = publisher
                .publish(&nowhere, &event)
                .await
                .expect_err("an unroutable publish must not succeed");
            assert!(err.to_string().contains("unroutable"), "{err}");

            let queue = format!("seiva.test.routed.{suffix}");
            publisher
                .channel()
                .queue_declare(
                    queue.as_str().into(),
                    lapin::options::QueueDeclareOptions {
                        // Dropped with the connection, so the test leaves nothing behind.
                        exclusive: true,
                        ..Default::default()
                    },
                    Default::default(),
                )
                .await
                .expect("declare the queue");
            publisher
                .publish(&queue, &event)
                .await
                .expect("a routed publish is confirmed");
            let got = publisher
                .channel()
                .basic_get(queue.as_str().into(), Default::default())
                .await
                .expect("basic_get")
                .expect("the message is in the queue");
            assert_eq!(*got.delivery.properties.delivery_mode(), Some(2));
        }
    }
}

/// The Kafka broker backend (ADR 0053), behind the `messaging-kafka` feature.
///
/// A [`KafkaPublisher`](kafka::KafkaPublisher) carries [`CloudEvent`]s to a Kafka
/// topic as CloudEvents **structured** JSON, using the pure-Rust `rskafka` client
/// — no `librdkafka`/C. The event `id` is the record key, and the publisher
/// hashes it to choose the partition, so all events with the same key keep their
/// order on one partition while the stream spreads across the rest (ADR 0053). A
/// `produce` returns only once the broker has acked, so the relay does not advance
/// its cursor on an unacknowledged publish. Drive it from the outbox relay worker
/// for the durable, at-least-once path. TLS/SASL are available through `rskafka`'s
/// `ClientBuilder` (`tls_config`/`sasl_config`);
/// [`KafkaPublisher::from_client`](kafka::KafkaPublisher::from_client) takes a
/// pre-built client for that.
#[cfg(feature = "messaging-kafka")]
pub mod kafka {
    use super::{CloudEvent, Error, Publisher, Result};
    use rskafka::client::partition::{Compression, UnknownTopicHandling};
    use rskafka::client::{Client, ClientBuilder};
    use rskafka::record::Record;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;

    /// A [`Publisher`] that produces to a Kafka broker.
    pub struct KafkaPublisher {
        client: Client,
        /// Cached partition count per topic, so the key→partition choice does not
        /// re-fetch metadata on every publish.
        partitions: Mutex<HashMap<String, i32>>,
    }

    impl KafkaPublisher {
        /// Connect to a Kafka cluster — a comma-separated list of bootstrap
        /// brokers (`host:port,host:port`).
        pub async fn connect(brokers: &str) -> Result<Self> {
            let boots: Vec<String> = brokers
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let client = ClientBuilder::new(boots)
                .build()
                .await
                .map_err(|e| Error::Broker(format!("Kafka connect failed: {e}")))?;
            Ok(Self::from_client(client))
        }

        /// Wrap a pre-built `rskafka` [`Client`] — the seam for TLS/SASL, which are
        /// configured on the `ClientBuilder` before `build()` (ADR 0053).
        pub fn from_client(client: Client) -> Self {
            KafkaPublisher {
                client,
                partitions: Mutex::new(HashMap::new()),
            }
        }

        /// The partition count for `topic`, cached. A topic not found yet (not
        /// created) reads as a single partition and is not cached, so a later
        /// publish re-checks once it exists.
        async fn partition_count(&self, topic: &str) -> Result<i32> {
            if let Some(n) = self.partitions.lock().unwrap().get(topic).copied() {
                return Ok(n);
            }
            let topics = self
                .client
                .list_topics()
                .await
                .map_err(|e| Error::Broker(format!("Kafka list_topics failed: {e}")))?;
            match topics.iter().find(|t| t.name == topic) {
                Some(t) => {
                    let n = (t.partitions.len() as i32).max(1);
                    self.partitions.lock().unwrap().insert(topic.to_string(), n);
                    Ok(n)
                }
                None => Ok(1),
            }
        }

        /// The underlying client, for a caller that wants to consume or manage
        /// topics directly.
        pub fn client(&self) -> &Client {
            &self.client
        }

        /// Create `topic` if it does not exist (idempotent) — a producer needs the
        /// topic unless the broker auto-creates it.
        pub async fn ensure_topic(
            &self,
            topic: &str,
            partitions: i32,
            replication: i16,
        ) -> Result<()> {
            let controller = self
                .client
                .controller_client()
                .map_err(|e| Error::Broker(format!("Kafka controller failed: {e}")))?;
            match controller
                .create_topic(topic, partitions, replication, 5_000)
                .await
            {
                Ok(()) => Ok(()),
                // An already-existing topic is success for an idempotent ensure.
                Err(e) if e.to_string().to_lowercase().contains("already exists") => Ok(()),
                Err(e) => Err(Error::Broker(format!("Kafka create_topic failed: {e}"))),
            }
        }
    }

    impl Publisher for KafkaPublisher {
        /// Produce the CloudEvents-JSON envelope to `topic`, the event `id` as the
        /// record key and the partition chosen by hashing that key, and await the
        /// broker's ack. A same-key stream stays ordered on one partition; the keys
        /// spread across the rest (ADR 0053).
        async fn publish(&self, topic: &str, event: &CloudEvent) -> Result<()> {
            let bytes = serde_json::to_vec(&event.to_json())
                .map_err(|e| Error::Broker(format!("CloudEvent serialize failed: {e}")))?;
            let n = self.partition_count(topic).await?;
            // A stable key→partition choice (DORM's own, not Kafka's murmur2): the
            // same key always lands on the same partition, which is what keeps a
            // key's events ordered; consumers read every partition regardless.
            let partition = if n <= 1 {
                0
            } else {
                (fnv1a(event.id.as_bytes()) % n as u64) as i32
            };
            let pc = self
                .client
                .partition_client(topic.to_string(), partition, UnknownTopicHandling::Retry)
                .await
                .map_err(|e| Error::Broker(format!("Kafka partition_client failed: {e}")))?;
            let record = Record {
                key: Some(event.id.clone().into_bytes()),
                value: Some(bytes),
                headers: BTreeMap::new(),
                timestamp: rskafka::chrono::Utc::now(),
            };
            pc.produce(vec![record], Compression::NoCompression)
                .await
                .map_err(|e| Error::Broker(format!("Kafka produce failed: {e}")))?;
            Ok(())
        }
    }

    /// FNV-1a over the key bytes — a small, deterministic, dependency-free hash so
    /// the key→partition mapping is stable across processes and builds.
    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_round_trips_through_cloudevents_json() {
        let ce = CloudEvent::new(
            "evt-1",
            "/ngolacloud/compute",
            "app.deployed",
            serde_json::json!({ "app": "api" }),
        )
        .with_traceparent("00-abc-def-01")
        .with_tracestate("vendor=xyz");
        let json = ce.to_json();
        assert_eq!(json["specversion"], "1.0");
        assert_eq!(json["type"], "app.deployed");
        assert_eq!(json["traceparent"], "00-abc-def-01");
        assert_eq!(json["tracestate"], "vendor=xyz");
        assert_eq!(CloudEvent::from_json(&json).unwrap(), ce);
    }

    #[test]
    fn a_missing_required_attribute_is_an_error() {
        let bad = serde_json::json!({ "id": "x" }); // no source/type
        assert!(CloudEvent::from_json(&bad).is_err());
    }
}
