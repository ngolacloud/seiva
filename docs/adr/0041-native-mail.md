# ADR 0041 — Native mail: a `Mailer` port with an SMTP adapter and asynchronous send

- Status: Accepted (2026-12-19; built in part — the DNS/MX pre-check now has its resolver; see "Implementation status")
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
  recipient domain fails fast instead of churning retries). The addresses an MX
  resolves to go through the egress guard (ADR 0045), and any webhook/callback
  goes through it too, never a raw socket. ("Outbound MX lookups go through the
  egress guard" is how this read until 2026-12-19, and it was unimplementable as
  written: a DNS *query* goes to a resolver at `127.0.0.53` or on a `10.x`, both
  of which the guard blocks. What the guard can check — and now does — is the
  address the lookup came back with.)
- **Rate limiting** — a per-tenant send budget (reusing `seiva-ratelimit`,
  ADR 0015) caps a compromised or looping caller before it burns the relay's
  reputation.

`tokio` enters with `default-features = false`; no runtime is linked into the
library. `lettre` lives in an adapter crate of its own, and so does the DNS
resolver.

**Corrected 2026-12-19.** This paragraph used to end "`lettre` and the DNS checks
are optional features", which contradicted its own first sentence: a real
resolver (`hickory-resolver` pulls `tokio` with live features, `moka`,
`parking_lot` and a platform crate per operating system) linked behind a feature
on `seiva-mail` *is* a runtime in the library, and it would land in the six
separate lockfiles that hold this crate in their graph. The owner chose the
house shape instead (2026-12-19): the resolver is an excluded adapter crate with
its own lockfile and CI job, as `seiva-mail-smtp` is for `lettre`, and
`seiva-mail` carries the port and the double.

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
  HTML-escaped; a per-tenant rate limit caps abuse; the addresses an MX resolves
  to, and every callback, pass through the egress/SSRF guard (ADR 0045);
  credentials come from config and are never logged.
- **Resilience.** Delivery is a durable job (ADR 0034) with bounded-backoff retry
  and a dead-letter queue, so a transient relay outage is survived, not lost; send
  timeouts bound a stalled handshake; a secondary relay can be configured as a
  provider fallback.
- delonix-meet deletes its hand-rolled `lettre` wiring and inline sends, keeping
  only its email copy and sender identities as policy; every future platform gets
  transactional mail by depending on one crate.

## Implementation status (measured 2026-12-19)

**Built in part.** The message, the port, the asynchronous send and the
per-tenant send budget are in the workspace as `seiva-mail`, and since 2026-12-18
the SMTP transport is in `crates/seiva-mail-smtp`, outside it, and the template
registry is in `crates/seiva-mail-templates`, inside it. **A composed deployment
now renders, signs, sends and says where the bounces go.** Since 2026-12-19 the
DNS/MX pre-check has its **port and its policy** in `seiva-mail` and its
**resolver** in `crates/seiva-mail-dns`, outside the workspace, so a pre-check
configured today actually resolves.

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
- **`SmtpMailer`** — the pooled SMTP transport, in `seiva-mail-smtp`. **TLS is
  not a setting**: there is no plaintext constructor, only `implicit_tls` (TLS
  from the first byte, usually 465) and `starttls` (`STARTTLS` **required**, so a
  relay that answers an `EHLO` without it is refused rather than quietly
  continuing in the clear, usually 587). There is no switch that skips
  certificate or hostname verification either — an internal relay with a private
  CA is served by `root_certificate_pem`, which **adds** a trust anchor rather
  than removing the check — and credentials are only ever bound to a transport
  that cannot open an unencrypted connection. The built mailer's `Debug` prints
  the relay and nothing else, because the transport holds the relay password.
