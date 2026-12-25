# seiva-messaging

> **This crate is retired.** `0.4.1` is its last release, with the same code as `0.4.0`.
> It is now the module `seiva::messaging` of
> [`seiva`](https://crates.io/crates/seiva):
>
> ```toml
> seiva = { version = "0.6", features = ["messaging"] }
> ```
>
> To move a whole project from `0.4`, run this at its root:
>
> ```sh
> cargo install seiva-cli --locked
> seiva upgrade --dry-run   # lists the changes and writes nothing
> seiva upgrade
> cargo update
> ```
>
> The [release notes](https://github.com/ngolacloud/seiva/releases/tag/v0.6.0) say what changed.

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
- **NATS** — two modes. `NatsPublisher::connect_jetstream` publishes through
  JetStream and awaits the stream's `PubAck`: **at-least-once**, and a stream
  whose subjects cover the topic must exist. `NatsPublisher::connect` publishes on
  core NATS: **at-most-once** — the server stores nothing, so a message no
  subscriber is listening for is dropped. Use JetStream for the outbox relay.

The transactional-outbox → broker relay (the old `OutboxBus`) is **not** here:
consuming the in-database outbox is DORM's (`dorm-outbox`), and the relay loop
that drives it and publishes through a `Publisher` is a Seiva worker over that
crate.
