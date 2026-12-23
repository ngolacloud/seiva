//! The SMTP [`Mailer`] of `seiva-mail` (ADR 0041).
//!
//! [`SmtpMailer`] puts a validated [`Mail`] on the wire through a pooled
//! `lettre` transport. It is the slice that makes a composed deployment send:
//! before it, the only mailers were the doubles behind `seiva-mail`'s `testing`
//! feature, so a message was validated, enqueued, claimed and handed to
//! something that remembered it.
//!
//! # TLS is not a setting
//!
//! There is no plaintext constructor. [`SmtpMailer::implicit_tls`] wraps the
//! connection in TLS from the first byte (the submission-over-TLS port, usually
//! 465); [`SmtpMailer::starttls`] requires the server to offer `STARTTLS` and
//! fails if it does not (usually 587). Nothing here can be built to send
//! credentials, or a message, in the clear — and nothing here can be built to
//! skip certificate or hostname verification either. An internal relay with a
//! private CA is served by
//! [`root_certificate_pem`](SmtpMailerBuilder::root_certificate_pem), which
//! **adds** a trust anchor rather than removing the check.
//!
//! That distinction is the reason this adapter is not tested against a canned
//! third-party relay: the obvious candidate's bundled certificate carries no
//! `subjectAltName`, so no current verifier can accept it, and pointing at it
//! would have meant building the one switch this adapter must not have. The test
//! relay in `tests/` is a real TLS listener speaking real SMTP, with a
//! certificate minted for the run; `docs/adr/0041-native-mail.md` says what that
//! proves and what it does not.
//!
//! # A failure is transient or it is not
//!
//! [`MailError::Transport`] carries `transient`, and
//! [`MailJobHandler`](seiva_mail::MailJobHandler) spends an attempt on a
//! transient failure and dead-letters everything else. Getting the classification
//! wrong is expensive in both directions: a 5xx treated as transient is a message
//! retried until the cap against a relay that will never take it, and a 4xx
//! treated as permanent is a message dead-lettered because the relay was busy for
//! a second. So a 4xx reply, a timeout, a dropped connection and a refused
//! connection are transient; a 5xx reply and a message `lettre` itself refuses
//! are not.
//!
//! A relay whose certificate cannot be verified lands on the transient side,
//! because that is what it is: a connection that never completed. Measured, and
//! pinned by a test — the message costs the whole retry budget before it is
//! dead-lettered, which is the right answer if an operator is fixing the trust
//! anchor and the wrong one if nobody is.
//!
//! # The message is not rewritten
//!
//! The port says an implementation must not mutate the message, because `Mail`
//! is where header injection is already refused. This one copies the envelope,
//! the subject, the bodies, the attachments and the custom headers across, and
//! adds nothing a caller did not ask for. `Bcc` is the one place where "copy it
//! across" would be a leak: it belongs in the envelope and must never reach the
//! message's headers, where every other recipient would read it.
//!
//! The one header it adds is `DKIM-Signature`, and only when a deployment
//! configured an identity to sign with. That is not a rewrite of the message: it
//! is a statement *about* the message, computed over the bytes as they are, and
//! it is why it is added last.
//!
//! # The envelope sender
//!
//! [`envelope_sender`](SmtpMailerBuilder::envelope_sender) sets the platform's
//! `MAIL FROM` — where bounces come back to — and
//! [`envelope_sender_for`](SmtpMailerBuilder::envelope_sender_for) gives one
//! tenant its own, chosen by the message's scope on the same three-way rule the
//! signing identity follows. With neither configured the envelope is derived from
//! the message's own `From`, which is what this transport did before there was
//! anything to configure.
//!
//! The envelope is **not** a header. A reader never sees it; a receiver
//! authenticates its domain with SPF, and DMARC passes when *either* SPF or DKIM
//! aligns with the `From` domain — so the platform's envelope under a tenant's
//! `From` is an ordinary passing configuration, provided the tenant's mail is
//! signed as the tenant. What a tenant's own envelope buys is their own bounces,
//! and it costs them an SPF record authorising the relay. Without that record it
//! makes delivery *worse*, which is why not calling it is a sensible answer.
//!
//! [`EnvelopeSender::null`] is `MAIL FROM:<>`, the null reverse path of RFC 5321
//! §4.5.5 — "this is itself a notification, do not bounce it", which is how two
//! mail systems are stopped from bouncing at each other forever. Nothing here
//! stops it being used for ordinary mail, and a relay may refuse that.
//!
//! One thing to know about forcing an envelope: it replaces **all** of it, the
//! recipients included, so the forward path is rebuilt from `To`, `Cc` and `Bcc`
//! together. Leave `Bcc` out of that list and a blind recipient silently stops
//! receiving the message while every assertion about the headers still passes,
//! which is why a test sends to all three and counts `RCPT TO`.
//!
//! # Signing (DKIM)
//!
//! [`dkim`](SmtpMailerBuilder::dkim) gives the platform an identity — a selector,
//! a domain and a private key — and [`dkim_for`](SmtpMailerBuilder::dkim_for)
//! gives one tenant its own, used for that tenant's mail in place of the
//! platform's. A tenant without one keeps the platform's identity rather than
//! going out unsigned, and a [`Scope::Global`] message is the platform's by
//! definition. With neither configured nothing is signed, which is the right
//! default for the common deployment whose relay signs on submission and the
//! wrong one for a relay that does not.
//!
//! Why per tenant at all: a receiver's DMARC check aligns the signature's domain
//! with the `From` domain, so a tenant sending as their own domain needs the
//! signature to say that domain. The cost is a private key per tenant and a DNS
//! record per tenant, and the key is config — an environment variable, a mounted
//! file, a secret manager — never a literal in a repository. Nothing here prints
//! a key: not [`SigningIdentity`]'s `Debug`, not the builder's, not the mailer's,
//! and not [`ConfigError::Dkim`], which names the selector and the domain so an
//! operator knows which record to look at.
//!
//! The key is parsed when the mailer is built, so a key that is not a key is a
//! start-up failure rather than a message that dies on its third attempt, and an
//! RSA key shorter than RFC 8301's 1024 bits is refused outright — a receiver
//! that follows the RFC treats such a signature as no signature, which is a
//! DMARC failure at the far end with nothing in the log on this side.
//!
//! What is **not** here: nothing publishes the DNS record, nothing rotates a
//! selector, and nothing verifies a signature. Verification is a receiver's, and
//! `docs/adr/0041-native-mail.md` says what the tests measure and what they
//! cannot.
//!
//! ```no_run
//! # async fn f() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
//! use std::sync::Arc;
//! use seiva_mail::Mailer;
//! use seiva_mail_smtp::SmtpMailer;
//!
//! let mailer: Arc<dyn Mailer> = Arc::new(
//!     SmtpMailer::starttls("smtp.example.test")
//!         .port(587)
//!         .credentials("apikey", std::env::var("SEIVA_SMTP_PASSWORD")?)
//!         .pool_size(4)
//!         .build()?,
//! );
//! # let _ = mailer;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lettre::address::Envelope;
use lettre::message::dkim::{DkimConfig, DkimSigningAlgorithm, DkimSigningKey};
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::message::{Attachment as LettreAttachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::PoolConfig;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use seiva_core::ports::{Scope, TenantId};
use seiva::egress::{EgressError, EgressPolicy};
use seiva_mail::{Address, Mail, MailError, MailResult, Mailer};

/// How many connections a mailer keeps when nothing says otherwise.
pub const DEFAULT_POOL_SIZE: u32 = 4;

/// How long a send waits on the relay when nothing says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// How TLS is established. There is no third variant, and that is the point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handshake {
    /// TLS from the first byte.
    Implicit,
    /// `STARTTLS`, **required**: a server that does not offer it is refused.
    StartTls,
}