- **The transport is a crate, not the `lettre` feature this Decision names.**
  `seiva-mail` is a default workspace member, and an optional dependency on a
  member writes `lettre` and its whole encoder tree into the root `Cargo.lock`,
  where the `check` job's `--all-features` build then compiles it on every pull
  request — which is the cost this ADR's "a service that sends no mail links
  nothing" exists to avoid. So the
  transport follows the house pattern for live adapters (`seiva-ratelimit-redis`,
  `seiva-jobs-sqlx`, `seiva-rag-pgvector`, `seiva-llm-reqwest`): a crate excluded
  from the workspace, with its own lockfile and its own CI job. The root lockfile
  still has **zero** occurrences of `lettre`.
- **The transient/permanent classification, measured against real replies.**
  `MailJobHandler` spends an attempt on a transient failure and dead-letters
  everything else, so getting this wrong is expensive in both directions: a 5xx
  treated as transient retries a message five times against a relay that will
  never take it, and a 4xx treated as permanent dead-letters a message because
  the relay was busy for a second. A 4xx reply, a timeout, a dropped connection
  and a refused connection are transient; a 5xx reply and a message `lettre`
  itself refuses are not. A refused message is reported as a non-transient
  `MailError::Transport` and deliberately **not** as `MailError::Payload`, which
  means the job payload failed to deserialise.
- **The relay never reads a `Bcc`.** `lettre` drops the header once it has built
  the envelope from it, and nothing here calls `keep_bcc`, so a blind recipient
  is in `RCPT TO` and absent from the message — proved by reading the bytes the
  relay received, not by trusting the library.
- **38 tests and one doc test over a real SMTP conversation.** The test relay is
  a TLS listener compiled into the test binary, with a CA and a leaf certificate
  minted per run, speaking real SMTP (`EHLO`, `AUTH`, `MAIL FROM`, `RCPT TO`,
  `DATA`, `RSET`, `NOOP`, `QUIT`). It needs no service and no environment
  variable, so every test runs on every machine and there is no skip to mistake
  for a pass. Three of them drive the whole chain a deployment composes —
  `enqueue_mail`, `job_pass`, `SmtpMailer`, the relay — and assert that three
  messages arrive, that a `451` comes back as one *retried* job with nothing
  delivered, and that a `550` is one *dead* job on the first attempt. Fifty probes
  have been run against the finished code — each one a deliberate break, to see
  whether a test says so — and forty-seven bite. The three that survive are each
  named below.
- **The two pool tests wait for the pool to settle, and that is not a timing
  hack.** `lettre`'s `PooledConnection` returns its connection to the pool from a
  task its `Drop` **spawns**, so `send` returns before the connection is back; a
  `send` that beats that task opens a new connection, and when the pool is at
  `max_size` the newcomer wins and the older connection is aborted. A test that
  counts connections without waiting is therefore asserting the scheduler — which
  it got away with until CI run 50404275052, where five sequential sends through a
  pool of one opened two connections and reddened a change that touched neither
  the pool nor the transport. Confirmed deliberately afterwards: on a
  single-threaded runtime, without the wait, it opens two connections **every**
  time. The claim itself is unchanged and still bites — a pool told to keep
  nothing fails both tests, and a pool that ignores `pool_size` and keeps one
  fails the second.
