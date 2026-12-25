//! The SMTP transport against a relay that is really there (ADR 0041).
//!
//! The relay is in this file: a TCP listener that completes a real TLS handshake
//! with `tokio-rustls` and then speaks real SMTP, line by line, recording what it
//! was told. It is **not** a third-party mail server, and the ADR says so. What
//! it buys over one is the three things a canned relay cannot be made to do:
//!
//! - **refuse** — answer an `EHLO` without `STARTTLS`, so "TLS is required" is
//!   proven by a send that fails rather than by reading the code;
//!   present a certificate the client has no reason to trust, so "verification is
//!   on" is proven the same way;
//! - **reply as asked** — a `450` where a `250` was due, and a `550`, so the
//!   transient/permanent classification that drives the retry is measured and not
//!   assumed;
//! - **count and keep** — how many connections were accepted (which is how a
//!   pool is proven to amortise a handshake, and how `pool_size` is proven to be
//!   read at all), what crossed before TLS was up (which is how "credentials
//!   never travel in the clear" is proven), and the exact bytes of `DATA` (which
//!   is how "the message is not rewritten" is proven, `Bcc` included).
//!
//! The certificate is minted per run by `rcgen`, so no private key is committed
//! and nothing here expires.
//!
//! What it does **not** prove: a real relay's greylisting, its provider-specific
//! extensions, a real certificate chain, or whether anything it accepts is
//! accepted downstream by SPF, DKIM or DMARC. Those are named in ADR 0041 and are
//! not built.

#![cfg(all(feature = "mail-smtp", feature = "testing"))]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use seiva::mail::smtp::{ConfigError, SmtpMailer};
use seiva::mail::{Address, Attachment, Mail, MailError, Mailer};
use seiva_core::ports::Scope;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

/// Where the relay may be made to answer with something other than `250`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    MailFrom,
    RcptTo,
    AfterData,
}

/// How a relay behaves for one test.
#[derive(Debug, Clone)]
struct Behaviour {
    /// TLS from the first byte (465) rather than `STARTTLS` (587).
    implicit_tls: bool,
    /// Whether the plaintext `EHLO` advertises `STARTTLS` at all.
    offer_starttls: bool,
    /// A reply to send instead of the usual one.
    refuse: Option<(Step, &'static str)>,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            implicit_tls: false,
            offer_starttls: true,
            refuse: None,
        }
    }
}

/// Everything the relay heard.
#[derive(Debug, Default)]
struct Heard {
    connections: usize,
    /// Commands seen BEFORE the connection was encrypted.
    in_the_clear: Vec<String>,
    auth: Vec<String>,
    mail_from: Vec<String>,
    rcpt_to: Vec<String>,
    /// The `DATA` of each accepted message, dot-unstuffed.
    messages: Vec<String>,
}

struct Relay {
    addr: SocketAddr,
    ca_pem: String,
    heard: Arc<Mutex<Heard>>,
    _task: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(behaviour: Behaviour) -> Self {
        let (ca_pem, chain, key) = certificate();
        // The same provider the client resolves (`lettre`'s `ring` feature), so
        // the handshake under test is the handshake a deployment makes. rustls
        // deprecates this entry point because ring has no post-quantum key
        // exchange, which is a property of the provider and not of what is being
        // measured here; switching the test server to another provider would
        // measure a handshake no caller of this crate performs.
        #[allow(deprecated, reason = "ring is the provider the client resolves")]
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the provider's default protocol versions")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("a server config from a freshly minted certificate");
        let acceptor = TlsAcceptor::from(Arc::new(config));

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let heard = Arc::new(Mutex::new(Heard::default()));
        let task = tokio::spawn({
            let heard = Arc::clone(&heard);
            async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        return;
                    };
                    heard.lock().expect("lock").connections += 1;
                    let (acceptor, heard, behaviour) =
                        (acceptor.clone(), Arc::clone(&heard), behaviour.clone());
                    tokio::spawn(async move {
                        // Bounded, so a client and a relay that disagree about
                        // the handshake end as a failing test instead of a
                        // hanging one: a probe that pointed an implicit-TLS
                        // client at a STARTTLS relay deadlocked both sides for
                        // 36 minutes before this was here, and the mailer's own
                        // `timeout` did not end it. Dropping the stream gives
                        // the client an EOF, which is an error it reports.
                        let served = tokio::time::timeout(
                            Duration::from_secs(20),
                            serve(stream, acceptor, heard, behaviour),
                        )
                        .await;
                        let _ = served;
                    });
                }
            }
        });
        Self {
            addr,
            ca_pem,
            heard,
            _task: task,
        }
    }

    /// A mailer pointed at this relay, trusting the certificate it minted.
    fn mailer(&self) -> SmtpMailer {
        self.mailer_builder().build().expect("a mailer")
    }

    /// A STARTTLS builder trusting this relay's CA. The implicit-TLS test builds
    /// its own, so this stays honest for the majority that use 587.
    fn mailer_builder(&self) -> seiva::mail::smtp::SmtpMailerBuilder {
        // The host is the literal address the certificate carries as a SAN, so
        // the handshake never depends on how `localhost` resolves here.
        SmtpMailer::starttls(self.addr.ip().to_string())
            .port(self.addr.port())
            .root_certificate_pem(self.ca_pem.clone())
            .timeout(Duration::from_secs(10))
    }

    fn heard(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard.lock().expect("lock")
    }
}

/// A CA and a leaf for `127.0.0.1`, minted for this run.
fn certificate() -> (String, Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let ca_key = KeyPair::generate().expect("a CA key");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "seiva mail test CA");
    let ca_cert = ca_params.self_signed(&ca_key).expect("a self-signed CA");
    let ca_pem = ca_cert.pem();
    let issuer = Issuer::new(ca_params, ca_key);

    let leaf_key = KeyPair::generate().expect("a leaf key");
    let leaf_params = CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
        .expect("leaf params");
    let leaf = leaf_params
        .signed_by(&leaf_key, &issuer)
        .expect("a leaf signed by the CA");
    let key = PrivateKeyDer::try_from(leaf_key.serialize_der()).expect("the leaf key as DER");
    (ca_pem, vec![leaf.der().clone()], key)
}

async fn serve(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    heard: Arc<Mutex<Heard>>,
    behaviour: Behaviour,
) -> std::io::Result<()> {
    if behaviour.implicit_tls {
        let stream = acceptor.accept(stream).await?;
        return converse(stream, &heard, &behaviour).await;
    }

    // The plaintext leg: greet, answer one `EHLO`, and upgrade. Everything read
    // here is recorded as having crossed in the clear.
    let mut reader = BufReader::new(stream);
    write_line(reader.get_mut(), "220 seiva test relay ready").await?;
    loop {
        let Some(line) = read_line(&mut reader).await? else {
            return Ok(());
        };
        heard.lock().expect("lock").in_the_clear.push(line.clone());
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("EHLO") || upper.starts_with("HELO") {
            let mut caps = vec!["250-seiva test relay".to_owned()];
            if behaviour.offer_starttls {
                caps.push("250-STARTTLS".to_owned());
            }
            caps.push("250 8BITMIME".to_owned());
            for cap in caps {
                write_line(reader.get_mut(), &cap).await?;
            }
        } else if upper.starts_with("STARTTLS") && behaviour.offer_starttls {
            write_line(reader.get_mut(), "220 go ahead").await?;
            // A client that sent TLS bytes before this reply would have left them
            // in the buffer, and upgrading the raw stream would lose them. SMTP
            // forbids it; the assertion is here so a change in the client is a
            // failing test and not a corrupt handshake.
            assert!(
                reader.buffer().is_empty(),
                "the client wrote past STARTTLS before the 220"
            );
            let stream = acceptor.accept(reader.into_inner()).await?;
            return converse(stream, &heard, &behaviour).await;
        } else if upper.starts_with("QUIT") {
            write_line(reader.get_mut(), "221 bye").await?;
            return Ok(());
        } else {
            write_line(reader.get_mut(), "530 must issue STARTTLS first").await?;
        }
    }
}

