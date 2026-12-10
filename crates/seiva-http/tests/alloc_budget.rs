//! Allocation budget of the framework stack (the CI gate for per-request cost).
//!
//! A counting global allocator measures how many heap allocations one request
//! makes through the REAL stack `router_with_modules` builds (metrics, request
//! id, security headers, body limit, timeout; rate limiter off), minus what the
//! same handler costs on a bare axum router. That difference is the framework's
//! per-request allocation tax. It is deterministic, unlike a latency figure on a
//! shared CI runner, so it can fail a pull request that adds a boxed future or a
//! per-request copy to the hot path.
//!
//! If a change raises the count on purpose, raise [`FRAMEWORK_ALLOCATION_BUDGET`]
//! in the same commit and say why in the message.
//!
//! The budget is the **default** stack's. With the opt-in `trace-context` feature
//! (ADR 0027) the stack also opens one span per request, which allocates by design
//! and only in a build that asked for tracing, so this gate is compiled out there.
#![cfg(not(feature = "trace-context"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use seiva_http::{router_with_modules, AuthConfig, Health, HttpSecurity};
use tower::ServiceExt;

/// Allocations the framework stack may add to one request, over bare axum.
/// Set to the measured figure, with no slack: the lockfile pins every
/// dependency, so the count is exact. On 2026-12-08 it went from 61 (three
/// `from_fn` middlewares and five `Router::layer` calls) to 16 (hand-written
/// layers composed into one call). The test prints the current count.
const FRAMEWORK_ALLOCATION_BUDGET: usize = 16;

struct Counting;

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    // `try_with`: a const, drop-free thread-local never allocates, and during
    // thread teardown the count is simply skipped.
    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every method forwards to `System` unchanged; the counter is a
// thread-local `Cell` that never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

async fn ping() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": true }))
}

fn seiva_app() -> Router {
    let health = Health::starting();
    health.set_ready();
    let security = HttpSecurity {
        rate_limit: None,
        ..HttpSecurity::default()
    };
    router_with_modules(
        health,
        &security,
        AuthConfig::none(),
        Router::new().route("/ping", get(ping)),
    )
}

fn axum_app() -> Router {
    Router::new().route("/ping", get(ping))
}

/// The median allocation count of one `GET /ping` (request handling and
/// response drop; the request itself is built outside the window), after a
/// warm-up that fills every lazily initialised cache.
fn allocations_per_request(app: &Router, runtime: &tokio::runtime::Runtime) -> usize {
    let mut samples = Vec::with_capacity(200);
    for round in 0..250 {
        let request = Request::builder().uri("/ping").body(Body::empty()).unwrap();
        let app = app.clone();
        let before = COUNT.with(Cell::get);
        let status = runtime.block_on(async move { app.oneshot(request).await.unwrap().status() });
        let after = COUNT.with(Cell::get);
        assert_eq!(status, StatusCode::OK);
        if round >= 50 {
            samples.push(after - before);
        }
    }
    samples.sort_unstable();
    samples[samples.len() / 2]
}

#[test]
fn the_framework_stack_stays_within_its_allocation_budget() {
    // Current-thread runtime: every allocation of a request happens on this
    // thread, so the thread-local counter sees all of them and nothing else.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();

    let seiva = allocations_per_request(&seiva_app(), &runtime);
    let axum = allocations_per_request(&axum_app(), &runtime);
    let tax = seiva.saturating_sub(axum);
    eprintln!("allocations per request: seiva {seiva}, bare axum {axum}, framework tax {tax}");
    assert!(
        tax <= FRAMEWORK_ALLOCATION_BUDGET,
        "the framework stack makes {tax} allocations per request over bare axum \
         (seiva {seiva}, axum {axum}); the budget is {FRAMEWORK_ALLOCATION_BUDGET}. \
         A boxed future or a per-request copy was added to the hot path, or the \
         budget needs raising on purpose (say why in the commit)."
    );
}