- **The envelope sender** — `envelope_sender` sets the platform's `MAIL FROM`,
  `envelope_sender_for` gives one tenant its own, and the choice is made on the
  same three-way rule as the signing identity: the tenant's displaces the
  platform's, a tenant without one keeps the platform's, and `Scope::Global` is
  the platform's. With neither configured the envelope is derived from the
  message's own `From`, so every deployment that has not thought about bounces
  keeps working exactly as it did — which one test asserts, because that is the
  path almost everybody is on.
  - **The envelope is not a header, and that is the point.** SPF authenticates
    the *envelope's* domain, and DMARC passes when either SPF or DKIM aligns with
    the `From` domain. So the platform's envelope under a tenant's `From` is an
    ordinary passing configuration, provided the tenant's mail is signed as the
    tenant — which the slice before this one built. A tenant's own envelope buys
    them their own bounces and costs them an SPF record authorising the relay;
    without that record it makes delivery *worse*, so not configuring one is a
    sensible answer and is written into the documentation as one.
  - **`MAIL FROM:<>` is available and separate.** `EnvelopeSender::null` is the
    null reverse path of RFC 5321 §4.5.5 — "this is itself a notification, do not
    bounce it", which is what stops two mail systems bouncing at each other
    forever. It is a method of its own rather than an empty string, so it cannot
    be reached by accident; nothing stops it being used for ordinary mail, and a
    relay may refuse that.
  - **Forcing an envelope replaces all of it, the recipients included.** The
    forward path is rebuilt from `To`, `Cc` and `Bcc` together. Leave `Bcc` out
    and a blind recipient silently stops receiving the message while every
    assertion about the *headers* still passes, so one test sends to all three,
    counts `RCPT TO`, and then checks the `Bcc` header is still gone. Two probes
    cover exactly that mistake and both bite.
  - **An address `lettre` would refuse is a start-up failure naming it.**
    `seiva-mail`'s `Address` demands `local@domain` with no control character, no
    whitespace and no empty label; `lettre` also refuses a domain starting with a
    hyphen or carrying a character a domain may not. An envelope sender is not a
    secret — every relay in the path logs it — so the error names it, which is how
    a typo gets found.
- **The signature (DKIM)** — `dkim` gives the platform a signing identity, and
  `dkim_for` gives one tenant its own, which signs that tenant's mail in place of
  the platform's. A tenant without one keeps the platform's identity rather than
  going out unsigned, and a `Scope::Global` message is the platform's by
  definition; with neither configured nothing is signed, which is what a
  deployment whose relay signs on submission wants. The identity comes off the
  message's own scope, so no argument lets a caller sign as somebody else — the
  same rule the budget already follows. Four decisions carry the slice:
  - **Per tenant, with the platform as the fallback.** A receiver's DMARC check
    aligns the signature's domain against the `From` domain, so a tenant sending
    as their own domain needs `d=` to be their domain. The cost is a key and a DNS
    record per tenant, and the fallback is what keeps a tenant who has neither
    from losing a signature altogether. Proved by one test that sends three
    messages — a tenant with an identity, a tenant without, and a global one — and
    reads `d=` and `s=` off each.
  - **The key is parsed when the mailer is built.** A key that is not a key is a
    start-up failure naming the selector and the domain, rather than a message
    that dies on its third attempt with nothing in the log to say why. Both
    algorithms are tested, because they fail on different lines.
  - **An RSA key shorter than 1024 bits is refused.** RFC 8301 says a signer uses
    at least that, and a receiver that follows it treats a shorter signature as
    *no* signature: the mail is accepted here and fails DMARC at the far end for a
    reason nothing on this side records. `lettre` parses the key and then hides
    it, so the transport reads the PEM once itself, for the length, and throws it
    away.
  - **Nothing prints the key.** Not the identity's `Debug`, not the builder's, not
    the mailer's, and not the error. The builder's `Debug` was **derived** until
    this slice, which means it printed the relay password too — a pre-existing
    leak this found and closed, and the reason it matters is that a builder is
    what configuration code holds and logs.
