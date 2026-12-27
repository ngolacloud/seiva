//! Turns a panic inside a future into an error. A loop that serves many callers (the outbox
//! relay, a worker) has to outlive the bug of one of them.

use std::any::Any;
use std::future::{poll_fn, Future};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::pin;

/// Runs `future`; a panic in it comes back as `Err` with the message of the panic.
///
/// The future is not polled again after it panics. The caller must not trust what it was
/// changing: undo it, or run it again from the start.
pub(crate) async fn catch<F: Future>(future: F) -> Result<F::Output, String> {
    let mut future = pin!(future);
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(cx))) {
            Ok(poll) => poll.map(Ok),
            Err(panic) => std::task::Poll::Ready(Err(message(&*panic))),
        },
    )
    .await
}

/// What `panic!` was given. Anything but a text says nothing worth keeping.
fn message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}
