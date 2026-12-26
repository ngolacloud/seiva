# Outbound HTTP and webhooks

When your service calls a URL that someone else chose, that person can point it at your
own network. The usual target is `http://169.254.169.254/`, where a cloud machine keeps
its credentials. This attack is called SSRF.

## Call through the guard

`seiva::egress` (feature `egress-client`) is an HTTP client that refuses those addresses:

```rust
let client = GuardedClient::builder(EgressPolicy::https_only(), Arc::new(SystemResolver)).build()?;
let response = client.get("https://partner.example/orders")?.send().await?;
```

- **Only `https`**, and never a private, loopback, link-local, multicast or reserved address,
  nor an IPv6 address that carries one of them (NAT64, 6to4).
- **It checks the address, not only the name**, and connects to the one it checked, so a
  name that changes between the two gains nothing.
- **Each redirect is checked again**, as if it were a new URL.

Name the hosts when you know them: `.allow_host("api.partner.example")`, or
`.allow_host(".partner.example")` for its subdomains. `permit_blocked_cidr` is the only
way to reach an internal range; use it in tests, or for one address you control.

`with_breaker` stops calling a host that keeps failing.

## Receive a webhook

Check the signature over the raw bytes, before you parse the JSON:

```rust
fn verify(secret: &str, headers: &HeaderMap, body: &[u8]) -> Result<(), WebhookError> {
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
    let signed = SignedHeaders {
        id: header("webhook-id"),
        timestamp: header("webhook-timestamp"),
        signature: header("webhook-signature"),
    };
    Webhook::new(secret)?.verify(&signed, body, SystemTime::now(), DEFAULT_TOLERANCE)
}
```

It also refuses an old timestamp, so a captured request cannot be sent again later.
Within that window it can: remember each `webhook-id`, and skip one you already handled.

The format is [Standard Webhooks](https://www.standardwebhooks.com/), so libraries in
other languages can read and write it.

## Send webhooks

Signing one is a line:

```rust
let signature = Webhook::new(secret)?.sign(event_id, unix_seconds, &payload);
```

Delivering them is more: retries, one record per delivery, a secret per customer.
`seiva::webhooks::delivery` (feature `webhook-delivery`) does that. An event becomes one delivery for each subscription
(`DeliverySubscriber`), and `run_delivery_worker` sends what is due.

Keep the record of the deliveries in PostgreSQL with `SqlxDeliveryLedger`, of
`seiva::persistence::sqlx`: it takes the pool, and `delivery_migrations()` has its table. Several
replicas can share it, because each claims different rows. A complete service is in
[`apps/webhook-delivery-service`](https://github.com/ngolacloud/seiva/tree/main/apps/webhook-delivery-service).

## Related

- [Security](security.md) · [Messaging and events](messaging-and-events.md)
- [ADR 0045 — egress guard](../adr/0045-egress-ssrf-guard.md) · [ADR 0033 — webhook delivery](../adr/0033-webhook-delivery-engine.md)

---

*Part of the [Seiva documentation](../index.md).*
