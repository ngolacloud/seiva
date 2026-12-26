# Notificações

O `seiva::notifications` (feature `notifications`) dá a cada pessoa uma caixa de entrada, e
envia a mesma notificação por outros canais quando ela quer: email, e ao vivo para uma
página aberta.

## Enviar uma

```rust
let store = SqlxNotificationStore::new(pool.clone());
let preferences = SqlxNotificationPreferences::new(pool);
fan_out(
    &store,
    &preferences,
    queue,
    &ChannelDefaults::new([Channel::InApp, Channel::Email]),
    SupportedChannels::in_app_only().with_email(),
    NewNotification::new(scope.clone(), "user-7", "order.shipped")
        .subject("Your order is on its way")
        .dedupe_key("order-42-shipped"),
)
.await?;
```

Fica guardada na caixa de entrada, e um [trabalho](durable-jobs.md) é posto na fila para cada
outro canal. A `dedupe_key` torna inofensiva uma chamada repetida.

- **`ChannelDefaults`** — os canais usados para quem não escolheu nada.
- **`SupportedChannels`** — o que este serviço consegue entregar. Um canal que não esteja
  aqui nunca é posto na fila.
- **Preferências** — o que cada pessoa escolheu, por tipo de notificação.

O armazenamento PostgreSQL está no `seiva::persistence::sqlx`, com as features `sqlx` e
`notifications`. As suas tabelas vêm de `notification_migrations()`
([Migrações](data-layer/migrations.md#as-tabelas-do-proprio-framework)).

## Ler a caixa de entrada

```rust
let page = store.list(&scope, "user-7", InboxQuery::page(20).unread_only()).await?;
let unread = store.unread_count(&scope, "user-7").await?;
```

Uma página tem no máximo 100 entradas; pede a seguinte com `.before(id)`. O `mark_read` marca
uma e o `mark_all_read` todas. Passa sempre o âmbito e o destinatário de quem está
autenticado, nunca um id do pedido.

## Por email

Feature `mail`. Regista o `EmailChannel` como handler de `DELIVERY_JOB_KIND` no teu worker
de trabalhos, com um `MailRenderer` que transforma uma notificação num
[email](sending-email.md).

## Ao vivo

Feature `realtime`. O `fan_out_live` publica também num hub de [tempo real](real-time.md),
para que uma página aberta se actualize logo. Se ninguém estiver ligado nada se perde: a
caixa de entrada tem-na.

## Não incluído

O Web Push não tem adaptador. Um pedido para esse canal é recusado com um erro, não saltado
em silêncio.

## Relacionado

- [Tempo real](real-time.md) · [Envio de email](sending-email.md) · [Trabalhos duráveis](durable-jobs.md)
- [ADR 0042 — notificações](../adr/0042-notifications-webpush.md)

---

*Parte da [documentação do Seiva](../index.md).*