- **The template registry** — `MailTemplates` holds named `TemplateSet`s (a
  subject, a text body, an optional HTML body), compiles them when they are
  registered so a syntax error is a start-up failure and not a first-send one, and
  renders one against anything `Serialize` into a `Rendered` the caller turns into
  a `Mail`. Three decisions carry the whole slice, and each is proved by a test
  that fails if it is reversed:
  - **The HTML part is escaped and the text part is not.** A display name of
    `<script>…</script>` arrives as text in a client that renders HTML, and the
    same name arrives byte for byte in the plain-text body — because a text body
    reading `Ana &amp; Co` is a bug, not a defence. The escaping follows the
    *part*, not the product's name for the template, so a template called
    `welcome.html` does not get its text body escaped. Measured while proving it:
    the engine escapes `/` as `&#x2f;` too, so a URL in an `href` reaches the
    message as `https:&#x2f;&#x2f;…`, which the client decodes back.
  - **A value the context does not carry fails the render.** The engine runs
    strict, so `{{ link }}` against a context with no `link` dead-letters the job
    instead of sending a verification email whose button does nothing — the
    failure mode where the queue reports success and the recipient asks support.
  - **No error and no `Debug` form carries the context.** `minijinja`'s own error
    prints "Referenced variables" with their values under `{:?}` — measured, not
    assumed — so `TemplateError` holds the kind, the template's name and the
    line, and never that error; `Rendered`'s `Debug` prints lengths. The body of
    a transactional email is the one-time code, which is the line `Mail` already
    draws.

  A tenant's set shadows the default for that tenant alone and every other tenant
  keeps the default, while `Scope::Global` always takes the default. The registry
  keys a tenant's set with U+0001, a name cannot contain it, and a name cannot
  contain a control character either — a pair, because a separator moved to
  ordinary punctuation would let a *default* template named `acme:verify` answer
  acme's lookup for `verify`. 16 tests and one doc test; of 19 probes against the
  finished code, 18 bite.
- **The registry is a crate, not a feature.** Like the transport, and for the
  port's own reason: an application codes against `Mailer` and `Mail`, and a
  service that renders no template should not carry an engine in order to depend
  on them. Unlike the transport it is a workspace **member**, because the cost
  was measured rather than assumed: `minijinja` 3 with its `serde` feature
  resolves to exactly one package the workspace did not already have, declares
  `rust-version = "1.70"` so the 1.88 floor is untouched, and is Apache-2.0. No
  new CI job either — `check` already formats, lints, tests and documents every
  member.
- **Three things the relay settled that reading the library would not have.**
  `pool_size` is **not** a ceiling on connections in flight: a burst wider than
  the pool opens as many connections as it needs, and the number decides how many
  survive the burst, so the test that proves the knob is read at all had to be
  about the *second* burst. A relay whose certificate cannot be verified is
  reported as a **connection** failure and is therefore **transient**, which
  means a missing trust anchor costs the whole retry budget before the message is
  dead-lettered — the right answer while an operator is fixing it, the wrong one
  if nobody is; it is pinned by a test so a change in it is visible. And
  `lettre`'s own `timeout` did **not** end a handshake deadlock: a probe that
  pointed an implicit-TLS client at a `STARTTLS` relay hung both sides for 36
  minutes with a 10-second timeout configured, which is why the test relay now
  bounds its own side of a connection.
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
- **The DNS/MX pre-check's port and policy** (2026-12-19), in
  `crates/seiva-mail/src/precheck.rs`: `MxPreCheck` — object-safe, so a
  composition root swaps the resolver for a double without a rebuild —
  `DomainVerdict`, `check_recipients`, and `enqueue_mail_checked`, which runs the
  check and enqueues only if nothing was refused. `enqueue_mail` is unchanged, so
  the check stays optional in the Decision's own words. Three shapes carry it,
  and the owner decided each on 2026-12-19:

  - **A domain with no `MX` still accepts mail.** RFC 5321 §5.1 makes the
    `A`/`AAAA` record the implicit exchanger, so `DomainVerdict` has no "no MX"
    state. A pre-check that demanded an `MX` would silently refuse every domain
    publishing only an address record, and the refusal would look like a typo.
  - **A lookup that did not answer is not a "no"** — `DomainVerdict::Unknown`,
    and the message goes through. The durable queue of ADR 0034 is the thing
    built to survive a transient failure, so a `SERVFAIL` belongs there and not
    in the caller's request. The cost is stated rather than hidden: the
    pre-check is **fail-open**, so a dead resolver answers `Unknown` for
    everything and is a pre-check that is off.
  - **One bad domain refuses the whole message**, naming it. Not "drop the bad
    recipients and send to the rest": a caller told nothing went wrong would
    believe all of them were told. Naming the *domain* is safe where naming a
    mailbox would not be — the account-enumeration rule `public_reason` enforces
    is about addresses, and a domain's existence is public DNS.