/// A pooled SMTP [`Mailer`] with mandatory TLS.
///
/// Cloning shares the pool, so a composition root may hand one out behind an
/// `Arc` and every send amortises the same handshakes.
#[derive(Clone)]
pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    relay: String,
    /// Shared with every clone, because a `DkimConfig` holds a parsed key and
    /// two clones of a mailer sign as the same platform.
    signing: Arc<Signing>,
    /// Shared for the same reason: two clones send bounces to the same place.
    envelopes: Arc<Envelopes>,
}

impl std::fmt::Debug for SmtpMailer {
    /// The relay's name and nothing else: a transport holds the relay password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpMailer")
            .field("relay", &self.relay)
            .finish_non_exhaustive()
    }
}

/// Which DKIM identity signs a message, by scope.
#[derive(Debug, Default)]
struct Signing {
    /// The platform's own identity: every tenant without one of its own, and
    /// every [`Scope::Global`] message.
    default: Option<DkimConfig>,
    /// One identity per tenant, keyed by tenant id.
    per_tenant: BTreeMap<String, DkimConfig>,
}

impl Signing {
    /// The identity that signs a message in `scope`, or `None` when nothing is
    /// configured — in which case the message goes out unsigned, which is what a
    /// deployment whose relay signs on submission wants.
    fn for_scope(&self, scope: &Scope) -> Option<&DkimConfig> {
        if let Some(tenant) = scope.tenant_id() {
            if let Some(config) = self.per_tenant.get(tenant.as_str()) {
                return Some(config);
            }
        }
        self.default.as_ref()
    }
}

