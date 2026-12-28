//! `seiva token`: a caller for the routes of a project that has no identity provider yet
//! (ADR 0059).
//!
//! The server has no development mode for authentication. `seiva start` points it, with
//! the `SEIVA_OIDC_*` variables any deployment uses, at a key that only this checkout
//! holds, and `seiva token` signs with that key. A service that `seiva start` did not
//! launch never trusts it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::Engine;
use seiva::identity::{AccessTokenIssuer, IssuedPair};

/// Under `target/`, which every project already keeps out of git and out of its image.
const DIR: &str = "target/seiva";
const ISSUER: &str = "seiva-start";
const AUDIENCE: &str = "seiva-dev";
/// A working day. The key outlives it, so a new token needs no restart.
pub const LIFETIME: Duration = Duration::from_secs(8 * 60 * 60);

/// Whether the developer configured an identity provider: any variable of the group
/// counts, because the server refuses to boot on half of them and must keep doing so.
pub fn provider_is_configured(names: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    names
        .into_iter()
        .any(|name| name.to_string_lossy().starts_with("SEIVA_OIDC_"))
}

/// What makes the server of the project at `root` accept [`mint`]'s tokens.
pub fn server_env(root: &Path) -> Result<[(&'static str, String); 3], String> {
    let jwks = serde_json::to_string(&issuer(root)?.jwks()).map_err(|e| e.to_string())?;
    let path = root.join(DIR).join("dev-jwks.json");
    std::fs::write(&path, jwks).map_err(|e| format!("writing {}: {e}", path.display()))?;
    Ok([
        ("SEIVA_OIDC_JWKS_FILE", path.display().to_string()),
        ("SEIVA_OIDC_ISSUER", ISSUER.to_owned()),
        ("SEIVA_OIDC_AUDIENCE", AUDIENCE.to_owned()),
    ])
}

/// A token for `subject` that holds `permissions`, for [`LIFETIME`].
pub fn mint(
    root: &Path,
    subject: &str,
    tenant: Option<&str>,
    permissions: &[String],
) -> Result<String, String> {
    let expires = SystemTime::now() + LIFETIME;
    let none = seiva_core::ports::Id([0; 16]);
    issuer(root)?
        .mint(
            &IssuedPair {
                refresh_token: String::new(),
                refresh_id: none,
                family_id: none,
                refresh_expires_at: expires,
                access_expires_at: expires,
                subject: subject.to_owned(),
                tenant: tenant.map(ToOwned::to_owned),
                retried: false,
            },
            permissions,
        )
        .map_err(|e| e.to_string())
}

fn issuer(root: &Path) -> Result<AccessTokenIssuer, String> {
    let path = root.join(DIR).join("dev-key.pem");
    let pem = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_key(&path)
            .and_then(|()| std::fs::read(&path))
            .map_err(|e| format!("creating {}: {e}", path.display()))?,
        read => read.map_err(|e| format!("reading {}: {e}", path.display()))?,
    };
    AccessTokenIssuer::from_ec_pem(&pem, ISSUER, AUDIENCE)
        .map_err(|e| format!("{}: {e}; delete the file to get a new key", path.display()))
}

/// Writes a new private key at `path`, readable by its owner only. When another `seiva`
/// got there first its key stands, so that both use the same one.
fn create_key(path: &Path) -> std::io::Result<()> {
    let document =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
            .map_err(|_| std::io::Error::other("the system gave no random key"))?;
    let body = base64::engine::general_purpose::STANDARD.encode(document.as_ref());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let draft: PathBuf = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&draft).and_then(|mut file| {
        writeln!(
            file,
            "-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----"
        )
    });
    let linked = written.and_then(|()| std::fs::hard_link(&draft, path));
    let _ = std::fs::remove_file(&draft);
    match linked {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva::identity::{Authenticator, JwtAuthenticator};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("seiva-token-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The server's own verifier, built from what `seiva start` hands over.
    fn server(root: &Path) -> JwtAuthenticator {
        let [(_, jwks), (_, issuer), (_, audience)] = server_env(root).unwrap();
        let jwks = std::fs::read_to_string(jwks).unwrap();
        assert!(!jwks.contains("\"d\""), "the private key stays private");
        JwtAuthenticator::from_jwks_json(&jwks, issuer, audience).unwrap()
    }

    #[test]
    fn only_the_project_that_signed_a_token_accepts_it() {
        let (ours, theirs) = (scratch("ours"), scratch("theirs"));
        let granted = ["orders.create".to_owned()];
        let token = mint(&ours, "ana", Some("acme"), &granted).unwrap();
        let caller = server(&ours).authenticate(&token).unwrap();
        assert_eq!(caller.subject, "ana");
        assert_eq!(caller.tenant.as_deref(), Some("acme"));
        assert!(caller.permissions.contains("orders.create"));
        assert!(!caller.permissions.contains("orders.delete"));
        assert!(server(&theirs).authenticate(&token).is_err());
        // The key is kept: a server already running accepts the next token too.
        let running = server(&ours);
        let next = mint(&ours, "ana", None, &[]).unwrap();
        assert!(running.authenticate(&next).is_ok());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key = std::fs::metadata(ours.join(DIR).join("dev-key.pem")).unwrap();
            assert_eq!(key.permissions().mode() & 0o777, 0o600);
        }
        for dir in [ours, theirs] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn half_a_provider_is_still_the_developers_provider() {
        let set = |names: &[&str]| provider_is_configured(names.iter().map(Into::into));
        assert!(set(&["PATH", "SEIVA_OIDC_ISSUER"]));
        assert!(!set(&["PATH", "SEIVA_HTTP_ADDR"]));
    }
}
