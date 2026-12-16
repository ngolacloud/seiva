# seiva-notifications

The ADR 0042 notification hub: the **inbox**, the **preferences**, and the
**fan-out** that turns one domain event into one job per opted-in channel.

The thing this exists for is the user who is **not** connected. Realtime
(ADR 0031) delivers to a socket that is open right now; a notification is stored,
survives the session, and is routed to the channels the user actually wants.

## The three rules

**The inbox is always reached, and never enqueued.** Storing the in-app
notification *is* delivering it; a job that re-delivered it would show the reader
a duplicate. `Channel::InApp` is also always in the resolved set, override or
not: "do not store it" is not a preference, it is deletion.

**A user's override wins, in both directions.** An unsubscribe that a new product
default could silently undo is not an unsubscribe. And the resolution is
fail-**closed**: a preference lookup that errors returns the error rather than
mailing everybody, because a transient store outage must not become a send to
someone who opted out.

**A channel with no adapter fails loudly.** `SupportedChannels` says what the
composition root actually wired, and the fan-out refuses a channel that is not
there. Skipping it is the failure mode nobody can notice: a product turns Web
Push on, every preference says yes, no job is ever enqueued, and nothing
anywhere says so.

## What is not here

**No Web Push adapter.** RFC 8291 `aes128gcm` payload encryption and RFC 8292
VAPID are security-critical and get their own slice, with the RFCs' own test
vectors — and so do the `PushSubscriptionStore` and the `410 Gone` purge. A
`Channel::WebPush` that enqueued an unencrypted payload would be worse than no
Web Push at all.

No in-app publish onto a realtime `Topic` yet either: storing covers the reader
who comes back, and the live one is the next slice. No durable backend (the
in-memory store forgets on restart), and no HTTP surface.

## Replays

An event bus promises **at least once**, so a mapper runs twice for one event as
a matter of course. Give the producer's event id:

```rust,ignore
let new = NewNotification::new(scope, recipient, "invitation.accepted")
    .dedupe_key(format!("invitation.accepted:{event_id}"));
```

The store then returns the **first** notification instead of writing a second, so
the inbox shows one entry — and because the id is the same, the fan-out's job key
is the same and the queue reports a duplicate. With **no** key, two fan-outs are
two notifications, deliberately: nothing says the two calls are the same event,
and a framework that guessed would swallow a second genuine notice.

A dedupe key is scoped to `(tenant, recipient, key)`, never global: one tenant's
event id must not suppress another's.
