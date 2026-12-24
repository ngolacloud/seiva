//! Google Cloud KMS end to end, against an in-process fake of its REST API, its
//! OAuth token endpoint and the metadata server: the ring is created once and
//! stored only wrapped, a new primary version re-wraps it, the data key rotates
//! and retires, the data key is bound to its associated data, a refusal stops
//! the start at once while an outage is waited out, and a revoked token is
//! replaced once.

#![cfg(feature = "kms-gcp")]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::Json;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use seiva::kms::{
    Aad, GcpAuth, GcpConfig, GcpKms, KeyRing, KeyWrapper, KmsError, MemoryRingStore, Reseal,
    RingKeeper, RingStore, WrappedRing, GCP_DATA_KEY_AAD,
};
use serde_json::{json, Value};

const KEY: &str = "projects/p-1/locations/europe-west1/keyRings/seiva/cryptoKeys/data";
const SCOPE: &str = "https://www.googleapis.com/auth/cloudkms";
const SA_EMAIL: &str = "seiva@p-1.iam.gserviceaccount.com";
const SECRET: &[u8] = b"JBSWY3DPEHPK3PXP";

#[derive(Default)]
struct Fake {
    /// The primary key version new encryptions use.
    primary: u64,
    /// Versions destroyed: their blobs no longer decrypt.
    destroyed: HashSet<u64>,
    /// ciphertext → (plaintext, version, associated data).
    blobs: HashMap<String, (Vec<u8>, u64, Vec<u8>)>,
    /// Tokens issued and still valid.
    tokens: Vec<String>,
    issued: usize,
    /// Operations, in order: token, metadata, encrypt, decrypt.
    calls: Vec<String>,
    /// Answer 403 to KMS calls.
    deny: bool,
    /// Answer 503 to this many KMS calls.
    unavailable: usize,
    /// The service account's public key (RSAPublicKey DER).
    sa_public: Vec<u8>,
    base: String,
}

type St = Arc<Mutex<Fake>>;
type Reply = (StatusCode, Json<Value>);

fn reply(s: StatusCode, v: Value) -> Reply {
    (s, Json(v))
}

fn issue(f: &mut Fake) -> Reply {
    f.issued += 1;
    let t = format!("ya29.fake-{}", f.issued);
    f.tokens.push(t.clone());
    reply(
        StatusCode::OK,
        json!({ "access_token": t, "expires_in": 3599, "token_type": "Bearer" }),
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

fn verify_jwt(f: &Fake, jwt: &str) -> Result<(), String> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err("not a JWT".into());
    }
    let sig = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|e| e.to_string())?;
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        &f.sa_public,
    )
    .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
    .map_err(|_| "invalid signature".to_string())?;
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    let ok = header["alg"] == "RS256"
        && header["kid"] == "key-1"
        && claims["iss"] == SA_EMAIL
        && claims["scope"] == SCOPE
        && claims["aud"] == format!("{}/token", f.base)
        && claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap() == 3600;
    ok.then_some(())
        .ok_or_else(|| format!("unexpected JWT {header} {claims}"))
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
    if path == "/token" && method == Method::POST {
        f.calls.push("token".into());
        let p = form(&body);
        if p.get("grant_type").map(String::as_str)
            != Some("urn:ietf:params:oauth:grant-type:jwt-bearer")
        {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"error": "unsupported_grant_type"}),
            );
        }
        if let Err(e) = verify_jwt(&f, p.get("assertion").map(String::as_str).unwrap_or("")) {
            return reply(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_grant", "error_description": e}),
            );
        }
        return issue(&mut f);
    }
    if path == "/computeMetadata/v1/instance/service-accounts/default/token" {
        f.calls.push("metadata".into());
        if headers.get("Metadata-Flavor").and_then(|v| v.to_str().ok()) != Some("Google") {
            return reply(
                StatusCode::FORBIDDEN,
                json!({"error": "missing Metadata-Flavor"}),
            );
        }
        return issue(&mut f);
    }
    let Some((key, op)) = path
        .strip_prefix("/v1/")
        .and_then(|p| p.rsplit_once(':'))
        .map(|(k, o)| (k.to_string(), o.to_string()))
    else {
        return reply(
            StatusCode::NOT_FOUND,
            json!({"error": {"message": "no route"}}),
        );
    };
    f.calls.push(op.clone());
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !f.tokens.iter().any(|t| t == token) {
        return reply(
            StatusCode::UNAUTHORIZED,
            json!({"error": {"code": 401, "message": "Request had invalid authentication credentials."}}),
        );
    }
    if f.unavailable > 0 {
        f.unavailable -= 1;
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": {"code": 503, "message": "The service is currently unavailable."}}),
        );
    }
    if f.deny {
        return reply(
            StatusCode::FORBIDDEN,
            json!({"error": {"code": 403, "message": format!("Permission 'cloudkms.cryptoKeyVersions.useToEncrypt' denied on resource '{key}'.")}}),
        );
    }
    if key != KEY {
        return reply(
            StatusCode::NOT_FOUND,
            json!({"error": {"message": "key not found"}}),
        );
    }
    let v: Value = serde_json::from_slice(&body).unwrap();
    let aad = STANDARD
        .decode(v["additionalAuthenticatedData"].as_str().unwrap_or(""))
        .unwrap();
    match op.as_str() {
        "encrypt" => {
            let plain = STANDARD.decode(v["plaintext"].as_str().unwrap()).unwrap();
            let ct = STANDARD.encode(format!("ct-{}", f.blobs.len()));
            let version = f.primary;
            f.blobs.insert(ct.clone(), (plain, version, aad));
            reply(
                StatusCode::OK,
                json!({"name": format!("{KEY}/cryptoKeyVersions/{version}"), "ciphertext": ct}),
            )
        }
        "decrypt" => match f.blobs.get(v["ciphertext"].as_str().unwrap_or("")) {
            Some((p, ver, bound)) if !f.destroyed.contains(ver) && *bound == aad => {
                reply(StatusCode::OK, json!({"plaintext": STANDARD.encode(p)}))
            }
            _ => reply(
                StatusCode::BAD_REQUEST,
                json!({"error": {"code": 400, "message": "Decryption failed: the ciphertext is invalid."}}),
            ),
        },
        _ => reply(
            StatusCode::NOT_FOUND,
            json!({"error": {"message": "no route"}}),
        ),
    }
}

