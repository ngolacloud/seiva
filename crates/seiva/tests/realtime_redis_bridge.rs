//! The Redis pub/sub bridge against a real Redis — the multi-pod guarantee of
//! ADR 0031.
//!
//! Before this file the bridge had one test: that a frame survives the one-byte
//! wire format. Nothing proved the thing the adapter exists for — that a frame
//! published on pod A reaches a subscriber on pod B — and nothing could, because
//! that property belongs to two processes and a server, not to one function. It
//! also never *ran*: the tests live behind the `realtime-redis` feature, which
//! `cargo test --workspace` does not turn on, so CI compiled the module and
//! executed nothing in it.
//!
//! So the file needs a server, and skips with a message when
//! `SEIVA_REDIS_TEST_URL` is unset rather than passing quietly.
//!
//! ```console
//! $ podman run -d --rm --name seiva-rt-redis -p 127.0.0.1:55473:6379 redis:7
//! $ SEIVA_REDIS_TEST_URL=redis://127.0.0.1:55473 \
//!     cargo test -p seiva --features realtime-redis --test realtime_redis_bridge
//! ```
//!
//! Every test owns its own channel prefix, named after itself, so the file runs
//! in parallel against one server.
#![cfg(feature = "realtime-redis")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use seiva::identity::Principal;
use seiva::realtime::{
    Authenticated, BroadcastBackend, ConnectionSink, Frame, Hub, HubConfig, RedisBridge,
};
use seiva_core::ports::Scope;
use tokio::net::{TcpListener, TcpStream};

/// How long a frame may take to cross a local Redis before the test gives up.
const CROSSING: Duration = Duration::from_secs(10);
/// How long to keep listening for a frame that must NOT arrive.
const QUIET: Duration = Duration::from_millis(400);

fn identity(subject: &str, tenant: &str) -> Authenticated {
    Authenticated::new(
        Principal::in_tenant(subject, tenant, ["realtime.connect"]),
        Scope::tenant(tenant).expect("non-empty tenant"),
    )
}

/// The URL, or `None` with a reason printed.
fn url() -> Option<String> {
    match std::env::var("SEIVA_REDIS_TEST_URL") {
        Ok(url) => Some(url),
        Err(_) => {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the live multi-pod bridge proofs");
            None
        }
    }
}

/// One replica: its own connection to Redis, its own hub, and its receive loop
/// running.
struct Pod {
    hub: Hub,
    tenant_scoped: bool,
    _task: tokio::task::JoinHandle<()>,
}

impl Pod {
    async fn start(url: &str, prefix: &str, tenant_scoped: bool) -> Self {
        let bridge = RedisBridge::connect(url)
            .await
            .expect("SEIVA_REDIS_TEST_URL is set, so connecting to it must succeed")
            .with_prefix(format!("seiva:rttest:{prefix}:"));
        let backend: Arc<dyn BroadcastBackend> = Arc::new(bridge.clone());
        let hub = if tenant_scoped {
            Hub::tenant_scoped(HubConfig::default(), backend)
        } else {
            Hub::with_bridge(HubConfig::default(), backend)
        };
        // The receive loop is the adapter's, spawned once per pod, exactly as a
        // composition root spawns it.
        let listening = hub.clone();
        let task = tokio::spawn(async move {
            let _ = bridge.run(listening).await;
        });
        Self {
            hub,
            tenant_scoped,
            _task: task,
        }
    }

    /// A connection on this pod subscribed to `topic`.
    fn listener(&self, subject: &str, tenant: &str, topic: &str) -> ConnectionSink {
        let sink = self
            .hub
            .register(identity(subject, tenant))
            .expect("register");
        assert!(self.hub.subscribe(sink.id, topic), "subscribe");
        sink
    }
}

/// Waits until `listener`'s `PSUBSCRIBE` is live, by publishing on a throwaway
/// topic until it comes back.
///
/// Redis pub/sub keeps nothing: a frame published before the subscription exists
/// is simply gone. A fixed sleep here would be a test that fails on a loaded
/// runner and passes on a quiet one, so readiness is **observed** instead — and
/// the pattern covers the whole prefix, so a frame arriving on the probe topic
/// means the pod is listening on all of them.
async fn settle(publisher: &Pod, listener: &Pod) {
    let mut probe = listener.listener("warmup", "acme", "__ready");
    let deadline = Instant::now() + CROSSING;
    loop {
        // On a tenant-scoped hub, `publish` files under the GLOBAL tenant while
        // `subscribe` files under the connection's own, so the probe would never
        // match and the warm-up would time out against perfectly good code.
        if publisher.tenant_scoped {
            publisher
                .hub
                .publish_to(
                    &Scope::tenant("acme").expect("a tenant"),
                    "__ready",
                    Frame::text("ready"),
                )
                .await
                .expect("publish");
        } else {
            publisher
                .hub
                .publish("__ready", Frame::text("ready"))
                .await
                .expect("publish");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        if probe.rx.try_recv().is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the bridge never came up: nothing crossed in {CROSSING:?}"
        );
    }
    listener.hub.deregister(probe.id);
}

