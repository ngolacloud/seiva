# Notifications

`seiva::notifications` (feature `notifications`) gives each person an inbox, and sends the
same notification by other channels when they want it: email, and live to an open page.

## Send one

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

It is stored in the inbox, and one [job](durable-jobs.md) is queued for each other
channel. The `dedupe_key` makes a repeated call harmless.

- **`ChannelDefaults`** — the channels used for someone who chose nothing.
- **`SupportedChannels`** — what this service can deliver. A channel that is not here is
  never queued.
- **Preferences** — what each person chose, by kind of notification.

The PostgreSQL store is in `seiva::persistence::sqlx`, with the features `sqlx` and
`notifications`. Its tables come from `notification_migrations()`
([Migrations](data-layer/migrations.md#the-frameworks-own-tables)).

## Read the inbox

```rust
let page = store.list(&scope, "user-7", InboxQuery::page(20).unread_only()).await?;
let unread = store.unread_count(&scope, "user-7").await?;
```

A page has 100 entries at most; ask for the next with `.before(id)`. `mark_read` marks
one and `mark_all_read` all of them. Always pass the scope and the recipient of the
authenticated caller, never an id from the request.

## By email

Feature `mail`. Register `EmailChannel` as the handler of `DELIVERY_JOB_KIND` in your
job worker, with a `MailRenderer` that turns a notification into a
[mail](sending-email.md).

## Live

Feature `realtime`. `fan_out_live` also publishes to a [real-time](real-time.md) hub, so
an open page updates at once. If nobody is connected nothing is lost: the inbox has it.

## Not included

Web Push has no adapter. A request for that channel is refused with an error, not
silently skipped.

## Related

- [Real time](real-time.md) · [Sending email](sending-email.md) · [Durable jobs](durable-jobs.md)
- [ADR 0042 — notifications](../adr/0042-notifications-webpush.md)

---

*Part of the [Seiva documentation](../index.md).*