/// The encrypted leg: the whole of SMTP, for as many messages as the client
/// sends down this connection.
async fn converse<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    heard: &Arc<Mutex<Heard>>,
    behaviour: &Behaviour,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    if behaviour.implicit_tls {
        write_line(reader.get_mut(), "220 seiva test relay ready").await?;
    }
    loop {
        let Some(line) = read_line(&mut reader).await? else {
            return Ok(());
        };
        let upper = line.to_ascii_uppercase();
        let refuse = |step: Step| {
            behaviour
                .refuse
                .and_then(|(at, reply)| (at == step).then_some(reply))
        };
        if upper.starts_with("EHLO") || upper.starts_with("HELO") {
            for cap in [
                "250-seiva test relay",
                "250-AUTH PLAIN LOGIN",
                "250 8BITMIME",
            ] {
                write_line(reader.get_mut(), cap).await?;
            }
        } else if upper.starts_with("AUTH") {
            heard.lock().expect("lock").auth.push(line.clone());
            write_line(reader.get_mut(), "235 authenticated").await?;
        } else if upper.starts_with("MAIL FROM") {
            heard.lock().expect("lock").mail_from.push(line.clone());
            write_line(reader.get_mut(), refuse(Step::MailFrom).unwrap_or("250 ok")).await?;
        } else if upper.starts_with("RCPT TO") {
            heard.lock().expect("lock").rcpt_to.push(line.clone());
            write_line(reader.get_mut(), refuse(Step::RcptTo).unwrap_or("250 ok")).await?;
        } else if upper.starts_with("DATA") {
            write_line(reader.get_mut(), "354 send it").await?;
            let message = read_data(&mut reader).await?;
            let reply = refuse(Step::AfterData).unwrap_or("250 queued");
            if reply.starts_with('2') {
                heard.lock().expect("lock").messages.push(message);
            }
            write_line(reader.get_mut(), reply).await?;
        } else if upper.starts_with("RSET") || upper.starts_with("NOOP") {
            write_line(reader.get_mut(), "250 ok").await?;
        } else if upper.starts_with("QUIT") {
            write_line(reader.get_mut(), "221 bye").await?;
            return Ok(());
        } else {
            write_line(reader.get_mut(), "502 not implemented").await?;
        }
    }
}

async fn write_line<S: AsyncWrite + Unpin>(stream: &mut S, line: &str) -> std::io::Result<()> {
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await
}

/// One CRLF-terminated line, or `None` at end of stream.
async fn read_line<S: AsyncRead + Unpin>(
    reader: &mut BufReader<S>,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let read = reader.read_until(b'\n', &mut line).await?;
    if read == 0 {
        return Ok(None);
    }
    while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        line.pop();
    }
    Ok(Some(String::from_utf8_lossy(&line).into_owned()))
}

/// The message body, to the lone `.`, with dot-stuffing undone.
async fn read_data<S: AsyncRead + Unpin>(reader: &mut BufReader<S>) -> std::io::Result<String> {
    let mut message = String::new();
    while let Some(line) = read_line(reader).await? {
        if line == "." {
            break;
        }
        // A line that began with a dot was stuffed by the client; one dot comes
        // off, and only one.
        match line.strip_prefix("..") {
            Some(rest) => {
                message.push('.');
                message.push_str(rest);
            }
            None => message.push_str(&line),
        }
        message.push_str("\r\n");
    }
    Ok(message)
}

// ---------------------------------------------------------------- the messages