/// Which reverse path a message leaves with, by scope.
#[derive(Debug, Default)]
struct Envelopes {
    /// The platform's own, or `None` to let the message's `From` be it.
    default: Option<ReversePath>,
    /// One per tenant, keyed by tenant id.
    per_tenant: BTreeMap<String, ReversePath>,
}

impl Envelopes {
    /// The reverse path for a message in `scope`, or `None` when nothing is
    /// configured — in which case the envelope is derived from the message's own
    /// headers, which is what `lettre` does and what this transport did before
    /// there was anything to configure.
    fn for_scope(&self, scope: &Scope) -> Option<&ReversePath> {
        if let Some(tenant) = scope.tenant_id() {
            if let Some(path) = self.per_tenant.get(tenant.as_str()) {
                return Some(path);
            }
        }
        self.default.as_ref()
    }
}

/// A reverse path, parsed, as the relay will be told it.
#[derive(Debug, Clone)]
enum ReversePath {
    /// `MAIL FROM:<address>`.
    Address(lettre::address::Address),
    /// `MAIL FROM:<>`.
    Null,
}

impl ReversePath {
    /// What `Envelope::new` wants: `None` **is** the null reverse path.
    fn as_option(&self) -> Option<lettre::address::Address> {
        match self {
            Self::Address(address) => Some(address.clone()),
            Self::Null => None,
        }
    }
}

/// Where a bounce goes back to: the `MAIL FROM` of the SMTP conversation.
///
/// This is **not** the `From` header. A receiver's SPF check authenticates the
/// envelope's domain, and DMARC passes when *either* SPF or DKIM aligns with the
/// `From` domain — so an envelope at the platform's domain and a `From` at a
/// tenant's is a perfectly ordinary, passing configuration, as long as the
/// tenant's mail is DKIM-signed as the tenant. What it buys is bounces that come
/// back to an address somebody reads, instead of to whatever `no-reply` the
/// message was composed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeSender(Sender);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sender {
    Address(Address),
    Null,
}

impl EnvelopeSender {
    /// An address bounces come back to.
    ///
    /// Publish SPF for its domain authorising the relay, or this makes delivery
    /// *worse* than leaving it alone: an envelope domain with no SPF record is a
    /// domain the receiver cannot authenticate.
    #[must_use]
    pub fn address(address: Address) -> Self {
        Self(Sender::Address(address))
    }

    /// The null reverse path, `MAIL FROM:<>` (RFC 5321 §4.5.5).
    ///
    /// It says "this message is itself a notification, do not bounce it", and it
    /// is what stops two mail systems bouncing at each other forever. Use it for
    /// automated notifications nobody is meant to answer, and for nothing else: a
    /// relay may refuse ordinary mail sent with an empty reverse path, and
    /// nothing here stops it being used for ordinary mail.
    #[must_use]
    pub fn null() -> Self {
        Self(Sender::Null)
    }

    /// Parses the address into what the envelope is built from.
    fn into_path(self) -> Result<ReversePath, ConfigError> {
        match self.0 {
            Sender::Null => Ok(ReversePath::Null),
            Sender::Address(address) => {
                address.address().parse().map(ReversePath::Address).map_err(
                    |error: lettre::address::AddressError| ConfigError::EnvelopeSender {
                        address: address.address().to_owned(),
                        reason: error.to_string(),
                    },
                )
            }
        }
    }
}

