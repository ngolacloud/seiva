//! A circuit breaker per destination, inside the client.
//!
//! ADR 0045 asks for one, and ADR 0033's `seiva::resilience` already has the
//! mechanism, so this module is a map from origin to [`CircuitBreaker`] and the
//! argument for where it sits.
//!
//! # Two breakers in series, and why that is not one too many
//!
//! The webhook delivery engine already carries a breaker **per endpoint**, and
//! the owner's decision (2026-12-19) is that it stays exactly where it is. So a
//! webhook POST will one day pass through two. They are not the same breaker
//! counting the same thing twice, because they do not count the same thing:
//!
//! - The engine's breaker is about **an endpoint a tenant registered**, and it
//!   counts a `429` and a `5xx` as unhealth (`counts_against_breaker`) along
//!   with transport failures. That is right there: the engine's job is to decide
//!   whether to keep delivering to a subscriber, and a subscriber returning
//!   `500` to every POST is a subscriber to back off from.
//! - This breaker is about **a destination the platform dialled**, and it counts
//!   only what stops a request from completing at all: a connection that will
//!   not open, a TLS handshake that fails, a lookup that does not answer, a
//!   timeout. A `500` is a host that is up and answering, so it is a **success**
//!   here. The owner's decision (2026-12-19), and the reason the two are worth
//!   having: the outer one measures "does this destination answer", the inner
//!   one measures "is this subscriber healthy", and a product with no engine
//!   around it still gets the first.
//!
//! That split is not a configuration choice but a consequence of where the
//! breaker is wired: it wraps the exchange, and `reqwest` hands back
//! `Ok(Response)` for every status it managed to read. Only a request that never
//! produced a response is an `Err`. The code could not count a `5xx` as a
//! failure without going looking for it.
//!
//! # What it keys on
//!
//! The origin — scheme, host and port — and not the bare host. See
//! [`crate::egress::origin`]: the crate has one notion of a destination, and a dead
//! `:8443` must not take a live `:443` with it.
//!
//! # Off unless asked for
//!
//! There is no breaker in a client built without
//! [`GuardedClientBuilder::with_breaker`](crate::egress::GuardedClientBuilder::with_breaker).
//! A guard crate that every other crate can depend on does not put a `Mutex` on
//! the hot path of a caller that did not ask for one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use reqwest::Url;
use crate::resilience::time::TimeSource;
use crate::resilience::{BreakerConfig, CircuitBreaker};

use crate::egress::origin::origin;

/// The breakers a client holds, one per origin, created on first sight.
pub(crate) struct Breakers {
    config: BreakerConfig,
    /// A test clock, when one was injected. `None` means the real one.
    clock: Option<Arc<dyn TimeSource>>,
    map: Mutex<HashMap<String, CircuitBreaker>>,
}

impl std::fmt::Debug for Breakers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let open = self.map.lock().map(|map| map.len()).unwrap_or_default();
        f.debug_struct("Breakers")
            .field("config", &self.config)
            .field("origins", &open)
            .finish_non_exhaustive()
    }
}

impl Breakers {
    pub(crate) fn new(config: BreakerConfig) -> Self {
        Self {
            config,
            clock: None,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// The same, on a clock the test drives.
    #[cfg(test)]
    pub(crate) fn with_clock(config: BreakerConfig, clock: Arc<dyn TimeSource>) -> Self {
        Self {
            config,
            clock: Some(clock),
            map: Mutex::new(HashMap::new()),
        }
    }

    /// The breaker for this URL's origin, created on first use.
    ///
    /// `None` for a URL with no host: there is no destination to break, and
    /// `check_url` refuses such a URL long before this is asked. Returning
    /// `None` rather than inventing a key keeps a hostless URL from sharing one
    /// breaker with every other hostless URL.
    pub(crate) fn for_url(&self, url: &Url) -> Option<CircuitBreaker> {
        let key = origin(url)?;
        // A poisoned lock means another thread panicked holding it; the map is
        // still a valid map, so the breakers carry on rather than taking the
        // whole client down with them.
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Some(
            map.entry(key)
                .or_insert_with(|| match &self.clock {
                    Some(clock) => CircuitBreaker::with_clock(self.config, Arc::clone(clock)),
                    None => CircuitBreaker::new(self.config),
                })
                .clone(),
        )
    }
}
