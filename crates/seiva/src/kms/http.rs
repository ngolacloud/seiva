//! What the HTTP guardians share (features `kms-vault`, `kms-gcp`, `kms-azure`): an HTTPS
//! client that follows no redirect and may trust an extra CA, secrets read from
//! files, and — for the cloud KMSs — URL checks, JSON calls whose failures say
//! whether they are worth retrying, and a cache of short-lived access tokens.

use std::path::Path;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::kms::KmsError;

/// An HTTPS client for a guardian: 5 s to connect, `timeout` per call, **no
/// redirect followed** (a bearer token must not travel to another host), and
/// `ca` trusted besides the system roots.
pub(crate) fn client(
    ca: Option<&Path>,
    timeout: Duration,
    who: &str,
) -> Result<reqwest::Client, KmsError> {
    let mut b = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(p) = ca {
        let pem = std::fs::read(p)
            .map_err(|e| KmsError::Config(format!("reading the {who} CA {}: {e}", p.display())))?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem)
            .map_err(|e| KmsError::Config(format!("the {who} CA {}: {e}", p.display())))?;
        if certs.is_empty() {
            return Err(KmsError::Config(format!(
                "the {who} CA {} holds no certificate",
                p.display()
            )));
        }
        for c in certs {
            b = b.add_root_certificate(c);
        }
    }
    b.build()
        .map_err(|e| KmsError::Config(format!("{who} HTTP client: {e}")))
}

/// A secret kept in a file (a token a sidecar renews, a mounted Secret), read
/// at every use and trimmed; an empty file is a configuration error.
pub(crate) fn read_secret_file(path: &Path, what: &str) -> Result<Zeroizing<String>, KmsError> {
    let t =
        Zeroizing::new(std::fs::read_to_string(path).map_err(|e| {
            KmsError::Config(format!("reading the {what} {}: {e}", path.display()))
        })?);
    let trimmed = t.trim();
    if trimmed.is_empty() {
        return Err(KmsError::Config(format!(
            "the {what} {} is empty",
            path.display()
        )));
    }
    Ok(Zeroizing::new(trimmed.to_string()))
}

#[cfg(any(feature = "kms-gcp", feature = "kms-azure"))]
pub(crate) use cloud::*;

#[cfg(any(feature = "kms-gcp", feature = "kms-azure"))]
mod cloud {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use reqwest::header::HeaderValue;
    use serde_json::Value;
    use zeroize::Zeroizing;

    use crate::kms::KmsError;