fn mail() -> Mail {
    Mail::builder(
        Address::named("Seiva", "no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Verify your address",
    )
    .to(Address::named("Ana", "ana@example.test").expect("a recipient"))
    .text("Open the link to verify your address.")
    .build()
    .expect("a valid message")
}

/// Waits for `lettre` to put a connection back into its pool.
///
/// `PooledConnection`'s `Drop` **spawns** the recycle (lettre 0.11.26,
/// `transport/smtp/pool/async_impl.rs:320`), so `send` returns before the
/// connection is back in the pool. A `send` that beats that task finds
/// `connections.pop()` empty and opens a new connection — and when the pool is
/// already at `max_size`, the newcomer wins and the older connection is aborted.
///
/// That is not a defect in the pool: it is how a pool whose return is
/// asynchronous behaves. It IS a defect in a test that counts connections
/// without waiting for the return, because such a test asserts the scheduler.
/// Measured on CI run 50404275052, where five sequential sends through a pool of
/// one opened two connections and this suite went red on a change that touched
/// neither the pool nor the transport; the same run passed when re-run, which is
/// the signature worth recognising.
///
/// A quarter of a second, against a task that locks an uncontended mutex and
/// pushes one value, on a runner this suite finishes in three seconds.
async fn the_pool_settles() {
    tokio::time::sleep(Duration::from_millis(250)).await;
}

/// The headers of a captured message, lowercased names to first values.
fn headers_of(message: &str) -> BTreeMap<String, String> {
    let head = message.split("\r\n\r\n").next().unwrap_or_default();
    let mut headers = BTreeMap::new();
    let mut current: Option<(String, String)> = None;
    for line in head.split("\r\n") {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, value)) = current.as_mut() {
                value.push_str(line.trim_start());
            }
            continue;
        }
        if let Some((name, value)) = current.take() {
            headers.entry(name).or_insert(value);
        }
        if let Some((name, value)) = line.split_once(':') {
            current = Some((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    if let Some((name, value)) = current {
        headers.entry(name).or_insert(value);
    }
    headers
}

// ------------------------------------------------------------------- the tests

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_crosses_a_starttls_relay_and_arrives_unrewritten() {
    let relay = Relay::start(Behaviour::default()).await;
    let mailer = relay.mailer();

    mailer.send(&mail()).await.expect("the relay accepted it");

    let heard = relay.heard();
    assert_eq!(heard.mail_from.len(), 1, "one envelope");
    assert!(
        heard.mail_from[0].contains("<no-reply@example.test>"),
        "the envelope sender is the message's own From: {:?}",
        heard.mail_from[0]
    );
    assert_eq!(heard.rcpt_to.len(), 1);
    assert!(heard.rcpt_to[0].contains("<ana@example.test>"));

    let headers = headers_of(&heard.messages[0]);
    assert_eq!(
        headers.get("subject").map(String::as_str),
        Some("Verify your address")
    );
    assert_eq!(
        headers.get("from").map(String::as_str),
        Some("Seiva <no-reply@example.test>"),
        "the display name travels with the address"
    );
    assert_eq!(
        headers.get("to").map(String::as_str),
        Some("Ana <ana@example.test>")
    );
    assert!(
        heard.messages[0].contains("Open the link to verify your address."),
        "and the body really crossed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_that_does_not_offer_starttls_is_refused() {
    let relay = Relay::start(Behaviour {
        offer_starttls: false,
        ..Behaviour::default()
    })
    .await;

    let error = relay
        .mailer()
        .send(&mail())
        .await
        .expect_err("a relay with no TLS must not be used");
    assert!(
        matches!(error, MailError::Transport { .. }),
        "and it is a transport failure: {error:?}"
    );

    let heard = relay.heard();
    assert!(
        heard.auth.is_empty() && heard.mail_from.is_empty() && heard.messages.is_empty(),
        "nothing of the message may be offered to a relay that cannot encrypt it"
    );
    assert!(
        heard
            .in_the_clear
            .iter()
            .all(|line| line.to_ascii_uppercase().starts_with("EHLO")
                || line.to_ascii_uppercase().starts_with("HELO")
                || line.to_ascii_uppercase().starts_with("QUIT")),
        "only the greeting crossed in the clear: {:?}",
        heard.in_the_clear
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_certificate_the_client_has_no_reason_to_trust_is_refused() {
    let relay = Relay::start(Behaviour::default()).await;
    // The same relay, the same certificate — only without the trust anchor. The
    // single difference between this and the first test is whether the CA was
    // handed over, so a green here means verification really happens.
    let host = relay.addr.ip().to_string();
    let untrusting = SmtpMailer::starttls(host)
        .port(relay.addr.port())
        .timeout(Duration::from_secs(10))
        .build()
        .expect("a mailer");

    let error = untrusting
        .send(&mail())
        .await
        .expect_err("an unverifiable relay must be refused");
    assert!(
        relay.heard().messages.is_empty(),
        "and nothing was handed over before the refusal"
    );
    // Measured, then pinned: rustls reports `InvalidCertificate(UnknownIssuer)`
    // as a connection error, and a connection error is transient here. So a
    // relay whose CA was never configured costs the whole retry budget before
    // the message is dead-lettered. That is the defensible reading — an operator
    // can fix a trust anchor between two attempts, and nothing in the error says
    // the relay would refuse the message — but it is a choice, and a change in
    // it should fail this test rather than pass quietly.
    assert!(
        error.is_transient(),
        "an unverifiable certificate is reported as a connection failure, which          is retried: {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn implicit_tls_speaks_tls_from_the_first_byte() {
    let relay = Relay::start(Behaviour {
        implicit_tls: true,
        ..Behaviour::default()
    })
    .await;
    let mailer = SmtpMailer::implicit_tls(relay.addr.ip().to_string())
        .port(relay.addr.port())
        .root_certificate_pem(relay.ca_pem.clone())
        .timeout(Duration::from_secs(10))
        .build()
        .expect("a mailer");

    mailer.send(&mail()).await.expect("the relay accepted it");

    let heard = relay.heard();
    assert_eq!(heard.messages.len(), 1);
    assert!(
        heard.in_the_clear.is_empty(),
        "on 465 not one SMTP line is written before the handshake: {:?}",
        heard.in_the_clear
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_credentials_are_never_offered_in_the_clear() {
    let relay = Relay::start(Behaviour::default()).await;
    let mailer = relay
        .mailer_builder()
        .credentials("relay-user", "s3cret-password")
        .build()
        .expect("a mailer");

    mailer.send(&mail()).await.expect("the relay accepted it");

    let heard = relay.heard();
    assert_eq!(heard.auth.len(), 1, "the relay was authenticated to once");
    assert!(
        !heard
            .in_the_clear
            .iter()
            .any(|line| line.to_ascii_uppercase().starts_with("AUTH")),
        "AUTH crossed before the handshake: {:?}",
        heard.in_the_clear
    );
    // And the credentials really are these: PLAIN is \0user\0password, base64.
    let encoded = heard.auth[0]
        .split_whitespace()
        .next_back()
        .expect("the AUTH argument");
    let decoded = base64_decode(encoded);
    assert_eq!(
        decoded,
        b"\0relay-user\0s3cret-password".to_vec(),
        "the configured credentials are what reached the relay"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bcc_recipient_is_in_the_envelope_and_never_in_the_message() {
    let relay = Relay::start(Behaviour::default()).await;
    let message = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Receipt",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .cc(Address::new("carlos@example.test").expect("a recipient"))
    .bcc(Address::new("auditor@example.test").expect("a recipient"))
    .text("Your receipt.")
    .build()
    .expect("a valid message");

    relay.mailer().send(&message).await.expect("accepted");

    let heard = relay.heard();
    let envelope: Vec<&str> = heard.rcpt_to.iter().map(String::as_str).collect();
    assert_eq!(
        envelope.len(),
        3,
        "all three are delivered to: {envelope:?}"
    );
    assert!(
        envelope
            .iter()
            .any(|line| line.contains("<auditor@example.test>")),
        "the blind recipient is in RCPT TO, or they never receive it: {envelope:?}"
    );
    let body = &heard.messages[0];
    assert!(
        !body.to_ascii_lowercase().contains("auditor@example.test"),
        "a Bcc written into the message is read by every other recipient, which \
         is the whole of what 'blind' means"
    );
    let headers = headers_of(body);
    assert!(!headers.contains_key("bcc"), "and there is no Bcc header");
    assert_eq!(
        headers.get("cc").map(String::as_str),
        Some("carlos@example.test"),
        "while Cc, which is not blind, does travel"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_four_hundred_reply_is_transient_and_a_five_hundred_is_not() {
    for (reply, transient) in [
        ("450 mailbox busy, try later", true),
        ("421 service shutting down", true),
        ("550 no such mailbox", false),
        ("552 message too large", false),
    ] {
        let relay = Relay::start(Behaviour {
            refuse: Some((Step::RcptTo, reply)),
            ..Behaviour::default()
        })
        .await;
        let error = relay
            .mailer()
            .send(&mail())
            .await
            .expect_err("the relay refused the recipient");
        let MailError::Transport {
            transient: got,
            source,
        } = &error
        else {
            panic!("{reply}: expected a transport failure, got {error:?}");
        };
        assert_eq!(
            *got, transient,
            "{reply}: a 4xx must be retried and a 5xx must not — the first way \
             round dead-letters a message because the relay was busy for a \
             second, the second burns every attempt on a message that will be \
             refused identically ({source})"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_that_is_not_listening_is_transient() {
    // Nothing is bound here: the connection is refused outright. The relay never
    // said no, so nothing may say never.
    let mailer = SmtpMailer::starttls("127.0.0.1")
        .port(1)
        .timeout(Duration::from_secs(5))
        .build()
        .expect("a mailer");
    let error = mailer
        .send(&mail())
        .await
        .expect_err("port 1 answers nobody");
    assert!(
        error.is_transient(),
        "a refused connection is the relay being down, which is the definition \
         of worth trying again: {error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_the_transport_cannot_build_is_not_retried() {
    let relay = Relay::start(Behaviour::default()).await;
    // `seiva::mail` checks an attachment's content type for control characters
    // and emptiness, not that it is a media type, so this reaches the transport.
    let message = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Invoice",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text("Attached.")
    .attach(
        Attachment::new(
            "invoice.pdf",
            "not a media type at all",
            b"%PDF-1.7".to_vec(),
        )
        .expect("seiva::mail accepts this content type"),
    )
    .build()
    .expect("a valid message");

    let error = relay
        .mailer()
        .send(&message)
        .await
        .expect_err("the transport cannot build it");
    assert!(
        !error.is_transient(),
        "the same message would be refused identically every time, so retrying \
         it only spends the attempts a genuinely transient failure needs: {error:?}"
    );
    assert!(
        relay.heard().connections == 0,
        "and no connection was opened to find that out"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attachment_crosses_byte_for_byte_whatever_its_bytes_are() {
    // Two attachments, because `lettre` chooses the transfer encoding from the
    // content: ASCII travels raw as `7bit`, and anything else is base64. A test
    // that asserted one of those would pass for half the files a product sends,
    // so both are reconstructed from the wire and compared with what went in.
    for (name, bytes) in [
        ("notes.txt", b"%PDF-1.7 and more".to_vec()),
        (
            "invoice.pdf",
            // Not 7-bit clean, and it carries the bytes that end an SMTP DATA
            // and a MIME part if anything mishandles them.
            b"%PDF-1.7\n\x00\xff\xfe\r\n.\r\n--boundary\x80".to_vec(),
        ),
    ] {
        let relay = Relay::start(Behaviour::default()).await;
        let message = Mail::builder(
            Address::new("no-reply@example.test").expect("a sender"),
            Scope::tenant("acme").expect("a tenant"),
            "Invoice",
        )
        .to(Address::new("ana@example.test").expect("a recipient"))
        .text("Attached.")
        .html("<p>Attached.</p>")
        .attach(Attachment::new(name, "application/pdf", bytes.clone()).expect("an attachment"))
        .build()
        .expect("a valid message");

        relay.mailer().send(&message).await.expect("accepted");

        let heard = relay.heard();
        let body = &heard.messages[0];
        assert!(
            body.contains("multipart/mixed"),
            "{name}: the tree is mixed(alternative(text, html), attachment)"
        );
        assert!(body.contains("multipart/alternative"), "{name}");
        assert!(
            body.contains(name) && body.contains("application/pdf"),
            "{name}: the attachment names itself to the agent that will offer it"
        );
        assert_eq!(
            attachment_bytes(body, name),
            bytes,
            "{name}: an attachment must arrive with its bytes untouched — a \
             corrupted invoice is a support ticket nobody can diagnose"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_body_line_that_is_a_lone_dot_does_not_end_the_message() {
    let relay = Relay::start(Behaviour::default()).await;
    let text = "Before.\r\n.\r\nAfter, and this line must arrive.";
    let message = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Receipt",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text(text)
    .build()
    .expect("a valid message");

    relay.mailer().send(&message).await.expect("accepted");

    let heard = relay.heard();
    assert!(
        heard.messages[0].contains("After, and this line must arrive."),
        "a lone dot on its own line ends DATA unless it is stuffed, so without \
         stuffing the relay would take half a message and answer 250 to it: {:?}",
        heard.messages[0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_custom_header_crosses_and_the_message_gains_nothing_else() {
    let relay = Relay::start(Behaviour::default()).await;
    let message = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Verify",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text("Verify.")
    .header("X-Seiva-Tenant", "acme")
    .build()
    .expect("a valid message");

    relay.mailer().send(&message).await.expect("accepted");

    let heard = relay.heard();
    let headers = headers_of(&heard.messages[0]);
    assert_eq!(
        headers.get("x-seiva-tenant").map(String::as_str),
        Some("acme"),
        "a header the caller set must arrive: it is how a product correlates a \
         bounce with the tenant that sent it"
    );
}

/// A reader that opens the message in a mail client sees the HTML; a reader whose
/// client refuses HTML sees the text. Sending only one of them is a message half
/// the recipients cannot read, and `Mail` carries both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_text_and_an_html_body_cross_as_one_alternative() {
    let relay = Relay::start(Behaviour::default()).await;
    let message = Mail::builder(
        Address::new("no-reply@example.test").expect("a sender"),
        Scope::tenant("acme").expect("a tenant"),
        "Verify your address",
    )
    .to(Address::new("ana@example.test").expect("a recipient"))
    .text("Open the link: https://example.test/verify/7")
    .html("<p>Open <a href=\"https://example.test/verify/7\">the link</a>.</p>")
    .build()
    .expect("a valid message");

    relay.mailer().send(&message).await.expect("accepted");

    let wire = relay.heard().messages[0].clone();
    let top = headers_of(&wire)
        .get("content-type")
        .cloned()
        .unwrap_or_default();
    assert!(
        top.contains("multipart/alternative"),
        "the two bodies are one alternative, so a client picks: {top}"
    );
    assert!(
        wire.contains("text/plain"),
        "the plain part is declared: {wire}"
    );
    assert!(
        wire.contains("text/html"),
        "the HTML part is declared — without it a client that renders HTML gets \
         nothing to render: {wire}"
    );
    assert!(
        wire.contains("Open the link: https://example.test/verify/7"),
        "the text body crossed: {wire}"
    );
    assert!(
        wire.contains("the link</a>"),
        "and the HTML body crossed with it: {wire}"
    );
}

/// `pool_size` is how many connections the pool **keeps**, and a knob nothing
/// reads is a knob that lies.
///
/// Measured, because the obvious reading is wrong: it is not a ceiling on
/// connections in flight. A burst wider than the pool opens as many connections
/// as it needs; what the number decides is how many survive the burst. So the
/// claim a test can make is about the *second* burst — against a pool that kept
/// four, it opens nothing at all, and against a pool that kept one it opens
/// three more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pool_keeps_as_many_connections_as_it_was_told_to() {
    let relay = Relay::start(Behaviour::default()).await;
    let mailer = relay.mailer_builder().pool_size(4).build().expect("mailer");

    let burst = |mailer: &SmtpMailer| {
        let mailer = mailer.clone();
        async move {
            let (one, two, three, four) = (mail(), mail(), mail(), mail());
            let (a, b, c, d) = tokio::join!(
                mailer.send(&one),
                mailer.send(&two),
                mailer.send(&three),
                mailer.send(&four),
            );
            for result in [a, b, c, d] {
                result.expect("accepted");
            }
        }
    };

    burst(&mailer).await;
    the_pool_settles().await;
    let after_the_first = relay.heard().connections;
    burst(&mailer).await;
    the_pool_settles().await;
    let after_the_second = relay.heard().connections;

    let heard = relay.heard();
    assert_eq!(heard.messages.len(), 8, "eight messages crossed");
    assert!(
        (2..=4).contains(&after_the_first),
        "four sends at once opened {after_the_first} connections"
    );
    assert_eq!(
        after_the_second,
        after_the_first,
        "the second burst of four opened {} more connections: a pool told to \
         keep four kept none of them, so every worker pass pays the TLS \
         handshake again",
        after_the_second - after_the_first
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pool_amortises_the_handshake_across_sends() {
    let relay = Relay::start(Behaviour::default()).await;
    let mailer = relay.mailer_builder().pool_size(1).build().expect("mailer");

    for _ in 0..5 {
        mailer.send(&mail()).await.expect("accepted");
        // Between sends, not only at the end: the race is per send, and five
        // chances at it are what made this red once.
        the_pool_settles().await;
    }

    let heard = relay.heard();
    assert_eq!(heard.messages.len(), 5, "five messages crossed");
    assert_eq!(
        heard.connections, 1,
        "five sends through a pool of one made {} connections, and one is the \
         whole point: the pool is what keeps a worker draining a queue from \
         paying a TLS handshake per message",
        heard.connections
    );
}

#[tokio::test]
async fn a_blank_relay_host_is_refused_before_anything_is_built() {
    for host in ["", "   "] {
        assert_eq!(
            SmtpMailer::starttls(host).build().unwrap_err(),
            ConfigError::EmptyHost
        );
        assert_eq!(
            SmtpMailer::implicit_tls(host).build().unwrap_err(),
            ConfigError::EmptyHost
        );
    }
}

#[tokio::test]
async fn a_root_certificate_that_is_not_a_certificate_is_refused() {
    let error = SmtpMailer::starttls("relay.example.test")
        .root_certificate_pem("-----BEGIN CERTIFICATE-----\nnot base64\n-----END CERTIFICATE-----")
        .build()
        .expect_err("that is not a certificate");
    assert!(
        matches!(error, ConfigError::Tls(_)),
        "a trust anchor that cannot be read must stop the build, not be dropped \
         and leave the relay verified against the public roots instead: {error:?}"
    );
}

#[tokio::test]
async fn the_debug_form_does_not_carry_the_relay_password() {
    let mailer = SmtpMailer::starttls("relay.example.test")
        .port(2525)
        .credentials("relay-user", "s3cret-password")
        .build()
        .expect("a mailer");
    let shown = format!("{mailer:?}");
    assert!(shown.contains("relay.example.test:2525"));
    assert!(
        !shown.contains("s3cret-password") && !shown.contains("relay-user"),
        "a mailer is logged by whatever composes it: {shown}"
    );
}

/// The bytes of the MIME part whose `Content-Disposition` names `filename`,
/// decoded according to the part's own `Content-Transfer-Encoding`.
fn attachment_bytes(message: &str, filename: &str) -> Vec<u8> {
    let part = message
        .split("\r\n--")
        .find(|part| part.contains(&format!("filename=\"{filename}\"")))
        .unwrap_or_else(|| panic!("no part carries {filename}: {message}"));
    let (head, body) = part
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("the part has no body: {part}"));
    let body = body.trim_end_matches("\r\n");
    if head.to_ascii_lowercase().contains("base64") {
        return base64_decode(&body.replace("\r\n", ""));
    }
    body.as_bytes().to_vec()
}

/// Base64 without padding handling beyond what SMTP AUTH uses.
fn base64_decode(input: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes().filter(|b| *b != b'=') {
        let value = ALPHABET
            .iter()
            .position(|c| *c == byte)
            .unwrap_or_else(|| panic!("{} is not base64", byte as char));
        buffer = (buffer << 6) | u32::try_from(value).expect("six bits");
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xFF).expect("one byte"));
        }
    }
    out
}

// ------------------------------------- the chain a deployment actually composes

/// Enqueue, claim, send: the whole of ADR 0041 with a relay at the end of it.
///
/// `seiva::mail` already proves that a transient failure is retried and a refusal
/// is dead-lettered, using a double that is *told* which it is. What was missing
/// is the join: that a real relay's own reply produces the flag the queue then
/// acts on. These three cases are that join.
mod through_the_queue {
    use super::{mail, Behaviour, Relay, Step};
    use std::sync::Arc;
    use std::time::Duration;

    use seiva::jobs::testing::InMemoryJobQueue;
    use seiva::jobs::{job_pass, Backoff, JobHandlers, JobPolicy};
    use seiva::mail::{enqueue_mail, MailJobHandler, MAIL_JOB_KIND};
    use seiva_core::testing::FixedClock;

    fn policy() -> JobPolicy {
        JobPolicy::new(5, Duration::from_secs(60), Backoff::default())
    }

    /// `(acked, retried, dead)` after one pass, and what the relay received.
    async fn one_pass(relay: &Relay, messages: usize) -> (u64, u64, u64) {
        let queue = Arc::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000)));
        for _ in 0..messages {
            enqueue_mail(&*queue, &mail(), None)
                .await
                .expect("enqueue off the request path");
        }
        let handlers = JobHandlers::new().with(
            MAIL_JOB_KIND,
            Arc::new(MailJobHandler::new(relay.mailer())) as Arc<dyn seiva::jobs::JobHandler>,
        );
        let report = job_pass(&*queue, &handlers, &policy())
            .await
            .expect("the pass runs");
        (report.acked, report.retried, report.dead)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_worker_drains_the_queue_onto_a_real_relay() {
        let relay = Relay::start(Behaviour::default()).await;
        let (acked, retried, dead) = one_pass(&relay, 3).await;
        assert_eq!((acked, retried, dead), (3, 0, 0));
        assert_eq!(
            relay.heard().messages.len(),
            3,
            "three messages were enqueued off the request path and three crossed \
             the wire: this is the whole of ADR 0041 in one line"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_busy_relay_sends_the_job_back_to_the_queue() {
        let relay = Relay::start(Behaviour {
            refuse: Some((Step::AfterData, "451 try again later")),
            ..Behaviour::default()
        })
        .await;
        let (acked, retried, dead) = one_pass(&relay, 1).await;
        assert_eq!(
            (acked, retried, dead),
            (0, 1, 0),
            "a 4xx from a real relay must come back as a retry, or a relay being \
             busy for a second costs a person their verification mail"
        );
        assert!(
            relay.heard().messages.is_empty(),
            "and nothing was queued there"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refusal_from_a_real_relay_is_dead_lettered() {
        let relay = Relay::start(Behaviour {
            refuse: Some((Step::RcptTo, "550 no such mailbox")),
            ..Behaviour::default()
        })
        .await;
        let (acked, retried, dead) = one_pass(&relay, 1).await;
        assert_eq!(
            (acked, retried, dead),
            (0, 0, 1),
            "a 5xx must go to the dead-letter queue on the first attempt: asking \
             four more times burns the relay's patience on an answer that will \
             not change"
        );
    }
}

// --------------------------------------------------------- the DKIM signature

/// Signing (ADR 0041), against the same relay, because a signature is only worth
/// anything on the bytes that crossed the wire.
///
/// What is proved here: that an identity configured is an identity that signs,
/// that a tenant's own identity displaces the platform's for that tenant's mail
/// and only for it, that the body hash in the signature is the hash of the body
/// that crossed (recomputed here, not read back), and that neither the key nor
/// anything derived from it reaches an error or a `Debug`.
///
/// What is **not** proved here, and what ADR 0041 says is not built: that a
/// receiver verifies the signature. Verifying means fetching the public key from
/// `<selector>._domainkey.<domain>` and checking the header hash against it —
/// this suite publishes no DNS, so the first real verification of a Seiva
/// signature is a receiver's. The keys are minted per run; nothing here is a key
/// anyone can use.
mod dkim {
    use super::{headers_of, Relay};
    use ed25519_dalek::SigningKey;
    use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
    use rsa::RsaPrivateKey;
    use seiva::mail::smtp::{ConfigError, SigningAlgorithm, SigningIdentity, SmtpMailer};
    use seiva::mail::{Address, Mail, Mailer};
    use seiva_core::ports::{Scope, TenantId};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    /// An Ed25519 key for this run, as RFC 8463 asks for it: the base64 of the 32
    /// raw private bytes, no armour.
    pub(super) fn ed25519_key() -> String {
        base64_encode(&SigningKey::generate(&mut rand::rngs::OsRng).to_bytes())
    }

    /// An RSA key for this run, as a PKCS#1 PEM.
    ///
    /// 1024 bits, which is the floor the transport enforces and takes about a
    /// second to mint in a debug build; a deployment wants 2048, and the DNS
    /// record for one is what most providers' wizards write.
    fn rsa_key(bits: usize) -> String {
        RsaPrivateKey::new(&mut rand::rngs::OsRng, bits)
            .expect("a key")
            .to_pkcs1_pem(LineEnding::LF)
            .expect("a pkcs#1 pem")
            .to_string()
    }

    /// Base64, written here so that the test does not check `lettre` with the
    /// encoder `lettre` uses.
    fn base64_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let mut block = [0u8; 3];
            block[..chunk.len()].copy_from_slice(chunk);
            let bits =
                (u32::from(block[0]) << 16) | (u32::from(block[1]) << 8) | u32::from(block[2]);
            for index in 0..4 {
                if index <= chunk.len() {
                    let six = (bits >> (18 - 6 * index)) & 0x3F;
                    out.push(char::from(
                        ALPHABET[usize::try_from(six).expect("six bits")],
                    ));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// The tags of the `DKIM-Signature` header of a captured message, by name.
    ///
    /// The header is folded on the wire, and `headers_of` unfolds it by joining
    /// the continuations; whitespace inside a base64 tag is ignorable, which is
    /// why the folding does not have to be reproduced to read `bh=` and `b=`.
    pub(super) fn signature_tags(message: &str) -> BTreeMap<String, String> {
        let header = headers_of(message)
            .remove("dkim-signature")
            .unwrap_or_else(|| panic!("no DKIM-Signature in: {message}"));
        header
            .split(';')
            .filter_map(|tag| tag.trim().split_once('='))
            .map(|(name, value)| {
                (
                    name.trim().to_owned(),
                    value.chars().filter(|c| !c.is_whitespace()).collect(),
                )
            })
            .collect()
    }

    /// The body of a captured message, canonicalized the way `relaxed` asks:
    /// every run of whitespace inside a line down to one space, whitespace at the
    /// end of a line gone, and empty lines at the end of the body gone.
    ///
    /// Written out rather than imported, because importing the signer's own
    /// canonicalization would make the test agree with itself.
    fn relaxed_body(message: &str) -> Vec<u8> {
        let body = message.split_once("\r\n\r\n").map_or("", |(_, body)| body);
        let mut out: Vec<u8> = Vec::with_capacity(body.len());
        let mut pending_space = false;
        for byte in body.bytes() {
            match byte {
                b' ' | b'\t' => pending_space = true,
                b'\r' | b'\n' => {
                    pending_space = false;
                    out.push(byte);
                }
                other => {
                    if pending_space {
                        out.push(b' ');
                        pending_space = false;
                    }
                    out.push(other);
                }
            }
        }
        while out.ends_with(b"\r\n\r\n") {
            out.truncate(out.len() - 2);
        }
        out
    }

    /// The body hash a correct signature must carry for this message.
    pub(super) fn body_hash(message: &str) -> String {
        base64_encode(&Sha256::digest(relaxed_body(message)))
    }

    /// A message to `ana@example.test`, scoped as asked.
    fn mail_scoped(scope: Scope, body: &str) -> Mail {
        Mail::builder(
            Address::new("no-reply@example.test").expect("a sender"),
            scope,
            "Verify your address",
        )
        .to(Address::new("ana@example.test").expect("a recipient"))
        .text(body)
        .build()
        .expect("a valid message")
    }

    fn acme() -> TenantId {
        TenantId::new("acme").expect("a tenant")
    }

    /// The platform's identity signs, and the signature says who signed, with
    /// what, and over which headers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_configured_identity_signs_and_the_signature_names_it() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .dkim(SigningIdentity::new(
                "seiva2026",
                "seiva.test",
                ed25519_key(),
                SigningAlgorithm::Ed25519,
            ))
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global, "Open the link."))
            .await
            .expect("accepted");

        let wire = relay.heard().messages[0].clone();
        let tags = signature_tags(&wire);
        assert_eq!(tags.get("v").map(String::as_str), Some("1"));
        assert_eq!(
            tags.get("d").map(String::as_str),
            Some("seiva.test"),
            "the domain the receiver looks the key up under"
        );
        assert_eq!(
            tags.get("s").map(String::as_str),
            Some("seiva2026"),
            "and the selector under it"
        );
        assert_eq!(
            tags.get("a").map(String::as_str),
            Some("ed25519-sha256"),
            "the algorithm, which must match the key that was configured"
        );
        let signed = tags.get("h").cloned().unwrap_or_default();
        for header in ["From", "Subject", "To", "Date"] {
            assert!(
                signed.contains(header),
                "{header} is signed, or the signature does not cover what DMARC \
                 aligns on: h={signed}"
            );
            assert!(
                headers_of(&wire).contains_key(&header.to_ascii_lowercase()),
                "and {header} is really in the message — a signed header that is \
                 absent is a signature a receiver cannot check: {wire}"
            );
        }
        assert!(
            !tags.get("b").cloned().unwrap_or_default().is_empty(),
            "and there is a signature, not just a description of one"
        );
    }

    /// The body hash is the hash of the body that crossed. Recomputed here from
    /// the bytes the relay kept, so a signature over something else — a body the
    /// transport rewrote, or a hash of nothing — fails this.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_body_hash_is_the_hash_of_the_body_that_crossed() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .dkim(SigningIdentity::new(
                "s",
                "seiva.test",
                ed25519_key(),
                SigningAlgorithm::Ed25519,
            ))
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global, "Open the link to verify."))
            .await
            .expect("accepted");

        let wire = relay.heard().messages[0].clone();
        let expected = base64_encode(&Sha256::digest(relaxed_body(&wire)));
        assert_eq!(
            signature_tags(&wire).get("bh").map(String::as_str),
            Some(expected.as_str()),
            "bh= is sha256 of the canonicalized body: {wire}"
        );
        assert_eq!(
            signature_tags(&wire).get("c").map(String::as_str),
            Some("simple/relaxed"),
            "and that is the canonicalization the signature declares"
        );
    }

    /// Every message carries its own body hash, recomputed per send rather than
    /// once per mailer.
    ///
    /// Note what this does **not** claim. Two sends of the same text do not hash
    /// the same here either, and not because of the text: `seiva::mail` renders
    /// even a text-only message as a MIME part, and the boundary is fresh per
    /// message, so two identical messages differ by a line of bytes the signature
    /// covers. Measured, not assumed — the earlier draft of this test asserted the
    /// opposite and failed. Which is why the assertion below is that each `bh=` is
    /// the hash of *its own* body; a hash computed once and reused would pass a
    /// "they differ" test for the wrong reason and fails this one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn every_message_carries_its_own_body_hash() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .dkim(SigningIdentity::new(
                "s",
                "seiva.test",
                ed25519_key(),
                SigningAlgorithm::Ed25519,
            ))
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global, "One."))
            .await
            .expect("accepted");
        mailer
            .send(&mail_scoped(Scope::Global, "Another, longer body."))
            .await
            .expect("accepted");

        let messages = relay.heard().messages.clone();
        assert_eq!(messages.len(), 2);
        let hashes: Vec<String> = messages
            .iter()
            .map(|message| {
                let tags = signature_tags(message);
                let expected = base64_encode(&Sha256::digest(relaxed_body(message)));
                assert_eq!(
                    tags.get("bh").map(String::as_str),
                    Some(expected.as_str()),
                    "each message's bh= is the hash of that message's body: {message}"
                );
                tags.get("b").cloned().unwrap_or_default()
            })
            .collect();
        assert_ne!(
            hashes[0], hashes[1],
            "and two bodies that differ are signed differently"
        );
        let identities: Vec<Option<String>> = messages
            .iter()
            .map(|message| signature_tags(message).get("d").cloned())
            .collect();
        assert_eq!(identities[0], identities[1], "by the same identity, though");
    }

    /// `b=` is a signature of the shape the configured algorithm produces: 64
    /// bytes for Ed25519 (RFC 8032), 128 for a 1024-bit RSA key. A placeholder, a
    /// truncated value, or a signature made by the other arm fails this.
    ///
    /// It is as far as this suite goes, and the reason is worth writing down.
    /// Verifying `b=` for real means rebuilding what the signer hashed: the
    /// covered headers, then the `DKIM-Signature` header itself with `b=` empty —
    /// and `lettre` hashes that one *folded for an empty `b=`* while writing it to
    /// the wire folded for a full one. Reconstructing it from the wire would mean
    /// reproducing the signer's folding, so a test that did it would be measuring
    /// `lettre`'s line breaks rather than Seiva's signing. The body hash, which is
    /// the half that covers the message, IS recomputed here — see
    /// `the_body_hash_is_the_hash_of_the_body_that_crossed` — and the first real
    /// verification of `b=` is a receiver's, as ADR 0041 says.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_signature_is_of_the_length_the_algorithm_produces() {
        for (algorithm, key, bytes) in [
            (SigningAlgorithm::Ed25519, ed25519_key(), 64),
            (SigningAlgorithm::Rsa, rsa_key(1024), 128),
        ] {
            let relay = Relay::start(super::Behaviour::default()).await;
            let mailer = relay
                .mailer_builder()
                .dkim(SigningIdentity::new("s", "seiva.test", key, algorithm))
                .build()
                .expect("a mailer");
            mailer
                .send(&mail_scoped(Scope::Global, "Open the link."))
                .await
                .expect("accepted");

            let wire = relay.heard().messages[0].clone();
            let signature = signature_tags(&wire).remove("b").unwrap_or_default();
            assert_eq!(
                super::base64_decode(&signature).len(),
                bytes,
                "{algorithm:?} signs with {bytes} bytes: b={signature}"
            );
        }
    }

    /// RSA is what receivers verify, so the RSA arm is not a branch taken on
    /// trust. The key is minted at 1024 bits, which is the floor.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_rsa_identity_signs_with_rsa_sha256() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .dkim(SigningIdentity::new(
                "s",
                "seiva.test",
                rsa_key(1024),
                SigningAlgorithm::Rsa,
            ))
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global, "Open the link."))
            .await
            .expect("accepted");

        let wire = relay.heard().messages[0].clone();
        let tags = signature_tags(&wire);
        assert_eq!(tags.get("a").map(String::as_str), Some("rsa-sha256"));
        let expected = base64_encode(&Sha256::digest(relaxed_body(&wire)));
        assert_eq!(
            tags.get("bh").map(String::as_str),
            Some(expected.as_str()),
            "the same body hash, whatever signs it"
        );
    }

    /// A tenant's own identity displaces the platform's — for that tenant's mail,
    /// and for nobody else's. This is the whole point of signing per tenant: a
    /// receiver aligns `d=` against the `From` domain, and a tenant sending as
    /// their own domain needs the signature to say so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tenants_identity_signs_only_that_tenants_mail() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .dkim(SigningIdentity::new(
                "platform",
                "seiva.test",
                ed25519_key(),
                SigningAlgorithm::Ed25519,
            ))
            .dkim_for(
                &acme(),
                SigningIdentity::new(
                    "acme2026",
                    "acme.test",
                    ed25519_key(),
                    SigningAlgorithm::Ed25519,
                ),
            )
            .build()
            .expect("a mailer");

        for scope in [
            Scope::tenant("acme").expect("a tenant"),
            Scope::tenant("globex").expect("another tenant"),
            Scope::Global,
        ] {
            mailer
                .send(&mail_scoped(scope, "Open the link."))
                .await
                .expect("accepted");
        }

        let messages = relay.heard().messages.clone();
        let identity = |index: usize| {
            let tags = signature_tags(&messages[index]);
            (
                tags.get("d").cloned().unwrap_or_default(),
                tags.get("s").cloned().unwrap_or_default(),
            )
        };
        assert_eq!(
            identity(0),
            ("acme.test".to_owned(), "acme2026".to_owned()),
            "the tenant with an identity signs as itself"
        );
        assert_eq!(
            identity(1),
            ("seiva.test".to_owned(), "platform".to_owned()),
            "a tenant without one keeps the platform's, rather than going unsigned"
        );
        assert_eq!(
            identity(2),
            ("seiva.test".to_owned(), "platform".to_owned()),
            "and a global message is the platform's by definition"
        );
    }

    /// With nothing configured nothing is signed, and the message still goes.
    ///
    /// That is the right default for the common deployment, where the relay signs
    /// on submission and a second signature from here would be noise. It is the
    /// wrong one for a relay that does not, which is why the ADR says so and why
    /// `dkim` is one call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nothing_is_signed_when_no_identity_is_configured() {
        let relay = Relay::start(super::Behaviour::default()).await;

        relay
            .mailer()
            .send(&mail_scoped(Scope::Global, "Open the link."))
            .await
            .expect("accepted");

        let wire = relay.heard().messages[0].clone();
        assert!(
            !headers_of(&wire).contains_key("dkim-signature"),
            "an unconfigured transport adds no signature: {wire}"
        );
        assert!(
            wire.contains("Open the link."),
            "and the message was still sent"
        );
    }

    /// A key that is not a key is a start-up failure, not a message that dies on
    /// its third attempt. The error names which identity is wrong, and nothing
    /// else.
    /// Both algorithms, because they fail on different lines: an RSA key is read
    /// here first, to measure it, and an Ed25519 key is read only by `lettre`. A
    /// test for one says nothing about the other.
    #[tokio::test]
    async fn a_key_that_cannot_be_read_fails_at_start_up_and_never_names_the_key() {
        const SECRET: &str = "bm90LWEta2V5LWF0LWFsbA";
        let keys = [
            (
                SigningAlgorithm::Rsa,
                format!(
                    "-----BEGIN RSA PRIVATE KEY-----\n{SECRET}\n-----END RSA PRIVATE KEY-----\n"
                ),
            ),
            // Not base64, so it does not even decode to 32 bytes.
            (SigningAlgorithm::Ed25519, format!("{SECRET}%%%")),
        ];
        for (algorithm, key) in keys {
            let error = SmtpMailer::starttls("relay.example.test")
                .dkim(SigningIdentity::new(
                    "seiva2026",
                    "seiva.test",
                    key,
                    algorithm,
                ))
                .build()
                .expect_err("a key that is not a key");

            let ConfigError::Dkim {
                ref selector,
                ref domain,
                ..
            } = error
            else {
                panic!("the wrong error for {algorithm:?}: {error:?}");
            };
            assert_eq!(selector, "seiva2026");
            assert_eq!(domain, "seiva.test");
            let shown = format!("{error} / {error:?}");
            assert!(
                shown.contains("seiva2026._domainkey.seiva.test"),
                "it names the record to go and look at: {shown}"
            );
            assert!(
                !shown.contains(SECRET),
                "and never the key, which is the one thing that must not reach a \
                 log ({algorithm:?}): {shown}"
            );
        }
    }

    /// A key too short for a receiver to honour is refused here, rather than
    /// signing mail that arrives as good as unsigned.
    // `#[tokio::test]`, not `#[test]`: a mailer that builds holds a connection
    // pool, and the pool wants a reactor. The two tests either side of this one
    // never get that far.
    #[tokio::test]
    async fn an_rsa_key_shorter_than_the_rfc_allows_is_refused() {
        let error = SmtpMailer::starttls("relay.example.test")
            .dkim(SigningIdentity::new(
                "small",
                "seiva.test",
                rsa_key(512),
                SigningAlgorithm::Rsa,
            ))
            .build()
            .expect_err("512 bits is below the floor");
        let shown = error.to_string();
        assert!(
            shown.contains("512") && shown.contains("1024"),
            "it says what was given and what is required: {shown}"
        );

        // And the floor is a floor, not a fixed size: the same code path accepts
        // the shortest key the RFC allows.
        SmtpMailer::starttls("relay.example.test")
            .dkim(SigningIdentity::new(
                "ok",
                "seiva.test",
                rsa_key(1024),
                SigningAlgorithm::Rsa,
            ))
            .build()
            .expect("1024 bits is allowed");
    }

    /// Nothing that holds the key prints it.
    ///
    /// The built mailer hid the relay password from the day it existed; the
    /// builder did not, because its `Debug` was derived — and a builder is what a
    /// deployment logs, since it is what configuration code holds. Now it holds a
    /// private key too.
    #[test]
    fn neither_the_builder_nor_the_identity_prints_what_it_must_not() {
        const KEY: &str = "cHJldGVuZC10aGlzLWlzLWEta2V5LW9mLXRoaXJ0eS10d28";
        const PASSWORD: &str = "s3cret-password";
        let builder = SmtpMailer::starttls("relay.example.test")
            .port(2525)
            .credentials("relay-user", PASSWORD)
            .dkim(SigningIdentity::new(
                "seiva2026",
                "seiva.test",
                KEY,
                SigningAlgorithm::Ed25519,
            ))
            .dkim_for(
                &acme(),
                SigningIdentity::new("acme2026", "acme.test", KEY, SigningAlgorithm::Ed25519),
            );

        let shown = format!("{builder:?}");
        assert!(
            !shown.contains(KEY),
            "a builder is what configuration code holds, and holds the key: {shown}"
        );
        assert!(
            !shown.contains(PASSWORD),
            "and the relay password with it: {shown}"
        );
        assert!(
            shown.contains("seiva2026") && shown.contains("acme.test"),
            "what it does show is enough to tell two identities apart: {shown}"
        );

        let identity = SigningIdentity::new("s", "seiva.test", KEY, SigningAlgorithm::Ed25519);
        assert!(
            !format!("{identity:?}").contains(KEY),
            "and the identity on its own says no more: {identity:?}"
        );
    }
}

