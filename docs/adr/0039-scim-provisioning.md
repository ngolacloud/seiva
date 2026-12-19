# ADR 0039 — `seiva-scim`: SCIM 2.0 user and group provisioning

- Status: Accepted (2026-12-19; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0006 (identity and authentication), ADR 0009 (per-module admin registration)

## Context

An enterprise customer does not create users in your platform by hand. Their
identity provider — Okta, Entra ID, Google Workspace — is the source of truth,
and it expects to *push* the directory: provision a user when an employee joins,
patch attributes when they change teams, and **de-provision** the moment they
leave. The protocol for that push is **SCIM 2.0** (System for Cross-domain
Identity Management, RFC 7643/7644). A platform without a SCIM endpoint cannot be
sold into an organisation that runs centralised joiner/mover/leaver automation —
it falls back to manual account admin, which is the thing the customer is paying
to avoid.

delonix-meet already carries this: a SCIM surface mapping an IdP's directory onto
its orgs/branches/seats. It is pure mechanism welded to the product's directory.
Every platform that onboards enterprises needs the same `/Users` and `/Groups`
CRUD, the same filtering and pagination, the same idempotent sync — while *what a
user maps to* (a seat, a branch, a role) is domain policy. Classic upstreaming
split.

The forces:

- **The IdP is the writer; we are the sink.** Provisioning is an inbound,
  server-authoritative flow: the IdP `POST`s/`PATCH`es, we reconcile. Our identity
  store (ADR 0006) is the target; the SCIM layer is an adapter in front of it, not
  a second directory.
- **Idempotent by `externalId`.** An IdP retries. The same user pushed twice must
  not create two accounts. `externalId` (the IdP's stable key) is the idempotency
  anchor: a create for a known `externalId` is a no-op-or-update, never a
  duplicate. The whole sync must be **reconcilable** — re-running it converges.
- **De-provisioning is a first-class operation, not a `DELETE`.** A leaver is
  deactivated/soft-deleted (`active: false`), preserving audit history and
  referential integrity, not hard-deleted out from under the data that references
  them. The IdP's `active` flag drives account state.
- **Tenant-scoped and fail-closed.** A SCIM token belongs to exactly one tenant;
  every `/Users` and `/Groups` operation is scoped to that tenant with no
  fail-open path (ADR 0019). An IdP for tenant A can never read, patch or
  de-provision tenant B's directory.
- **PII minimisation.** The directory carries names, emails, employee numbers.
  Only the attributes the product maps are stored; unmapped SCIM attributes are
  not silently hoarded, and secrets/tokens never land in logs.

## Decision

Add a new workspace member **`seiva-scim`** — a SCIM 2.0 provisioning surface,
data-layer-free, feature-gated, mapping onto the identity/directory of ADR 0006.

- **`/Users` and `/Groups`** — the SCIM 2.0 resource endpoints: `POST` (create),
  `GET` (read/by-id), `PUT` (replace), **`PATCH`** (RFC 7644 partial update, the
  operation IdPs lean on), and `DELETE` (routed to deactivate, not hard-delete).
  Responses carry the SCIM `meta`/`schemas` envelope and the `id`↔`externalId`
  pairing.
- **Filtering** — the SCIM `filter` query (e.g. `userName eq "a@b.com"`,
  `externalId eq "..."`), parsed into a **bounded, allowlisted** attribute set and
  pushed to the store as an indexed lookup — never an arbitrary expression against
  the database.
- **Pagination** — `startIndex`/`count` cursoring with a server-capped page size,
  so an IdP enumerating a large directory cannot request an unbounded scan.
- **Bulk** — the SCIM `/Bulk` endpoint for batched operations, each entry carrying
  its own idempotency so a partial failure is per-entry, not all-or-nothing.
- **Idempotent sync by `externalId`** — a `DirectorySink` port maps a SCIM
  resource to the product's user/group via `externalId`: an existing mapping
  updates, an absent one creates, and a re-push converges. The port is the seam
  where the product declares **org↔directory mapping** and any **custom
  attributes** (a seat, a branch, a role claim).
- **De-provisioning** — `active: false` (via `PATCH` or `DELETE`) deactivates the
  account through the identity store, preserving the row and its audit trail.
- **Auth and scope** — a bearer token issued to the IdP (via ADR 0038 or a
  provisioning key) authenticates every request; the token's tenant scopes every
  operation, fail-closed.

`tokio` enters with `default-features = false`; the `DirectorySink` is a port with
an in-memory double for tests and a DORM-backed adapter behind the `dorm` feature.
The provisioned resources register as `AdminResource`s (ADR 0009) so an operator
sees the synced directory in the console.

## Alternatives considered

- **A bespoke provisioning API per product.** Rejected: IdPs speak SCIM, not your
  REST dialect. A non-SCIM endpoint means every enterprise customer writes a
  custom connector — a sales blocker and a maintenance tax. SCIM is the interop
  contract the buyers already run.
- **Hard-delete on `DELETE`.** Rejected: a leaver's user row is referenced by
  meetings, audit entries and ownership records. Deactivation preserves integrity
  and history; a hard delete orphans data and erases the audit trail — the
  opposite of what a compliance-driven enterprise wants.
- **Trust the IdP's `id` as the key.** Rejected: our `id` and the IdP's are
  different namespaces. `externalId` is the IdP's stable key *by design*; anchoring
  idempotency on it is what the spec intends and what makes re-sync converge.
- **Fold SCIM into `seiva-identity`.** Rejected: `seiva-identity` is a
  transport-free verifier (ADR 0006); SCIM is an inbound HTTP provisioning surface
  with its own schema envelope, filter grammar and bulk semantics. A separate
  crate keeps the verifier network-free and lets provisioning evolve independently.

## Consequences

- **Performance.** Filters compile to **indexed** attribute lookups over a bounded
  allowlist (no arbitrary query); pagination is server-capped; `/Bulk` batches an
  IdP's initial import. The crate links no runtime and is zero-cost for a platform
  that does not offer provisioning.
- **Security.** Every request is authenticated by the IdP's bearer token and
  **tenant-scoped fail-closed** (ADR 0019) — cross-tenant provisioning is
  impossible; only mapped attributes are stored (**PII minimisation**); secrets
  never log. An IdP for one tenant cannot touch another's directory.
- **Resilience.** `externalId` idempotency means a retried or replayed push never
  duplicates an account; the whole sync is **reconcilable** — re-running it
  converges to the IdP's state; de-provisioning is a reversible deactivation that
  preserves audit history and referential integrity.
- delonix-meet stops maintaining a hand-built SCIM surface and keeps only its
  **org↔directory mapping** (which SCIM attribute becomes a seat/branch/role) as
  policy in the `DirectorySink`; every future Seiva platform gets enterprise
  joiner/mover/leaver automation for free.
- It does **not** make Seiva an identity provider: SCIM is the *inbound* sink that
  lets an external IdP own the directory, complementing the OIDC login flow
  (ADR 0040) on the authentication side.

## Implementation status (measured 2026-12-16, replacing the 2026-12-15 entry)

**The resource model, the port, the idempotent sync, RFC 7644 `PATCH`, the read
side and both the `/Users` and `/Groups` transports are built; listing, and
deleting a group, cannot be.** The crate `crates/seiva-scim` is a workspace member and
data-layer-free; the transport lives behind the optional `http` feature, so
without it the crate still links no runtime and no transport — measured as zero
`axum`/`hyper`/`tokio` edges in `cargo tree -e normal`, against six with the
feature on, which is the Consequences' "zero-cost for a platform that does not
offer provisioning" kept rather than asserted. The
2026-12-15 entry said nothing was built, and it was right at the time; the first
entry of 2026-12-16 counted `PATCH` among the missing, and that was right until
the slice below.

### Built

- **Corrected 2026-12-19: extensions now really are carried through.** This
  section claimed "`extensions` is carried through on a whole-resource push" and
  it was **not**. `ScimUser::extensions` was an ordinary field, so an extension —
  which SCIM puts at the *top level* keyed on its schema URN (RFC 7643 §3), the
  way every Entra ID tenant sends
  `urn:ietf:params:scim:schemas:extension:enterprise:2.0:User` — matched no field
  and serde discarded it **without a word**. `department` and `employeeNumber`
  arrived and vanished, and the `DirectorySink` this ADR describes as deciding
  what the product does with them never saw them. Measured, not inferred: a
  parse of Entra's own body returned `extensions = {}`.
  - The field is now `#[serde(flatten)]`, with **only URN-keyed members
    collected**. Flattening alone would take every unrecognised top-level member,
    and `tenant` is what makes that a security property rather than tidiness:
    `ScimUser::tenant` is `#[serde(skip)]` precisely so a body cannot name its
    own tenant (ADR 0019), and a bare flatten would put the body's
    `"tenant": "other"` back into the resource under a key an adapter may well map
    onto a column — echoed to the caller, stored in the directory. A member keyed
    on a URN cannot collide with a core attribute, which is why RFC 7643 keys
    extensions that way.
  - A non-URN member is **dropped, not refused**, exactly as an unrecognised
    member was dropped before. ADR 0019's property is that a body naming its
    tenant is *structurally ignored* — nothing to compare, nothing to get wrong —
    and a `400` would trade that for a rule somebody has to keep. A misspelled
    core attribute is therefore still ignored rather than reported; making it a
    `400` that names the attribute is a tightening **the owner can ask for**.
  - Three tests over the real router: the extension reaches the sink whole and
    goes back out at the top level under its URN (and never under a key called
    `extensions`, which SCIM does not define); `tenant`, a misspelling and a
    `returnUrl` (which *contains* `urn` and is not one) are not collected while a
    URN member beside them is; and a `PUT` **replaces** the
    extensions rather than merging, so a department a new body leaves out is
    actually gone.
- **`ScimUser` / `ScimGroup` / `ScimMember`** — the resource model with the
  `schemas` and `meta` envelope. The internal id is **derived** from the
  provider's `externalId` and is not a field: there is no `id` on the wire for a
  provider to forge, and a resource deserialized from a request cannot carry a
  stale one. A test asserts the serialized form has neither `id` nor `tenant`.
- **No mapping table.** The derivation reuses `seiva_ports::external_id`, the
  deterministic FNV-1a the seed loader already used — the same `externalId`
  derives the same id on every pod and every run, so there is no
  `scim_external_ids` row to lose or to diverge. That function moved from
  `seiva::seed` to `seiva-ports` for this, and `seiva::seed::external_id` is now
  a re-export: a satellite must not depend on the facade (ADR 0056).
- **`DirectorySink`** — the seam where the product maps a resource onto its own
  user or group. The port writes down three obligations an adapter carries: key
  on the derived id, report `Unchanged` honestly, and deactivate rather than
  delete.
- **`Provisioner`** — the idempotent sync. Thirteen pushes of an unchanged user
  produce **one** write and one row, which is the property an hourly directory
  sync depends on. De-provisioning sets `active: false` and keeps the row; a
  second de-provision reports `Unchanged`.
- **Fail-closed tenant scoping.** The tenant is fixed at construction from the
  provisioning token. A resource claiming a different tenant is **refused**, not
  re-scoped (ADR 0019), and a resource claiming none inherits the token's. Two
  organizations provisioning the same person get the same derived id in two
  separate directories.
- **`InMemoryDirectorySink`** behind the `testing` feature, honouring the port's
  three obligations so a test over it means something.
- **RFC 7644 §3.5.2 `PATCH`** — `PatchOp`, the path parser and
  `Provisioner::patch_user` / `patch_group`. The bodies the tests apply are the
  ones Entra ID and Okta put on the wire, the string `"True"` for a boolean
  included: an implementation that accepts only well-formed SCIM accepts nothing.
  Four properties it holds, each with a test aimed at it alone, because a probe
  that disabled any one of them left the rest of the suite green:
    - **All-or-nothing.** The operations are applied to a copy and written back
      only once every one of them succeeded. A provider that sends four
      operations and is refused on the third must not find the first two applied:
      RFC 7644 says a failed `PATCH` leaves the resource as it was, and a
      half-applied patch is drift neither side can see.
    - **Nothing is ignored.** Every unsupported path, every filter operator
      outside `eq`, and every operation on `id` or `externalId` comes back as an
      error carrying a SCIM `scimType`. A `200` with nothing applied leaves the
      provider believing the directory matches.
    - **Converging twice changes nothing twice.** Adding a member already in the
      group, replacing a value that is already the value and removing a member
      who already left all report `Applied::Unchanged`, and a converged patch is
      **not even sent** to the sink — proved by counting the sink's calls, not its
      writes, because a sink that reports `Unchanged` honestly hides the
      difference.
    - **`id` and `externalId` are immutable.** The internal id is derived from
      `externalId`, so accepting a patch of it would re-key the resource and leave
      the old row orphaned under a derivation nobody would reproduce.
    - **The `op` verb is read however the provider capitalises it.** Microsoft's
      client sends `"Add"`; a server that refuses that refuses every group
      membership change Entra ID makes, and the refusal arrives as a
      deserialisation failure, before any of the careful errors above. It still
      goes out lowercase, and a verb that is not one of the three is still
      refused.
- **The read side: `filter`, pagination with a server cap, and `ListResponse`.**
  A provider reconciles by asking — Okta sends `userName eq "…"` before every
  create to find out whether the user already exists, Entra pages the directory
  with `startIndex` and `count` — and every one of those is a read the caller
  controls. Three things stand in the way of that being a problem:
    - **There is no unbounded page.** `count` is clamped to `MAX_PAGE_SIZE`
      (200) and a request naming no `count` gets `DEFAULT_PAGE_SIZE` (50) rather
      than everything. Without the cap one `?count=1000000` is a directory dump
      and a memory spike, from a caller who is authenticated and therefore does
      not look suspicious.
    - **Only allowlisted attributes can be filtered**, per resource kind:
      `userName`, `externalId` and `active` on users, `displayName` and
      `externalId` on groups. Anything else is refused with `invalidFilter`.
      Honouring an arbitrary filter would turn a provisioning endpoint into an
      oracle answering "does a user with this address exist" for any address, and
      against a SQL adapter it is an unindexed scan on request. Dropping it
      silently is worse still: a filter that is ignored returns **everything**.
    - **The scope is an argument, not an afterthought.** A list takes the tenant
      and matches only that tenant's resources, so one customer's provisioning
      token cannot hunt for another customer's user — ADR 0019's fail-closed rule
      applied to the read side. `userName` matches case-insensitively, because
      SCIM makes it case-insensitive for uniqueness and a provider that stored
      `Ana@` must find its own user when it asks for `ana@` or it duplicates on
      every cycle; `externalId` does **not**, because it is the provider's own key
      and folding it would make two distinct keys one identity.

  The RFC's clamps are clamps and not refusals: §3.4.2.4 reads a `startIndex`
  below 1 as 1 and a negative `count` as 0, a `count` of 0 answers "how many are
  there?" without fetching them, and a `startIndex` past the end is an empty page
  — a provider paging a directory that shrank underneath it has done nothing
  wrong, and a `400` would stop its whole sync.

Validation refuses before any write: an empty `externalId`, an empty `userName`,
an empty group `displayName`, or any member without a key — a half-synced group
is not reachable.

- **The `/Users` transport (2026-12-18).** `POST`, `GET`, `PUT`, `PATCH` and
  `DELETE` on `/Users` and `/Users/{id}`, behind the optional `http` feature.
  Three things the handlers do not decide, because the layers below already did.
  *Who the caller is*: `seiva_http`'s `Ctx` reads the authenticated `Principal`
  from the request extensions, so a router mounted **without** `seiva_http::authn`
  sees the anonymous principal and answers `403` to everything — forgetting the
  middleware fails closed, which a test pins by sending a request with no principal
  at all. *Which tenant*: from the token via `Ctx::tenant`, never from a body, and
  a principal holding the permission but naming **no** tenant is refused rather
  than read as "every tenant" — the shape of a provisioning token a deployment
  forgot to scope. *What the body means*: `Provisioner` and the patch parser
  validate, and their `status`/`scimType` are rendered rather than re-derived.
  `POST` answers `201` only when the directory did not hold the resource, so an
  hourly re-push of a whole directory is not told it created everything again. A
  `PUT` whose body derives a different id than the path is refused `mutability`,
  because serving it would create a second resource and orphan the first. `DELETE`
  answers `204` and **deactivates**, keeping the row and its audit trail. `PATCH`
  and `DELETE` reach the resource by its SCIM `id` even though the port is keyed on
  `externalId`: the id is resolved by **reading the row**, which is the same
  forward move that lets a group member be removed by SCIM `id`, and is why adding
  one that way stays refused — there is no row to read it from yet.
- **SCIM errors, not RFC 9457 problems (2026-12-18).** Every refusal — including
  the authorisation ones, which arrive as a `seiva_http::Problem` — is rendered
  into RFC 7644 §3.12's envelope as `application/scim+json`, with `status` as a
  **string** and the port's own `scimType` where there is one. Entra and Okta
  branch on `scimType` to decide whether to retry, quarantine or flag an
  attribute, so a problem document would turn a precise refusal into an opaque
  failure. A tenant refusal deliberately carries **no** `scimType`: the body is
  well-formed and no correction to it would help, and a provider told
  `invalidValue` would quarantine the resource and keep retrying.
- **Cross-tenant reads answer `404`, not `403` (2026-12-18).** The directory is
  keyed on the derived id alone, which carries no tenant, so a row read back may
  belong to another organisation. The check is `Scoped::owned_by`, which has no
  `into_inner`, so a handler that forgot it could not reach the resource to return
  it. `404` rather than `403` because the derivation is public: anyone who knows an
  `externalId` knows the id, and a `403` would confirm which ids exist in other
  tenants — an enumeration oracle over the whole fleet. `PATCH` and `DELETE` run
  the check **before** acting, since reading the row back afterwards would already
  have written another organisation's data.
- **Three defects the transport found in the resource model, and fixed
  (2026-12-18).** None was reachable before, because nothing had ever
  deserialized a provider's body or rendered a resource for a client.
  1. **`meta` was mandatory on input.** It is server-assigned and read-only
     (RFC 7644 §3.1), and Entra's `POST /Users` carries none, so every real
     create would have been refused `invalidSyntax`. `meta` now defaults to the
     resource's own kind. `displayName`, an email's `type` and each part of `name`
     were mandatory the same way, for the same reason — the model had only ever
     travelled *outward*, where `skip_serializing_if` reads like optionality but
     says nothing about the way in.
  2. **The returned resource carried no `id`.** `ScimUser` has no `id` field on
     purpose, and a test pins that absence so an inbound body has nothing to
     forge — but RFC 7644 §3.1 requires `id` on a *returned* resource, and a
     provider reads it from the `POST` response to build every later URL. The
     transport injects it on the way out, which keeps both properties.
  3. **A SCIM `id` could not be read back.** `id_to_string` had no inverse, so a
     path segment could not become an `Id`. `id_from_string` is the exact inverse
     and only that: upper-case hex, a `urn:` prefix, a dashed UUID and a truncated
     id are all refused rather than coerced, each of which would otherwise resolve
     to a different row or to none while looking like the caller's own id in the
     log.

- **The `/Groups` transport (2026-12-18).** `POST`, `GET`, `PUT` and `PATCH` on
  `/Groups` and `/Groups/{id}`, with the same authorisation, tenant and `404`
  rules as `/Users` but against `GROUP_SCOPE`: a product may well give an identity
  provider one scope and not the other, and a test pins that a user-only token is
  refused every group route while its `/Users` writes still succeed. `DELETE` and
  the listing answer `501` for reasons below.
- **The member object, which is a fourth model defect this transport found
  (2026-12-18).** `ScimMember` carries an `externalId`; **the spec's member object
  has no such attribute**. RFC 7643 §4.2.1 names a member by `value` — the
  member's `id` — with an optional `$ref` and `display`, and Entra sends exactly
  that. Measured: a real `POST /Groups` body was refused `missing field
  externalId`, so group provisioning could not have worked at all. The wire shape
  now lives in the transport, beside the `id` it already injects, and the model
  keeps its internal shape and its tests. Both spellings are accepted: `externalId`
  for a product that already keys on it, `value` for a provider.
  A member named by `value` is **resolved by reading the user it names** — sound
  because the id is the forward derivation of that user's own `externalId`, so the
  directory is the mapping table for what it already holds. A member the directory
  does not hold is refused with `Provision the user before the group that contains
  it` rather than invented, and a member belonging to **another tenant** is refused
  too, since otherwise a group's own tenant would say nothing about who is in it.
  On the way out each member is rendered as `{"value": "<its id>"}`, because
  serialising `ScimGroup` straight out would emit `{"externalId": …}`, which a
  provider reading back its own group would not recognise.
  The asymmetry ADR 0039 recorded survives and is pinned by a test: a
  whole-resource push can resolve a member by reading, `PATCH … add members`
  cannot and still refuses. The two paths disagree on purpose, and the open
  decision below is what would settle it.

Thirty-six transport tests (corrected 2026-12-19: the figure read thirty-three,
which was right until this slice added three — `groups_transport` 16 +
`users_transport` 20, measured with `cargo test -p seiva-scim --all-features
--locked --no-fail-fast`), and twenty-four probes each killing between one and
sixteen of them. One of the **first twelve** — the `/Users` round, before
`/Groups` doubled the count — found a hole in a test rather than in the code: the
upper-case refusal was being proved against an empty directory, where the `404`
came from "no such row" and not from the spelling, so the test now pushes the
resource first. (Corrected 2026-12-19: this sentence read "one of the twelve"
while the sentence above it already said twenty-four. The `/Groups` slice raised
the first half and left the second behind; `git log -L` on the paragraph dates
the leftover to the `/Users` slice, where twelve was the whole set.)

### Not built

- **Deleting a group cannot be served, and this slice measured why.**
  `DELETE /Groups/{id}` answers `501`. `DirectorySink` has `upsert_group` and
  `find_group` and **nothing else**: no `set_group_active` to mirror
  `set_user_active`, and no removal; `Provisioner` has no `deprovision_group`
  either. There is no call to make. Users are different on purpose — the third
  obligation is "deactivate, never delete", and a *user* has an `active` flag to
  clear, which a group has not. `204` is again the answer that would do damage: a
  provider told the group is gone stops sending it, and an operator then sees a
  group the directory still holds with every member it had. **The owner's call:**
  either `ScimGroup` gains an `active` flag and the sink a `set_group_active`, or
  the sink gains a real removal and the "never delete" obligation is stated as
  applying to users only, or group lifecycle stays out of SCIM and an operator
  removes groups through the console.
- **Listing cannot be served, and this slice measured why.** `GET /Users` answers
  `501`, because **`DirectorySink` has no method that enumerates**: `find_user`
  and `find_group` take one id each, and `list_users`/`list_groups` exist only on
  the in-memory double, where they read the double's own `BTreeMap`. The filter
  grammar, the server-capped paging and the `ListResponse` envelope are all built
  and tested — there is simply nothing for a real adapter to be asked. The
  Decision above already assumes otherwise, where it speaks of "an IdP enumerating
  a large directory". The `501` is deliberate and the successful answer is the
  dangerous one: a provider reconciling its directory reads an empty page as
  *every user I know is gone* and can follow it with a deprovisioning sweep, so a
  `200` with an empty `ListResponse` would be worse than a refusal. A bad filter
  is still answered `400` with its own `scimType` **before** the `501`, so a
  provider learns about a mistake it can fix rather than being told the whole
  endpoint is missing. **The owner's call:** either `DirectorySink` gains read
  methods that enumerate — adding them with a default body that refuses keeps it
  non-breaking, while requiring them is a breaking change to a published trait —
  or a separate read port carries them, leaving the write sink as it is.
- **Adding a group member by its SCIM `id` cannot be done, and this slice
  measured why.** Entra ID sends `{"op":"add","path":"members","value":[{"value":
  "<id>"}]}`, naming the member by the `id` it read back from `/Users`. That id
  is the forward FNV-1a derivation of the `externalId`, and FNV-1a does not run
  backwards, so with no mapping table there is nothing to resolve it to. The
  operation is refused with `PatchError::UnresolvableMember` rather than guessed:
  inventing an `externalId` would create a second, orphaned identity. **Removal by
  SCIM `id` does work**, because matching runs the derivation forward over the
  members the group already holds. **The owner's call:** either `DirectorySink`
  gains a reverse lookup (`id` → `externalId`, which is a mapping table by another
  name and contradicts this ADR's central decision), or the provider is required
  to send `externalId` in member objects, or the derivation stops being the
  mapping table. Nothing here has chosen.
- **No `If-Match`.** `patch_user` reads, applies and writes with nothing holding
  the row in between, so two patches racing on one resource can lose an update.
  RFC 7644 §3.14's ETag precondition closes it and needs the transport first.
- **No enterprise-extension `PATCH` paths.** A path like
  `urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department` is
  refused as unparseable rather than half-handled; patching *into* an extension
  is a later slice. A whole-resource `POST` or `PUT` does carry extensions —
  which this entry asserted before it was true; see "Corrected 2026-12-19" in
  "Built".
- **Only `eq`, and no sorting.** `and`, `or`, `not`, `pr`, `co`, `sw`, `ew` and
  the comparison operators are refused rather than half-implemented, for the same
  reason the `PATCH` path parser refuses them: a filter matched loosely returns
  the wrong people. `sortBy` and `sortOrder` are not read; the order is the
  directory's own, which for the in-memory sink is by derived id — stable, so
  paging cannot show the same person twice. There is no `/Bulk`.
- **The port cannot say *which tenant's* row, and this slice measured it.**
  `DirectorySink::find_user`, `find_group` and `set_user_active` are keyed on the
  derived `Id` alone, and the derived `Id` does not include the tenant. Two
  organisations that happen to share an `externalId` therefore collapse onto one
  id, and a sink that is one table cannot hold both: the second push silently
  overwrites the first, and the first organisation is never told. The Decision's
  "the same derived id in two separate directories" quietly requires the product
  to partition its storage *outside* the port; nothing in the port says so, and
  `Provisioner::patch_user` reads by id and only then checks the tenant on what
  came back. A test pins the collapse so the gap is visible in the suite rather
  than only in an argument. **The owner's call:** either the port's read methods
  take a scope — a breaking change to a published trait — or the derivation takes
  the tenant in, or the ADR states the partitioning requirement as the adapter's
  fourth obligation.
- **No persistent adapter and no console.** The in-memory sink is the only
  implementation, and the provisioned resources do not register as
  `AdminResource`s, so an operator cannot see the synced directory.
- **No bearer token.** The ADR's "a bearer token issued to the IdP (via ADR 0038
  or a provisioning key)" needs the transport first; the tenant scoping it feeds
  is built and waiting for it.

The status is **Accepted (2026-12-16; built in part — see "Implementation
status")**.