/// The algorithm a DKIM key signs with, and therefore the format the key is read
/// in.
///
/// RSA is what receivers verify: Ed25519 (RFC 8463) is published and ignored by
/// most of them, and a message signed *only* with Ed25519 counts as unsigned
/// wherever it is not understood. Sign with RSA unless a receiver asked for
/// Ed25519.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SigningAlgorithm {
    /// `rsa-sha256`. The key is a **PKCS#1** PEM document
    /// (`-----BEGIN RSA PRIVATE KEY-----`). A PKCS#8 one
    /// (`-----BEGIN PRIVATE KEY-----`), which is what `openssl genrsa` writes
    /// since OpenSSL 3.0, is refused — `openssl pkey -traditional` converts it.
    Rsa,
    /// `ed25519-sha256`. The key is the base64 of the 32 raw private bytes, with
    /// no PEM armour and no trailing newline.
    Ed25519,
}

impl From<SigningAlgorithm> for DkimSigningAlgorithm {
    fn from(value: SigningAlgorithm) -> Self {
        match value {
            SigningAlgorithm::Rsa => Self::Rsa,
            SigningAlgorithm::Ed25519 => Self::Ed25519,
        }
    }
}

/// A DKIM signing identity: the selector published in DNS, the domain it is
/// published under, and the private key.
///
/// The key is a **secret from config** — an environment variable, a mounted file,
/// a secret manager — and never a literal in a repository. Nothing here prints
/// it: this type's `Debug`, the builder's and the built mailer's all leave it
/// out, and so does every error, which is proved by a test.
#[derive(Clone)]
pub struct SigningIdentity {
    selector: String,
    domain: String,
    private_key: String,
    algorithm: SigningAlgorithm,
}

impl SigningIdentity {
    /// The selector, the domain and the key, read from config.
    ///
    /// The key is parsed when the mailer is built, so a malformed one is a
    /// start-up failure rather than a failure on the first send.
    pub fn new(
        selector: impl Into<String>,
        domain: impl Into<String>,
        private_key: impl Into<String>,
        algorithm: SigningAlgorithm,
    ) -> Self {
        Self {
            selector: selector.into(),
            domain: domain.into(),
            private_key: private_key.into(),
            algorithm,
        }
    }

    /// Parses the key and builds what `lettre` signs with.
    fn into_config(self) -> Result<DkimConfig, ConfigError> {
        let refuse = |reason: String| ConfigError::Dkim {
            selector: self.selector.clone(),
            domain: self.domain.clone(),
            reason,
        };
        if self.algorithm == SigningAlgorithm::Rsa {
            let bits = rsa_modulus_bits(&self.private_key).map_err(refuse)?;
            if bits < MINIMUM_RSA_BITS {
                return Err(refuse(format!(
                    "an RSA key of {bits} bits, and a signer uses at least \
                     {MINIMUM_RSA_BITS} (RFC 8301)"
                )));
            }
        }
        let key = DkimSigningKey::new(&self.private_key, self.algorithm.into())
            // The parse error names the format it refused, and never the bytes.
            .map_err(|error| refuse(error.to_string()))?;
        Ok(DkimConfig::default_config(self.selector, self.domain, key))
    }
}

/// The shortest RSA key a DKIM signer may use (RFC 8301 §3.2). A shorter one is
/// not a weaker signature but no signature at all: a receiver that follows the
/// RFC treats it as unsigned, so the mail is sent, accepted here, and fails
/// DMARC at the other end for a reason no log on this side records.
const MINIMUM_RSA_BITS: usize = 1024;

/// How long the RSA key in `pem` is, or why it could not be read.
///
/// `lettre` parses the key and then hides it behind a type with no accessor, so
/// this reads the PEM once, for the length, and throws the key away. The key
/// never leaves this function and is never in the error.
fn rsa_modulus_bits(pem: &str) -> Result<usize, String> {
    use rsa::pkcs1::DecodeRsaPrivateKey as _;
    use rsa::traits::PublicKeyParts as _;

    let key = rsa::RsaPrivateKey::from_pkcs1_pem(pem).map_err(|error| error.to_string())?;
    Ok(key.n().bits())
}

