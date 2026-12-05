# ADR 0050 — Fence webhook ledger writes by the claim that made them

- Status: Accepted
- Date: 2026-12-04
- Deciders: NgolaCloud
- Follows: ADR 0033 (webhook delivery engine)

## Context

The webhook delivery engine (ADR 0033) runs on N replicas over one
`DeliveryLedger`. A tick *claims* due rows under a lease (30 s by default):
`claim_due` marks them `in_flight` with `lease_until = now + lease`, and a row
whose lease has lapsed is claimable again, which is how a crashed worker's rows
are recovered. Since 0.2.6 the tick starts a POST only while it can finish
inside three quarters of the lease, and releases the rest back to `Pending`.

The last quarter is headroom for the ledger writes, and nothing more.
`DeliveryLedger::record(id, update)` had no owner check: it wrote the row
whatever had happened to it since the claim. If a write took longer than the
headroom (a slow database, a pool wait, a GC pause), the lease lapsed, another
replica claimed the row and started sending it, and the late write then
overwrote that replica's row. A late *release* put an in-flight row back to
`Pending`, so a third claim sent the webhook again while the second was still
sending it. A late *retry* turned a row the second replica had already
`Delivered` back into a due retry, so it was sent once more. Lease safety
depended on how fast the database answered.

## Decision

**Every claim gives the row a fencing token, and a ledger write lands only if
the row is still in flight under that token.**

- `ClaimToken` is a per-row counter. `claim_due` increments it for every row it
  leases and returns it in the new field `Delivery::claim`. A row that was never
  claimed carries `ClaimToken::UNCLAIMED` (0).
- `DeliveryLedger::record` takes the token:
  `record(&self, id, claim: ClaimToken, update)`. It writes only if the row is
  `InFlight` **and** its current token equals `claim`; the check and the write
  are one atomic step. Otherwise it returns the new `LedgerError::Fenced` and
  changes nothing. An unknown id is still `NotFound`.
- The engine passes the token of the claim it is working under to every write,
  outcomes and releases alike. A fenced write is logged at `warn` and counted in
  the new `TickReport::fenced`; it is never counted as the outcome it would have
  recorded.
- A lapsed lease alone does not fence a write. If no other claim took the row,
  the write still lands, which avoids a pointless resend.
- The DORM ledger stores the token in a new `claim_token BIGINT NOT NULL
  DEFAULT 0` column. `claim_due` sets `claim_token = claim_token + 1` in its
  `UPDATE … RETURNING`, and `record` adds `AND claim_token = $7 AND status =
  'in_flight'` to its `WHERE`. When no row matches, a second query tells
  `NotFound` from `Fenced`; it runs only on that path. `delivery_migrations()`
  adds the column to an existing table with `ADD COLUMN IF NOT EXISTS`.

## Alternatives considered

- **Fence on `lease_until`** (the column already exists): write only while
  `lease_until` still equals the value of this claim. This needs no new column,
  but two claims can produce the same `lease_until` when replica clocks disagree
  or `now` is injected, and it ties correctness to clock values. A counter
  cannot collide.
- **A random token (UUID) per claim.** Just as correct, but it needs a random
  source in the ledger and a wider column, and it is not ordered. Ordering is
  useful in tests and logs ("the newer claim").
- **An owner id per replica plus `lease_until`.** It needs a stable replica
  identity in configuration and still breaks when the same replica claims a row
  twice (its own late write from an earlier tick).
- **Refuse any write after the lease lapsed.** Simpler, but it throws away
  outcomes no one else has superseded. A `Delivered` that arrives a second late
  would cause a resend for no reason.
- **Keep the API, check in the engine** (re-read the row before writing). This
  is a read-then-write race: the row can be claimed between the read and the
  write. The check must happen where the write happens.

## Consequences

- A slow ledger write can no longer overwrite a row another claim holds. The
  release race that sent a webhook twice is gone. A late outcome can no longer
  undo another replica's `Delivered`.
- The webhook can still be sent twice when a lease lapses **while** a POST is in
  flight. That is the at-least-once contract of ADR 0033, and the receiver
  deduplicates it on the `webhook-id`. The fence only ensures that the ledger
  reflects the newest claim.
- **Breaking (0.3):** `DeliveryLedger::record` gains a parameter, `Delivery`
  gains the public field `claim`, `LedgerError` gains `Fenced`, and
  `TickReport` gains `fenced`. Every `DeliveryLedger` implementation must store
  and check a token. A custom ledger that ignores the token compiles but is not
  fenced. The trait documentation states the contract, and the in-memory and
  DORM ledgers are the reference implementations.
- The DORM table needs the `claim_token` column. `delivery_migrations()` adds it
  with an idempotent `ALTER TABLE`. Rows that already exist start at token 0, so
  a row a pre-0.3 worker holds in flight is re-claimed normally once its lease
  lapses. During a rolling upgrade, writes from pre-0.3 workers are not fenced
  until they are replaced.
- Enforced by regression tests that fail without the fence: the in-memory
  ledger's fence tests and two engine tests in
  `crates/seiva-webhooks/tests/delivery.rs`, and the live DORM test
  `dorm_ledger_fences_a_write_from_a_superseded_claim` against PostgreSQL.
  The engine tests are:
  - `a_late_release_cannot_free_a_row_another_replica_is_sending`
  - `a_late_outcome_cannot_overwrite_the_newer_claims_result`
