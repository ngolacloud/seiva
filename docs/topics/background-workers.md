# Background work and the worker runtime

Some work happens outside a request: delivering events, running jobs, periodic
cleanup. The worker runtime (`seiva::worker`) runs it next to the HTTP server, or in a
process of its own.

## A worker is a pass, repeated

```rust
use seiva::worker::{run_worker, WorkerConfig};

let config = WorkerConfig::new("cleanup", Duration::from_secs(60)).drain_fast_at(1);
run_worker(config, shutdown_signal(), || async {
    let removed: u64 = remove_expired().await?;
    Ok(removed)
})
.await;
```

The closure does one pass and returns how many items it handled. The runtime repeats it
on the interval, logs a pass that fails and carries on, and stops at the shutdown
signal. `drain_fast_at(1)` starts the next pass at once while there is still work, so
the interval is only the wait of an empty queue.

A generated project turns the feature on in the composition root:

```toml
seiva = { version = "0.4", default-features = false, features = ["worker"] }
```

## Which tool for which work

| You need to | Use |
|---|---|
| React to something a module did | A subscriber, and [the outbox relay](messaging-and-events.md) |
| Do slow or failing work later, and never lose it | [A durable job](durable-jobs.md) |
| Do something every few minutes | A worker with that interval |

The relay and the job runner are themselves workers: they call `run_worker` with their
own pass.

A plain worker keeps nothing between passes, and every replica runs its own. If only one
should act, make the pass safe to run twice, or take the work from a table with
`FOR UPDATE SKIP LOCKED`.

## In the server or on its own

`tokio::spawn` the worker before serving and it shares the process. When it needs its own
scaling or resources, create a project of that kind: `seiva new <name> --kind worker`.

## Graceful shutdown

`SIGTERM` stops the workers and the HTTP server alike: the current pass finishes, and no
other begins. A spawned worker ends with the process, so if a pass may outlast the
server's own shutdown, await its handle before returning from `main`.

## Related

- [Messaging and events](messaging-and-events.md) · [Durable jobs](durable-jobs.md)
- [The application and composition root](transport/application-and-composition.md)

---

*Part of the [Seiva documentation](../index.md).*