/// The next frame, or a panic naming what was waited for.
async fn next_frame(sink: &mut ConnectionSink, what: &str) -> Frame {
    tokio::time::timeout(CROSSING, sink.rx.recv())
        .await
        .unwrap_or_else(|_| panic!("{what}: nothing crossed the bridge in {CROSSING:?}"))
        .unwrap_or_else(|| panic!("{what}: the hub deregistered the connection"))
}

/// Asserts nothing more arrives.
async fn stays_quiet(sink: &mut ConnectionSink, what: &str) {
    if let Ok(frame) = tokio::time::timeout(QUIET, sink.rx.recv()).await {
        panic!("{what}: a further frame arrived: {frame:?}");
    }
}

macro_rules! live {
    ($prefix:expr) => {{
        let Some(url) = url() else { return };
        (url.clone(), Pod::start(&url, $prefix, false).await)
    }};
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frame_published_on_one_pod_reaches_a_subscriber_on_the_other() {
    let (url, pod_a) = live!("crosses");
    let pod_b = Pod::start(&url, "crosses", false).await;
    settle(&pod_a, &pod_b).await;

    // The subscriber is on B. Nothing on A is subscribed, so the only path from
    // the publish to this socket runs through Redis.
    let mut on_b = pod_b.listener("b", "acme", "room:1");
    let delivery = pod_a
        .hub
        .publish("room:1", Frame::text("hello from A"))
        .await
        .expect("publish");
    assert_eq!(
        delivery.delivered, 0,
        "pod A has no local subscriber, and the Delivery it returns counts only \
         local ones — which is why a count of zero is not an error"
    );

    assert_eq!(
        next_frame(&mut on_b, "the cross-pod frame").await,
        Frame::text("hello from A"),
        "the guarantee the whole adapter exists for: without a bridge this \
         subscriber silently never hears pod A"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remote_frame_is_delivered_locally_and_never_echoed_back() {
    let (url, pod_a) = live!("no_echo");
    let pod_b = Pod::start(&url, "no_echo", false).await;
    settle(&pod_a, &pod_b).await;
    settle(&pod_b, &pod_a).await;

    let mut on_a = pod_a.listener("a", "acme", "room:1");
    let mut on_b = pod_b.listener("b", "acme", "room:1");

    pod_a
        .hub
        .publish("room:1", Frame::text("once"))
        .await
        .expect("publish");

    assert_eq!(
        next_frame(&mut on_a, "A's own subscriber").await,
        Frame::text("once")
    );
    assert_eq!(
        next_frame(&mut on_b, "B's subscriber").await,
        Frame::text("once")
    );

    // The receive loop calls `deliver_local`, never `publish`. Were it `publish`,
    // B would put the frame back on Redis, A would receive it and deliver it a
    // second time, B would receive its own copy — and the cluster would spin
    // forever on one message.
    stays_quiet(
        &mut on_a,
        "A received the frame twice, so something echoed it",
    )
    .await;
    stays_quiet(
        &mut on_b,
        "B received the frame twice, so something echoed it",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_frame_reaches_only_the_topic_it_was_published_on() {
    let (url, pod_a) = live!("topics");
    let pod_b = Pod::start(&url, "topics", false).await;
    settle(&pod_a, &pod_b).await;

    let mut listening = pod_b.listener("b", "acme", "room:1");
    let mut elsewhere = pod_b.listener("c", "acme", "room:2");

    pod_a
        .hub
        .publish("room:1", Frame::text("for room 1"))
        .await
        .expect("publish");

    assert_eq!(
        next_frame(&mut listening, "room:1 on B").await,
        Frame::text("for room 1")
    );
    stays_quiet(
        &mut elsewhere,
        "the pattern subscription covers the whole prefix, so a bridge that \
         ignored the channel name would hand every pod every topic",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_binary_frame_crosses_the_bridge_byte_for_byte() {
    let (url, pod_a) = live!("binary");
    let pod_b = Pod::start(&url, "binary", false).await;
    settle(&pod_a, &pod_b).await;

    let mut on_b = pod_b.listener("b", "acme", "room:1");
    // Not UTF-8, and it opens with the text tag's own byte: a wire format that
    // guessed by content instead of reading the tag would corrupt this.
    let payload: Vec<u8> = vec![b'T', 0x00, 0xff, 0xfe, 0x80, b'\n'];
    pod_a
        .hub
        .publish("room:1", Frame::binary(payload.clone()))
        .await
        .expect("publish");

    assert_eq!(
        next_frame(&mut on_b, "the binary frame").await,
        Frame::binary(payload),
        "a binary frame must arrive binary, with its bytes untouched"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_prefixes_are_two_clusters() {
    let (url, pod_a) = live!("ns_one");
    let pod_b = Pod::start(&url, "ns_one", false).await;
    let stranger = Pod::start(&url, "ns_two", false).await;
    // The stranger's own peer, only to settle it: it cannot be settled through
    // pod A, which is the whole point of the test — and an unsettled subscription
    // would make "stays quiet" pass for the wrong reason.
    let stranger_peer = Pod::start(&url, "ns_two", false).await;
    settle(&pod_a, &pod_b).await;
    settle(&stranger_peer, &stranger).await;
    settle(&stranger, &stranger_peer).await;

    let mut mine = pod_b.listener("b", "acme", "room:1");
    let mut theirs = stranger.listener("x", "acme", "room:1");
    // The separation has two independent locks: the subscription pattern covers
    // only this pod's prefix, and the receive loop strips that prefix off the
    // channel to get the topic. This listener tells them apart — its topic is
    // spelled as the stranger's WHOLE channel name, which is precisely what a
    // bridge subscribed to `*` would hand `deliver_local` once the strip missed.
    let mut wire = pod_b.listener("w", "acme", "seiva:rttest:ns_two:room:1");
    let mut theirs_peer = stranger_peer.listener("y", "acme", "room:1");

    pod_a
        .hub
        .publish("room:1", Frame::text("ours"))
        .await
        .expect("publish");

    assert_eq!(
        next_frame(&mut mine, "the pod in my cluster").await,
        Frame::text("ours")
    );
    stays_quiet(
        &mut theirs,
        "one server, two deployments: the prefix is what keeps their topics \
         apart, and a staging pod must not hear production's rooms",
    )
    .await;

    // Now the other direction, so "quiet" is never quiet for want of a publish.
    stranger
        .hub
        .publish("room:1", Frame::text("theirs"))
        .await
        .expect("publish");
    assert_eq!(
        next_frame(&mut theirs_peer, "the stranger's own peer").await,
        Frame::text("theirs"),
        "the stranger's publish must really cross its own cluster, or the \
         silence on this side would prove nothing"
    );
    stays_quiet(
        &mut wire,
        "the pattern a pod subscribes to must carry its prefix: on `*` it would \
         take delivery of every deployment's traffic on this server",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tenant_scoped_topic_does_not_cross_into_another_tenant() {
    let Some(url) = url() else { return };
    let pod_a = Pod::start(&url, "tenants", true).await;
    let pod_b = Pod::start(&url, "tenants", true).await;
    // The probe rides tenant `acme` on both hubs, so it settles the subscription
    // without telling us anything about the other tenant.
    settle(&pod_a, &pod_b).await;

    let mut acme = pod_b.listener("b", "acme", "room:1");
    let mut other = pod_b.listener("x", "other", "room:1");

    let scope = Scope::tenant("acme").expect("a tenant");
    pod_a
        .hub
        .publish_to(&scope, "room:1", Frame::text("acme only"))
        .await
        .expect("publish");

    assert_eq!(
        next_frame(&mut acme, "acme's subscriber on B").await,
        Frame::text("acme only")
    );
    stays_quiet(
        &mut other,
        "the tenant is inside the filed topic the bridge carries, so a frame for \
         one tenant must not surface in another's room of the same name",
    )
    .await;
}

/// Passes connections on to Redis until told to cut them.
struct Relay {
    url: String,
    open: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Relay {
    async fn to(redis: &str) -> Self {
        let server = redis.trim_start_matches("redis://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        let open = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::clone(&open);
        tokio::spawn(async move {
            while let Ok((mut near, _)) = listener.accept().await {
                let server = server.clone();
                connections.lock().unwrap().push(tokio::spawn(async move {
                    let mut far = TcpStream::connect(server).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                }));
            }
        });
        Self { url, open }
    }

    fn cut(&self) -> usize {
        let cut = std::mem::take(&mut *self.open.lock().unwrap());
        cut.iter().for_each(tokio::task::JoinHandle::abort);
        cut.len()
    }
}

/// A Redis restart must cost the frames published meanwhile, not every later one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pod_whose_subscription_drops_subscribes_again() {
    let Some(url) = url() else { return };
    let relay = Relay::to(&url).await;
    let a = Pod::start(&url, "resubscribes", false).await;
    let b = Pod::start(&relay.url, "resubscribes", false).await;
    settle(&a, &b).await;

    assert!(
        relay.cut() >= 2,
        "a connection to publish and one to listen"
    );
    settle(&a, &b).await;
}