- **The resolver behind it: `seiva-mail-dns`** (2026-12-19). An excluded adapter
  crate with its own lockfile and CI job — the shape the owner chose, and the
  shape `seiva-mail-smtp` already has for `lettre`. `DnsPreCheck` reads the
  system resolver configuration and implements `MxPreCheck` over
  `hickory-resolver`. Twenty-three unit tests and four against the real resolver,
  and fifteen probes — all fifteen bite, each killing between one and six tests.
  - **The error mapping is the whole adapter**, and the previous entry in this
    section got it wrong: it said "`NXDOMAIN` **and a name with no records** are
    `Undeliverable`", which contradicts this ADR's own first decision two bullets
    up. A name with no `MX` is the RFC 5321 §5.1 implicit-exchanger case and the
    check goes on to the address records. What is built, and what the three unit
    tests on `no_answer` pin: `NXDOMAIN` → `Undeliverable`; `NODATA` → fall back
    to `A`/`AAAA`; `SERVFAIL`, `REFUSED`, a timeout, no connection →
    `Unknown`. The two that matter arrive as the **same** error shape and differ
    only by response code, so reading the shape and not the code is exactly the
    mistake the old sentence described.
  - **A null `MX` is honoured, and only when it is alone.** RFC 7505: a single
    `MX` at the root means "this domain accepts no mail", and that is
    `Undeliverable` at the cost of one query and no address lookup. A null `MX`
    *beside* a real one is forbidden by RFC 7505 §3, so the zone is broken, and a
    broken zone is not a statement — the real exchanger wins. One test each way.
  - **The exchangers are tried lowest preference first**, like a relay, because
    the order shows up in the verdict: a backup exchanger resolving inside must be
    refused whether it was asked first or last. The sort is stable, so equal
    preferences keep the answer's own order rather than gaining an alphabetical
    one DNS never gave.
  - **The egress guard is part of the verdict** — the owner's decision. Every
    address an exchanger resolves to goes through `EgressPolicy::check_ip`, and
    one blocked address makes the domain `Undeliverable`. Without it, an attacker
    who controls a recipient domain's DNS gets the framework to open SMTP to an
    address inside the deployment. The trade is accepted and stated: a deployment
    whose internal relay answers on `10.x` will have mail to that domain refused,
    and the alternative — an "except this one" switch — is how a guard becomes a
    suggestion. Only `check_ip` is used, so this does not depend on ADR 0045's
    resolve-and-pin slice.
  - **The live tests need no network.** `localhost` comes from `/etc/hosts`, and
    a reserved `.invalid` name is answered from `hickory-proto`'s RFC 6761 table;
    both are deterministic with egress blocked. The `localhost` one is the owner's
    decision end to end with nothing simulated — a real `Mail`, the real port, the
    real resolver, the real guard, and the real queue the refused message never
    reaches — and the probe that makes every lookup failure `Unknown` kills it,
    which is what proves the implicit-MX fallback really runs against a real
    resolver rather than only against a table.
  - **One dependency is there for a feature and not for a line of code.**
    `hickory-proto` and `hickory-resolver` both take `once_cell` with
    `default-features = false, features = ["critical-section"]`, and once_cell
    then needs a `critical-section` implementation that nothing in this small
    graph provides. In the root workspace some other crate enables once_cell's
    `std` and feature unification hides it — which is precisely the unification an
    excluded crate with its own lockfile gives up. Measured, not guessed: the lib
    tests linked and the first test that built a resolver failed with
    `undefined symbol: _critical_section_1_0_acquire`. The fix is one line asking
    for `once_cell/std`, and it adds no package.
  - **`cargo tree --workspace -e normal | grep -c hickory` is still 0.** The root
    lockfile carries `hickory-resolver` transitively through `async-rs`, outside
    the normal graph, and this crate is how it stays outside it. Its CI job takes
    the pull-request check count from 23 to 24.

