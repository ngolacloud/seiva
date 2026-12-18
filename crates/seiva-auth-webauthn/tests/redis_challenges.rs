//! The Redis `ChallengeStore` against a real Redis.
//!
//! None of this can be proved against a fake. The property the store exists for
//! is that **two connections see one ceremony**, and the property that keeps it
//! safe is that `GETDEL` spends it once even when two finishes arrive together —
//! both are the server's behaviour, not this crate's. So the file needs a server,
//! and skips with a message when `SEIVA_REDIS_TEST_URL` is unset rather than
//! passing quietly.
//!
//! ```console
//! $ podman run -d --rm --name seiva-passkey-redis -p 127.0.0.1:55470:6379 redis:7
//! $ SEIVA_REDIS_TEST_URL=redis://127.0.0.1:55470 \
//!     cargo test --manifest-path crates/seiva-auth-webauthn/Cargo.toml --all-features
//! ```
//!
//! Every test owns its own key prefix, named after itself, so the file runs in
//! parallel against one server and a leftover key names the test that left it.
#![cfg(feature = "redis")]

use std::sync::Arc;
use std::time::Duration;

use seiva_auth_webauthn::redis_challenges::{RedisChallengeStore, DEFAULT_PREFIX};
use seiva_auth_webauthn::ChallengeStore;

/// Long enough that no test waits it out.
const LONG: Duration = Duration::from_secs(60);

/// The URL, or `None` with a reason printed.
fn url() -> Option<String> {
    match std::env::var("SEIVA_REDIS_TEST_URL") {
        Ok(url) => Some(url),
        Err(_) => {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the live passkey-ceremony proofs");
            None
        }
    }
}

/// A store over its own prefix.
async fn store(prefix: &str) -> RedisChallengeStore {
    let url = url().expect("checked by the caller");
    RedisChallengeStore::connect(&url)
        .await
        .expect("SEIVA_REDIS_TEST_URL is set, so connecting to it must succeed")
        .with_prefix(format!("seiva:test:{prefix}:"))
}

/// A raw connection, for the assertions that are about the key and not the port:
/// that it carries an expiry, and that it is gone when it should be.
async fn raw() -> redis::aio::MultiplexedConnection {
    let url = url().expect("checked by the caller");
    redis::Client::open(url.as_str())
        .expect("a URL the store accepted")
        .get_multiplexed_async_connection()
        .await
        .expect("connect")
}

macro_rules! live {
    ($prefix:expr) => {
        match url() {
            Some(_) => store($prefix).await,
            None => return,
        }
    };
}

