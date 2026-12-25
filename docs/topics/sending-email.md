# Sending email

A mail is queued during the request and sent by a worker. The request stays fast, and a
mail server that is down delays the mail instead of losing it.

| Module | Feature of `seiva` | What it does |
|---|---|---|
| `seiva::mail` | `mail` | The message, the queue and the sending limits |
| `seiva::mail::smtp` | `mail-smtp` | Delivery over SMTP, always with TLS, and DKIM signatures |
| `seiva::mail::templates` | `mail-templates` | Subject, text and HTML from templates |
| `seiva::mail::dns` | `mail-dns` | Checks that a recipient's domain can receive mail |

## Queue a mail

```rust
let mail = Mail::builder(
    Address::named("Shop", "no-reply@shop.example")?,
    Scope::tenant("acme").ok_or("no tenant")?,
    "Your order is confirmed",
)
.to(Address::new("ana@example.com")?)
.text("Thank you. Order 42 is on its way.")
.build()?;
enqueue_mail(queue, &mail, Some("order-42-confirmed")).await?;
```

`queue` is a [job queue](durable-jobs.md). The last argument is the idempotency key:
queuing the same mail again adds nothing.

## Send it

The worker that runs your jobs gets a handler for mail:

```rust
let mailer = SmtpMailer::starttls("smtp.example.com")
    .credentials("apikey", password)
    .build()?;
let handlers = JobHandlers::new().with(MAIL_JOB_KIND, Arc::new(MailJobHandler::new(mailer)));
```

`starttls` is for port 587 and `implicit_tls` for 465. There is no way to send without
TLS. The password is [configuration](configuration.md): read it from the environment.

## Templates

```rust
let mut templates = MailTemplates::new();
templates.register(
    "order-confirmed",
    TemplateSet::new("Order {{ number }} confirmed", "Thank you, {{ name }}.")
        .with_html("<p>Thank you, {{ name }}.</p>"),
)?;
let rendered = templates.render(&scope, "order-confirmed", &json!({ "number": 42, "name": "Ana" }))?;
```

Values are escaped in the HTML, and a missing one is an error rather than a blank.
`register_for` gives one tenant its own version.

## Limit what a tenant can send

`Outbox::new(queue).with_cap(..)` puts a budget on each tenant, 600 mails an hour by
default. Without it, one abused form can ruin your domain's reputation.

## What to know in production

- **A mail can arrive twice.** If the worker dies after the server accepted the message,
  it is sent again.
- **"Sent" means the server accepted it.** A later bounce comes to the envelope sender's
  mailbox; nothing here reads it.
- **Sign with DKIM** (`.dkim(..)`), and publish SPF and DMARC records, or the mail lands
  in spam.

In tests, the `testing` feature has a mailer that only remembers what it was given.

## Related

- [Durable jobs](durable-jobs.md) · [Notifications](notifications.md)
- [ADR 0041 — native mail](../adr/0041-native-mail.md)

---

*Part of the [Seiva documentation](../index.md).*
