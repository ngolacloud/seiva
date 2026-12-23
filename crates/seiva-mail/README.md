# seiva-mail

The ADR 0041 mail capability: the **message**, the **port**, and a send that runs
**off the request**. The transport lives next door, in `seiva-mail-smtp`.

Seiva had no mail at all, so the one consumer that needed it wired `lettre` by
hand and sent **inline inside the request** — coupling a signup's latency to a
third-party relay's health. This crate is the other shape: a `Mailer` the
application codes against, a `Mail` that cannot carry an injected header, and an
`enqueue_mail` that returns before any socket is opened.

## The two rules

**Construction is the choke point.** Every field that reaches a header refuses
CR/LF and every other control character *where the value is supplied*, not where
it would be rendered — a display name, a subject, a header value, an attachment
filename. And the message owns its envelope headers (`Bcc`, `From`, `To`, `Cc`,
`Subject`, `Reply-To`, `Sender`, `MIME-Version`, `Content-Type`,
`Content-Transfer-Encoding`), so a caller cannot smuggle one *or simply ask for
it*. Refusing `\r\n` alone would stop the first and not the second.

A **body** is not header-bound: it may hold newlines, and must, because it is the
message. That line is the whole design.

**The payload off our own queue is not trusted.** A message is enqueued in one
process and claimed in another, after sitting in a database a migration or an
operator could reach. `TryFrom<MailWire> for Mail` re-runs the whole validation,
so a payload edited to carry a `Bcc` is dead-lettered at the worker and never
reaches a transport.

## What is not here

**No SMTP in this crate**, and that is the point: `lettre` appears zero times in
*this* lockfile, so a service that sends no mail links no SMTP stack, no TLS
stack and no resolver to depend on `Mail`. `SmtpMailer` — mandatory TLS, the
connection pool, relay authentication — is `seiva-mail-smtp`, a crate outside the
workspace, composed where the application is wired. Compose nothing and the only
mailers are `MemoryMailer` and `ConsoleMailer`, behind the `testing` feature, so
**that deployment validates, enqueues, claims and remembers — it does not
deliver.**

**No template engine either.** The copy is `seiva-mail-templates`: named
subject/text/HTML sets rendered from typed context, with the HTML part escaped
and the text part not, overridable per tenant. Depending on `Mail` does not drag
an engine in.

The DKIM selector and the DNS/MX pre-check have landed: `MxPreCheck` and
`check_recipients` here, `SmtpMailerBuilder::dkim`/`dkim_for` in
`seiva-mail-smtp`. The per-tenant
send budget (ADR 0015) **is** here, as `SendCap` and `Outbox`, charged at
admission — but only a product that goes through `Outbox` pays it; `enqueue_mail`
is still public and bypasses it.

No loop either: `MailJobHandler` is a plain `seiva_jobs::JobHandler`, registered
in the pass a product already runs under `seiva::worker::run_worker`.

## Sending

```rust,ignore
let mail = Mail::builder(sender, scope, "Verify your address")
    .to(Address::new("ana@example.test")?)
    .text("Open the link to verify your address.")
    .build()?;

// Returns without opening a socket. The request is finished here.
enqueue_mail(&*queue, &mail, Some("signup-7")).await?;

// Elsewhere, in the worker the product already runs:
let handlers = JobHandlers::new().with(MAIL_JOB_KIND, Arc::new(MailJobHandler::new(mailer)));
```

The idempotency key is the caller's, because only the caller knows whether two
"verify your address" messages are one retried signup or two genuine requests.