#[tokio::test]
async fn a_ceremony_begun_on_one_connection_is_finished_on_another() {
    let pod_a = live!("two_pods");
    // A SECOND connect, not a clone: a clone shares the connection manager, and
    // sharing a connection is not what a second replica does.
    let pod_b = store("two_pods").await;

    pod_a
        .put("ceremony-1", b"the state".to_vec(), LONG)
        .await
        .expect("put");

    assert_eq!(
        pod_b.take("ceremony-1").await.expect("take").as_deref(),
        Some(&b"the state"[..]),
        "the whole reason this store exists: the browser finishes on whichever \
         replica the load balancer picks next"
    );
    assert_eq!(
        pod_a.take("ceremony-1").await.expect("take"),
        None,
        "and the pod that began it cannot finish it a second time"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ceremony_is_spent_once_even_when_sixteen_finishes_race() {
    let store = live!("race");
    let shared = Arc::new(store);
    shared
        .put("ceremony-raced", b"once".to_vec(), LONG)
        .await
        .expect("put");

    // A GET followed by a DEL passes every other test in this file and fails this
    // one: both readers would see the state before either deleted it.
    let mut handles = Vec::new();
    for _ in 0..16 {
        let store = Arc::clone(&shared);
        handles.push(tokio::spawn(async move {
            store.take("ceremony-raced").await.expect("take")
        }));
    }
    let mut winners = 0usize;
    for handle in handles {
        if handle.await.expect("task").is_some() {
            winners += 1;
        }
    }
    assert_eq!(
        winners, 1,
        "exactly one of sixteen concurrent finishes may hold the challenge"
    );
}

#[tokio::test]
async fn a_ceremony_nobody_began_is_none_and_not_an_error() {
    let store = live!("unknown");
    assert_eq!(
        store.take("never-minted").await.expect("take"),
        None,
        "an unknown ceremony is absent, not a failure: a finish against a stale \
         tab must be refused, not reported as the store being broken"
    );
}

#[tokio::test]
async fn a_ceremony_that_ran_out_of_time_is_gone() {
    let store = live!("expiry");
    store
        .put("ceremony-brief", b"x".to_vec(), Duration::from_millis(150))
        .await
        .expect("put");
    assert!(
        store
            .take("ceremony-brief")
            .await
            .expect("take")
            .is_some_and(|state| state == b"x"),
        "it is there while it lives"
    );

    store
        .put("ceremony-brief", b"x".to_vec(), Duration::from_millis(150))
        .await
        .expect("put");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        store.take("ceremony-brief").await.expect("take"),
        None,
        "and nobody has to sweep it: the key carries its own deadline"
    );
}

#[tokio::test]
async fn every_stored_ceremony_carries_an_expiry() {
    let store = live!("pttl");
    store
        .put("ceremony-ttl", b"x".to_vec(), Duration::from_secs(300))
        .await
        .expect("put");

    let mut conn = raw().await;
    let ttl: i64 = redis::cmd("PTTL")
        .arg(format!("{}ceremony-ttl", store.prefix()))
        .query_async(&mut conn)
        .await
        .expect("PTTL");
    // -1 is "no expiry" and -2 is "no such key". The first is the one that
    // matters: in-flight authentication state kept until somebody notices.
    assert!(
        ttl > 0 && ttl <= 300_000,
        "a stored ceremony must carry its deadline; PTTL said {ttl}"
    );
}

#[tokio::test]
async fn a_ceremony_with_no_lifetime_is_not_stored_at_all() {
    let store = live!("zero_ttl");
    store
        .put("ceremony-zero", b"x".to_vec(), Duration::ZERO)
        .await
        .expect("put must not fail; a ceremony already over is not an error");
    assert_eq!(
        store.take("ceremony-zero").await.expect("take"),
        None,
        "a lifetime of zero means already expired"
    );

    let mut conn = raw().await;
    let exists: i64 = redis::cmd("EXISTS")
        .arg(format!("{}ceremony-zero", store.prefix()))
        .query_async(&mut conn)
        .await
        .expect("EXISTS");
    assert_eq!(
        exists, 0,
        "and above all it must not have become a key with no expiry, which is \
         what a plain SET would have made of it"
    );

    // A sub-millisecond TTL rounds to zero and takes the same path.
    store
        .put("ceremony-micro", b"x".to_vec(), Duration::from_micros(500))
        .await
        .expect("put");
    assert_eq!(store.take("ceremony-micro").await.expect("take"), None);
}

#[tokio::test]
async fn a_ttl_that_cannot_be_an_expiry_is_refused_rather_than_clamped() {
    let store = live!("absurd_ttl");
    let error = store
        .put("ceremony-forever", b"x".to_vec(), Duration::MAX)
        .await
        .expect_err("a TTL that does not fit a Redis expiry must be refused");
    let text = error.to_string();
    assert!(
        text.contains("never expires"),
        "the refusal must say why, so nobody 'fixes' it by clamping: {text}"
    );

    let mut conn = raw().await;
    let exists: i64 = redis::cmd("EXISTS")
        .arg(format!("{}ceremony-forever", store.prefix()))
        .query_async(&mut conn)
        .await
        .expect("EXISTS");
    assert_eq!(exists, 0, "and nothing was written");
}

#[tokio::test]
async fn the_state_comes_back_byte_for_byte() {
    let store = live!("bytes");
    // Not UTF-8: the port carries `Vec<u8>` and a store that round-tripped
    // through a String would corrupt anything a future ceremony format put there.
    let state: Vec<u8> = vec![0x00, 0xff, 0xfe, b'{', 0x80, b'}', 0x0a];
    store
        .put("ceremony-bytes", state.clone(), LONG)
        .await
        .expect("put");
    assert_eq!(
        store.take("ceremony-bytes").await.expect("take"),
        Some(state),
    );
}

#[tokio::test]
async fn two_prefixes_are_two_namespaces() {
    let staging = live!("ns_staging");
    let production = store("ns_production").await;

    staging
        .put("ceremony-same-id", b"staging".to_vec(), LONG)
        .await
        .expect("put");
    assert_eq!(
        production.take("ceremony-same-id").await.expect("take"),
        None,
        "one server, two deployments: a ceremony id is only unique within its own \
         prefix, and a collision would hand one deployment the other's challenge"
    );
    assert_eq!(
        staging
            .take("ceremony-same-id")
            .await
            .expect("take")
            .as_deref(),
        Some(&b"staging"[..]),
    );
}

#[tokio::test]
async fn connecting_checks_getdel_and_leaves_nothing_behind() {
    let store = live!("probe");
    // The probe ran inside `connect`, before `with_prefix`, so it used the
    // default prefix: that is the key to look for.
    let mut conn = raw().await;
    let exists: i64 = redis::cmd("EXISTS")
        .arg(format!("{DEFAULT_PREFIX}__getdel_probe"))
        .query_async(&mut conn)
        .await
        .expect("EXISTS");
    assert_eq!(
        exists, 0,
        "a readiness probe that wrote a key would be a key with no expiry, \
         forever, in every deployment"
    );
    // And the store it returned works, so the probe did not consume anything it
    // needed.
    store
        .put("after-probe", b"x".to_vec(), LONG)
        .await
        .expect("put");
    assert!(store.take("after-probe").await.expect("take").is_some());
}

#[tokio::test]
async fn a_store_behind_an_arc_is_a_store() {
    let store = live!("arc");
    // The composition root holds one connection for the whole process.
    let shared: Arc<dyn ChallengeStore> = Arc::new(store);
    shared
        .put("via-arc", b"x".to_vec(), LONG)
        .await
        .expect("put");
    assert_eq!(
        shared.take("via-arc").await.expect("take").as_deref(),
        Some(&b"x"[..])
    );
}

#[tokio::test]
async fn a_url_that_is_not_a_redis_url_is_refused() {
    // No server needed.
    assert!(RedisChallengeStore::connect("not-a-url").await.is_err());
    assert!(
        RedisChallengeStore::connect("https://example.test")
            .await
            .is_err(),
        "a scheme Redis does not speak must fail at connect, not at the first finish"
    );
}

#[tokio::test]
async fn the_debug_form_names_the_prefix_and_nothing_else() {
    let Some(_) = url() else { return };
    let store = store("debug_form").await;
    let shown = format!("{store:?}");
    assert!(
        shown.contains("seiva:test:debug_form:"),
        "the prefix is the one thing worth showing, so an operator reading a log \
         line can tell two deployments apart: {shown}"
    );
    // There is deliberately no assertion that the URL is absent: the struct never
    // holds it, so nothing could leak it and no test here could fail. The reason
    // `Debug` is written by hand rather than derived is that `finish_non_exhaustive`
    // keeps it that way the day somebody adds a field.
    assert!(
        shown.contains(".."),
        "and it stays non-exhaustive, so a field added later is not printed by \
         default: {shown}"
    );
}

#[tokio::test]
async fn a_redis_too_old_to_getdel_is_refused_at_connect() {
    // A SECOND server, deliberately old (`redis:6.0`), because this is the one
    // claim the modern one cannot test: that a deployment learns at start-up,
    // and not at its first passkey finish, that its Redis cannot spend a
    // ceremony atomically. Skips when `SEIVA_REDIS_OLD_TEST_URL` is unset.
    let Ok(url) = std::env::var("SEIVA_REDIS_OLD_TEST_URL") else {
        eprintln!(
            "skipping: set SEIVA_REDIS_OLD_TEST_URL to a Redis older than 6.2 to run the \
             GETDEL guard proof"
        );
        return;
    };
    let error = RedisChallengeStore::connect(&url)
        .await
        .expect_err("a Redis without GETDEL must be refused at connect");
    let text = error.to_string();
    assert!(
        text.contains("6.2"),
        "the refusal must name the version, or the operator has to guess: {text}"
    );
    assert!(
        text.contains("atomic"),
        "and say why it matters, so nobody works around it with a GET and a DEL: {text}"
    );
}
