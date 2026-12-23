//! AWS KMS end to end, through the real SDK against an in-process fake of the
//! KMS JSON API (`TrentService.GenerateDataKey` / `Decrypt`): the ring is
//! created once and stored only wrapped, the data key is bound to its
//! encryption context, the data key rotates and retires, and a refusal stops
//! the start at once while throttling is waited out.

#![cfg(feature = "kms-aws")]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use seiva::kms::aws_sdk_kms;
use seiva::kms::aws_sdk_kms::config::retry::RetryConfig;
use seiva::kms::aws_sdk_kms::config::{BehaviorVersion, Credentials, Region};
use seiva::kms::{
    Aad, AwsKms, AwsKmsConfig, KeyRing, KeyWrapper, KmsError, MemoryRingStore, Reseal, RingKeeper,
    WrappedRing,
};
use serde_json::{json, Value};

const KEY_ARN: &str = "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";
const SECRET: &[u8] = b"JBSWY3DPEHPK3PXP";

#[derive(Default)]
struct Fake {
    /// ciphertext blob (base64) → (plaintext, encryption context).
    blobs: HashMap<String, (Vec<u8>, Value)>,
    calls: Vec<String>,
    deny: bool,
    /// Answer ThrottlingException to this many calls.
    throttle: usize,
}

type St = Arc<Mutex<Fake>>;

fn answer(status: StatusCode, v: Value) -> Response {
    (
        status,
        [("content-type", "application/x-amz-json-1.1")],
        v.to_string(),
    )
        .into_response()
}

fn error(kind: &str, msg: &str) -> Response {
    answer(
        StatusCode::BAD_REQUEST,
        json!({"__type": kind, "message": msg}),
    )
}

async fn handler(State(st): State<St>, headers: HeaderMap, body: Bytes) -> Response {
    let mut f = st.lock().unwrap();
    let target = headers
        .get("x-amz-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    f.calls.push(target.clone());
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDSEIVATEST/") || !auth.contains("/kms/") {
        return error(
            "UnrecognizedClientException",
            "The security token included in the request is invalid.",
        );
    }
    if f.throttle > 0 {
        f.throttle -= 1;
        return error("ThrottlingException", "Rate exceeded");
    }
    if f.deny {
        return error(
            "AccessDeniedException",
            "User is not authorized to perform: kms:GenerateDataKey",
        );
    }
    let v: Value = serde_json::from_slice(&body).unwrap();
    let ctx = v["EncryptionContext"].clone();
    match target.as_str() {
        "TrentService.GenerateDataKey" => {
            assert_eq!(v["KeySpec"], "AES_256");
            if v["KeyId"] != KEY_ARN {
                return error("NotFoundException", "Key not found");
            }
            let plain: Vec<u8> = (0..32u8).map(|i| i ^ f.blobs.len() as u8).collect();
            let blob = STANDARD.encode(format!("blob-{}", f.blobs.len()));
            f.blobs.insert(blob.clone(), (plain.clone(), ctx));
            answer(
                StatusCode::OK,
                json!({"CiphertextBlob": blob, "Plaintext": STANDARD.encode(plain), "KeyId": KEY_ARN}),
            )
        }
        "TrentService.Decrypt" => match f.blobs.get(v["CiphertextBlob"].as_str().unwrap_or("")) {
            Some((plain, bound)) if *bound == ctx && v["KeyId"] == KEY_ARN => answer(
                StatusCode::OK,
                json!({"Plaintext": STANDARD.encode(plain), "KeyId": KEY_ARN}),
            ),
            _ => error("InvalidCiphertextException", ""),
        },
        _ => error("UnknownOperationException", ""),
    }
}

