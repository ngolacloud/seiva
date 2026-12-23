//! Azure Key Vault end to end, against an in-process fake of its keys API,
//! Microsoft Entra's token endpoint and IMDS: workload identity, a client
//! secret and a managed identity; the ring is created once and stored only
//! wrapped, a new key version re-wraps it, the data key rotates and retires, a
//! refusal stops the start at once while an outage is waited out, a revoked
//! token is replaced once, and a ring entry naming another key URL never gets
//! the token.

#![cfg(feature = "kms-azure")]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use seiva::kms::{
    Aad, AzureAuth, AzureConfig, AzureKms, KeyRing, KeyWrapper, KmsError, MemoryRingStore, Reseal,
    RingKeeper, WrappedRing,
};
use serde_json::{json, Value};

const TENANT: &str = "11111111-2222-3333-4444-555555555555";
const CLIENT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const SECRET: &[u8] = b"JBSWY3DPEHPK3PXP";

#[derive(Default)]
struct Fake {
    /// Key versions, oldest first; the last is the newest.
    versions: Vec<String>,
    /// Versions disabled: they no longer unwrap.
    disabled: HashSet<String>,
    /// wrapped value → (plaintext, version, algorithm).
    blobs: HashMap<String, (Vec<u8>, String, String)>,
    tokens: Vec<String>,
    issued: usize,
    calls: Vec<String>,
    deny: bool,
    unavailable: usize,
    /// The federated token workload identity must present.
    federated: String,
    base: String,
}

type St = Arc<Mutex<Fake>>;
type Reply = (StatusCode, Json<Value>);

fn reply(s: StatusCode, v: Value) -> Reply {
    (s, Json(v))
}

fn issue(f: &mut Fake) -> Reply {
    f.issued += 1;
    let t = format!("eyJ.fake-{}", f.issued);
    f.tokens.push(t.clone());
    // IMDS answers expires_in as a string; Entra as a number.
    reply(
        StatusCode::OK,
        json!({ "access_token": t, "expires_in": "3599", "token_type": "Bearer" }),
    )
}

/// `a=b&c=d`, percent-decoded.
fn form(body: &[u8]) -> HashMap<String, String> {
    let dec = |s: &str| {
        let s = s.replace('+', " ");
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    };
    String::from_utf8_lossy(body)
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (dec(k), dec(v)))
        .collect()
}

fn entra(f: &mut Fake, body: &[u8]) -> Reply {
    let p = form(body);
    let get = |k: &str| p.get(k).map(String::as_str).unwrap_or("");
    let ok_base = get("grant_type") == "client_credentials"
        && get("client_id") == CLIENT
        && get("scope") == "https://vault.azure.net/.default";
    let ok_cred = (get("client_assertion_type")
        == "urn:ietf:params:oauth:client-assertion-type:jwt-bearer"
        && get("client_assertion") == f.federated)
        || get("client_secret") == "s3cret";
    if ok_base && ok_cred {
        issue(f)
    } else {
        reply(
            StatusCode::UNAUTHORIZED,
            json!({"error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret provided."}),
        )
    }
}

