# ADR 0041 — Native mail: a `Mailer` port with an SMTP adapter and asynchronous send

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0002 (core ports and in-memory doubles), ADR 0034 (durable job queue + leases)

## Context

Almost every platform has to send transactional email: verify an address, reset a
password, accept an invitation, notify an actor. Seiva has no mail capability at
all today — so the one consumer that needs it, delonix-meet, wires `lettre` by
hand, builds its own templates, and sends **inline inside the request**, which
couples a user-facing latency to a third-party SMTP relay that may be slow or
down. That is exactly the shape that should be a framework primitive: a port the
application codes against, an SMTP adapter behind a feature, and a send that
never blocks the request.

The forces:

- **Port-shaped, adapter-free core.** The application must depend on a `Mailer`
  trait (like every other port, ADR 0002), never on `lettre` directly. The SMTP
  wire, the provider, the credentials are an adapter concern composed at the root.
  A service that sends no mail links no SMTP stack and pays nothing.
- **Sending is not request work.** An SMTP handshake across the network can take
  seconds and can fail transiently. Doing it inside the request ties a login or a
  signup to a relay's health. The send must be **enqueued** and run off the
  request, on the durable job queue (ADR 0034), so the request returns at once and
  the delivery retries on its own schedule.
- **Content is policy, mechanism is horizontal.** The *shape* of sending —
  addressing, headers, MIME, TLS, templating, retry — is true for any platform.
  The *text* of the "verify your address" email, the sender identities, the
  branding are the product's policy. The framework carries the first and injects
  the second.
- **Header injection is a real attack.** A `name` or `subject` built from user
  input that contains `\r\n` can inject extra headers (a hidden `Bcc:`, a forged
  `From:`). The adapter must reject control characters in every header-bound field
  before a message is ever built.
- **Deliverability and transport security are not optional.** TLS to the relay is
  mandatory (STARTTLS or implicit), and the product needs DKIM/SPF/DMARC awareness
  — at minimum a configured signing identity and optional DNS/MX pre-checks — or
  its mail lands in spam. The framework exposes these as config, not as surprises.

## Decision

Add a new workspace member **`seiva-mail`** — data-layer-free, feature-gated,
depending on the `Mailer` port and on `seiva-jobs` (ADR 0034) for async send.

- **`Mailer`** — the port: `async fn send(&self, message: &Mail) -> MailResult<()>`.
  `Mail` is a validated value (envelope `from`/`to`/`cc`/`bcc`, `subject`, a
  text **and** HTML body, optional attachments, custom headers). Construction
  **rejects CR/LF and control characters** in every header-bound field, so a
  header-injection payload never becomes a message.
- **Adapters, composed at the root:**
  - **`SmtpMailer`** (`lettre` feature) — a pooled SMTP transport. **TLS is
    required**: implicit TLS or STARTTLS, never plaintext auth; relay
    authentication (user/password or token) from 12-factor config. A bounded
    **connection pool** amortises the handshake across sends.
  - **`ConsoleMailer`** / **`MemoryMailer`** — the dev/test doubles: render the
    message to stdout or capture it for assertions, so no module needs a live
    relay to be exercised (the ADR 0002 doubles rule).
- **Templating** — a small, product-owned template registry (verification,
  recovery, invitation…) rendering text+HTML from typed context. The engine is
  the mechanism; the templates and copy are the product's policy, overridable per
  tenant. Rendered output is HTML-escaped by default.
- **Asynchronous send via `seiva-jobs`** — the application calls a thin
  `enqueue_mail(message)` that persists a `SendMail` job and returns immediately.
  A worker claims it, renders, and calls the `Mailer`; a transient failure retries
  with bounded backoff and lands in the dead-letter queue after the cap (ADR 0034).
  A synchronous `send` is available for the rare caller that must block.
- **Deliverability awareness** — config for the signing identity (DKIM selector),
  the envelope sender, and **optional DNS/MX pre-checks** before enqueue (a bad
  recipient domain fails fast instead of churning retries). Outbound MX lookups and
  any webhook/callback go through the egress guard (ADR 0045), never a raw socket.
- **Rate limiting** — a per-tenant send budget (reusing `seiva-ratelimit`,
  ADR 0015) caps a compromised or looping caller before it burns the relay's
  reputation.

`tokio` enters with `default-features = false`; no runtime is linked into the
library. `lettre` and the DNS checks are optional features.

## Alternatives considered

- **Call `lettre` directly from each module.** Rejected: it welds the application
  to a transport, re-derives header-safety and templating in every product, and —
  worst — sends inline, coupling request latency to the relay. The port + async
  send is the whole point.
- **Send synchronously inside the request.** Rejected: an SMTP stall becomes a
  user-visible stall and a transient relay failure becomes a lost email. Enqueue +
  retry on the durable queue is strictly better; a synchronous path stays for the
  rare must-block caller.
- **Ship a full templating DSL in the framework.** Rejected: copy, layout and
  branding are policy. A thin registry over a standard engine keeps the
  mechanism-vs-policy line; the product owns the templates.
- **A hosted-provider SDK (SES/SendGrid) as the core.** Rejected as the default:
  SMTP is the sovereign, provider-neutral floor. A provider adapter is a legitimate
  *additional* `Mailer` impl, not the base.

## Consequences

- **Performance.** Sending runs **off the request** on the job queue, so a login
  or signup never waits on SMTP; a pooled SMTP transport amortises the TLS
  handshake across messages; the crate links no runtime and is zero-cost when a
  service sends no mail.
