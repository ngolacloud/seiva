//! Composition-level test for the `orders` example: wire the `OrdersService`
//! over the **real** in-memory adapter ([`InMemoryOrderRepository`]) and the
//! framework's test ports, then drive the module through the service's inherent
//! use-case methods (`place`/`get`/`list`).

use seiva_core::testing::{InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator};
use shop_orders_application::OrdersService;
use shop_orders_facade::{DomainEvent, LineDto, OrderId, OrderPlaced, PlaceOrder};
use shop_orders_infrastructure::InMemoryOrderRepository;

fn service() -> OrdersService<
    InMemoryOrderRepository,
    SequenceIdGenerator,
    InMemoryUnitOfWork,
    RecordingEventPublisher,
> {
    OrdersService {
        repository: InMemoryOrderRepository::new(),
        ids: SequenceIdGenerator::new(),
        uow: InMemoryUnitOfWork::new(),
        events: RecordingEventPublisher::new(),
    }
}

#[tokio::test]
async fn full_flow_over_the_real_in_memory_adapter() {
    let svc = service();

    let order = svc
        .place(PlaceOrder {
            customer: "Ada".into(),
            lines: vec![
                LineDto {
                    product_id: 10u128.into(),
                    qty: 2,
                },
                LineDto {
                    product_id: 11u128.into(),
                    qty: 1,
                },
            ],
        })
        .await
        .expect("place");

    assert_eq!(
        svc.get(OrderId { id: order.id.get() }).await.expect("get"),
        order
    );
    assert_eq!(svc.list().await.expect("list"), vec![order.clone()]);

    // The adapter actually holds the row.
    let stored = svc.repository.orders();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].lines.len(), 2);
    assert_eq!(stored[0].status, "placed");
}

// ---------------------------------------------------------------------------
// ADR 0046's fitness gate, over the REAL registry.
//
// The registry is link-time: `registered_events()` sees what is compiled into
// *this* binary. ADR 0046's own status recorded that its two diagnostics were
// "public functions that no gate runs over the repository's real events", and
// refused to patch that with a test over an empty registry, because such a test
// "would pass by default and prove nothing". This test binary links
// `shop_orders_facade`, which now registers one. That is what makes the
// assertions below bite.
// ---------------------------------------------------------------------------

#[test]
fn the_modules_events_are_registered_and_the_registry_is_not_empty() {
    let events = seiva::event::registered_events();
    assert!(
        !events.is_empty(),
        "an empty registry makes every assertion below vacuous"
    );
    let placed = events
        .iter()
        .find(|c| c.topic == "orders.placed.v1")
        .expect("the orders module registers its event");
    assert_eq!(placed.type_name, "OrderPlaced");
}

#[test]
fn no_two_events_in_this_binary_claim_the_same_topic() {
    assert_eq!(
        seiva::event::event_registry_conflicts(),
        Vec::<&str>::new(),
        "two events sharing a wire type silently share a contract"
    );
}

#[test]
fn every_registered_topic_carries_a_version() {
    assert_eq!(
        seiva::event::unversioned_event_topics(),
        Vec::<&str>::new(),
        "a topic with no `.vN` cannot be superseded without breaking consumers"
    );
}

#[test]
fn the_registration_points_at_the_type_that_is_published() {
    // **What this proves, and what it cannot.** `WireSchema`'s derive reads the
    // same serde attributes serialisation does — a probe renaming a field with
    // `#[serde(rename)]` moved the schema with the payload and made nothing fail
    // — so for a hand-written event the two agree *by construction*. What is not
    // guaranteed by construction is that the registry's entry for this topic
    // points at the type the publish actually carries: a registration naming
    // another type, or no registration at all, is a real and reachable mistake,
    // and probes for both make this fail.
    //
    // The gate ADR 0046 named, `generated_event_matches_its_registered_schema`,
    // is about a *generated* event; `#[derive(Event)]` does not exist yet, so
    // that gate still has nothing to guard.
    let event = OrderPlaced {
        id: 7_u128.into(),
        customer: "ana".to_owned(),
        lines: vec![LineDto {
            product_id: 3_u128.into(),
            qty: 2,
        }],
    };
    let payload: serde_json::Value =
        serde_json::from_slice(&serde_json::to_vec(&event).expect("serialises"))
            .expect("valid JSON");

    let contract = seiva::event::registered_events()
        .into_iter()
        .find(|c| c.topic == OrderPlaced::TOPIC)
        .expect("registered");
    let schema = contract.schema();

    let properties = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("the schema describes an object");
    let body = payload.as_object().expect("the payload is an object");

    for field in body.keys() {
        assert!(
            properties.contains_key(field),
            "the payload carries `{field}`, which the registered schema does not describe"
        );
    }
    for field in properties.keys() {
        assert!(
            body.contains_key(field),
            "the schema advertises `{field}`, which the payload does not carry"
        );
    }
}

#[tokio::test]
async fn the_bus_path_publishes_under_the_declared_topic_too() {
    // `place_work` is the transaction-free core the ADR 0020 command bus nests;
    // `place` is the direct path. Both publish, so both have to carry the
    // versioned topic — a probe that changed only one of them would otherwise
    // leave the other free to drift back to a hand-typed string.
    let service = service();
    service
        .place_work(PlaceOrder {
            customer: "bo".to_owned(),
            lines: vec![LineDto {
                product_id: 5_u128.into(),
                qty: 1,
            }],
        })
        .await
        .expect("placed");

    let published = service.events.events();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].topic, "orders.placed.v1");
}

#[tokio::test]
async fn placing_an_order_publishes_under_the_declared_topic() {
    // The topic on the wire comes from the contract, not from a string typed at
    // the publish site: the free `"orders.placed"` this module used to publish
    // under carried no version at all.
    let service = service();
    service
        .place(PlaceOrder {
            customer: "ana".to_owned(),
            lines: vec![LineDto {
                product_id: 3_u128.into(),
                qty: 2,
            }],
        })
        .await
        .expect("placed");

    let published = service.events.events();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].topic, "orders.placed.v1");
    assert_ne!(
        published[0].topic, "orders.placed",
        "the old, unversioned topic"
    );

    // And the body is the typed payload, read back through the contract type.
    let back: OrderPlaced =
        serde_json::from_slice(&published[0].payload).expect("a subscriber parses it");
    assert_eq!(back.customer, "ana");
    assert_eq!(back.lines.len(), 1);
}
