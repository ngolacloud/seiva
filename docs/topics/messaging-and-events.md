# Messaging and events

Modules cooperate through events, not calls. A module publishes what happened; the
composition root decides who reacts. Neither module knows the other.

```
use case ──publish──▶ outbox (same transaction) ──relay──▶ subscribers ──▶ another module's use case
                                                                      └──▶ a broker
```

## Publish

The application publishes a topic and a payload, inside its transaction:

```rust
events.publish("orders.placed.v1", &serde_json::to_vec(&data)?).await?;
```

`EventPublisher` is a port, so a test replaces it with a double. On sqlx,
`SqlxOutboxPublisher` writes the event to the `seiva_outbox` table in the same
transaction as the change: both are saved, or neither is. Outside a
[transaction](data-layer/transactions.md) it returns an error.

Put a version in the topic (`orders.placed.v1`), because others depend on its shape.

## React

A subscriber handles one topic. It lives in the composition root, the only place that
knows both modules:

```rust
struct ReserveStock;

#[async_trait]
impl EventSubscriber for ReserveStock {
    fn subscriber_id(&self) -> &str {
        "inventory.reserve-stock"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        // call the use case of the module that reacts
        Ok(())
    }
}
```

## Deliver

`SqlxOutboxRelay` reads the outbox and calls the subscribers. Register them and run it
as a [worker](background-workers.md):

```rust
let mut registry = SubscriberRegistry::new();
registry.register("orders.placed.v1", Arc::new(ReserveStock));

let relay = SqlxOutboxRelay::new(pool, "shop-api", registry, RelayPolicy::default());
let config = WorkerConfig::new("outbox", Duration::from_millis(500)).drain_fast_at(1);
tokio::spawn(run_worker(config, shutdown_signal(), move || {
    let relay = relay.clone();
    async move { relay.pass().await }
}));
```

It needs two tables: `outbox_migrations()`, and `idempotency_migrations()` for the
record of who already handled what (see
[Migrations](data-layer/migrations.md#the-frameworks-own-tables)).

| What to expect | |
|---|---|
| A write in the same database | Happens exactly once: it commits with the delivered mark |
| Any other effect (mail, an HTTP call, a broker) | At least once: make it idempotent |
| Order | Not guaranteed: a failed event waits while later ones go on |
| Several replicas | Safe: each event is taken by one of them |
| A subscriber that panics | Counts as a failure, and the relay goes on |
| Repeated failure | Set aside: list with `dead(limit)`, retry with `replay_dead(id)` |

Delivered rows stay until you call `purge_delivered(age)`.

!!! tip "Keep subscribers short"
    The transaction stays open while a subscriber runs. For slow work,
    [enqueue a job](durable-jobs.md).

On SeaORM, `seiva_persistence::seaorm::outbox_relay` gives you this same relay. DORM uses
`SqlxOutboxRelay`: its events are in the same outbox.

## Cross to another service

When the module that reacts is another service, a subscriber forwards the event to a
broker, and the other service consumes it there:

```rust
struct ForwardToBroker {
    broker: NatsPublisher, // NatsPublisher::connect_jetstream("nats://127.0.0.1:4222").await?
    topic: &'static str,
}

#[async_trait]
impl EventSubscriber for ForwardToBroker {
    fn subscriber_id(&self) -> &str {
        "broker.forward"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        self.broker.publish(self.topic, event).await?;
        Ok(())
    }
}
```

`seiva::messaging` has a publisher for NATS, Kafka and AMQP, each behind a feature
(`messaging-nats`, `messaging-kafka`, `messaging-amqp`). With NATS, use
`connect_jetstream`: plain `connect` loses the event when nobody is listening. The consumer
sees some events twice, so it must skip an event id it already handled.

## The envelope

Every delivered event is a **CloudEvent**: `id`, `source`, `type` (the topic) and
`data`. The relay adds the envelope; the application never sees it.

## Related

- [Transactions and the unit of work](data-layer/transactions.md) · [Background workers](background-workers.md)
- [Durable jobs](durable-jobs.md) · [Outbound HTTP and webhooks](outbound-http.md)

---

*Part of the [Seiva documentation](../index.md).*