- **Security.** TLS to the relay is mandatory (no plaintext auth); every
  header-bound field rejects CR/LF, closing header injection; bodies are
  HTML-escaped; a per-tenant rate limit caps abuse; MX lookups and callbacks pass
  through the egress/SSRF guard (ADR 0045); credentials come from config and are
  never logged.
- **Resilience.** Delivery is a durable job (ADR 0034) with bounded-backoff retry
  and a dead-letter queue, so a transient relay outage is survived, not lost; send
  timeouts bound a stalled handshake; a secondary relay can be configured as a
  provider fallback.
- delonix-meet deletes its hand-rolled `lettre` wiring and inline sends, keeping
  only its email copy and sender identities as policy; every future platform gets
  transactional mail by depending on one crate.

## Implementation status (measured 2026-12-16)

**Built in part.** The message, the port, the asynchronous send and the
per-tenant send budget are in the workspace as `seiva-mail`; the transport is
not.

What is built:

- **`Mail`** — the validated message, with `Address`, `Attachment` and a builder.
  Every header-bound field refuses CR/LF and every other control character at
  construction, the message owns its own envelope headers (`Bcc`, `From`, `To`,
  `Cc`, `Subject`, `Reply-To`, `Sender`, `MIME-Version`, `Content-Type`,
  `Content-Transfer-Encoding`) so a caller cannot set one, an attachment filename
  is header-bound too, and a refused address is **not** echoed back in the error.
  `Mail`'s own `Debug` prints the envelope and the sizes, never the bodies or a
  header value: the body of a transactional email is the one-time code.
- **`Mailer`** — the port, object-safe, with a blanket impl for `Arc<T>`.
- **The asynchronous send** — `enqueue_mail` persists the message as a
  `seiva.mail.send` job on the ADR 0034 queue and returns without opening a
  socket, and `MailJobHandler` is a plain `seiva_jobs::JobHandler` that delivers
  it from the worker pass a product already runs. The payload is **not trusted
  because it came off our own queue**: `TryFrom<MailWire> for Mail` re-runs the
  whole validation, so a payload edited to carry a `Bcc` is dead-lettered at the
  worker and never handed to a transport.
- **`MemoryMailer` / `ConsoleMailer`** behind the `testing` feature, with a
  failure injector that picks transient from permanent.
- **The per-tenant send budget** — `SendCap` spends one unit of ADR 0015's
  `RateLimitStore` port per message, keyed `mail:send:{tenant}` off
  `Mail::scope()`, and `Outbox` charges it **at admission, before the job is
  written**. Three things follow from charging there rather than at delivery:
  a refused message leaves nothing in the queue for a worker to find, a looping
  caller is stopped before it fills the queue, and a relay having a bad ten
  minutes does not spend a tenant's whole window on retries of one message — a
  test drives a real `job_pass` retry cycle and asserts the limiter saw exactly
  one call. The tenant is read off the message, so no argument lets a caller
  charge somebody else's budget or dodge its own, and `Scope::Global` is counted
  apart from every tenant.
- **A store that cannot be reached sends the message anyway**, which is the
  `RateLimitStore` documentation's own default and the **opposite** of what
  `seiva-auth-mfa` does with the same port. That is deliberate, not an
  inconsistency: a password-reset mail not sent because Redis blinked locks a
  real person out of a real account, while an unthrottled window on a six-digit
  code makes it brute-forceable. A deployment that would rather hold mail sets
  `BudgetOnError::Refuse`; a limiter that *answers* "over budget" is reachable
  and is believed under either policy.
- 47 tests and two doc tests, including the real `seiva_worker::run_worker`
  draining five mail jobs through `job_pass`.

What is **not** built, and what that means for a deployment composed as it stands:

- **There is no SMTP transport.** `lettre` still appears **zero** times in
  `Cargo.lock`. `SmtpMailer`, mandatory TLS, the connection pool and relay
  authentication are the next slice, so **a deployment composed as-is sends
  nothing**: the message is validated, enqueued, claimed and handed to a mailer
  that remembers it.
- **The queue itself has no durable backend yet** (ADR 0034's own implementation
  status). A mail job does not survive a restart, so the "retries on its own
  schedule" consequence is true of the code and not yet of a deployment.
- **The send budget is optional, and `enqueue_mail` is still public.** A product
  that calls `enqueue_mail` directly, as the existing tests do, bypasses the cap
  entirely; only an `Outbox` built `with_cap` charges anything. Making the cap
  mandatory means `Outbox::new` taking a `SendCap` and `enqueue_mail` becoming
  private, which is a breaking change to a published crate: it needs the
  `semver-breaking` label and a major bump, and **whether to pay that is the
  owner's call.**
- **The budget counts messages per tenant, and nothing else.** There is no
  per-recipient and no per-destination-domain budget, so one tenant inside its
  own budget can still point every message of it at one mailbox or one domain —
  which is what a relay's abuse desk measures. There is also no budget on
  attachment bytes.
- **Nothing reports the budget to the caller.** There is no header, no
  `Retry-After` on an HTTP surface and no metric: `SendError::OverBudget`
  carries `retry_after`, and a product has to surface it itself.
- No template registry, no DKIM selector or envelope-sender config, no DNS/MX
  pre-check, no egress-guard (ADR 0045) path for those lookups, no provider
  fallback, no HTML escaping of a rendered body — all of which this Decision
  names, and none of which exists.

The status is therefore **Accepted, built in part**: the shape an application
codes against is real and proved, the delivery is not.
