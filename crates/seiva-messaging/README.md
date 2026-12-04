# seiva-messaging

Messaging for [Delonix Seiva](../../README.md): a **CloudEvents 1.0** envelope, a
`Publisher` trait, and broker backends. Moved out of DORM with its git history
(the ORM/framework boundary — DORM ADR 0054): broker clients are cross-service
communication, so they belong to the framework, not the ORM. **Data-layer-free** —
this crate carries bytes to a broker and never touches a database.

- `CloudEvent` — the CloudEvents 1.0 envelope (`id`, `source`, `type`,
  `specversion`, optional `time`/`traceparent`, JSON `data`).
- `Publisher` — publish a `CloudEvent` to a topic.
- Broker backends behind features: **NATS** (`nats`), **AMQP/RabbitMQ** (`amqp`),
  **Kafka** (`kafka`). A build that uses none pulls no client library.

## Delivery guarantees

A publish returns `Ok` only once the broker has taken the message, so the outbox
relay never advances its cursor past an event the broker did not accept:

- **AMQP** — publisher confirms, and only an `ack` counts: a `nack` is an error.
  Messages are published `mandatory` (a message no queue receives comes back and
  is an error, instead of being discarded) and persistent (`delivery_mode = 2`;
  declare the queues the relay feeds as durable).
- **Kafka** — `produce` awaits the broker's ack.

The transactional-outbox → broker relay (the old `OutboxBus`) is **not** here:
consuming the in-database outbox is DORM's (`dorm-outbox`), and the relay loop
that drives it and publishes through a `Publisher` is a Seiva worker over that
crate.