- **The relay host is checked at start-up, and warned about** (2026-12-19).
  `relay_host_warning` in `crates/seiva-mail-smtp` asks `seiva-egress`
  `check_host` about the configured relay, and `build` emits one
  `tracing::warn!` if the shared guard would refuse it. **Never a refusal** —
  the owner's decision, because an internal relay on `10.0.0.25` or
  `smtp.internal` is a legitimate deployment and, in fact, the common one; a
  guard that refused to send through it would be breaking the thing it guards.
  Eight tests, and eleven probes across the two crates — all eleven bite.
  - **The decision is not a preference, and there is a number for it.** The probe
    that turns the warning into a refusal kills **35** of this crate's 47 tests,
    because its test relay is a TLS listener on `localhost` and `localhost` is
    the first thing the guard refuses. A guard that stopped the crate's own
    proofs from running is a fair model of what it would do to a deployment.
  - **The asymmetry with the recipient's side is the point.** A blocked address
    behind a *recipient's* exchanger is `Undeliverable`, because there the DNS is
    the attacker's to write. A blocked *relay* host is a log line, because the
    relay is the deployment's own choice and no attacker picked it. Writing that
    down is cheaper than rediscovering why the two paths differ.
  - **The hard test is the absence**, and an absence passes with the feature
    deleted — so the warning is read rather than claimed. A `tracing` layer
    collects the events and the tests assert on them: one warning for a blocked
    relay, naming the relay and the guard; **none** for a public one, which is
    the control; two for two mailers, which is what says the check is at start-up
    and not on the send path.
  - **A port written into the host field is `Unparseable`, and is warned about
    too.** `lettre` takes the port separately, so `relay.example.com:587` there
    is a configuration mistake that fails to connect for a reason no log on this
    side would otherwise record.
  - An **empty** host is still a refusal — `ConfigError::EmptyHost`, as before —
    and gets no warning beside it, because the refusal is already the message.
  - This is the crate's **first** logging of any kind. It had none until now,
    which was defensible for a transport that returns its errors; the relay check
    is deliberately not an error, so a log line is the only place it can go.
    `tracing-subscriber` is a dev-dependency, with `default-features = false` and
    two features, because the test collects events into a `Vec` and writes nothing
    to a terminal: measured, that keeps `nu-ansi-term` and `tracing-log` out of
    this crate's lockfile.

  One domain is one lookup: the recipients fold to distinct domains, lowercased.
  Measured while writing it, and worth not rediscovering: `Address::new`
  **refuses** a domain ending in a root dot, so `normalise_domain`'s dot-trim can
  never fire on a domain that came from an `Address` — a test pins that refusal,
  so relaxing `check_address` later surfaces here.
- 62 tests and two doc tests (corrected 2026-12-19 from 47, which this slice's
  15 made stale), including the real `seiva_worker::run_worker` draining five
  mail jobs through `job_pass`. Eleven probes against the pre-check, all eleven
  biting between one and four tests; five of them kill exactly one test each —
  the one written for them, so nothing else held those properties.

What is **not** built, and what that means for a deployment composed as it stands:

- **The transport is proved against our own relay, not against a provider.**
  The test relay is a real TLS listener speaking real SMTP, so it proves our side
  of the protocol: the handshake, the refusal when `STARTTLS` is absent, the
  refusal of a certificate nothing trusts, that the credentials are never offered
  in the clear, and the exact bytes of the message. It proves **nothing** about
  interoperability — not SES, SendGrid or a Postfix relay; not `PIPELINING`,
  `8BITMIME` or `SMTPUTF8` negotiation; not DSNs, bounces or what a provider's
  filter does with our MIME tree. The first send against a real provider is still
  a first.
- **A canned third-party relay was tried and set aside.** The obvious candidate's
  bundled certificate carries no `subjectAltName`, so no current verifier can
  accept it and testing against it would have meant building the one switch this
  adapter must not have. That is why the relay is ours and the certificate is
  minted per run.
- **One refused recipient refuses the whole message.** A send is one `Mailer`
  call for one `Mail`, so a `550` on the third of five recipients dead-letters
  the message and the other four never receive it. Splitting a message per
  recipient, or reading a per-recipient response, is not in the port's shape and
  is not done here.