/// A fresh RSA key (PKCS#8 PEM) from openssl, as Google issues them.
fn rsa_pem() -> String {
    let out = std::process::Command::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
        ])
        .output()
        .expect("openssl is needed to make a test service-account key");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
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

impl Env {
    async fn new(tag: &str) -> Self {
        let st: St = Arc::new(Mutex::new(Fake {
            primary: 1,
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(handler).with_state(st.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        st.lock().unwrap().base = base.clone();
        let dir = std::env::temp_dir().join(format!("seiva-kms-gcp-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Env { base, st, dir }
    }

    /// Writes a service-account key file whose token_uri is the fake's.
    fn write_service_account(&self) -> PathBuf {
        let pem = rsa_pem();
        let der: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let pair = ring::signature::RsaKeyPair::from_pkcs8(&STANDARD.decode(der).unwrap()).unwrap();
        use ring::signature::KeyPair;
        self.st.lock().unwrap().sa_public = pair.public_key().as_ref().to_vec();
        let f = self.dir.join("sa.json");
        std::fs::write(
            &f,
            json!({
                "type": "service_account",
                "project_id": "p-1",
                "private_key_id": "key-1",
                "private_key": pem,
                "client_email": SA_EMAIL,
                "token_uri": format!("{}/token", self.base),
            })
            .to_string(),
        )
        .unwrap();
        f
    }

    fn kms(&self, auth: GcpAuth) -> Arc<GcpKms> {
        Arc::new(GcpKms::new(GcpConfig::new(KEY, auth).with_endpoint(&self.base)).unwrap())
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

/// One sealed secret, re-sealed on rotation.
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
async fn service_account_ring_life_cycle() {
    let env = Env::new("sa").await;
    let sa = env.write_service_account();
    let kms = env.kms(GcpAuth::ServiceAccount(sa.clone()));
    kms.wait_ready(Duration::from_secs(5)).await.unwrap();
    let store = Arc::new(MemoryRingStore::new());
    let keeper = RingKeeper::new(kms.clone(), store.clone());

    // Created once, stored only wrapped by the KMS key.
    let ring = keeper.boot("acme", Duration::from_secs(5)).await.unwrap();
    let w = stored(&store, "acme");
    assert_eq!(w.current.provider, "gcp");
    assert_eq!(w.current.kek, KEY);
    assert!(
        w.current.wrapped.starts_with("gcp:v1:"),
        "{}",
        w.current.wrapped
    );
    let secret = Secret(Mutex::new(ring.seal(&aad("u1"), SECRET).unwrap()));

    // The data key was encrypted with the associated data at the KMS.
    assert!(env
        .st
        .lock()
        .unwrap()
        .blobs
        .values()
        .any(|b| b.2 == GCP_DATA_KEY_AAD));

    // A second process unwraps the same ring; each process asked for one token.
    let other = RingKeeper::new(env.kms(GcpAuth::ServiceAccount(sa)), store.clone());
    assert!(secret.opens_with(&other.load("acme").await.unwrap()));
    assert_eq!(env.count("token"), 2, "one token per process, cached");

    // A new primary version: the next load re-wraps, then the old version can go.
    env.st.lock().unwrap().primary = 2;
    keeper.load("acme").await.unwrap();
    assert!(stored(&store, "acme")
        .current
        .wrapped
        .starts_with("gcp:v2:"));
    env.st.lock().unwrap().destroyed.insert(1);
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));

    // Rotate the data key, re-seal, retire the old one.
    let rot = keeper.rotate("acme", &[&secret]).await.unwrap();
    assert_eq!(rot.resealed, 1);
    assert!(rot.reseal_errors.is_empty());
    let ret = keeper
        .retire("acme", Duration::ZERO, &[&secret])
        .await
        .unwrap();
    assert_eq!(ret.expect("old keys to retire").dropped.len(), 1);
    assert!(stored(&store, "acme").previous.is_empty());
    assert!(secret.opens_with(&keeper.load("acme").await.unwrap()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_server_revoked_token_refusal_and_outage() {
    let env = Env::new("md").await;
    let host = env.base.trim_start_matches("http://").to_string();
    let kms = env.kms(GcpAuth::Metadata { host });
    let store = Arc::new(MemoryRingStore::new());
    let keeper = RingKeeper::new(kms.clone(), store.clone());
    keeper.boot("acme", Duration::from_secs(5)).await.unwrap();
    assert_eq!(env.count("metadata"), 1);

    // The token is revoked: one new token, one retry, and the call succeeds.
    env.st.lock().unwrap().tokens.clear();
    keeper.load("acme").await.unwrap();
    assert_eq!(env.count("metadata"), 2);

    // A refusal is final: boot fails at once, not at its deadline.
    env.st.lock().unwrap().deny = true;
    let started = Instant::now();
    let e = keeper
        .boot("acme", Duration::from_secs(30))
        .await
        .unwrap_err();
    assert!(matches!(e, KmsError::Refused(_)), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(matches!(kms.health().await, Err(KmsError::Refused(_))));

    // An outage is waited out.
    {
        let mut f = env.st.lock().unwrap();
        f.deny = false;
        f.unavailable = 2;
    }
    assert!(keeper.load("acme").await.unwrap_err().is_transient());
    keeper.boot("acme", Duration::from_secs(10)).await.unwrap();
    kms.health().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_keys_are_bound_to_their_associated_data_and_dxstorage_rings_open() {
    let env = Env::new("aad").await;
    let tok = env.dir.join("token");
    env.st.lock().unwrap().tokens.push("ya29.file".into());
    std::fs::write(&tok, "ya29.file\n").unwrap();

    // dxstorage wraps with its own associated data.
    let dx = Arc::new(
        GcpKms::new(
            GcpConfig::new(KEY, GcpAuth::TokenFile(tok.clone()))
                .with_endpoint(&env.base)
                .with_aad(b"dxstorage-data-key".to_vec()),
        )
        .unwrap(),
    );
    let made = dx.generate().await.unwrap();
    let dx_ring = format!(
        r#"{{"id":"gcp-0a1b2c3d4e5f","vault_key":"{KEY}","kms":"gcp","ciphertext":"{}","created":7}}"#,
        made.wrapped
    );
    let w = WrappedRing::from_dxstorage_json(&dx_ring).unwrap();

    // With seiva's default associated data the KMS refuses to decrypt it ...
    let seiva = env.kms(GcpAuth::TokenFile(tok));
    let e = seiva.unwrap(KEY, &made.wrapped).await.unwrap_err();
    assert!(matches!(e, KmsError::Refused(_)), "{e}");

    // ... with dxstorage's it opens, through the keeper, as dxstorage stored it.
    let store = Arc::new(MemoryRingStore::new());
    assert!(store.store("dx", &w, None).await.unwrap());
    let ring = RingKeeper::new(dx.clone(), store).load("dx").await.unwrap();
    let sealed = ring.seal(&aad("u1"), b"s").unwrap();
    assert!(sealed.starts_with("sv1:gcp-0a1b2c3d4e5f:"), "{sealed}");
    assert_eq!(dx.unwrap(KEY, &made.wrapped).await.unwrap(), made.plain);
}
