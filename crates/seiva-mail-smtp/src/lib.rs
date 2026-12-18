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

use std::time::Duration;

use async_trait::async_trait;
use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::message::{Attachment as LettreAttachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::PoolConfig;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use seiva_mail::{Mail, MailError, MailResult, Mailer};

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
}

impl std::fmt::Debug for SmtpMailer {
    /// The relay's name and nothing else: a transport holds the relay password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpMailer")
            .field("relay", &self.relay)
            .finish_non_exhaustive()
    }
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
#[derive(Debug, Clone)]
pub struct SmtpMailerBuilder {
    host: String,
    port: u16,
    handshake: Handshake,
    credentials: Option<(String, String)>,
    roots: Vec<Vec<u8>>,
    pool_size: u32,
    timeout: Duration,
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

    /// Builds the mailer.
    ///
    /// # Errors
    ///
    /// [`ConfigError::EmptyHost`] when the host is blank,
    /// [`ConfigError::Tls`] when a root certificate cannot be read or the TLS
    /// parameters cannot be built.
    pub fn build(self) -> Result<SmtpMailer, ConfigError> {
        if self.host.trim().is_empty() {
            return Err(ConfigError::EmptyHost);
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
        Ok(SmtpMailer {
            transport: builder.build(),
            relay: format!("{}:{}", self.host, self.port),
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
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyHost => f.write_str("the relay host is empty"),
            Self::Tls(why) => write!(f, "the relay's TLS could not be configured: {why}"),
        }
    }
}

impl std::error::Error for ConfigError {}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, message: &Mail) -> MailResult<()> {
        let built = render(message)?;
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
fn render(message: &Mail) -> MailResult<Message> {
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