- **No store for a tenant's templates.** `register_for` takes a set in memory,
  so a tenant's copy is whatever the composition root registered at start-up.
  Letting a tenant *edit* its own copy needs a store, a validation pass at write
  time and an answer to who may change the text of a password-reset mail — none
  of which exists, and the last of which is a decision rather than a slice.
- **The registry renders; it does not build the message.** A product writes the
  three lines that put a `Rendered` into `Mail::builder`, and that is deliberate
  — the subject is a constructor argument, so a helper could not set it without
  taking the envelope too, and `Mail` must stay the one choke point. The cost is
  that those three lines are copied per product.
- **Nothing renders a layout.** There is no shared wrapper, no per-tenant
  branding block and no inlining of CSS, which every mail client needs and none
  of which the engine does by itself. A product that wants one writes it into
  each HTML template, or registers one template that `include`s another — which
  works, and which nothing here tests.
- **Three assertions no test makes.** `is_client` — `lettre` refusing on its own
  behalf, a required extension the relay does not offer, an `AUTH` with nothing
  configured — is classified as permanent, and no relay this suite can build
  provokes it, so the clause is reasoned and not measured. A pool ceiling *above*
  the burst cannot be told apart from any other ceiling above it. And the built
  mailer's `Debug` is proved to omit the password, which is the property that
  matters; that it omits everything but the relay is a choice no test defends.
- **Nothing reports a send to observability.** The transport emits no metric and
  opens no span, so relay latency, the pool's hit rate and the transient/permanent
  split are invisible to ADR 0010's instruments. The only trace of a failed send
  is the job the queue retried or dead-lettered.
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
- **Nothing verifies a signature, here or anywhere.** Verifying means fetching
  the public key from `<selector>._domainkey.<domain>` and checking the header
  hash against it, and this suite publishes no DNS: the first real verification of
  a Seiva signature is a receiver's. The tests recompute `bh=` — the half that
  covers the message — from the bytes the relay kept, and stop at the *length* of
  `b=`, 64 bytes for Ed25519 and 128 for a 1024-bit RSA key. The reason they stop
  there is worth recording: `lettre` hashes the `DKIM-Signature` header folded for
  an empty `b=` and writes it folded for a full one, so reconstructing what was
  signed from the wire would mean reproducing `lettre`'s line breaks, and a test
  that did that would be measuring the library's folding rather than Seiva's
  signing.
- **Nothing publishes or rotates a key.** The DNS record is written by hand, the
  selector is rotated by hand, and where a tenant's private key lives is the
  deployment's problem — the transport takes a string from config and never writes
  one anywhere. Signing per tenant means one private key per tenant, which is the
  real cost of the decision above.
- **Nothing reads a bounce.** The envelope says where a bounce goes; nothing
  here receives one, parses one, or suppresses an address that has bounced.
  Without that, a bounce address is a mailbox somebody checks by hand, and a
  recipient that no longer exists is retried as if nothing happened — which is
  what a relay's abuse desk measures.
- **The envelope is per tenant, never per message.** There is no VERP and no
  per-recipient reverse path, so a bounce cannot be traced back to the message
  that caused it without reading its body. That is the thing a bounce *parser*
  would want, and it is a slice of its own.
- **Nothing checks or publishes SPF.** The transport takes a domain and sends
  with it. Whether that domain's SPF record authorises the relay is the
  deployment's to arrange and nothing here measures it, so a misconfigured
  envelope is quieter than no envelope at all.
- **Nothing wires the pre-check in by default.** `seiva-mail-dns` exists and a
  deployment that constructs it gets the check; a deployment that does not still
  calls `enqueue_mail` and asks DNS nothing. That is the Decision's own
  "optional", so it is a gap only in the sense that no composition root in this
  repository composes one — there is no mail service here to compose.
- No provider fallback — which this Decision names and which does not exist.

The status is therefore **Accepted, built in part**: the shape an application
codes against is real and proved, the delivery is not.