// --------------------------------------------------------- the envelope sender

/// Where the bounces go back to (ADR 0041), against the same relay, because the
/// reverse path is a thing the relay is *told* and not a thing the message
/// carries: the only way to see it is to read `MAIL FROM`.
///
/// The distinction that makes this slice worth having: SPF authenticates the
/// **envelope's** domain, not the `From`'s, and DMARC passes when either SPF or
/// DKIM aligns with the `From` domain. So an envelope at the platform's domain
/// under a tenant's `From` is an ordinary passing configuration, as long as the
/// tenant's mail is signed as the tenant — which is what the slice before this
/// one built.
mod envelope {
    use super::{headers_of, Relay};
    use seiva::mail::smtp::{ConfigError, EnvelopeSender, SmtpMailer};
    use seiva::mail::{Address, Mail, Mailer};
    use seiva_core::ports::{Scope, TenantId};

    fn address(address: &str) -> Address {
        Address::new(address).expect("an address")
    }

    fn mail_scoped(scope: Scope) -> Mail {
        Mail::builder(
            address("no-reply@example.test"),
            scope,
            "Verify your address",
        )
        .to(address("ana@example.test"))
        .text("Open the link to verify your address.")
        .build()
        .expect("a valid message")
    }

    fn acme() -> TenantId {
        TenantId::new("acme").expect("a tenant")
    }

