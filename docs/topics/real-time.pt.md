# Tempo real (WebSocket e SSE)

O `seiva::realtime` envia mensagens aos browsers ligados. Um **hub** guarda as ligações; o
teu código publica num tópico, e todos os subscritos recebem a mensagem.

Usa **SSE** quando só o servidor fala, e **WebSocket** quando o cliente também fala. Ambos
vêm com a feature `realtime-ws`.

## Publicar

```rust
let hub = Hub::tenant_scoped(HubConfig::default(), Arc::new(NoBridge));
hub.publish_to(&scope, "orders", Frame::text(r#"{"order":42}"#)).await?;
```

Uma mensagem chega só às ligações desse inquilino.

## Dizer quem se liga

És tu que decides como um token se torna uma identidade. Este aceita os JWT da própria API:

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

O `until` é importante: a ligação fecha quando o token expira, em vez de continuar viva.

## Aceitar a ligação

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

O `Live` é o estado do teu router (o hub, o autenticador, as origens permitidas), e o
`Token` lê `?token=`. O `authorize_upgrade` verifica duas coisas antes de a ligação existir: o token, e que a
página vem de uma origem que permites
(`OriginAllowlist::new().with("https://app.example.com")`). Os browsers não aplicam CORS aos
WebSockets, por isso sem essa verificação qualquer site poderia abrir um.

Um browser não consegue definir cabeçalhos num WebSocket, e é por isso que aqui o token está
no URL. Os URLs acabam em logs, por isso usa um token de curta duração.

**És tu que escolhes os tópicos.** O cliente nunca envia um nome que possa inventar, por isso
não consegue subscrever o de outra pessoa.

Para SSE, autoriza da mesma forma e devolve
`serve_sse(hub, identity, vec![Topic::new("orders")])`.

## Mais do que uma réplica

Cada processo só conhece as suas próprias ligações. Com várias réplicas, uma ponte Redis
(feature `realtime-redis`) leva cada mensagem a todas elas:

```rust
let bridge = Arc::new(RedisBridge::connect("redis://127.0.0.1").await?);
let hub = Hub::tenant_scoped(HubConfig::default(), bridge.clone());
tokio::spawn({
    let hub = hub.clone();
    async move { bridge.run(hub).await }
});
```

## Limites

| Limite | Por omissão |
|---|---|
| Ligações por processo | 10 000 |
| Ligações por inquilino | 1 000 |
| Mensagens à espera de um cliente lento | 64 |
| Tamanho de uma mensagem | 1 MiB |

## As mensagens podem perder-se

Um cliente que esteve desligado não recebe o que perdeu. Guarda a verdade na base de dados,
trata a mensagem como «algo mudou», e deixa o cliente ler de novo quando se religar. Para
mensagens que uma pessoa não pode perder, usa [notificações](notifications.md).

## Relacionado

- [Notificações](notifications.md) · [Autenticação](authentication.md)
- [ADR 0031 — tempo real nativo](../adr/0031-native-realtime-ws-sse.md)

---

*Parte da [documentação do Seiva](../index.md).*
