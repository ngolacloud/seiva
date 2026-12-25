-- The events use cases leave to be delivered (see `SqlxOutboxRelay`).
CREATE TABLE seiva_outbox (
    id bigserial PRIMARY KEY,
    topic text NOT NULL,
    payload bytea NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT now(),
    forwarded_at timestamptz,
    attempts integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz,
    last_error text,
    dead_at timestamptz
);
CREATE INDEX seiva_outbox_due ON seiva_outbox (id)
    WHERE forwarded_at IS NULL AND dead_at IS NULL;

-- Which subscriber has already handled which event.
CREATE TABLE seiva_idempotency (
    key text PRIMARY KEY,
    fingerprint text NOT NULL,
    response bytea,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