impl std::fmt::Debug for SigningIdentity {
    /// Everything but the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningIdentity")
            .field("selector", &self.selector)
            .field("domain", &self.domain)
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

/// Why the shared egress guard would refuse this relay host, or `None`.
///
/// **This is a warning and never a refusal**, and that is the owner's decision
/// (2026-12-19), not an oversight. An internal relay answering on `10.0.0.25` or
/// `smtp.internal` is a legitimate deployment — it is, in fact, the common one
/// — and a guard that refused to send through it would be breaking the thing it
/// guards. The guard's job on this path is to say what it sees.
///
/// Which is also why the relay is the **one** outbound host in this crate the
/// guard has an opinion about and the recipient's side is not: `SmtpMailer`
/// dials a *configured* relay, never a recipient's MX, so there is no
/// attacker-chosen address anywhere in this transport. The recipient's side is
/// `seiva-mail-dns`'s to check, and there a blocked address **is** a refusal,
/// because there the DNS is the attacker's to write.
///
/// The policy is the shared one with no lists on it, so only two answers are
/// reachable: [`EgressError::Blocked`] for a host in a refused range, and
/// [`EgressError::Unparseable`] for something that is not a host at all — a
/// `host:port` written into the host field, most likely, which `lettre` would
/// then fail to connect to for a reason no log on this side would record. The
/// permitted scheme list plays no part: `check_host` takes a bare host.
///
/// Public so a composition root can ask the same question without building a
/// mailer, and get the same answer — it is one call into `seiva::egress`, not a
/// second copy of the range list.
#[must_use]
pub fn relay_host_warning(host: &str) -> Option<EgressError> {
    EgressPolicy::https_only().check_host(host).err()
}

impl SmtpMailer {
    /// A relay reached over TLS from the first byte (usually port 465).
    #[must_use]
    pub fn implicit_tls(host: impl Into<String>) -> SmtpMailerBuilder {
        SmtpMailerBuilder::new(host.into(), Handshake::Implicit, 465)
    }

    /// A relay reached over `STARTTLS`, which the server **must** offer (usually
    /// port 587). A server that answers an `EHLO` without `STARTTLS` is refused,
    /// rather than quietly continuing in the clear.
    #[must_use]
    pub fn starttls(host: impl Into<String>) -> SmtpMailerBuilder {
        SmtpMailerBuilder::new(host.into(), Handshake::StartTls, 587)
    }

    /// The relay this mailer sends through.
    #[must_use]
    pub fn relay(&self) -> &str {
        &self.relay
    }
}

/// Builds an [`SmtpMailer`]. Every knob is optional; TLS is not a knob.
#[derive(Clone)]
pub struct SmtpMailerBuilder {
    host: String,
    port: u16,
    handshake: Handshake,
    credentials: Option<(String, String)>,
    roots: Vec<Vec<u8>>,
    pool_size: u32,
    timeout: Duration,
    dkim: Option<SigningIdentity>,
    dkim_per_tenant: BTreeMap<String, SigningIdentity>,
    envelope: Option<EnvelopeSender>,
    envelope_per_tenant: BTreeMap<String, EnvelopeSender>,
}

impl std::fmt::Debug for SmtpMailerBuilder {
    /// Hand-written for the reason the built mailer's is: a builder holds the
    /// relay password and the DKIM private key, and a derived `Debug` prints
    /// both. The built mailer hid them from the day it existed; the builder did
    /// not, which is the sort of thing that reaches a log through a
    /// `tracing::debug!` on a configuration struct.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpMailerBuilder")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("handshake", &self.handshake)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|(user, _)| user),
            )
            .field("root_certificates", &self.roots.len())
            .field("pool_size", &self.pool_size)
            .field("timeout", &self.timeout)
            .field("dkim", &self.dkim)
            .field("dkim_per_tenant", &self.dkim_per_tenant)
            .field("envelope", &self.envelope)
            .field("envelope_per_tenant", &self.envelope_per_tenant)
            .finish()
    }
}

impl SmtpMailerBuilder {
    fn new(host: String, handshake: Handshake, port: u16) -> Self {
        Self {
            host,
            port,
            handshake,
            credentials: None,
            roots: Vec::new(),
            pool_size: DEFAULT_POOL_SIZE,
            timeout: DEFAULT_TIMEOUT,
            dkim: None,
            dkim_per_tenant: BTreeMap::new(),
            envelope: None,
            envelope_per_tenant: BTreeMap::new(),
        }
    }

    /// The port, when it is not the usual one for this handshake.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// The relay credentials, from 12-factor config.
    ///
    /// They are only ever offered over TLS, because there is no connection here
    /// that is not. They never reach [`Debug`] on the built mailer.
    #[must_use]
    pub fn credentials(mut self, user: impl Into<String>, password: impl Into<String>) -> Self {
        self.credentials = Some((user.into(), password.into()));
        self
    }