    /// Which plain-HTTP URLs a setting accepts.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Plain {
        /// `https`, or `http` on a loopback host (an emulator, a test).
        LoopbackOnly,
        /// `http` anywhere: a metadata server or IMDS, which only speak HTTP
        /// and answer on a link-local or node-local address.
        Allowed,
    }

    /// `url` parsed and checked: http(s), a host, no credentials, no query or
    /// fragment; plain HTTP only as `plain` allows.
    pub(crate) fn check_url(url: &str, what: &str, plain: Plain) -> Result<reqwest::Url, KmsError> {
        let u = reqwest::Url::parse(url)
            .map_err(|e| KmsError::Config(format!("{what} {url:?}: {e}")))?;
        let host = u.host_str().unwrap_or("");
        let loopback = host == "localhost"
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let scheme_ok = match u.scheme() {
            "https" => true,
            "http" => plain == Plain::Allowed || loopback,
            _ => false,
        };
        if !scheme_ok
            || host.is_empty()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            return Err(KmsError::Config(format!(
                "{what} {url:?} must be https://host[:port][/path] (plain http only {}), with no credentials, query or fragment",
                if plain == Plain::Allowed {
                    "for a metadata endpoint"
                } else {
                    "on loopback"
                }
            )));
        }
        Ok(u)
    }

    /// A bearer `Authorization` header, marked sensitive (never logged).
    pub(crate) fn bearer(token: &str) -> Result<HeaderValue, KmsError> {
        let mut v = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| KmsError::Malformed("the access token is not a valid header".into()))?;
        v.set_sensitive(true);
        Ok(v)
    }

    /// The error message in a JSON error body (Google, Azure, OAuth), on one line.
    pub(crate) fn error_text(v: &Value) -> String {
        let m = v["error"]["message"]
            .as_str()
            .or_else(|| v["error_description"].as_str())
            .or_else(|| v["error"].as_str())
            .or_else(|| v["message"].as_str())
            .unwrap_or("");
        m.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A failed call: the HTTP status (when the server answered) and the error.
    pub(crate) struct CallError {
        pub status: Option<u16>,
        pub err: KmsError,
    }

    impl From<KmsError> for CallError {
        fn from(err: KmsError) -> Self {
            CallError { status: None, err }
        }
    }

    /// Sends `rb` and returns its JSON body; `what` names the call in errors.
    /// No answer, 5xx and 429 are [`KmsError::Unavailable`]; any other failure
    /// is [`KmsError::Refused`].
    pub(crate) async fn send_json(
        rb: reqwest::RequestBuilder,
        what: &str,
    ) -> Result<Value, CallError> {
        let r = rb.send().await.map_err(|e| {
            CallError::from(KmsError::Unavailable(format!("{what}: unreachable: {e}")))
        })?;
        let status = r.status();
        let body = r.bytes().await.unwrap_or_default();
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(v);
        }
        let msg = format!("{what}: {status} {}", error_text(&v));
        let err = if status.is_server_error() || status.as_u16() == 429 {
            KmsError::Unavailable(msg)
        } else {
            KmsError::Refused(msg)
        };
        Err(CallError {
            status: Some(status.as_u16()),
            err,
        })
    }

    /// `expires_in` as a number or (Azure IMDS) a string of digits.
    pub(crate) fn expires_in(v: &Value) -> Option<u64> {
        v["expires_in"]
            .as_u64()
            .or_else(|| v["expires_in"].as_str().and_then(|s| s.parse().ok()))
    }

    /// The `access_token` of a token answer, kept for its lifetime.
    pub(crate) fn access_token(
        v: &Value,
        cache: &TokenCache,
        who: &str,
    ) -> Result<Zeroizing<String>, KmsError> {
        let t = v["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| KmsError::Malformed(format!("{who} returned no access token")))?;
        let t = Zeroizing::new(t.to_string());
        cache.put(&t, expires_in(v));
        Ok(t)
    }

    /// The last access token, until a minute before it expires.
    #[derive(Default)]
    pub(crate) struct TokenCache(Mutex<Option<(Zeroizing<String>, Instant)>>);

    impl TokenCache {
        pub(crate) fn get(&self) -> Option<Zeroizing<String>> {
            let g = self.0.lock().expect("lock");
            g.as_ref()
                .filter(|(_, until)| Instant::now() < *until)
                .map(|(t, _)| t.clone())
        }

        /// Keeps `token` for its lifetime less a minute (not at all if shorter).
        pub(crate) fn put(&self, token: &Zeroizing<String>, lifetime: Option<u64>) {
            let keep = lifetime.unwrap_or(0).saturating_sub(60);
            *self.0.lock().expect("lock") =
                (keep > 0).then(|| (token.clone(), Instant::now() + Duration::from_secs(keep)));
        }

        /// Forgets the token (the server refused it: revoked, or expired early).
        pub(crate) fn clear(&self) {
            *self.0.lock().expect("lock") = None;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        #[test]
        fn errors_and_tokens() {
            assert_eq!(
                error_text(&json!({"error": {"code": 403, "message": "Permission\n denied"}})),
                "Permission denied"
            );
            assert_eq!(
                error_text(
                    &json!({"error": "invalid_client", "error_description": "AADSTS7000215: bad secret"})
                ),
                "AADSTS7000215: bad secret"
            );
            assert_eq!(expires_in(&json!({"expires_in": "3599"})), Some(3599));
            assert_eq!(expires_in(&json!({"expires_in": 3599})), Some(3599));
            let c = TokenCache::default();
            c.put(&Zeroizing::new("a".into()), Some(3600));
            assert_eq!(c.get().as_deref().map(String::as_str), Some("a"));
            c.clear();
            assert!(c.get().is_none());
            c.put(&Zeroizing::new("b".into()), Some(30));
            assert!(c.get().is_none(), "too short to keep");
            assert!(access_token(&json!({}), &c, "x").is_err());
            assert!(access_token(&json!({"access_token": ""}), &c, "x").is_err());
        }

        #[test]
        fn urls() {
            let ok = |u: &str, p| check_url(u, "t", p).is_ok();
            assert!(ok("https://cloudkms.googleapis.com", Plain::LoopbackOnly));
            assert!(ok("https://v.vault.azure.net/keys/k", Plain::LoopbackOnly));
            assert!(ok("http://127.0.0.1:9000", Plain::LoopbackOnly));
            assert!(ok("http://[::1]:9000", Plain::LoopbackOnly));
            assert!(ok("http://localhost:9000", Plain::LoopbackOnly));
            assert!(!ok("http://kms.example.com", Plain::LoopbackOnly));
            assert!(ok("http://169.254.169.254", Plain::Allowed));
            assert!(!ok("ftp://x", Plain::Allowed));
            assert!(!ok("https://u:p@x", Plain::LoopbackOnly));
            assert!(!ok("https://x/?a=1", Plain::LoopbackOnly));
            assert!(!ok("https://x/#f", Plain::LoopbackOnly));
            assert!(!ok("not a url", Plain::Allowed));
            assert!(bearer("ya29.x").unwrap().is_sensitive());
            assert!(bearer("a\nb").is_err());
        }
    }
}
