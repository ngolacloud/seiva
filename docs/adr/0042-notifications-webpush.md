# ADR 0042 — Native notifications: a multi-channel hub with in-app, Web Push and email, fed by the event bus

- Status: Accepted (2026-12-16; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0021 (in-process event bus and choreography), ADR 0031 (native real-time), ADR 0034 (durable job queue + leases), ADR 0041 (native mail)

## Context

"Something happened — tell the user." That sentence recurs in every platform: an
invitation arrives, a meeting is about to start, a mention is made, an export is
ready. The pieces to deliver it now exist in Seiva separately — the event bus
(ADR 0021) says *what happened*, real-time (ADR 0031) can push in-app, mail
(ADR 0041) can email — but nothing ties them into a single **notification** with
a store, per-user preferences, and delivery across channels. delonix-meet builds
this by hand per feature, so a "you were invited" is wired three different ways.
The hub that fans one domain event out to the right channels, respecting the
user's choices, is horizontal and belongs in the framework.

The forces:

- **One notification, many channels.** A notification is a first-class record
  (type, actor, subject, payload, read/unread), not an ephemeral push. It is
  stored for the in-app inbox **and** delivered out-of-band to the channels the
  user opted into: in-app (via ADR 0031), Web Push, email (via ADR 0041). The
  record is the source of truth; the channels are deliveries of it.
- **Fed by the bus, not by call-sites.** A module that places an order should not
  know how notifications are delivered. It publishes its domain event (ADR 0021);
  a notification subscriber maps the event to a notification and fans it out. This
  keeps the producer ignorant of delivery — the choreography principle.
- **User preferences are policy, delivery is mechanism.** *Whether* a user wants
  email for mentions is the user's choice; *how* an email is sent is the framework's
  job. The hub stores preferences per user per notification-type and honours them;
  the product defines the types and their defaults.
- **Web Push is a protocol, not a vibe.** It has a real spec: a subscription
  (`endpoint` + `p256dh` + `auth` keys) obtained in the browser, a payload
  **encrypted** to those keys (`aes128gcm`, RFC 8291), and a **VAPID** JWT
  (RFC 8292) signed with the server's key identifying the application server. The
  framework must implement this correctly, once — a hand-rolled encryption is a
  security bug waiting to happen.
- **Fan-out is off the request.** Encrypting a payload per subscription and POSTing
  to each push service is I/O that must not block the event's producer. It runs on
  the job queue (ADR 0034), batched, with retry.

## Decision

Add a new workspace member **`seiva-notifications`** — data-layer-free (a
`NotificationStore` port), feature-gated, orchestrating the existing primitives.

- **The notification model** — `Notification` (id, tenant, recipient, type,
  actor, subject, `data`, `created_at`, `read_at`) behind a `NotificationStore`
  port (in-memory double; DORM/sqlx adapter per ADR 0030). The store is the in-app
  inbox: list, mark-read, unread-count, all **tenant-scoped**.
- **The fan-out pipeline** — a `seiva-events` subscriber (ADR 0021) receives a
  domain event, a product-registered mapper turns it into a `Notification`, the
  store persists it, and the hub enqueues one delivery job **per opted-in channel**
  on `seiva-jobs` (ADR 0034). Producers stay ignorant of channels.
- **Channels, each an adapter:**
  - **In-app** — publishes the stored notification to the recipient's real-time
    `Topic` (ADR 0031), so an open client sees it live; the store covers offline
    clients.
  - **Web Push** — a `PushSubscriptionStore` holds `{endpoint, p256dh, auth}` per
    user/device, tenant-scoped. Delivery **encrypts** the payload with
    `aes128gcm`/RFC 8291 to the subscription keys and signs a **VAPID** JWT
    (RFC 8292). A `410 Gone`/`404` from the push service **purges** the dead
    subscription.
  - **Email** — renders and enqueues via `seiva-mail` (ADR 0041).
- **Preferences** — a `NotificationPreferences` store, per user per type per
  channel, with product-defined defaults; the fan-out consults it before enqueuing.
  An unsubscribed channel is simply not enqueued.
- **Policy the product keeps** — the notification *types*, their templates, their
  default preferences, and the event→notification mappers. The framework carries
  the store, the pipeline, the Web Push crypto, and the channel adapters.

All outbound Web Push POSTs go through the egress/SSRF guard (ADR 0045). `tokio`
enters with `default-features = false`; the Web Push and email channels are
optional features, so a service with only an in-app inbox links neither.

## Alternatives considered

- **Push directly from each call-site over real-time.** Rejected: it couples every
  producer to delivery, skips the stored inbox (offline users lose the event), and
  re-implements preferences everywhere. The bus-fed hub with a store is the point.
- **A single "notify" channel (in-app only).** Rejected: users expect email and
  browser push for things they are not looking at. Multi-channel with per-user
  preferences is the baseline expectation.
- **Hand-roll the Web Push encryption per product.** Rejected outright: RFC 8291
  `aes128gcm` and VAPID are easy to get subtly wrong, and a wrong payload cipher is
  a security defect. Implement it once, reviewed once.
- **Treat a notification as a fire-and-forget event.** Rejected: a notification is
  a durable, read/unread record the user comes back to; modelling it as an event
  loses the inbox and the read-state.

## Consequences

- **Performance.** Fan-out is **asynchronous** on the job queue, so the event's
  producer never waits on push/email I/O; deliveries are batched; the in-app
  channel rides the existing real-time hub at near-zero marginal cost; the Web Push
  and email channels are optional features.
- **Security.** Web Push payloads are **encrypted** (RFC 8291 `aes128gcm`) and
  authenticated with **VAPID** (RFC 8292); subscriptions and notifications are
  **tenant-scoped**; channels are strictly **opt-in** per user; outbound POSTs pass
  through the egress/SSRF guard (ADR 0045); no payload is logged.
- **Resilience.** Delivery is a durable job (ADR 0034) with bounded-backoff retry;
  a `410 Gone` from a push service **purges** the expired subscription so dead
  endpoints self-heal; multi-channel means one channel's outage still reaches the
  user through another and always through the stored inbox.
- delonix-meet collapses its per-feature notification wiring into event mappers +
  preferences, and gains browser push for free; every future platform gets a
  notification hub by depending on one crate.

## Implementation status (measured 2026-12-16)

**Built in part.** The inbox, the preferences, the fan-out and the live in-app
push are in the workspace as `seiva-notifications`, with a real email channel.
Web Push is not.

What is built:

- **`Notification` and `NotificationStore`** — the tenant-scoped inbox: `list`
  (newest first, bounded page), `unread_count`, `mark_read`. Every method takes a
  `Scope` **and the double applies it**: another tenant's id, and another
  recipient's id in the same tenant, both answer exactly what a missing id
  answers, so the refusal is not an oracle for which ids exist. `mark_read` is
  idempotent and does **not** move the timestamp, or an audit of when a user saw
  a notice reports the second browser tab. `Notification`'s `Debug` prints the
  envelope and never `data`, which is the product's payload — an invitation
  token, an invoice total.
- **`NotificationPreferences`, `ChannelDefaults` and `resolve_channels`** — per
  user, per type, per channel. A user's explicit override wins in **both**
  directions; the default for the type decides when there is no override;
  `Channel::InApp` is always included. The resolution is **fail-closed**: a
  preference lookup that errors returns the error instead of mailing everybody.
  The conservative default is in-app only, so nobody is mailed by accident.
- **`fan_out`** — stores once, then enqueues one delivery job per opted-in
  channel on the ADR 0034 queue. `Channel::InApp` is never enqueued: storing it
  is delivering it. A channel with no adapter is **refused**, not skipped — see
  `SupportedChannels`.
- **Replay safety** — `NewNotification::dedupe_key` takes the producer's event
  id. The store then returns the first notification rather than writing a second,
  so the id is stable and the fan-out's job key is too. Scoped to
  `(tenant, recipient, key)`, never global.
- **The email channel** (`email` feature) over ADR 0041 — a `JobHandler` that
  loads the notification **under the job's own scope, not the payload's**,
  renders it through the product's `MailRenderer`, and *enqueues* the message so
  SMTP's retries stay the mail queue's business.
- **The live in-app push** (`realtime` feature) over ADR 0031 — `fan_out_live`
  pushes a `LiveNotice` onto `notifications:{recipient}` on a `seiva-realtime`
  hub, so a reader with the page open sees the notification **arrive** instead of
  finding it when they come back. Four decisions carry the weight:
    - **The notice is the envelope and the id, never `data`.** The inbox is the
      record and the client fetches from it. `data` is the product's: an
      invitation token, an invoice total, a one-time code. `Notification`'s own
      `Debug` makes the same cut, and `LiveNotice` makes it in the type system
      rather than at a call site that could forget.
    - **The topic is per recipient, and the tenant comes from the hub.**
      `inbox_topic` is one variable segment, last, so a recipient id carrying a
      colon cannot be read as another topic — but on its own that is not
      isolation. `HubPublisher::new` therefore **takes a tenant-scoped hub and
      refuses anything else at construction**, and a product with no tenants has
      to say so by name with `single_tenant`, where a notice that turns out to
      carry a tenant is refused rather than filed on the shared topic. A test
      drives the **real** hub with two tenants whose recipient ids are both
      `bob`, subscribed to the same label, and proves only one hears it.
    - **The push happens last**, after the store and after every channel job is
      on the queue. That order is its whole failure story: a hub that refuses
      costs a reader the *arrival*, never the notification and never the email.
      The error is still returned rather than swallowed, for the reason the
      fan-out refuses an unsupported channel — a product that wired a hub and
      reaches no socket would otherwise believe its pages were live.
    - **A replay pushes the same id**, because the store returns the first
      notification. A client that upserts on the id therefore shows one entry for
      an event an at-least-once bus delivered twice, which is what makes a
      best-effort push safe to send more than once.
- 39 tests and a doc test, including the real `seiva_worker::run_worker`
  carrying three events all the way to three delivered messages — the
  notification jobs and the mail jobs they enqueue, drained by one pass.

What is **not** built, and what it means for a deployment composed as it stands:

- **There is no Web Push adapter.** No `PushSubscriptionStore`, no RFC 8291
  `aes128gcm` payload encryption, no RFC 8292 VAPID signing, no `410 Gone` purge.
  That is deliberate: a `Channel::WebPush` that enqueued an unencrypted payload
  would be worse than no Web Push at all. Until the slice lands, `fan_out`
  **refuses** a Web Push delivery, so a product cannot believe it is reaching
  browsers when it is not.
- **Nothing subscribes a connection to its own inbox topic.** The push is
  there; wiring a socket to `notifications:{recipient}` on connect — and
  refusing a subscription to somebody else's inbox topic — is the product's job
  today, and a product that forgets the refusal hands one user another's
  notices. Whether that belongs in `seiva-realtime`'s authorisation or in a
  helper here is **the owner's call**.
- **A notice that nobody is connected for is simply dropped.** There is no
  replay-on-connect, so a page that reconnects after a blip has to re-read the
  inbox to catch up, and nothing tells it to.
- **The live push is not a `Channel`.** It rides on every notification rather
  than on a preference, because `Channel::InApp` is always included and storing
  it is delivering it. A user who wants the inbox but not the live toast has no
  way to say so.
- **Resolved 2026-12-23: the inbox is durable.** `SqlxNotificationStore` and
  `SqlxNotificationPreferences` (`seiva-data-sqlx`, feature `notifications`) keep it in
  Postgres. The port gained `get`, `mark_all_read` and paging by `InboxQuery::before`.
- **There is no HTTP surface**: no `/notifications`, no mark-read endpoint, no
  preference endpoints. The ports exist; nothing serves them.
- The **event→notification mappers** and the templates are the product's policy
  by design, but there is no `seiva-events` subscriber wiring a mapper to
  `fan_out` yet, so a producer does not reach this hub without the product
  writing that subscriber itself.

The status is therefore **Accepted, built in part**: the inbox, the routing and
the email channel are real and proved, and so, since 2026-12-23, is durability; Web Push
and the endpoints are not.
