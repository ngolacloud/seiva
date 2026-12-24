# Real time (WebSocket and SSE)

`seiva::realtime` pushes messages to connected browsers. A **hub** holds the connections;
your code publishes to a topic, and everyone subscribed to it receives the message.

Use **SSE** when only the server talks, and **WebSocket** when the client talks too. Both
come with the `realtime-ws` feature.

## Publish

```rust
let hub = Hub::tenant_scoped(HubConfig::default(), Arc::new(NoBridge));
hub.publish_to(&scope, "orders", Frame::text(r#"{"order":42}"#)).await?;
```

A message reaches only the connections of that tenant.

## Say who is connecting

You decide how a token becomes an identity. This one accepts the API's own JWTs:

```rust
struct JwtRealtime(JwtAuthenticator);

#[async_trait]
impl RealtimeAuth for JwtRealtime {
    async fn authenticate(&self, token: &str) -> Result<Authenticated, RealtimeError> {
        let (principal, expires_at) = self
            .0
            .authenticate_until(token)
            .map_err(|_| RealtimeError::Unauthenticated)?;
        let tenant = principal.tenant.clone().ok_or(RealtimeError::Unauthenticated)?;
        let scope = Scope::tenant(tenant).ok_or(RealtimeError::Unauthenticated)?;
        Ok(Authenticated::new(principal, scope).until(expires_at))
    }
}
```

`until` matters: the connection closes when the token expires, instead of living on.

## Accept the connection

```rust
async fn socket(
    State(live): State<Live>,
    Query(query): Query<Token>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let origin = headers.get("origin").and_then(|value| value.to_str().ok());
    let identity = match authorize_upgrade(&*live.auth, query.token.as_deref(), origin, &live.origins).await {
        Ok(identity) => identity,
        Err(RealtimeError::ForbiddenOrigin) => return StatusCode::FORBIDDEN.into_response(),
        Err(_) => return StatusCode::UNAUTHORIZED.into_response(),
    };
    serve_ws(live.hub, upgrade, identity, vec![Topic::new("orders")], None, WsConfig::default())
        .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}
```

`Live` is your router state (the hub, the authenticator, the allowed origins), and
`Token` reads `?token=`. `authorize_upgrade` checks two things before the connection exists: the token, and that
the page comes from an origin you allow
(`OriginAllowlist::new().with("https://app.example.com")`). Browsers do not apply CORS to
WebSockets, so without that check any site could open one.

A browser cannot set headers on a WebSocket, which is why the token is in the URL here.
URLs end up in logs, so use a short-lived token.

**You choose the topics.** The client never sends a name it can invent, so it cannot
subscribe to someone else's.

For SSE, authorise the same way and return
`serve_sse(hub, identity, vec![Topic::new("orders")])`.

## More than one replica

Each process knows only its own connections. With several replicas, a Redis bridge
(feature `realtime-redis`) carries each message to all of them:

```rust
let bridge = Arc::new(RedisBridge::connect("redis://127.0.0.1").await?);
let hub = Hub::tenant_scoped(HubConfig::default(), bridge.clone());
tokio::spawn({
    let hub = hub.clone();
    async move { bridge.run(hub).await }
});
```

## Limits

| Limit | Default |
|---|---|
| Connections per process | 10 000 |
| Connections per tenant | 1 000 |
| Messages waiting for a slow client | 64 |
| Size of a message | 1 MiB |

## Messages can be lost

A client that was disconnected does not receive what it missed. Keep the truth in the
database, treat the message as "something changed", and let the client read again when it
reconnects. For messages a person must not lose, use
[notifications](notifications.md).

## Related

- [Notifications](notifications.md) · [Authentication](authentication.md)
- [ADR 0031 — native real time](../adr/0031-native-realtime-ws-sse.md)

---

*Part of the [Seiva documentation](../index.md).*
