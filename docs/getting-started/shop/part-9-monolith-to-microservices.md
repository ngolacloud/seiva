# Part 9: Monolith to microservices

The shop has shipped as one binary. Now two concerns need to move out on their
own: **payments** must run in an isolated deployment (its own secrets, its own
blast radius), and **notifications** does slow, bursty work that should scale
independently. In most stacks that is a rewrite. In Seiva it is a composition
change — the module code does not move.

## Give a module its own service

```console
$ seiva service add payments
$ seiva service add notifications
$ seiva start --service payments      # only payments, on its own port
```

`seiva service add` gives a module a standalone service: it gets its own
composition root (`apps/payments-service`), its own image, its own port and its own
database (`PAYMENTS_DATABASE_URL`), while the **exact same** `modules/payments/` crates
compile into it. The monolith is not touched: it still serves `payments` too, so you
can move the traffic when you are ready. `seiva service remove payments` undoes it;
if you changed the service, commit it first, or the command refuses to delete it.

Nothing inside `modules/payments/` changed — not the facade, not the domain rule,
not the use case. That is the whole point of coding the application layer against
ports and keeping modules independent (Parts 2–3): *where* a module runs is a
deployment decision, taken last.

## The events now cross the network

In the monolith, a subscriber receives `orders.placed.v1` in the same process. Once
`payments` runs elsewhere, the *same* event has to cross a **broker topic** instead.
The publish already happened inside the order's transaction and landed in the outbox
(Part 4), so no event is lost: a subscriber that forwards to a broker is one more
registration ([messaging](../../topics/messaging-and-events.md)). Delivery is
**at-least-once**, so the receiving side keeps an inbox and drops what it has already
handled. The reaction code is identical; only the transport under it changed.
`seiva service add` does not write this wiring for you.

```text
monolith:      orders ──(outbox → in-process subscriber)──▶ payments.charge
microservices: orders ──(outbox → broker topic)──▶ payments service ──▶ payments.charge
```

The `payments.charge` permission (Part 5) guards the new service's HTTP routes exactly
as it did in the monolith, so a split does not widen the attack surface.

## When to split — and when not to

Start as a monolith. One deploy, one transaction, one place to look — until a
module has a *reason* to move: isolation (payments), independent scaling
(notifications), a separate team, a different runtime. Seiva lets you defer that
decision because the boundary is real from day one; splitting is cheap precisely
because you did not have to predict it.

The shop now runs as a modular monolith and, where it earns its keep, as a fleet of
services — the same code, a deployment knob. Two parts remain: giving the back
office a UI with no frontend code, and a customer-facing SPA on its own origin.

## Next

[Part 10: An admin console, with no frontend written](part-10-admin-console.md).

---

*Part of the [Seiva documentation](../../index.md).*