    /// Trust one more certificate authority, as PEM: the internal relay with a
    /// private CA.
    ///
    /// This **adds** a trust anchor. It does not disable verification, and there
    /// is deliberately no method here that does: a relay whose certificate
    /// cannot be verified is a relay that cannot be told apart from somebody
    /// standing in front of it.
    #[must_use]
    pub fn root_certificate_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.roots.push(pem.into());
        self
    }

    /// How many connections the pool keeps (default [`DEFAULT_POOL_SIZE`]).
    ///
    /// The pool is what amortises the TLS handshake: a worker draining a queue of
    /// mail jobs makes one handshake and sends many messages through it.
    #[must_use]
    pub fn pool_size(mut self, connections: u32) -> Self {
        self.pool_size = connections;
        self
    }

    /// How long one send waits on the relay (default [`DEFAULT_TIMEOUT`]).
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The platform's own DKIM identity: it signs every message whose tenant has
    /// no identity of its own, and every [`Scope::Global`] one.
    ///
    /// Without this and without [`dkim_for`](SmtpMailerBuilder::dkim_for),
    /// nothing is signed here — which is right for a deployment whose relay signs
    /// on submission, and wrong for one that sends through a relay that does not.
    #[must_use]
    pub fn dkim(mut self, identity: SigningIdentity) -> Self {
        self.dkim = Some(identity);
        self
    }

    /// One tenant's own DKIM identity, used in place of the platform's for every
    /// message scoped to it.
    ///
    /// This is what lets a tenant's mail be signed as *their* domain, which is
    /// what a receiver's DMARC check aligns against when the `From` is theirs
    /// too. It costs them a key and a DNS record; a tenant without one keeps the
    /// platform's identity and nothing breaks.
    #[must_use]
    pub fn dkim_for(mut self, tenant: &TenantId, identity: SigningIdentity) -> Self {
        self.dkim_per_tenant
            .insert(tenant.as_str().to_owned(), identity);
        self
    }

    /// Where the platform's bounces come back to, for every message whose tenant
    /// has none of its own and for every [`Scope::Global`] one.
    ///
    /// Without this and without
    /// [`envelope_sender_for`](SmtpMailerBuilder::envelope_sender_for), the
    /// envelope is derived from the message's own `From`, which is right for a
    /// platform sending as itself and wrong for one that wants the bounces
    /// somewhere a human reads.
    #[must_use]
    pub fn envelope_sender(mut self, sender: EnvelopeSender) -> Self {
        self.envelope = Some(sender);
        self
    }

    /// One tenant's own reverse path, used in place of the platform's for every
    /// message scoped to it.
    ///
    /// This is what gives a tenant their own bounces. It needs an SPF record for
    /// that domain authorising the relay, which is the tenant's to publish; a
    /// tenant without one is better off on the platform's envelope, which is
    /// exactly what they get by not calling this.
    #[must_use]
    pub fn envelope_sender_for(mut self, tenant: &TenantId, sender: EnvelopeSender) -> Self {
        self.envelope_per_tenant
            .insert(tenant.as_str().to_owned(), sender);
        self
    }

    /// Builds the mailer.
    ///
    /// # Errors
    ///
    /// [`ConfigError::EmptyHost`] when the host is blank,
    /// [`ConfigError::Tls`] when a root certificate cannot be read or the TLS
    /// parameters cannot be built, [`ConfigError::Dkim`] when a signing key
    /// cannot be parsed, and [`ConfigError::EnvelopeSender`] when a reverse path
    /// is not an address a relay would accept.
    pub fn build(self) -> Result<SmtpMailer, ConfigError> {
        if self.host.trim().is_empty() {
            return Err(ConfigError::EmptyHost);
        }
        // A warning and not an error: see `relay_host_warning`. It belongs here
        // for the reason the DKIM key and the envelope sender are parsed here —
        // start-up is where a configuration problem is cheap to notice, and the
        // alternative is finding out per attempt, per message, forever.
        if let Some(reason) = relay_host_warning(&self.host) {
            tracing::warn!(
                relay = %self.host,
                reason = %reason,
                "the configured SMTP relay host is one the shared egress guard would refuse; \
                 sending through it anyway, because a relay this deployment chose is not an \
                 attacker-chosen destination (ADR 0041, ADR 0045)"
            );
        }

        let mut tls = TlsParameters::builder(self.host.clone());
        for pem in &self.roots {
            tls = tls.add_root_certificate(
                Certificate::from_pem(pem).map_err(|e| ConfigError::Tls(e.to_string()))?,
            );
        }
        let tls = tls.build().map_err(|e| ConfigError::Tls(e.to_string()))?;

        let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&self.host)
            .port(self.port)
            .timeout(Some(self.timeout))
            .pool_config(PoolConfig::new().max_size(self.pool_size))
            // `builder_dangerous` is lettre's name for "no TLS decided yet"; the
            // very next call decides it, and neither arm is plaintext. Going
            // through it rather than `relay`/`starttls_relay` is what lets one
            // code path carry the extra trust anchors into both handshakes.
            .tls(match self.handshake {
                Handshake::Implicit => Tls::Wrapper(tls),
                Handshake::StartTls => Tls::Required(tls),
            });
        if let Some((user, password)) = self.credentials {
            builder = builder.credentials(Credentials::new(user, password));
        }

        // Parsed here, so a key that is not a key fails at start-up rather than
        // on the first send — where it would be a dead-lettered message per
        // attempt and a product wondering why.
        let mut signing = Signing {
            default: self.dkim.map(SigningIdentity::into_config).transpose()?,
            per_tenant: BTreeMap::new(),
        };
        for (tenant, identity) in self.dkim_per_tenant {
            signing.per_tenant.insert(tenant, identity.into_config()?);
        }

        // Parsed here for the same reason the keys are: `Address` has already
        // refused a control character, but `lettre` is stricter about a domain
        // than `seiva-mail` needs to be, and the place to find out is start-up.
        let mut envelopes = Envelopes {
            default: self.envelope.map(EnvelopeSender::into_path).transpose()?,
            per_tenant: BTreeMap::new(),
        };
        for (tenant, sender) in self.envelope_per_tenant {
            envelopes.per_tenant.insert(tenant, sender.into_path()?);
        }

        Ok(SmtpMailer {
            transport: builder.build(),
            relay: format!("{}:{}", self.host, self.port),
            signing: Arc::new(signing),
            envelopes: Arc::new(envelopes),
        })
    }
}