async fn handler(
    State(st): State<St>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Reply {
    let mut f = st.lock().unwrap();
    let path = uri.path().to_string();
    let query = form(uri.query().unwrap_or("").as_bytes());
    if path == format!("/{TENANT}/oauth2/v2.0/token") && method == Method::POST {
        f.calls.push("entra".into());
        return entra(&mut f, &body);
    }
    if path == "/metadata/identity/oauth2/token" {
        f.calls.push("imds".into());
        let ok = headers.get("Metadata").and_then(|v| v.to_str().ok()) == Some("true")
            && query.get("resource").map(String::as_str) == Some("https://vault.azure.net")
            && query.get("client_id").map(String::as_str) == Some(CLIENT);
        return if ok {
            issue(&mut f)
        } else {
            reply(StatusCode::BAD_REQUEST, json!({"error": "invalid_request"}))
        };
    }
    let Some(rest) = path.strip_prefix("/keys/data") else {
        return reply(
            StatusCode::NOT_FOUND,
            json!({"error": {"message": "no route"}}),
        );
    };
    let op = match (rest, &method) {
        ("", &Method::GET) => "get",
        (r, &Method::POST) if r.ends_with("/wrapkey") => "wrapkey",
        (r, &Method::POST) if r.ends_with("/unwrapkey") => "unwrapkey",
        _ => {
            return reply(
                StatusCode::NOT_FOUND,
                json!({"error": {"message": "no route"}}),
            )
        }
    };
    f.calls.push(op.into());
    assert_eq!(query.get("api-version").map(String::as_str), Some("7.4"));
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !f.tokens.iter().any(|t| t == token) {
        return reply(
            StatusCode::UNAUTHORIZED,
            json!({"error": {"code": "Unauthorized", "message": "AKV10000: Request is missing a Bearer or PoP token."}}),
        );
    }
    if f.unavailable > 0 {
        f.unavailable -= 1;
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": {"code": "ServiceUnavailable", "message": "try later"}}),
        );
    }
    if f.deny {
        return reply(
            StatusCode::FORBIDDEN,
            json!({"error": {"code": "Forbidden", "message": "Caller is not authorized to perform action on resource."}}),
        );
    }
    let newest = f.versions.last().unwrap().clone();
    let base = f.base.clone();
    let kid = |v: &str| format!("{base}/keys/data/{v}");
    match op {
        "get" => reply(
            StatusCode::OK,
            json!({"key": {"kid": kid(&newest), "kty": "RSA"}}),
        ),
        "wrapkey" => {
            let version = rest
                .trim_start_matches('/')
                .trim_end_matches("/wrapkey")
                .to_string();
            let v: Value = serde_json::from_slice(&body).unwrap();
            let plain = URL_SAFE_NO_PAD
                .decode(v["value"].as_str().unwrap())
                .unwrap();
            let value = URL_SAFE_NO_PAD.encode(format!("wrapped-{}", f.blobs.len()));
            let alg = v["alg"].as_str().unwrap().to_string();
            f.blobs.insert(value.clone(), (plain, version.clone(), alg));
            reply(
                StatusCode::OK,
                json!({"kid": kid(&version), "value": value}),
            )
        }
        _ => {
            let version = rest
                .trim_start_matches('/')
                .trim_end_matches("/unwrapkey")
                .to_string();
            let v: Value = serde_json::from_slice(&body).unwrap();
            match f.blobs.get(v["value"].as_str().unwrap_or("")) {
                Some((p, ver, alg))
                    if *ver == version
                        && !f.disabled.contains(ver)
                        && v["alg"].as_str() == Some(alg) =>
                {
                    reply(
                        StatusCode::OK,
                        json!({"kid": kid(&version), "value": URL_SAFE_NO_PAD.encode(p)}),
                    )
                }
                _ => reply(
                    StatusCode::BAD_REQUEST,
                    json!({"error": {"code": "BadParameter", "message": "Unwrap failed"}}),
                ),
            }
        }
    }
}

struct Env {
    base: String,
    st: St,
    dir: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

impl Env {
    async fn new(tag: &str) -> Self {
        let st: St = Arc::new(Mutex::new(Fake {
            versions: vec!["0a0a0a0a".into()],
            federated: "eyJ.federated-sa-token".into(),
            ..Default::default()
        }));
        let base = serve(axum::Router::new().fallback(handler).with_state(st.clone())).await;
        st.lock().unwrap().base = base.clone();
        let dir =
            std::env::temp_dir().join(format!("seiva-kms-azure-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Env { base, st, dir }
    }

    fn key_url(&self) -> String {
        format!("{}/keys/data", self.base)
    }

    fn workload_identity(&self) -> AzureAuth {
        let f = self.dir.join("federated");
        std::fs::write(&f, format!("{}\n", self.st.lock().unwrap().federated)).unwrap();
        AzureAuth::WorkloadIdentity {
            authority: self.base.clone(),
            tenant: TENANT.into(),
            client_id: CLIENT.into(),
            token_file: f,
        }
    }

    fn kms(&self, auth: AzureAuth) -> Arc<AzureKms> {
        Arc::new(AzureKms::new(AzureConfig::new(self.key_url(), auth)).unwrap())
    }

    fn count(&self, op: &str) -> usize {
        self.st
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| *c == op)
            .count()
    }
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

fn stored(store: &MemoryRingStore, scope: &str) -> WrappedRing {
    WrappedRing::from_json(&store.raw(scope).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workload_identity_ring_life_cycle() {
    let env = Env::new("wi").await;
    let kms = env.kms(env.workload_identity());
    kms.wait_ready(Duration::from_secs(5)).await.unwrap();
    let store = Arc::new(MemoryRingStore::new());
    let keeper = RingKeeper::new(kms.clone(), store.clone());

    let ring = keeper.boot("acme", Duration::from_secs(5)).await.unwrap();
    let w = stored(&store, "acme");
    assert_eq!(w.current.provider, "azure");
    assert_eq!(w.current.kek, env.key_url());
    assert!(
        w.current
            .wrapped
            .starts_with("azure:RSA-OAEP-256:0a0a0a0a:"),
        "{}",
        w.current.wrapped
    );
    let secret = Secret(Mutex::new(ring.seal(&aad("u1"), SECRET).unwrap()));
    assert_eq!(env.count("entra"), 1, "one token, cached");

    // A new key version: the next load re-wraps; then the old one can be disabled.
    env.st.lock().unwrap().versions.push("0b0b0b0b".into());
    keeper.load("acme").await.unwrap();
    assert!(stored(&store, "acme")
        .current
        .wrapped
        .starts_with("azure:RSA-OAEP-256:0b0b0b0b:"));
    env.st.lock().unwrap().disabled.insert("0a0a0a0a".into());
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));

    // The token is revoked: one new token, one retry.
    env.st.lock().unwrap().tokens.clear();
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));
    assert_eq!(env.count("entra"), 2);