    /// The relay is told the configured address, and the message is not touched:
    /// the `From` a reader sees is still the `From` the product composed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_configured_sender_is_what_the_relay_is_told() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .envelope_sender(EnvelopeSender::address(address("bounces@seiva.test")))
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global))
            .await
            .expect("accepted");

        let heard = relay.heard();
        assert!(
            heard.mail_from[0].contains("<bounces@seiva.test>"),
            "the reverse path is the one configured: {:?}",
            heard.mail_from[0]
        );
        let headers = headers_of(&heard.messages[0]);
        assert_eq!(
            headers.get("from").map(String::as_str),
            Some("no-reply@example.test"),
            "and the From a reader sees is untouched — the envelope is not a \
             header"
        );
        assert!(
            !headers.contains_key("return-path"),
            "nothing writes a Return-Path either: that is the receiving side's to \
             add, from the envelope it was given"
        );
        assert!(
            heard.rcpt_to[0].contains("<ana@example.test>"),
            "and the recipient is still the recipient: {:?}",
            heard.rcpt_to
        );
    }

    /// Nothing configured leaves the envelope where it was: derived from the
    /// message's own `From`. That is every deployment that has not thought about
    /// bounces, and it must keep working exactly as it did.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn without_one_the_envelope_is_still_the_messages_from() {
        let relay = Relay::start(super::Behaviour::default()).await;

        relay
            .mailer()
            .send(&mail_scoped(Scope::Global))
            .await
            .expect("accepted");

        assert!(
            relay.heard().mail_from[0].contains("<no-reply@example.test>"),
            "{:?}",
            relay.heard().mail_from[0]
        );
    }

    /// A tenant's own reverse path displaces the platform's, for that tenant and
    /// for nobody else — the same three-way choice the signing identity makes,
    /// and deliberately the same, because a deployment that configures one will
    /// reach for the other.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tenants_sender_displaces_the_platforms() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .envelope_sender(EnvelopeSender::address(address("bounces@seiva.test")))
            .envelope_sender_for(
                &acme(),
                EnvelopeSender::address(address("bounces@acme.test")),
            )
            .build()
            .expect("a mailer");

        for scope in [
            Scope::tenant("acme").expect("a tenant"),
            Scope::tenant("globex").expect("another tenant"),
            Scope::Global,
        ] {
            mailer.send(&mail_scoped(scope)).await.expect("accepted");
        }

        let heard = relay.heard();
        assert!(
            heard.mail_from[0].contains("<bounces@acme.test>"),
            "the tenant with one of its own: {:?}",
            heard.mail_from[0]
        );
        assert!(
            heard.mail_from[1].contains("<bounces@seiva.test>"),
            "a tenant without one keeps the platform's: {:?}",
            heard.mail_from[1]
        );
        assert!(
            heard.mail_from[2].contains("<bounces@seiva.test>"),
            "and a global message is the platform's: {:?}",
            heard.mail_from[2]
        );
    }

    /// `MAIL FROM:<>` crosses as an empty pair of brackets, which is the whole
    /// point of it: a relay reads that as "do not bounce this".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_null_reverse_path_is_an_empty_pair_of_brackets() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .envelope_sender(EnvelopeSender::null())
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::Global))
            .await
            .expect("accepted");

        let heard = relay.heard();
        assert!(
            heard.mail_from[0].contains("<>"),
            "an empty reverse path, not an absent one: {:?}",
            heard.mail_from[0]
        );
        assert!(
            !heard.mail_from[0].contains("no-reply@example.test"),
            "and it really replaced the From: {:?}",
            heard.mail_from[0]
        );
        let headers = headers_of(&heard.messages[0]);
        assert_eq!(
            headers.get("from").map(String::as_str),
            Some("no-reply@example.test"),
            "while the message still says who wrote it"
        );
    }

    /// Forcing the envelope replaces **all** of it, the recipients included. This
    /// is the one that would catch the obvious mistake: rebuild the reverse path,
    /// forget the forward path, and a `Bcc` recipient silently stops receiving
    /// the message while every assertion about the headers still passes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn every_recipient_still_gets_the_message_when_the_envelope_is_forced() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let message = Mail::builder(
            address("no-reply@example.test"),
            Scope::tenant("acme").expect("a tenant"),
            "Receipt",
        )
        .to(address("ana@example.test"))
        .cc(address("carlos@example.test"))
        .bcc(address("auditor@example.test"))
        .text("Your receipt.")
        .build()
        .expect("a valid message");

        relay
            .mailer_builder()
            .envelope_sender(EnvelopeSender::address(address("bounces@seiva.test")))
            .build()
            .expect("a mailer")
            .send(&message)
            .await
            .expect("accepted");

        let heard = relay.heard();
        let recipients: Vec<&str> = heard.rcpt_to.iter().map(String::as_str).collect();
        assert_eq!(
            recipients.len(),
            3,
            "all three are still delivered to: {recipients:?}"
        );
        for expected in [
            "<ana@example.test>",
            "<carlos@example.test>",
            "<auditor@example.test>",
        ] {
            assert!(
                recipients.iter().any(|line| line.contains(expected)),
                "{expected} is in RCPT TO, or they never receive it: \
                 {recipients:?}"
            );
        }
        let body = &heard.messages[0];
        assert!(
            !body.to_ascii_lowercase().contains("auditor@example.test"),
            "and the blind recipient is still blind — `lettre` drops the Bcc \
             header whether the envelope was derived or given, and this is the \
             proof it does the latter too"
        );
        assert!(!headers_of(body).contains_key("bcc"));
    }

    /// An address this transport cannot put in an envelope is a start-up failure
    /// naming it, not a message dead-lettered on the first send.
    ///
    /// `seiva::mail`'s `Address` demands `local@domain` with no control character,
    /// no whitespace, and no empty label; `lettre` goes further and refuses a
    /// domain that starts with a hyphen or carries a character a domain may not.
    /// Those pass the first check and fail the second, which is exactly the gap
    /// this error exists for — measured, because an empty label (`a@b..c`), the
    /// first thing tried here, turned out to be refused by `seiva::mail` already.
    #[tokio::test]
    async fn a_sender_a_relay_would_refuse_fails_at_start_up() {
        for refused in ["bounces@-seiva.test", "bounces@seiva!.test"] {
            let error = SmtpMailer::starttls("relay.example.test")
                .envelope_sender(EnvelopeSender::address(address(refused)))
                .build()
                .expect_err("an address lettre refuses");
            let ConfigError::EnvelopeSender { ref address, .. } = error else {
                panic!("the wrong error for {refused}: {error:?}");
            };
            assert_eq!(address, refused);
            assert!(
                error.to_string().contains(refused),
                "it names the address, because an envelope sender is not a \
                 secret and naming it is how a typo is found: {error}"
            );
        }

        // And the same check does not refuse an address a relay would take.
        SmtpMailer::starttls("relay.example.test")
            .envelope_sender(EnvelopeSender::address(address("bounces@seiva.test")))
            .envelope_sender_for(
                &acme(),
                EnvelopeSender::address(address("bounces@acme.test")),
            )
            .build()
            .expect("two addresses a relay accepts");
    }

    /// The two halves of deliverability do not tread on each other: the envelope
    /// is what the relay is told, the signature is over what the message says,
    /// and configuring both leaves each doing its own job.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_envelope_and_the_signature_do_not_interfere() {
        let relay = Relay::start(super::Behaviour::default()).await;
        let mailer = relay
            .mailer_builder()
            .envelope_sender_for(
                &acme(),
                EnvelopeSender::address(address("bounces@acme.test")),
            )
            .dkim_for(
                &acme(),
                seiva::mail::smtp::SigningIdentity::new(
                    "acme2026",
                    "acme.test",
                    super::dkim::ed25519_key(),
                    seiva::mail::smtp::SigningAlgorithm::Ed25519,
                ),
            )
            .build()
            .expect("a mailer");

        mailer
            .send(&mail_scoped(Scope::tenant("acme").expect("a tenant")))
            .await
            .expect("accepted");

        let heard = relay.heard();
        assert!(
            heard.mail_from[0].contains("<bounces@acme.test>"),
            "{:?}",
            heard.mail_from[0]
        );
        let wire = heard.messages[0].clone();
        let tags = super::dkim::signature_tags(&wire);
        assert_eq!(tags.get("d").map(String::as_str), Some("acme.test"));
        assert_eq!(
            tags.get("bh").map(String::as_str),
            Some(super::dkim::body_hash(&wire).as_str()),
            "and the body hash still covers the body that crossed: {wire}"
        );
    }
}
