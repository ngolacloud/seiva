# ADR 0045 — A guarded outbound HTTP client: egress / SSRF protection for webhooks, mail and OIDC

- Status: Accepted (2026-12-19; the webhook egress vector is guarded, and the shared primitive carries the policy, the checks, the lists — hosts and address ranges alike — and the resolve-and-pin verdict; the guarded client dials through it with the address the guard approved, re-validates every redirect hop and carries a breaker per destination; the webhook delivery sender sends through it; every mechanism the Decision names is built — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0012 (cloud-native health probes and limits), ADR 0026 (per-route load control), ADR 0033 (webhook delivery engine)

## Context

A platform makes outbound HTTP calls to **addresses it does not control**: a
tenant's webhook URL (ADR 0033), a recipient domain's MX host (ADR 0041), an
identity provider's OIDC discovery and JWKS endpoints (ADR 0040), a user-supplied
"fetch this URL" feature. Every one of those is a **Server-Side Request Forgery**
vector: a tenant who registers a webhook pointing at `http://169.254.169.254/` or
`http://10.0.0.5:6379/` is asking the *server* to reach the cloud metadata service
or an internal Redis on its behalf — from inside the trust boundary, with the
server's network identity. Seiva today has only one passing mention of egress
validation; several new outbound paths (0033, 0040, 0041, 0042) make a single,
correct, shared guard a prerequisite, not a nicety.

The forces:

- **Validate the resolved IP, not the hostname.** Blocking by string ("deny
  `localhost`") is trivially bypassed: `127.0.0.1.nip.io`, a decimal IP, a hostname
  that *resolves* to a private address. The guard must resolve DNS and inspect the
  **actual IP** against the blocked ranges — loopback, private (`10/8`,
  `172.16/12`, `192.168/16`), link-local (`169.254/16`, the metadata IP),
  `fc00::/7`, `::1`, and the rest.
- **DNS rebinding is the subtle attack.** An attacker's domain can pass validation
  (resolves to a public IP), then resolve to `169.254.169.254` on the *second*
  lookup the HTTP client does when it actually connects. The guard must **pin the
  IP it validated** and connect to that exact address, so the IP that was checked
  is the IP that is dialled — no second, unchecked resolution.
- **Redirects re-open the hole.** A public, allowed URL can `302` to
  `http://10.0.0.5/`. Following redirects blindly defeats the whole check. Every
  hop must be **re-validated** with the same rules, and the redirect count bounded.
- **One guard, every caller.** Webhooks, mail MX, OIDC fetch and any product fetch
  must all go through the *same* checked client, or the weakest unguarded call-site
  is the platform's SSRF hole. A single shared, guarded client is the mechanism;
  the per-product allowlists are policy.
- **Guarded ≠ unbounded.** An outbound call is also a resilience surface: it needs
  connect/read timeouts (the ADR 0012/0026 posture, applied outbound) and a
  per-host circuit breaker so one dead dependency cannot stall every worker.

## Decision

Add a **guarded outbound HTTP client** — a small `seiva-egress` surface wrapping
`reqwest`, shared by every outbound path — that validates addresses before and
across the whole request.

- **`EgressPolicy`** — the rules: the blocked IP ranges (loopback, private,
  link-local, unique-local, the metadata `169.254.169.254`/`fd00:ec2::254`), an
  optional per-product **allowlist** (only these hosts/ranges) and **denylist**,
  the permitted schemes (`https` by default), and — added 2026-12-19 — an
  explicit **permit** list of ranges that override the built-in block. Policy is
  injected; the mechanism is fixed. The redirect cap and the timeouts sit on the **client's** builder and
  not here: the policy says what a destination may *be*, the client says how it
  is dialled. (This bullet listed both on the policy until 2026-12-19. The
  owner's decision moved them, because a policy that no `check_*` reads is not a
  policy.)
- **Resolve-and-pin dial.** For every connection the guard resolves the host,
  rejects the request if **any** resolved IP is in a blocked range, then **pins**
  the chosen validated IP and connects to it directly — the IP that was checked is
  the IP that is used, closing **DNS rebinding**. A short DNS-resolution cache
  avoids re-resolving on the hot path without widening the rebinding window beyond
  its TTL.
- **Re-validate across redirects.** Automatic redirect-following is replaced by a
  manual loop that runs the **same** resolve-and-pin validation on **each** hop and
  enforces the redirect cap; a hop to a blocked range aborts the whole request.
  Credentials/authorization headers are **not** forwarded across a cross-origin
  redirect, where origin is scheme, host and port. A `301`, `302` or `303`
  answering a request that carries a body is **refused** rather than rewritten
  into a bodyless `GET`: a destination that wants the body moved answers `307`
  or `308`. (The refusal is the owner's decision, 2026-12-19; browsers and
  `reqwest` rewrite, and for a webhook sender rewriting means delivering an
  empty `GET` where a signed payload was going.)
- **Timeouts and circuit breaking.** Connect and read timeouts bound every call
  (ADR 0012/0026 applied to the outbound direction); a **circuit breaker per
  destination** (reusing `seiva-resilience`, ADR 0033) trips a repeatedly-failing
  destination so it stops consuming workers, and recovers on a half-open probe.
  "Destination" is the **origin** — scheme, host and port — the same notion the
  credential boundary above uses, and not the bare host this bullet said until
  2026-12-19: a dead `:8443` must not take a live `:443` with it. The breaker
  counts only a request that produced **no response**; a `5xx` is a host that is
  up. (Owner's decisions, 2026-12-19.)
- **One supported way to weaken it, named to be noticed.**
  `permit_blocked_cidr` is the exception to "there is no supported way to turn
  this guard off", and it exists because the absolute block made the framework
  **unusable on-premises rather than safe there**: a deployment whose webhook
  endpoints, mail relay or object store live on its own private network is not
  attacking itself. It is read last and only against the built-in block, so a
  denylist still beats it and an allowlist still narrows past it, and it does not
  permit the *name* `localhost`. (Owner's decision, 2026-12-19.)
- **The shared client, injected.** `seiva-webhooks` (0033), `seiva-mail` (0041),
  `seiva-notifications` (0042) Web Push, and the OIDC discovery/JWKS fetch (0040)
  all take this client rather than a raw `reqwest::Client`. A product's own
  fetch feature uses it too. There is no supported path to an unguarded outbound
  client in the framework.

`reqwest`/DNS live behind the crate's feature; a service that makes no outbound
calls links none of it.

## Alternatives considered

- **Validate the hostname/URL string only.** Rejected: trivially bypassed by a name
  that resolves to a private IP, by alternate IP encodings, or by a redirect. Only
  inspecting the **resolved IP**, on every hop, is sound.
- **Validate once, then let `reqwest` resolve and connect.** Rejected: that leaves
  a **DNS-rebinding** window — the client's own resolution can differ from the one
  that was checked. Pinning the validated IP is the fix.
- **Follow redirects with `reqwest`'s built-in policy.** Rejected: the built-in
  follower does not re-run an SSRF check per hop, so a `302` to an internal address
  is followed. A manual, re-validating loop is required.
- **A guard per consumer (each crate rolls its own).** Rejected: SSRF is a
  whole-platform property; the one call-site that forgets the check is the breach.
  One shared, reviewed client removes that class of mistake.
- **Rely on network egress firewalling (NetworkPolicy) instead.** Rejected as the
  sole control: network policy is a valuable *additional* layer but is deployment-
  dependent and absent in dev; the application must be safe by itself (defence-in-
  depth), and a `169.254.169.254` block belongs in the client regardless.

## Consequences

- **Performance.** A short DNS-resolution cache and a reused, pooled client keep
  the guard off the hot path's cost; validation is a handful of range comparisons
  per connection; the crate links nothing when a service makes no outbound calls.
- **Security.** Internal and **metadata** IPs (`169.254.169.254`, link-local,
  private, loopback, unique-local) are blocked (**SSRF**); the validated IP is
  **pinned** against **DNS rebinding**; every **redirect** hop is re-validated and
  bounded; internal credentials are **not** forwarded across a cross-origin
  redirect; `https`-only by default.
- **Resilience.** Connect/read **timeouts** bound every outbound call (ADR
  0012/0026); a **per-host circuit breaker** (ADR 0033, `seiva-resilience`) isolates
  a failing destination so one bad dependency cannot exhaust the worker pool; the
  redirect cap bounds a redirect loop.
- Every outbound path in Seiva — webhooks, mail, notifications, OIDC, product fetch
  — becomes SSRF-safe by construction through one injected client, and delonix-meet
  retires its ad-hoc checks for a single reviewed guard.

## Implementation status (measured 2026-12-16, correcting the 2026-12-15 entry; re-measured 2026-12-19)

**The first vector this ADR names is guarded; the shared primitive it asks for
is not.** The 2026-12-15 entry said "nothing in this Decision is built". That was
wrong, and wrong for an instructive reason: it searched `crates/seiva-client`,
which carries the resilience guardrails but **makes no outbound request at all** —
it is generic over a `Transport` trait and has no HTTP dependency (no `reqwest`,
no `hyper`, no `url`). There is no egress there to guard. The guard lives where
the egress is.

### Built

- **`seiva-egress`, the shared crate (2026-12-19).** `EgressPolicy` carries the
  permitted schemes and an optional host allowlist and denylist;
  `check_url` refuses an unparseable destination, a scheme the policy does not
  permit, a denied or un-allowlisted host, and every spelling of a blocked
  address; `check_ip` applies the same ranges to **one resolved address**, and is
  public because that is the half a URL check cannot do. Thirteen tests and a doc
  test. It has no HTTP client, no DNS and no runtime — deliberately, because a
  guard that drags `reqwest` in is a guard `seiva-mail` cannot use, and the
  Decision's point is one guard for every vector rather than four copies.
  - **An allowlisted host in a blocked range is still refused.** The whole value
    of a guard is that there is no supported way to turn it off, and "allow this
    one internal address" is how a guard becomes a suggestion. A deployment that
    must reach an internal service does it outside the framework's outbound path
    and owns that decision where a reader can see it. Pinned by a test.
  - **A suffix rule is not a string suffix.** `.example.com` matches below the
    name and not the name itself, and does **not** match `notexample.com` — which
    is the bypass a bare `ends_with` opens. Two tests, one for each half.
  - **The denylist is read before the allowlist**, so "everything under
    `.example.com` except `internal.example.com`" is two calls that say what they
    mean.
- **`validate_egress`** — `crates/seiva-webhooks/src/delivery/egress.rs`, now a
  thin call into `seiva-egress` that maps the shared refusal onto this engine's
  own error, so a caller matching on `EgressError` keeps matching on it. Its
  seven unit tests were not rewritten, which is what makes them the proof the
  move changed no behaviour. The duplicated range list is gone, and `url` is no
  longer a dependency of `seiva-webhooks`: the guard owns the parsing, which is
  the point of having one guard. The behaviour is the same as before: `https`
  only, and no host that is `localhost` (including the trailing dot and
  `*.localhost`), nor an IP literal in a loopback, link-local (so
  `169.254.169.254`), RFC 1918, unspecified or IPv6 unique-local range. Those
  seven unit tests include alternative spellings of a blocked IP and a URL that
  hides the host behind userinfo or a port.
- **Called before every POST** — `crates/seiva-webhooks/src/delivery/engine.rs:616`;
  a blocked destination is a permanent `Failed`, not a retry.
- **Redirects refused on the production path** —
  `apps/webhook-delivery-service/src/lib.rs`: `delivery_client_builder` builds the
  sender's client with `never_follow()`, because the guard checked the registered
  URL and not wherever a `302` would send the signed POST. It was
  `redirect(reqwest::redirect::Policy::none())` on a bare `reqwest::Client` until
  2026-12-19, and `ReqwestSender::new`'s doc comment asked every caller to spell
  that line themselves — see the callers entry below for why asking was not
  enough.
- **A redirect is refused, and proved twice (2026-12-19).** The 2026-12-16 entry
  recorded that `redirect`, `302` and `307` appeared **zero** times in every test
  suite in the repository — one line of configuration holding up half of an SSRF
  guard, and deleting it left the whole suite green. Now:
  `webhook-delivery-service/tests/guarded_sender.rs` holds the client alone (and a
  control test, so the claim is not vacuous: a default client **does** follow the
  same `302`), and `webhook-delivery-e2e` holds the whole chain — subscriber,
  ledger, engine, a real TLS handshake — against an endpoint that answers `302`
  pointing at the one route that fires the "a correctly-signed request arrived"
  signal. The proof is that the signal never fires, and nothing outside the
  process is contacted. Deleting the policy from the end-to-end client reddens
  that test, which is the thing that was not true before.
- **What the engine does with a `3xx` is pinned (2026-12-19).** It is a permanent
  failure: `is_success` is `200..300` and `is_retryable_status` is
  `408 | 425 | 429 | 5xx`, so a redirect — the endpoint's own answer, and not an
  acceptance — falls through to `Failed` on the first attempt, with the status
  recorded in the ledger and the endpoint's breaker left closed, for the reason a
  `4xx` leaves it closed: the endpoint answered. That behaviour was right and
  unasserted; the one-character version of it, `200..400`, is a common way to
  write that line and would have recorded a POST the endpoint never accepted as
  delivered. Four probes against this, and all four bite: `200..400`, a `3xx`
  added to the retryable set, a `3xx` added to the breaker's failures, and the
  policy removed from the end-to-end client.
- **Resolve-and-pin (2026-12-19).** `crates/seiva-egress/src/resolve.rs`, behind
  the `resolve` feature: `HostResolver`, the port that turns a name into
  addresses; `check_url_resolved`, which runs `check_url`, resolves the host
  **once**, checks **every** address it got back and **returns them**; and
  `SystemResolver`, a `tokio::net::lookup_host` adapter. Eighteen tests, and
  eleven probes against them — all eleven bite, each killing between one and
  three tests.
  - **It returns the addresses because the alternative is a window.** Checking
    the answer and then dialling the name again asks DNS twice, and between the
    two a one-second TTL served by a nameserver the attacker controls answers
    `1.2.3.4` to the check and `127.0.0.1` to the connect. That attack has a name
    — DNS rebinding — and the only fix is to stop asking twice. The crate still
    opens no socket: it hands back `Vec<IpAddr>` and the transport that owns the
    connection does the dialling.
  - **One bad address refuses the whole name.** A name answering
    `93.184.216.34` and `127.0.0.1` is refused entirely, in **either order** —
    two tests, because a loop that stopped at the first address that passed
    would approve one ordering and refuse the other, and one test would never
    say which. Measured, not asserted: the probe that checks only the **first**
    address kills the first test and leaves the second green, and the probe that
    checks only the **last** kills the second and leaves the first green — so
    each half of the pair catches exactly what the other misses. Dialling the
    reachable half would tell an attacker the answer was filtered, and hand the
    caller a connection to a host whose operator is saying, in DNS, that it is
    partly inside.
  - **A lookup that did not answer is `Unresolvable`, not `Blocked`.** Nothing
    was refused and nothing approved, and a caller deciding whether to retry
    needs those apart. A name that resolves to *nothing* is `NoHost` — also not
    `Blocked`, for the same reason. Neither fails open: both refuse the send.
  - **An IP literal asks the resolver nothing**, and the policy runs before the
    resolver, so a refused scheme, a denied host and a host outside an allowlist
    each cost zero lookups — which is also the half that does not leak the
    destination to a resolver. Proved through the double's `asked()`, which
    records the names rather than only counting them: the resolver is asked for
    `example.com` when the caller wrote `EXAMPLE.COM`, because the client will
    dial what the parser read, not what was typed.
  - **The default build still links `url` and `thiserror`, and nothing else.**
    Measured: `cargo tree -p seiva-egress -e normal` shows no runtime. `resolve`
    adds `async-trait` and `tokio` with `net` and `rt`; `testing` adds the
    `StaticResolver` double on top. Both are off by default, so every crate that
    depends on this one today links neither. `async-trait` and not a native
    `async fn` because the port must stay object-safe — a composition root binds
    `Arc<dyn HostResolver>` — and the workspace's measured MSRV, 1.88, has no
    dyn-compatible `async fn` in traits.
  - **The feature has its own CI step.** `cargo test --workspace` compiles
    `tests/resolve.rs` and runs **none** of it: measured, 0 tests. `Test
    (seiva-egress feature testing)` is what makes the eighteen run, and it sits
    in the same job as the other opt-in features, so the PR check count is
    unchanged.
  - **`StaticResolver` ships in the crate, behind `testing`.** A product proving
    its own egress decisions — a name that resolves inside, a name that resolves
    to nothing, a lookup that did not answer — is proving *this* crate's
    behaviour, so the double is this crate's to supply rather than twenty lines
    every adopter rewrites. A name it was never given answers `NotFound`, not
    success: a double that silently approves the unexpected hides the test you
    forgot to write. That default is itself a test.
- **`check_host`, for a destination that is not a URL** (2026-12-19). An SMTP
  relay, an LDAP server, a cache: none of them is a URL and none ever was, and
  `check_url` being the only door is how a caller ends up writing its own host
  check and getting `0x7f.0.0.1` wrong. It is **literally** the check `check_url`
  runs after the scheme — one private function, called from both — and a test
  walks seven hosts through both doors and asserts the answers are equal, because
  a host refused through one and allowed through the other is the bypass that
  having two entry points invites. Seven tests.
  - The host is parsed with the WHATWG host parser, so `localhost`, `127.0.0.1`,
    `127.1`, `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`, `[::1]` and
    `[::ffff:127.0.0.1]` are one answer.
  - A host with a port stuck to it — `relay.example.com:587` — is
    `Unparseable`, not a domain by that name. Read as a domain it would match no
    rule and pass, which is the quiet version of this function being wrong.
  - An allowlisted bare host in a blocked range is **still refused**, like
    everywhere else in this crate. A relay host is exactly where somebody would
    reach for an exception.
- **Address ranges on the lists** (2026-12-19). `Cidr` — a network and a prefix
  — goes on the allowlist and the denylist beside the host rules, which is the
  entry the Decision names when it says "hosts/**ranges**". Sixteen tests on the
  type alone, nine on the policy, five on the resolved path, and fifteen probes
  against them; all fifteen bite.
  - **A rule judges the identity it is about.** A host rule judges the host as
    written; a range judges an address. So a range reaches `check_ip` where a
    host rule cannot, and a host rule reaches `check_url` where a range only
    does when the host *is* an address literal.
  - **`check_ip` now reads the lists, and before this it read none of them.**
    That was a hole with a crate's name on it: `seiva-mail-dns` calls nothing
    but `check_ip`, so a deployment's denylist reached the mail path not at all.
    It is asserted rather than described — one test denies `93.184.216.34` by
    host and by range, and shows the host rule answering `Ok` to that address
    once it is *resolved* while the range answers `Denied`. A host rule matches
    the host as written, and a resolved address was never written anywhere; that
    asymmetry is the whole reason this slice exists.
  - **The allowlist is satisfied once, at whichever door can judge the
    destination.** Asking it twice is the regression this slice could have
    caused and did not: a policy narrowed to `.example.com` would refuse every
    address behind `hooks.example.com`, because an address is not a hostname. So
    an allowlist of host rules is silent at the address door, and an allowlist
    of ranges is silent about a name. Where a policy carries **both** kinds both
    are asked — the owner's decision was "satisfied once, by the host or the
    address, so that the name-shaped lists do not break", and requiring both is
    the conservative reading of it, because an allowlist of ranges that any
    allowlisted name could walk around is a guard with a hole. Two probes for
    the two directions, killing four tests and three.
  - **A malformed range cannot enter a policy.** `deny_cidr` takes a `Cidr` and
    not a string, so the builder stays infallible and chainable and there is one
    parser, tested on its own. It refuses rather than normalises: **host bits
    set** (`203.0.113.5/24`), because masking is the safe direction on a
    denylist and widens the entry on an **allowlist**, and a typo that widens an
    allowlist is the hole this crate exists to not have; an **IPv4-mapped
    network** (`::ffff:10.0.0.0/104`), which would match nothing at all, and a
    rule that can never match is a hole that reads like a guard; and a prefix
    that is not plain decimal, because `u8::from_str` accepts `+8` and a guard
    should not. Whitespace is not trimmed, because trimming turns a typo into a
    rule nobody meant to write. A bare address is a host route, so
    `203.0.113.5` denies exactly one address.
  - **The mapped spelling is one answer, both ways round.** `::ffff:10.0.0.5` is
    inside `10.0.0.0/8` — the same unwrapping the fixed ranges already do, and
    without it one spelling walks around every IPv4 entry. An IPv6 range does
    **not** contain the IPv4 address its last four bytes look like, because a
    comparison across families has no meaning; the tempting implementation,
    comparing the sixteen bytes, says yes there. The probe that drops the
    unwrapping kills two tests and the probe that compares across families kills
    one.
  - **It cost no dependency, no lockfile line and no CI step.** The arithmetic
    is `std::net` and a string split — the owner's call against `ipnet`, taken
    to keep the default build `url` plus `thiserror`, which this crate's
    manifest claims and `cargo tree` proves. The new test file is not
    feature-gated, so `cargo test --workspace` runs it: measured, 1396 tests
    became 1423.
  - **The documentation ranges are blocked, which makes them unusable as "a
    public address" in a test.** RFC 5737's `192.0.2.0/24`, `198.51.100.0/24`
    and `203.0.113.0/24` are the addresses documentation is supposed to use, and
    `Ipv4Addr::is_documentation` covers all three, so this guard refuses them.
    The first draft of these tests reached for `203.0.113.0/24` as "a public
    range" and five of them failed with `Blocked` before any list was consulted.
    It is now a test of its own, because the other direction of the same mistake
    is silent: a test written to assert a *refusal* against `203.0.113.5` passes
    for the wrong reason forever.
  - **One of the fifteen probes did not bite at first, and the test was the
    thing that was wrong.** The test for the order of the two lists denied an
    address *inside* the allowed range, so swapping them still answered
    `Denied` and the test could not see the order at all. The order is
    observable only where both lists refuse — denied, and outside the allowlist
    — and the host-side test had carried exactly that case since it was written.
    Added, and the probe bites.

- **The pinned dial (2026-12-19).** `seiva-egress` now ships the client itself,
  behind a `client` feature. `GuardedResolver` implements `reqwest::dns::Resolve`,
  so the resolution the guard approves **is** the resolution the connection uses —
  the rebinding window the Context describes closes because there is only one
  lookup. `GuardedClient` hands out a `RequestBuilder` only after `check_url`, and
  the builder wires the resolver, turns redirects off, and sets a 5 s connect and
  a 10 s read budget. `check_host_resolved` was extracted out of
  `check_url_resolved` so one rule has one implementation, and
  `check_url_resolved`'s domain arm now calls it. The inner `reqwest::Client` is
  deliberately not handed out: there is no escape hatch to reach for.
- **Why there are two doors and not one.** A custom `dns_resolver` is never asked
  about an IP literal. That is measured, not assumed: a raw `reqwest::Client`
  pointed at `http://127.0.0.1:1/` never consults the resolver, because the
  connector builds the address directly. A guard living only in the resolver would
  wave `http://169.254.169.254/` straight through while refusing the name that
  points at it. So `GuardedClient::request` runs `check_url` first and the
  resolver runs `check_host` and then `check_host_resolved`: the entry point is
  what refuses a literal, the resolver is what refuses a name.
- **Ten tests and no socket.** `tests/client.rs` opens no connection. The double
  answers with **no addresses**, so the guard refuses with `NoHost` before
  `reqwest` sends a packet, and the refusal is read back out of the error's
  `source()` chain rather than its outer message, which only ever says "error
  sending request". The one test that does dial is the measurement above, against
  a raw client on loopback port 1 — a refused connection, not a server.
- **What it costs the tree.** `reqwest` is optional, `default-features = false`,
  `rustls-tls`, spelled exactly as in the four crates that already carry it. With
  the feature off, `cargo tree -p seiva-egress -e normal` is still `thiserror` and
  `url`. All nine lockfiles holding `seiva-egress` still pass
  `cargo metadata --locked --offline`, and only the root one changed at all: one
  edge, **zero new packages** — against the prediction, written down before
  measuring, that `seiva-mail-dns` and `seiva-mail-smtp` would each pull the whole
  reqwest tree.
- **No new CI check.** The existing `seiva-egress` step became
  `--features testing,client` rather than a second job, so the PR check count did
  not move. It is needed for the same reason the `resolve` feature needed it:
  `cargo test --workspace` compiles `tests/client.rs` out and reports a green
  suite that ran **none** of it.
- **Three lines nothing here can observe — and what was done instead.** Deleting
  `redirect(Policy::none())`, `connect_timeout` or `read_timeout` from the builder
  left the entire suite green. That is **this ADR's own recorded defect**, the one
  the webhook sender had, reproduced inside the crate that exists to prevent it.
  It cannot be closed the way that one was. That fix was a local `302` server plus
  a control proving a default client follows it; this guard refuses **every
  address a local server could listen on**, which is the point of it, so the
  scenario cannot be built here at all. The behavioural assertion belongs to a
  consumer that can reach a server, and this client has no consumer yet. So the
  three lines are asserted by **reading the source** — the repository's existing
  answer to a line nobody can observe, the way `seiva-cli` asserts the order of
  its own start-up checks by reading `main.rs`. Be exact about what that buys: it
  proves the line is written, not that `reqwest` honours it. Strictly more than
  green-on-deletion, strictly less than a round trip, and the remaining gap is the
  redirect slice's to close.
- **Twelve probes, twelve bite.** Removing `.dns_resolver(...)` kills two.
  Skipping `check_url` in `request` kills two; skipping `check_host` in the
  resolver kills two; returning the resolver's addresses unchecked kills four;
  approving an empty answer kills three; checking only the first address, or only
  the last, kills three each; inventing port 443 instead of leaving it 0 kills
  one; and each of the three source assertions kills one. Two of the probe runs
  were wrong before they were right: the first classifier read `cargo test`'s own
  `error: test failed` as a compile failure, and the first rewriter truncated the
  file before reading it, so it probed an empty source. Both reported something
  plausible and neither reported the truth.

- **The redirect loop (2026-12-19).** `reqwest` follows no redirect; the client
  drives the chain in `src/redirect.rs` and runs `check_url` over each hop before
  it is dialled, so the host of hop *n* goes through the same door the first URL
  did and the pinned dial underneath re-resolves it. A hop the policy refuses is
  `SendError::Hop` and **carries the destination**, because a chain reaching for
  `169.254.169.254` is the one thing in that enum an operator has to be able to
  see. The cap defaults to three — an `http` to `https` upgrade, a host to its
  canonical name, a path to its trailing-slash form — and a cap of zero refuses
  every hop.
- **The loop is testable because the exchange is a parameter.** This is the
  lesson of the last slice applied rather than repeated. A loop written straight
  onto `reqwest::Client::execute` would have been unassertable here for the same
  reason the redirect *policy* line was: the guard refuses every address a local
  test server could listen on. So `follow` takes the exchange as an argument. In
  the client it is `Client::execute`; in the tests it is a closure that answers
  from a script of crafted `302`s and never opens a socket. Twenty-one unit
  tests, no network, and the cap, the re-validation, the credential stripping
  and the method rule are proved by **behaviour** and not by reading the source.
  `reqwest::Response` is `From` an `http::Response`, which is what makes it
  possible; `http` is a dev-dependency and adds no package, because `reqwest`
  already carries it.
- **A `302` to a `POST` is refused.** `next_method` follows `307` and `308` as
  they stand and refuses `301`, `302` and `303` for any method but `GET` and
  `HEAD`. The alternative — the RFC's and `reqwest`'s — turns the `POST` into a
  `GET` and drops the body, which for the one caller this client exists for means
  delivering an empty request where a signed payload was going, and reporting
  success. That is the automatic behaviour this loop replaced, so re-implementing
  it by hand would have been the whole slice for nothing.
- **Credentials stop at the origin.** `Authorization`, `Cookie` and
  `Proxy-Authorization` are dropped on any hop that changes scheme, host or port;
  a header that is not a credential survives. `https://example.com` and
  `https://example.com:443` are one origin, and an `http` to `https` upgrade on
  the same host is **not** — the stricter reading, and the owner's decision.
  Scheme, host and port each have a test that fails when only that comparison is
  deleted; the first two of those tests exist because the probes found that the
  port comparison was silently carrying the scheme's weight.
- **`Url::join` refuses almost nothing, and that is written down.** A `Location`
  of `ht!tp://[not a url` has no valid scheme, so it is read as a **relative
  reference** and percent-encoded onto the current origin — it is not an error, it
  is a request to a strange path on a host the policy already allowed, and it
  goes through `check_url` like any other hop. Measured while a test that assumed
  otherwise failed. `SendError::BadLocation` covers the two cases that really are
  errors: a `Location` that is not text, and one that is absolute and unparseable.
- **A `300` and a `304` are not hops.** `is_redirect` admits exactly `301`,
  `302`, `303`, `307` and `308`. `300 Multiple Choices` names no single
  destination and `304 Not Modified` is an answer about a cached copy; following
  either would be inventing a hop. A `3xx` with no `Location` is likewise the
  server's answer and is returned as it stands.
- **The unguarded way out is gone.** `request` returned `reqwest`'s own
  `RequestBuilder`, and `.send()` on that was one unvalidated exchange — the
  path this ADR says the framework does not have. It now returns
  `GuardedRequest`, which has no `reqwest` terminal on it, so the only way to
  send what it holds is through the loop. The owner's decision, and an API change
  nothing in production pays for because nothing takes this client yet.
- **Sixteen probes, sixteen bite** — fifteen by behaviour. Not re-validating a
  hop kills two; a cap that is never reached kills two and one that is off by one
  kills two; not advancing the hop count kills one; forwarding credentials kills
  four; dropping scheme, host or port from the origin comparison kills one each;
  rewriting a `303` into a `GET` kills one and rewriting a `307` kills one;
  admitting every `3xx` kills one; accepting only absolute `Location`s kills two;
  turning a `Location`-less `3xx` into an error kills one; stripping only
  `Authorization` kills one and stripping every header kills one; reading a
  non-text `Location` lossily kills one.
- **The one arm no test here proves, and the trade behind it.** A hop arriving
  for a body that cannot be replayed is `SendError::BodyNotReplayable`. Making
  `Request::try_clone` answer `None` needs a streaming body, which needs
  `reqwest`'s `stream` feature — and that feature, measured, adds `wasm-streams`
  to all nine lockfiles that carry this crate: a package never compiled on any
  target this framework ships, pulled in to prove one `ok_or`. The trade was
  refused and the line is asserted by reading the source, with the same caveat as
  the three configuration lines below. The experiment and its cost are recorded
  so the next reader does not re-run it blind.

- **The breaker per destination (2026-12-19).** `with_breaker(BreakerConfig)` on
  the client's builder gives every origin its own `CircuitBreaker` from
  `seiva-resilience` (ADR 0033), shared by every clone of the client, created on
  first sight of the origin. Off unless asked for: a guard crate every other
  crate depends on does not put a `Mutex` on the hot path of a caller that did
  not want one. **Each hop asks the breaker of its own destination** — a chain
  must not reach a broken host by the back door, nor charge its failures to the
  first host in it.
- **The two breakers in series are not one counting twice.** The webhook
  engine's per-endpoint breaker stays exactly where it is (the owner's decision),
  and the two measure different things. The engine's asks "is this subscriber
  healthy", and counts a `429` and a `5xx` as unhealth. This one asks "does this
  destination answer at all", and counts only a request that produced **no
  response**: a connection that will not open, a handshake that fails, a lookup
  that does not answer, a timeout. A `500` is a **success** here.
  That split is a property of the **wiring** rather than a rule someone has to
  remember: the breaker wraps the exchange, and `reqwest` returns `Ok(Response)`
  for every status it managed to read, so a `5xx` cannot reach the breaker as a
  failure without code going looking for it. Ten `500`s in a row leave the
  breaker `Closed`, and there is a test that says so.
- **One notion of a destination, in one function.** `src/origin.rs` holds
  `origin` and `same_origin`, and both the credential boundary and the breaker's
  key call it. The decision said "per host"; keying on the host alone would have
  given the crate two definitions of a destination, so the owner moved it to the
  origin. A URL with no host is not the same origin as anything, **including
  another hostless URL** — stricter than comparing two `None`s and finding them
  equal, and the safe direction for a question only ever asked about whether a
  credential may travel.
- **A forbidden host does not open a breaker, and that it can be told apart was
  measured.** `GuardedResolver`'s refusal leaves through `reqwest`'s connector as
  a `reqwest::Error`, which a breaker wrapping the exchange would count as the
  destination failing. It is not: a host whose name resolves into a blocked range
  is **forbidden, not broken**, and letting it trip its own breaker would replace
  `Blocked` — the reason an operator needs — with "the circuit breaker is open"
  after a few attempts, and would make the breaker's state a mix of two different
  facts. The typed `EgressError` survives in the error's `source()` chain, so
  `is_policy_refusal` finds it by **downcast** and the loop reports the refusal
  as a breaker success. Both halves have a test: one that fails if the typed
  error ever stops surviving the chain, and one that drives five attempts at a
  threshold of one and asserts every one of them still carries `Blocked`.
- **`SendError::BreakerOpen` is apart from `SendError::Send`.** "We did not try"
  must read differently from "we tried and the connection failed", because a
  retry into an open breaker is the thing the breaker exists to prevent. It
  carries the origin.
- **Seven tests for the breaker, and eight probes, eight bite.** Dropping the
  port from the origin kills six and dropping the scheme kills five; not filling
  in the default port kills three; making two hostless URLs one origin kills one;
  building a fresh breaker per call instead of keeping the map kills three;
  counting the guard's refusal as a failure kills one; reporting an open breaker
  as a transport error kills three; ignoring the breakers altogether kills three.

- **`permit_blocked_cidr` (2026-12-19), and what it deliberately cannot do.**
  The guard was absolute: three tests in `tests/policy.rs` assert that
  allow-listing a blocked address does not reach it, and **all three still
  pass** — allow-listing still does not unblock, because narrowing and permitting
  are different verbs. What changed is that there is now a verb for permitting,
  spelled so that it cannot be mistaken for narrowing in a code review. It is
  read **last** and only against the built-in block:
  - a denylist still wins, so a deployment can permit `10.0.0.0/8` and refuse
    `10.0.0.5`;
  - an allowlist still narrows, so a permitted range that is not allowed is
    `NotAllowed`;
  - the **name** `localhost` stays refused however much of `127.0.0.0/8` is
    permitted, because it is refused before an address exists at all.

  Six tests, and five probes, five bite: reading the permit before the denylist
  kills two, letting it widen an allowlist kills one, ignoring it kills five,
  treating any permit as permitting everything kills one, and letting it reach
  the `localhost` name kills one.
- **Why it had to exist for the callers to happen at all.** The webhook
  end-to-end tests drive a local HTTPS server by pointing a hostname at
  `127.0.0.1`, which this guard refuses — correctly. Without an explicit permit
  the only ways to inject the guarded client into the sender were to leave the
  end-to-end tests exercising a client production does not use, or to have no
  end-to-end coverage of the guarded path at all. Both are the failure mode this
  ADR keeps recording. The permit makes the test say out loud which address it is
  reaching, in the policy, where a reviewer sees it.

- **The callers: the webhook sender sends through the guarded client
  (2026-12-19).** `ReqwestSender::new` takes a `GuardedClient` and no longer
  accepts a `reqwest::Client`, in both adapters that implement `HttpSender`
  against a real network — `apps/webhook-delivery-service/src/lib.rs` (the
  production composition root) and `apps/webhook-delivery-e2e/src/lib.rs` (the
  end-to-end copy, which exists so that suite does not drag DORM and a Postgres
  client in). `delivery_http_client` returns the guarded client over
  `EgressPolicy::https_only()` and `SystemResolver`;
  `delivery_http_client_with(policy, resolver)` is the seam a deployment on a
  private network and the two test suites use; `delivery_client_builder` is the
  same thing half-built, so `never_follow()` is decided in exactly one place.
  This is the entry the "Nothing injects the client" bullet below used to
  contradict.

  What changed in the guard to make this possible, and why each change is not
  the obvious one:
  - **`Redirects::Never`, not `max_redirects(0)`.** The delivery ledger records
    what the endpoint answered, and `302` there is a finding a tenant can act on:
    the engine reads a `3xx` as a permanent `Failed` and writes the status down.
    The redirect loop merged a slice earlier turns a `302` on a POST into
    `SendError::MethodWouldChange`, which `HttpSender`'s contract makes a
    **transport** failure — so putting the sender on the loop as it stood would
    have turned "your endpoint redirects, recorded, failed" into "retried five
    times, breaker opened, no status in the ledger". A cap of zero would not have
    helped: it answers `TooManyRedirects` and throws the status away too. Two
    different jobs, so two spellings — `max_redirects(n)` follows and bounds,
    `never_follow()` hands the `3xx` back. Nothing merged changed its behaviour;
    `UpTo(0)` still refuses, and the one test that distinguished them is
    `never_follow_does_not_vet_a_location_it_will_not_dial`.
  - **`add_root_certificate`, and no `danger_accept_invalid_certs`.** Both
    suites served their receiver under a self-signed certificate and reached for
    reqwest's switch; the certificate was in their hand all along. The builder
    now takes a root, verification stays **on**, and the switch is not offered
    and will not be: a guard whose TLS verification a caller can turn off is a
    guard an attacker on the path walks through. Removing the loop that installs
    the roots reddens the end-to-end suite.
  - **`reqwest`'s `.resolve()` override would have bypassed the guard.** Both
    suites used it to send `webhook.test` at their loopback. An override is
    consulted **ahead of** the configured resolver, so a client built with one
    never asks `GuardedResolver` at all — the pinned dial would have been
    decoration and both suites would have been green with the whole slice
    removed. They now bind a `StaticResolver` through the guard instead, and the
    guarded builder does not expose `.resolve()`.
  - **Loopback needs an explicit permit, which is what `permit_blocked_cidr` is
    for.** Both suites permit exactly `127.0.0.1/32`. That is the escape hatch
    merged earlier in this ADR earning its keep in the place it was argued for.

  Proof, in `apps/webhook-delivery-service/tests/guarded_sender.rs` (five tests)
  and the two end-to-end tests:
  - a `302` is not followed and comes back as the answer, with the control that a
    default `reqwest::Client` **does** follow the same one;
  - the default policy refuses `127.0.0.1`, `[::1]`, `10.0.0.5` and
    `169.254.169.254` under both schemes before anything is sent, with the control
    that a public `https` destination is still allowed — so the permit the first
    test needs is doing real work;
  - **the hole this slice closes**: a name whose lookup answers
    `169.254.169.254` is refused at the **dial**, while `check_url` on that same
    name — the check `validate_egress` runs, and all it can run — says yes. The
    refusal is identified by **type** (`EgressError` surviving the error chain),
    not by message, with the control that an address the policy **permits** fails
    at the socket instead. The first attempt at that control used `203.0.113.7`
    and the guard refused it: `is_blocked_v4` blocks the documentation ranges, so
    TEST-NET-1, 2 and 3 are all unavailable to a control, and so is every other
    address a test could aim at without leaving the machine.

  One more assertion, in the service crate's unit tests: the three Standard
  Webhooks header names are valid wire names, because the adapter spells them
  with `HeaderName::from_static`, which **panics** on a name with an uppercase
  letter — a panic that would land in a worker loop and not in a test the day one
  of those constants is respelled in `seiva-webhooks`. The companion half is that
  a header *value* is fallible rather than a panic, asserted with a raw `\r\n` in
  a `webhook-id`: header injection if it ever went through.

  Six probes, six bite: the `Never` short-circuit in the loop, `never_follow()`
  in `delivery_client_builder`, `never_follow()` in the end-to-end client, the
  root-certificate loop in `build`, `check_ip` inside `check_host_resolved` (that
  one reddens only the rebinding test, which is the one that is supposed to be
  about it), and `value`'s fallibility.

  Not converted: the `ReqwestSender` inlined in
  `crates/seiva-data-dorm/tests/webhook_delivery_dorm.rs`. It is a fixture inside
  a test, not a path a tenant's traffic takes, and converting it would add
  `seiva-egress/client` to that crate's dev-dependencies and its lockfile for no
  property gained.

- **The DNS-resolution cache (2026-12-20).** `crates/seiva-egress/src/cache.rs`,
  behind the `resolve` feature: `CachingResolver`, a decorator that takes an
  `Arc<dyn HostResolver>` and **is** one, so the guarded client, the bare
  `check_url_resolved` and a mail path looking up an exchanger all get it by
  being handed one. Composed into the client the cache sits **inside** the guard
  — the client's own resolver wraps it — which is what makes the next bullet
  true. Eleven tests; six probes, six bite.

  Four owner decisions (2026-12-20), each of which was the narrower option:
  - **The TTL is the rebinding window, so there is no default one.**
    `tokio::net::lookup_host`, and the libc `getaddrinfo` under it, **throw the
    record's own TTL away**: the answer is addresses and nothing else. Measured,
    and it is the fact the whole design turns on — this cache cannot honour the
    publisher's TTL, only impose one of its own, and the length of that one is
    exactly how long a hostile name's first answer keeps being dialled. So the
    cache is **off** unless built, like `with_breaker`, and building it demands
    the number: `CachingResolver::new(inner, ttl)`. A caller chooses the window
    on purpose rather than inheriting it. A `ttl` of zero is a pass-through, not
    an error, which is the honest reading of "cache nothing".
  - **The addresses are cached, not the verdict.** The policy runs again over the
    cached addresses on every dial — the handful of range comparisons the
    Consequences section budgets for. Caching the verdict would be faster and
    wrong invisibly: a range added to a denylist, or an allowlist narrowed, would
    keep being dialled until the entry aged out.
    `the_verdict_is_not_cached_only_the_addresses` asks one cache, after one
    lookup, under two policies, and gets two answers. That test kills no probe —
    there is no line to delete, because `resolve` returns `Vec<IpAddr>` and there
    is nowhere to put a verdict — so it is a fence and not a measurement, and it
    is written down as one.
  - **A failure is never cached.** Negative caching would save lookups against a
    dead endpoint and turn a one-second `SERVFAIL` into a full-TTL outage for a
    destination that is healthy. Nothing is written on the error path, so the
    next attempt asks again.
  - **The map has a cap, and full, it stops inserting.** It is keyed by host
    name, and in a multi-tenant platform the set of host names is chosen by
    whoever registers webhooks. `DEFAULT_MAX_NAMES` is 1024, `max_names` moves
    it. Full, the cache keeps serving what it holds and resolves everything
    else — and a name it **already holds** is still refreshed, because
    refreshing is not growth. That exception is its own probe: without it, a
    cache that filled up once would go permanently cold for the very names it
    was holding.

  Two properties that only hold because the whole answer is stored: the "one bad
  address refuses the whole name" rule survives the cache
  (`every_address_survives_the_cache` — a cache that kept the first address would
  hand back a clean half of a hostile answer), and `Debug` prints how many names
  are held and **not which**, because a cache dumped into a log line would print
  every destination the platform has dialled.

  Cost: `seiva-resilience` moves from the `client` feature to `resolve`, since
  the cache ages its entries by that crate's monotonic `TimeSource` — ADR 0033's
  clock and not a second one, which is also what lets `ManualTimeSource` prove
  the TTL with no sleeping. Measured: **zero lines in all nine lockfiles**, and
  all nine still resolve under `--locked`.

### Not built

- **Three of the four vectors still build their own outbound call.** The webhook
  sender is the one that does not, as of 2026-12-19. `seiva-mail-smtp` opens its
  own connection to the relay and checks the host at start-up only;
  `seiva-notifications` (0042) Web Push and the OIDC fetch (0040) have no
  outbound surface at all yet, so there is nothing there to inject into. The
  Decision's "there is no supported path to an unguarded outbound client" is
  true of the webhook path and is a goal, not a fact, for the rest.
- **What each vector consults, and at which door.** `seiva-webhooks` calls
  `check_url` before every POST **and** sends through the guarded client, so the
  address is checked too.
  `seiva-mail-dns` calls `check_ip` on every address a recipient's exchanger
  resolves to, and there a blocked address is a **refusal**, because there the
  DNS is the attacker's to write (ADR 0041). `seiva-mail-smtp` calls `check_host`
  on the configured relay at start-up and **warns only**, because a relay the
  deployment itself chose is not an attacker-chosen destination — the owner's
  decision, and the asymmetry between those two is the point rather than an
  inconsistency. `seiva-notifications` (0042) Web Push and the OIDC fetch (0040)
  do not, because neither has an outbound surface yet. The Decision's "there is
  no supported path to an unguarded outbound client" is a property of a framework
  where every path goes through the client, and the client is the slice above.

  (This bullet said "nothing injects it yet" until 2026-12-19, and was already
  false when it was written: `seiva-mail-dns` merged with `check_ip` in it. The
  sentence that made it wrong — "the first has no MX lookup" — had been true two
  slices earlier and was not re-read. The sibling bullet above said "nothing
  injects the client" until the callers slice landed on the same day, and that
  one was true when written.)

The status stays **Accepted** (2026-12-19): the design is the agreed direction,
the shared primitive the Decision asks for exists as its own crate, both vectors
with an outbound surface go through it, and the primitive can now answer the
question a name used to hide, the question a bare host used to need a fake URL
for, and the question a denylist could only ever ask about a host somebody had
written down. The client around it dials through the address the guard approved
and now carries the chain through the same door hop by hop, which is the half of
this ADR that an attacker reaches with one `Location` header and no DNS tricks at
all. The callers have started: the webhook delivery sender takes the guarded
client, so the one vector in this framework that posts tenant-controlled URLs
over the network now dials the address the guard approved, and there is no way to
hand that adapter an unguarded client because its constructor does not accept
one. Every mechanism the Decision names now exists — the policy, the lists, the
resolve-and-pin verdict, the client, the redirect loop, the per-destination
breaker and, since 2026-12-20, the short resolution cache — and the first caller
takes them. What is left is not a mechanism: it is the three vectors that have no
outbound call of their own to guard yet, and a cache that nobody turns on,
because the owner's decision is that turning it on means naming the rebinding
window it opens.
