# Part 3: Events between modules

The shop's modules never call each other. They cooperate through **domain
events**: a module publishes a fact about its own data, and other modules react.
This is what keeps them independent — and what makes the microservice split in
Part 9 possible.

## One use case, one transaction, one event

Every write use case runs inside a single `UnitOfWork::transaction`, and it
publishes its event **inside that transaction**. With a database (Part 4) the
event lands in a transactional **outbox** in the *same* transaction as the
business change, so the two commit together or not at all. Here is `orders.place`,
from `shop-orders-application`, condensed:

```rust
self.uow.transaction(scope, || async {
    self.repository.save_order(&order).await?;
    self.events.publish(OrderPlaced::TOPIC, &payload).await   // same transaction
}).await?;
```

`scope` is the tenant the transaction runs for, read from the caller's `Ctx`: every
transaction must name one. The topic, `orders.placed.v1`, comes from the event's typed
contract in the facade rather than from a string written here.

The application layer depends only on the `EventPublisher` **port** — it does not
know whether the event goes to an in-memory recorder (tests), a log, or a broker.
That decision belongs to the composition root.

## The order flow

In `apps/shop-api` one reaction is live: placing an order reserves its stock, with no
direct call between the two modules.

```text
orders.place ──▶ orders.placed.v1 ──▶ outbox ──▶ InventorySubscriber ──▶ inventory.reserve
```

- `orders` publishes **`orders.placed.v1`** with the order's lines.
- `InventorySubscriber` reserves stock for each line through the real `inventory` use
  case. Delivery is at-least-once, so an inbox drops an event it has already handled:
  the same order never reserves twice.

The other modules publish as well — `inventory.reserved`, `payments.captured` or
`payments.declined`, `notifications.sent` — but nothing subscribes to those yet.
Charging on a reservation and confirming on a payment would each be one more
subscriber in the composition root.

Each module only ever touches its own data. The flow is a sequence of
*facts*, not a call stack.

## Who wires the reactions?

The **composition root** (`apps/shop-api`) owns the wiring: `InventorySubscriber`
lives there, and it is registered for the topic it handles.

```rust
let mut registry = SubscriberRegistry::new();
registry.register(OrderPlaced::TOPIC, Arc::new(inventory_subscriber));
```

The modules stay oblivious; swap the wiring and the same modules behave differently.
Something must then drain the outbox. The example does it in its end-to-end test
(`apps/shop-api/tests/choreography_e2e.rs`) with `drain_in_process`; its binary only
serves HTTP. A service with a database runs `SqlxOutboxRelay` in a worker (Part 4).

This is also the seam for Part 9: when a module gets its own service, nothing in the
module changes — only *where* its reaction runs and *how* the event reaches it (an
in-process bus becomes a broker topic).

See [Messaging and events](../../topics/messaging-and-events.md) for the broker
options and the CloudEvents envelope, and
[Background workers](../../topics/background-workers.md) for the outbox relay that
forwards committed events.

## Next

[Part 4: The data layer](part-4-the-data-layer.md).

---

*Part of the [Seiva documentation](../../index.md).*