async fn fake() -> (String, St) {
    let st: St = Arc::new(Mutex::new(Fake::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().fallback(handler).with_state(st.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, st)
}

/// A real SDK client pointed at the fake, with static test credentials and no
/// SDK retries (so the keeper's own retry is what is tested).
fn client(base: &str) -> aws_sdk_kms::Client {
    use aws_smithy_http_client::tls;
    let http = aws_smithy_http_client::Builder::new()
        .tls_provider(tls::Provider::Rustls(
            tls::rustls_provider::CryptoMode::Ring,
        ))
        .build_https();
    let conf = aws_sdk_kms::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("eu-west-1"))
        .endpoint_url(base)
        .credentials_provider(Credentials::new(
            "AKIDSEIVATEST",
            "test-secret",
            None,
            None,
            "test",
        ))
        .http_client(http)
        .retry_config(RetryConfig::disabled())
        .build();
    aws_sdk_kms::Client::from_conf(conf)
}

fn kms(base: &str) -> Arc<AwsKms> {
    Arc::new(AwsKms::from_client(client(base), KEY_ARN).unwrap())
}

fn aad(record: &str) -> Aad {
    Aad::new("acme", "identity.totp", record).unwrap()
}

struct Secret(Mutex<String>);

impl Secret {
    fn opens_with(&self, ring: &KeyRing) -> bool {
        ring.open(&aad("u1"), &self.0.lock().unwrap())
            .is_ok_and(|p| &p[..] == SECRET)
    }
}

#[async_trait]
impl Reseal for Secret {
    async fn reseal(&self, _scope: &str, ring: &KeyRing) -> Result<usize, KmsError> {
        let mut s = self.0.lock().unwrap();
        if !ring.needs_reseal(&s) {
            return Ok(0);
        }
        let plain = ring.open(&aad("u1"), &s)?;
        *s = ring.seal(&aad("u1"), &plain)?;
        Ok(1)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ring_life_cycle_through_the_sdk() {
    let (base, st) = fake().await;
    let k = kms(&base);
    k.wait_ready(Duration::from_secs(5)).await.unwrap();
    let store = Arc::new(MemoryRingStore::new());
    let keeper = RingKeeper::new(k.clone(), store.clone());

    let ring = keeper.boot("acme", Duration::from_secs(5)).await.unwrap();
    let w = WrappedRing::from_json(&store.raw("acme").unwrap()).unwrap();
    assert_eq!(w.current.provider, "aws");
    assert_eq!(w.current.kek, KEY_ARN);
    assert!(w.current.wrapped.starts_with("aws:"));
    // Bound to the default encryption context at KMS.
    assert!(st
        .lock()
        .unwrap()
        .blobs
        .values()
        .all(|(_, c)| *c == json!({"service": "seiva-kms"})));
    let secret = Secret(Mutex::new(ring.seal(&aad("u1"), SECRET).unwrap()));

    // Another process unwraps it; nothing is ever re-wrapped (KMS keeps every
    // backing key of a rotated key).
    let other = RingKeeper::new(kms(&base), store.clone());
    assert!(secret.opens_with(&other.load("acme").await.unwrap()));
    assert_eq!(store.raw("acme").unwrap(), w.to_json());

    let rot = keeper.rotate("acme", &[&secret]).await.unwrap();
    assert_eq!(rot.resealed, 1);
    let ret = keeper
        .retire("acme", Duration::ZERO, &[&secret])
        .await
        .unwrap()
        .expect("old keys to retire");
    assert_eq!(ret.dropped.len(), 1);
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_keys_are_bound_to_their_encryption_context() {
    let (base, _st) = fake().await;
    let dx = AwsKms::from_client(client(&base), KEY_ARN)
        .unwrap()
        .with_encryption_context(BTreeMap::from([("service".into(), "dxstorage".into())]))
        .unwrap();
    let made = dx.generate().await.unwrap();

    // Another context does not open it ...
    let e = kms(&base).unwrap(KEY_ARN, &made.wrapped).await.unwrap_err();
    assert!(matches!(e, KmsError::Refused(_)), "{e}");
    assert!(e.to_string().contains("InvalidCiphertextException"), "{e}");
    // ... the same one does.
    assert_eq!(dx.unwrap(KEY_ARN, &made.wrapped).await.unwrap(), made.plain);

    // An empty context is refused: a data key is always bound to something.
    assert!(AwsKms::from_client(client(&base), KEY_ARN)
        .unwrap()
        .with_encryption_context(BTreeMap::new())
        .is_err());
    assert!(AwsKms::from_client(client(&base), " ").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusal_is_final_and_throttling_is_waited_out() {
    let (base, st) = fake().await;
    let k = kms(&base);
    let keeper = RingKeeper::new(k.clone(), Arc::new(MemoryRingStore::new()));

    st.lock().unwrap().deny = true;
    let started = Instant::now();
    let e = keeper
        .boot("acme", Duration::from_secs(30))
        .await
        .unwrap_err();
    assert!(matches!(e, KmsError::Refused(_)), "{e}");
    assert!(e.to_string().contains("AccessDeniedException"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));

    {
        let mut f = st.lock().unwrap();
        f.deny = false;
        f.throttle = 2;
    }
    assert!(k.health().await.unwrap_err().is_transient());
    keeper.boot("acme", Duration::from_secs(10)).await.unwrap();

    // Nothing listening: transient too.
    let gone = kms("http://127.0.0.1:1");
    assert!(gone.generate().await.unwrap_err().is_transient());
}

#[tokio::test]
async fn configuration_through_the_sdk_chain() {
    // A region given explicitly; no call is made at construction.
    let k = AwsKms::new(
        AwsKmsConfig::new(KEY_ARN)
            .with_region("eu-west-1")
            .with_endpoint("http://127.0.0.1:1"),
    )
    .await
    .unwrap();
    assert_eq!(k.provider(), "aws");
    assert_eq!(k.kek_id(), KEY_ARN);
    // A CA file that is not there is a configuration error.
    let e = AwsKms::new(
        AwsKmsConfig::new(KEY_ARN)
            .with_region("eu-west-1")
            .with_ca_file("/nonexistent/ca.pem"),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, KmsError::Config(_)), "{e}");
}