/// What a relay configuration can get wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    /// The relay host was empty or blank.
    EmptyHost,
    /// A root certificate could not be read, or the TLS parameters could not be
    /// built.
    Tls(String),
    /// A DKIM signing key could not be parsed. Names the selector and the
    /// domain, so a deployment knows **which** identity is wrong, and the format
    /// the parser refused — never the key.
    Dkim {
        /// The selector of the identity whose key was refused.
        selector: String,
        /// The domain of that identity.
        domain: String,
        /// Why the parser refused it.
        reason: String,
    },
    /// A reverse path is not an address a relay would accept. `seiva-mail`'s
    /// `Address` refuses a control character and demands `local@domain`;
    /// `lettre` goes further on the domain, and this is where that shows.
    EnvelopeSender {
        /// The address that was refused. An envelope sender is not a secret —
        /// every relay in the path logs it — so naming it is how an operator
        /// finds the typo.
        address: String,
        /// Why it was refused.
        reason: String,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyHost => f.write_str("the relay host is empty"),
            Self::Tls(why) => write!(f, "the relay's TLS could not be configured: {why}"),
            Self::Dkim {
                selector,
                domain,
                reason,
            } => write!(
                f,
                "the DKIM key for {selector}._domainkey.{domain} could not be read: {reason}"
            ),
            Self::EnvelopeSender { address, reason } => write!(
                f,
                "the envelope sender {address} is not an address a relay accepts: {reason}"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, message: &Mail) -> MailResult<()> {
        let mut built = render(message, self.envelopes.for_scope(message.scope()))?;
        // Signed after the message is built and before it is handed over, because
        // a DKIM signature covers the bytes that cross the wire. The tenant comes
        // off the message, so no argument lets a caller sign as somebody else.
        if let Some(config) = self.signing.for_scope(message.scope()) {
            lettre::message::dkim::dkim_sign(&mut built, config);
        }
        match self.transport.send(built).await {
            Ok(_) => Ok(()),
            Err(error) => Err(MailError::Transport {
                transient: is_transient(&error),
                source: Box::new(error),
            }),
        }
    }
}