    // Rotate, re-seal, retire.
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
async fn client_secret_managed_identity_refusal_and_outage() {
    let env = Env::new("cs").await;
    let store = Arc::new(MemoryRingStore::new());

    // A wrong client secret is a refusal: boot fails at once.
    let bad = env.kms(AzureAuth::ClientSecret {
        authority: env.base.clone(),
        tenant: TENANT.into(),
        client_id: CLIENT.into(),
        secret: "wrong".to_string().into(),
    });
    let started = Instant::now();
    let e = RingKeeper::new(bad, store.clone())
        .boot("acme", Duration::from_secs(30))
        .await
        .unwrap_err();
    assert!(matches!(e, KmsError::Refused(_)), "{e}");
    assert!(e.to_string().contains("AADSTS7000215"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));

    // The right one creates the ring ...
    let cs = env.kms(AzureAuth::ClientSecret {
        authority: env.base.clone(),
        tenant: TENANT.into(),
        client_id: CLIENT.into(),
        secret: "s3cret".to_string().into(),
    });
    let ring = RingKeeper::new(cs, store.clone())
        .boot("acme", Duration::from_secs(5))
        .await
        .unwrap();
    let secret = Secret(Mutex::new(ring.seal(&aad("u1"), SECRET).unwrap()));

    // ... and a user-assigned managed identity opens it.
    let mi = env.kms(AzureAuth::ManagedIdentity {
        endpoint: env.base.clone(),
        client_id: Some(CLIENT.into()),
    });
    let keeper = RingKeeper::new(mi.clone(), store.clone());
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));
    assert_eq!(env.count("imds"), 1);

    // Denied: final.
    env.st.lock().unwrap().deny = true;
    assert!(matches!(mi.health().await, Err(KmsError::Refused(_))));
    // An outage is waited out.
    {
        let mut f = env.st.lock().unwrap();
        f.deny = false;
        f.unavailable = 2;
    }
    assert!(mi.health().await.unwrap_err().is_transient());
    keeper.boot("acme", Duration::from_secs(10)).await.unwrap();
    mi.wait_ready(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ring_entry_naming_another_key_url_never_gets_the_token() {
    let env = Env::new("evil").await;
    let kms = env.kms(env.workload_identity());
    let store = Arc::new(MemoryRingStore::new());
    let keeper = RingKeeper::new(kms, store.clone());
    keeper.boot("acme", Duration::from_secs(5)).await.unwrap();
    keeper.rotate("acme", &[]).await.unwrap();

    // Someone with write access to the ring's row points an earlier key at
    // their own server.
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let evil = serve(axum::Router::new().fallback(move || {
        let h = h.clone();
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
    }))
    .await;
    let mut w = stored(&store, "acme");
    w.previous[0].kek = format!("{evil}/keys/data");
    store.put_raw("acme", &w.to_json());

    let e = keeper.load("acme").await.unwrap_err();
    assert!(matches!(e, KmsError::Config(_)), "{e}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "no request reached it");
}
