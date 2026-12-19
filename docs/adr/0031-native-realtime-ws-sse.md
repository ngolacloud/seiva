# ADR 0031 — Native real-time: a first-class WebSocket + SSE hub as a framework primitive, protocol-neutral and multi-pod

- Status: Accepted (2026-12-15; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0012 (cloud-native health and limits), ADR 0019 (fail-closed authorization), ADR 0021 (in-process event bus and choreography), ADR 0026 (per-route load control)

## Context

Seiva's HTTP transport is strictly **request/response**. ADR 0026 even bounds a
route by shedding connections (`503`) — the opposite of holding one open. There
is no WebSocket, no SSE, no streaming anywhere in the framework, and the roadmap
does not mention one.

But a framework that aims to be the base for **cloud-native platforms** cannot
not have a push channel. Live collaboration, presence, dashboards that update in
place, notifications, log/event streams, and signalling for anything WebRTC all
need the server to push to the client. The driver here, delonix-meet, builds this
by hand: a 10 000-line `signaling.rs` on `axum::ws`, auth by a short-lived
room-token, in-memory connection state in a `DashMap`, and Redis pub/sub
(`pubsub.rs`, `redis_state.rs`, `presence.rs`) to fan events across pods. That is
a generic hub with a domain protocol bolted on — exactly the shape that should be
a framework primitive, built once, correctly.

The forces:

- **Protocol-neutral.** The framework must carry *frames*, not *meanings*. It must
  know nothing of "offer/answer/ice"; the message schema is the product's policy.
- **A persistent connection is a different resource than a request**, and needs its
  own limits: a per-process connection cap, an idle/heartbeat timeout, a **bounded
  send buffer** so one slow consumer cannot grow memory without bound, and a
  per-tenant cap. ADR 0026's request semaphore does not cover long-lived sockets.
- **Multi-pod by construction.** A client on pod A must receive what pod B
  publishes to the same topic. The hub needs a pub/sub bridge, not just local
  in-memory fan-out, or horizontal scaling silently drops messages.
- **Fail-closed and origin-safe.** The upgrade must authenticate *before* it
  completes (deny-by-default, ADR 0019), bind the socket to a `Principal`+`Scope`,
  and check `Origin` to stop cross-site WebSocket hijacking (CSWSH). A short-lived
  **connection-token** (minted by a normal authenticated REST call) is the right
  credential — not a long-lived session cookie riding the upgrade.
- **Zero-cost when unused and DORM-free.** A service that pushes nothing links no
  runtime and pays nothing, like the rate limiter (ADR 0015) and load control.

## Decision

Add a new workspace member **`seiva-realtime`** — data-layer-free, feature-gated,
protocol-neutral.

- **`Hub`** — the connection registry: `ConnectionId → Connection`, grouped by a
  typed **`Topic`** (an opaque interned string, e.g. a product's `room:{id}`).
  Sharded (`DashMap`) for lock-contention-free subscribe/unsubscribe/fan-out.
  `publish(topic, frame)` delivers to every local subscriber **and** hands the
  frame to the bridge for other pods.
- **`Frame`** — an opaque payload (`Bytes` or JSON value). The product's message
  type implements a thin `RealtimeMessage` trait (encode/decode); the hub never
  parses it. Signalling, chat, presence deltas are all the product's policy.
- **Transports, composed at the root**, both authenticating *before* upgrade:
  - **WebSocket** (`axum` `ws` feature) for bidirectional flows (signalling).
  - **SSE** for server→client-only flows (dashboards, notifications) — cheaper,
    proxy-friendly, auto-reconnecting.
- **`RealtimeAuth`** — a trait that validates the connection-token and returns a
  `Principal`+`Scope` (reuses `seiva-identity`); rejection denies the upgrade. An
  `Origin` allowlist is enforced in the same step.
- **Backpressure per connection** — each socket owns a **bounded** `mpsc` send
  queue; when a slow consumer fills it, the connection is **closed** (slow-consumer
  shedding), never buffered unbounded. A ping/pong heartbeat with an idle timeout
  reaps dead sockets.
- **Limits** — a per-process `max_connections` semaphore (breach → upgrade refused,
  the long-lived analogue of ADR 0026), a per-tenant cap, and a max frame size.
- **Multi-pod bridge** — a `BroadcastBackend` trait with a Redis pub/sub adapter
  (and a NATS adapter reusing `seiva-messaging`), plus a `PresenceBackend` for
  aggregated presence. Local-only is the default (no bridge, no cost).
- **Bridge from the event bus** — a `seiva-events` subscriber (or an outbox
  drain) can fan a domain event out to a `Topic`, so "something happened in the
  domain" becomes "connected clients are told" without the product rewiring
  transports. This is the internal-event → client-push seam, made first-class.

`tokio` enters with `default-features = false` (`sync`, `time`, `macros`); no
runtime is linked into the library. The Redis/NATS bridges are optional features.

## Alternatives considered

- **Add WebSocket inside `seiva-http`.** Rejected: a long-lived connection has a
  different resource and failure model than a request (send backpressure, idle
  reaping, per-connection caps). A separate crate keeps the request path's
  reasoning (ADR 0026) clean and lets realtime evolve its own limits.
- **SSE only.** Rejected: signalling is bidirectional; SSE is server→client only.
  We ship **both** — SSE for one-way push, WS for two-way — so the product picks
  the cheapest transport that fits.
- **Leave every product to build on `axum::ws` directly (the status quo).**
  Rejected: that re-derives the hub, pub/sub, presence, backpressure and — most
  dangerously — the *security* (token, origin, caps) in every product, each
  slightly differently. The failure modes here are subtle; building them once,
  reviewed once, is the point of a framework.
- **Carry typed domain messages in the framework.** Rejected: it would weld the
  hub to a protocol. Opaque frames + a product-owned `RealtimeMessage` keeps the
  mechanism-vs-policy line (the whole upstreaming principle).

## Consequences

- **Performance.** Sharded registry for contention-free fan-out; a bounded send
  queue caps per-connection memory; SSE offered as the cheaper one-way path. The
  crate links no runtime and is zero-cost when a service opts out.
- **Security.** Deny-by-default upgrade (authenticate before completing), socket
  bound to `Principal`+`Scope`, `Origin` allowlist against CSWSH, short-lived
  connection-tokens instead of long-lived cookies, frame-size bound. Fail-closed,
  consistent with ADR 0019.
- **Resilience.** Heartbeat + idle reaping drop dead sockets; slow-consumer
  shedding protects memory under a stalled client; the multi-pod bridge makes
  horizontal scaling correct instead of silently lossy; per-process and per-tenant
  caps bound resource use under load.
- Seiva stops being "a framework for APIs" and becomes "a framework for
  platforms": this is the capability whose absence blocked the delonix-meet
  rewrite and that every real-time platform needs.
- delonix-meet reuses the hub and mounts its signalling protocol as policy on top,
  deleting its pub/sub, presence and connection-plumbing boilerplate; the WebRTC
  media plane stays out of the framework (it is not transport, it is media).
- It does **not** replace a dedicated edge for extreme fan-out (millions of
  subscribers): this is the in-process real-time floor, with a pub/sub bridge for
  normal horizontal scale — not a global message bus.

## Implementation status (measured 2026-12-18, replacing the 2026-12-17 entry)

`seiva-realtime` is published at 0.4.0 and carries 42 tests with the
`redis-bridge` feature on, 33 without it (corrected 2026-12-19: the second figure
read 34, and the feature-gated suites are 9 tests, not 8).

**Built.** `Hub` with `Topic` fan-out and a `max_connections` bound (`hub.rs`);
the WebSocket upgrade and the SSE stream over `axum::response::sse` with
`KeepAlive` (`ws.rs`); `RealtimeAuth` resolving a `Principal` before a socket is
accepted, and `Origin` checking (`auth.rs`, `lib.rs`); `Frame` as an opaque
payload the hub never parses (`frame.rs`); the `BroadcastBackend` seam
(`lib.rs`) with the Redis fan-out adapter behind it (`redis_bridge.rs`).

**Presence, added 2026-12-17.** The `PresenceBackend` of the Decision above now
exists, with `NoPresence` as the costless default — the same shape the crate
already uses for fan-out. What the measurement found on the way in is the reason
it could not have existed before: `Hub::register` *received* the `Authenticated`
identity and **threw the principal away**, keeping only a tenant bucket. The hub
could count sockets and name nobody.

Three properties carry it, and a probe kills each:

- **A roster names subjects, never principals.** `PresenceEntry` carries a
  subject and a connection count. A roster is read by the *other participants*,
  so a principal travelling with it would publish every member's permission set
  to every other member — a room would learn which of its members is an
  administrator, from a feature nobody designed as an authorisation surface. The
  probe that adds a `permissions` field to the entry fails two tests.
- **One row per person, not per socket.** A subject on a phone and a laptop is
  one entry with `connections == 2`, so closing one tab does not read as leaving.
  Keying on the connection instead fails ten tests.
- **A roster is scoped.** On a tenant-scoped hub two tenants using the same room
  label have separate rosters, the same subject in both tenants is two separate
  people, and a departure in one is not a departure in the other. The reported
  topic is the tenant's filed key, not the bare label, so two tenants' rooms are
  not one room in the presence store.

`join`/`leave`/`close` are the async forms that also report to the backend;
`subscribe`/`unsubscribe`/`deregister` stay as the synchronous local-only path,
which is what the slow-consumer shed uses — shedding happens inside a
synchronous fan-out and cannot await. A shed connection leaves the roster with
it, so a room never shows somebody who will never speak again. A presence
backend that is down does **not** cost a client its frames: the subscription
stands and the error is returned for the caller to log. An aggregated roster that
cannot be read is an **error**, not the local half: a partial roster presented as
the whole one tells a client that the people on the other pods are absent, which
is a lie it will render.

`Hub::builder` arrived with it. With a bridge, a presence backend and the tenant
switch there is no sensible set of named constructors, and a deployment that
wants cross-pod presence without cross-pod fan-out — a dashboard of who is
online, frames staying local — is not a strange thing to want.

**The bridge, proven against a real Redis 2026-12-18.** Until this date the
guarantee the adapter exists for — a frame published on pod A reaches a
subscriber on pod B — had no test, and could not have had one in the shape the
module was tested: its single test proved that a frame survives the one-byte
wire format, which is a property of one function, not of two processes and a
server. Worse, that test never *ran*. The module sits behind the non-default
`redis-bridge` feature, which `cargo test --workspace` does not turn on, so CI
compiled the adapter and executed nothing in it.

Six live proofs now run against a real Redis in CI (the `realtime-redis` job).
Each owns its own channel prefix, so the file runs in parallel against one
server, and the job refuses a green that carries the skip message: a test gated
on an environment variable no job sets has never run.

The first run found a defect the wire format could never have shown.

- **Every subscriber on the publishing pod received each frame twice.** Redis
  delivers a `PUBLISH` to every matching pattern subscriber, the publisher's own
  included, and `Hub::publish` has already delivered the frame to its local
  subscribers before it reaches the bridge — by design, so a Redis outage never
  costs them their frame. The pod therefore passed its own echo back into
  `deliver_local`. In a chat room, everybody sharing a pod with the sender saw
  each message doubled. Nothing in the Decision above was wrong: the adapter
  simply had no way to tell its own traffic from another pod's.

  The fix is a sixteen-byte id per `RedisBridge`, stamped on what it publishes
  and dropped when it comes back bearing it. The stamp is **backward
  compatible**: an older build's payload opens with the frame tag (`T` or `B`)
  and never with the stamp's `#`, so an un-stamped payload is delivered rather
  than dropped, and a rolling deployment doubles frames on the pods not yet
  updated instead of losing them on the ones that are.

Eleven probes against the adapter, eleven dead tests. Two are worth naming,
because they are what the file was written for: deleting the echo guard kills the
no-echo proof, and minting one constant id for every pod kills every cross-pod
delivery — two bridges sharing an id each drop the other's frames as their own
echo, which is a silent, total loss between those two pods.

Keeping two deployments apart on one Redis has **two** independent locks, and the
first version of the proof could not tell them apart: the subscription pattern
carries the pod's prefix, and the receive loop strips that prefix off the channel
to get the topic. Widening the pattern to `*` alone changed nothing observable,
because the strip then missed and the frame was delivered under a topic nobody
subscribes to. The proof now also holds a listener whose topic is spelled as the
stranger's whole channel name, which is precisely what a bridge on `*` hands
`deliver_local` once the strip misses.

**Not built.**

- **A dropped subscription is never re-established.** `run` returns `Ok(())` when
  the Redis stream ends, so a pod that loses its connection for a moment goes on
  publishing and stops receiving — silently, and for good. `ConnectionManager`
  reconnects the publish side; the pub/sub side is a plain connection and does
  not. Whether the adapter should reconnect itself or return an error the
  composition root is told to restart is the **owner's call**: the current
  signature promises neither, and the six proofs run against a server that stays
  up, so nothing here is measured under a Redis that goes away and comes back.

- **No distributed presence adapter.** `PresenceBackend` ships with `NoPresence`
  and nothing else, so cross-pod presence is a seam a deployment must fill. The
  Redis bridge is the obvious neighbour for it and does not implement it.
- **The NATS adapter** reusing `seiva-messaging` exists only as a mention in a
  doc comment (`bridge.rs`); Redis is the one broadcast backend shipped.
- **Nothing authorises a roster read, and this crate cannot.** `roster_for` and
  `roster` answer whoever calls them. Scope keeps one tenant out of another's
  rooms, which is a different question from "may *this member* see who else is
  in this room" — in a product where a room is private, the roster is the
  membership list. A product wiring a route straight to `roster_for` publishes
  it.
- **Presence is not pushed.** A roster is pulled; nothing emits a join or a leave
  as a frame to the room. Whether the hub should publish presence deltas on a
  reserved topic, or leave that to the product as the crate's `lib.rs` says of
  presence generally, is the **owner's call**: doing it in the framework fixes a
  wire format for every product at once, and leaving it out means every product
  re-derives the same debounce for a person whose phone reconnects.
- **A shed connection reports nothing.** The slow-consumer path calls the
  synchronous `deregister`, so the other pods never hear that person left. Fixing
  it needs either an async shed — which would make `publish` hold a backend call
  inside its fan-out — or a reaper the composition root spawns. This is the
  **owner's call**, and it is the one gap that makes an aggregated roster
  eventually wrong rather than merely incomplete.