/// Whether another attempt could succeed.
///
/// A 4xx reply, a timeout, and anything that is not a reply at all — a refused
/// connection, a dropped one, a TLS handshake that failed on the wire — are
/// worth retrying. A 5xx reply is not, and neither is a message `lettre` refuses
/// before it opens a connection.
fn is_transient(error: &lettre::transport::smtp::Error) -> bool {
    // Two refusals are final and everything else is worth another attempt. A
    // permanent error is a 5xx: the relay read the envelope and said no. A
    // client error is `lettre` saying no on its own behalf — a required
    // extension the relay does not offer, credentials an `AUTH` needs and
    // nothing configured — and another attempt repeats the same configuration.
    //
    // What is left never produced a reply the relay chose: a refused
    // connection, a dropped one, a timeout, a TLS handshake that failed, a
    // shut-down pool. The relay never said no, so nothing here says never.
    //
    // Written as one negation rather than as a chain of positives because the
    // chain had a disjunct no test could reach: with 4xx, 5xx and the
    // no-reply cases all decided above, `is_transient() || is_timeout()` only
    // ever restated them, and a probe that replaced the whole chain with
    // `true` therefore survived.
    !(error.is_permanent() || error.is_client())
}

/// The validated message as a `lettre` one: the same envelope, the same
/// subject, the same bodies, the same headers, and nothing added.
fn render(message: &Mail, reverse: Option<&ReversePath>) -> MailResult<Message> {
    let mut builder = Message::builder()
        .from(mailbox(message.from())?)
        .subject(message.subject());
    for address in message.to() {
        builder = builder.to(mailbox(address)?);
    }
    for address in message.cc() {
        builder = builder.cc(mailbox(address)?);
    }
    for address in message.bcc() {
        // `lettre` drops the `Bcc` header once it has built the envelope from
        // it, so the recipient is in `RCPT TO` and not in the message. Nothing
        // here calls `keep_bcc`, and a test reads the bytes to prove it.
        builder = builder.bcc(mailbox(address)?);
    }
    for (name, value) in message.headers() {
        let name = HeaderName::new_from_ascii(name.clone()).map_err(unsendable)?;
        builder = builder.raw_header(HeaderValue::new(name, value.clone()));
    }

    // Forcing the envelope replaces the WHOLE of it, the recipients included, so
    // the forward path is rebuilt here from the same three lists `lettre` would
    // have read — `Bcc` among them. Leave `Bcc` out and a blind recipient
    // silently stops receiving the message while every test about the headers
    // still passes, which is why one test sends to all three and counts
    // `RCPT TO`. The `Bcc` *header* is still dropped: `lettre` removes it
    // whether the envelope was derived or given.
    if let Some(reverse) = reverse {
        let mut forward = Vec::new();
        for address in message.to().iter().chain(message.cc()).chain(message.bcc()) {
            forward.push(mailbox(address)?.email);
        }
        let envelope = Envelope::new(reverse.as_option(), forward).map_err(unsendable)?;
        builder = builder.envelope(envelope);
    }

    let body = body(message)?;
    builder.multipart(body).map_err(unsendable)
}

/// The bodies and the attachments, as one MIME tree.
fn body(message: &Mail) -> MailResult<MultiPart> {
    let text = message.text().to_owned();
    let readable = match message.html() {
        Some(html) => MultiPart::alternative_plain_html(text, html.to_owned()),
        // Still a multipart with one part: a message is a tree either way, so
        // there is one code path and no "simple message" branch to get wrong.
        None => MultiPart::alternative().singlepart(SinglePart::plain(text)),
    };
    if message.attachments().is_empty() {
        return Ok(readable);
    }
    let mut mixed = MultiPart::mixed().multipart(readable);
    for attachment in message.attachments() {
        let kind = ContentType::parse(attachment.content_type()).map_err(unsendable)?;
        mixed = mixed.singlepart(
            LettreAttachment::new(attachment.filename().to_owned())
                .body(attachment.bytes().to_vec(), kind),
        );
    }
    Ok(mixed)
}

fn mailbox(address: &seiva_mail::Address) -> MailResult<Mailbox> {
    let parsed = address.address().parse().map_err(unsendable)?;
    Ok(Mailbox::new(address.name().map(ToOwned::to_owned), parsed))
}

/// A message `lettre` refuses before a connection is opened.
///
/// Reported as a transport failure that is **not** transient, which is what the
/// variant means — "another attempt could not succeed" — and what the handler
/// needs in order to dead-letter it instead of spending four more attempts on a
/// message that will be refused identically every time. Not
/// [`MailError::Payload`], which is the job payload failing to deserialise: here
/// the payload arrived intact and is simply not a message this transport can
/// build.
fn unsendable(error: impl std::error::Error + Send + Sync + 'static) -> MailError {
    MailError::Transport {
        transient: false,
        source: Box::new(error),
    }
}
