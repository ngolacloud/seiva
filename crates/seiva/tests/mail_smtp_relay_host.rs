//! The relay host check at start-up (ADR 0041, ADR 0045).
//!
//! The owner's decision is **warn, never refuse**: an internal relay answering
//! on `10.0.0.25` is a legitimate deployment, and a guard that refused to send
//! through it would be breaking the thing it guards.
//!
//! That makes the test that matters an *absence* — the build must succeed — and
//! an absence is exactly the assertion that passes when the feature is deleted.
//! So the warning is read rather than claimed: a `tracing` layer collects the
//! event messages and the test looks at them. Without that, every assertion in
//! this file would still pass with the `warn!` gone.

#![cfg(all(feature = "mail-smtp", feature = "testing"))]

// `#[tokio::test]` on every test that calls `build()`: `lettre`'s
// `Tokio1Executor` panics outside a runtime, so the constructor is only callable
// from inside one. The collecting closure stays synchronous and has no await, so
// `with_default`'s thread-local default holds across it.
use std::sync::{Arc, Mutex};

use seiva::egress::EgressError;
use seiva::mail::smtp::{relay_host_warning, SmtpMailer};
use tracing::field::{Field, Visit};
use tracing::subscriber::with_default;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

/// Collects the message and level of every event, so a test can read what was
/// logged instead of asserting that something was.
#[derive(Clone, Default)]
struct Collected(Arc<Mutex<Vec<(Level, String)>>>);

impl Collected {
    fn events(&self) -> Vec<(Level, String)> {
        self.0.lock().expect("the collector lock").clone()
    }

    fn warnings(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter(|(level, _)| *level == Level::WARN)
            .map(|(_, message)| message)
            .collect()
    }
}

impl<S: Subscriber> Layer<S> for Collected {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        struct Fields(String);
        impl Visit for Fields {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                // Every field, not only `message`: the relay and the reason are
                // fields, and a warning that did not name them would be a
                // warning an operator cannot act on.
                self.0.push_str(&format!(" {}={value:?}", field.name()));
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        self.0
            .lock()
            .expect("the collector lock")
            .push((*event.metadata().level(), fields.0));
    }
}

fn collecting<T>(body: impl FnOnce() -> T) -> (T, Collected) {
    let collected = Collected::default();
    let subscriber = tracing_subscriber::registry().with(collected.clone());
    // Thread-local, not global: the test binary runs these in parallel in one
    // process, and a global default would let one test read another's events.
    let out = with_default(subscriber, body);
    (out, collected)
}

#[tokio::test]
async fn a_relay_on_a_blocked_address_still_builds() {
    // The decision itself. If this ever becomes a refusal, every deployment with
    // an internal relay stops sending mail.
    let mailer = SmtpMailer::starttls("10.0.0.25")
        .build()
        .expect("a relay this deployment chose is not an attacker-chosen destination");
    // `relay()` reports host and port together — measured, not assumed, and the
    // default for `starttls` is 587.
    assert_eq!(mailer.relay(), "10.0.0.25:587");

    let mailer = SmtpMailer::implicit_tls("localhost")
        .build()
        .expect("a relay on localhost is a development deployment, not an attack");
    assert_eq!(mailer.relay(), "localhost:465");
}

#[tokio::test]
async fn a_blocked_relay_host_is_warned_about_and_the_warning_names_it() {
    let (mailer, log) = collecting(|| SmtpMailer::starttls("10.0.0.25").build());
    mailer.expect("still builds");

    let warnings = log.warnings();
    assert_eq!(warnings.len(), 1, "exactly one warning: {warnings:?}");
    let warning = &warnings[0];
    assert!(
        warning.contains("10.0.0.25"),
        "the warning must name the relay, or an operator cannot act on it: {warning}"
    );
    assert!(
        warning.contains("egress guard"),
        "and say which guard it came from: {warning}"
    );
}

#[tokio::test]
async fn a_public_relay_host_is_warned_about_at_all_by_nothing() {
    // The control. Without it the test above proves only that building a mailer
    // logs something.
    let (mailer, log) = collecting(|| SmtpMailer::starttls("smtp.example.com").build());
    mailer.expect("builds");

    assert!(
        log.warnings().is_empty(),
        "a public relay host is not news: {:?}",
        log.warnings()
    );
}

#[tokio::test]
async fn the_warning_fires_once_at_start_up_and_not_per_message() {
    // Two mailers, two warnings — and nothing in between. A check that had been
    // put on the send path would warn per message, which is a log nobody reads.
    let (_, log) = collecting(|| {
        let first = SmtpMailer::starttls("10.0.0.25").build();
        let second = SmtpMailer::implicit_tls("127.0.0.1").build();
        (first.is_ok(), second.is_ok())
    });

    assert_eq!(log.warnings().len(), 2, "{:?}", log.warnings());
}

#[test]
fn every_spelling_of_a_blocked_relay_is_news() {
    // The reason this calls into `seiva::egress` instead of checking the string:
    // these all name 127.0.0.1, and a hand-rolled check in a mailer would catch
    // the first and miss the rest.
    for spelling in [
        "127.0.0.1",
        "127.1",
        "2130706433",
        "0x7f.0.0.1",
        "localhost",
        "relay.localhost",
        "10.1.2.3",
        "192.168.1.1",
        "169.254.169.254",
        "[::1]",
        "[::ffff:10.0.0.1]",
    ] {
        assert_eq!(
            relay_host_warning(spelling),
            Some(EgressError::Blocked),
            "{spelling}"
        );
    }
}

#[test]
fn a_routable_relay_is_not_news() {
    for fine in [
        "smtp.example.com",
        "SMTP.EXAMPLE.COM",
        "93.184.216.34",
        "[2606:2800:220:1::1]",
    ] {
        assert_eq!(relay_host_warning(fine), None, "{fine}");
    }
}

#[tokio::test]
async fn a_port_written_into_the_host_field_is_news_too() {
    // `lettre` takes the port separately, so `relay.example.com:587` here is a
    // configuration mistake that would fail to connect for a reason no log on
    // this side records. It is not a blocked address, and saying so precisely is
    // the difference between a useful warning and a confusing one.
    assert_eq!(
        relay_host_warning("relay.example.com:587"),
        Some(EgressError::Unparseable)
    );

    let (mailer, log) = collecting(|| SmtpMailer::starttls("relay.example.com:587").build());
    // Still not a refusal from THIS check — whether `lettre` or the TLS
    // parameters refuse it is their business, and either way the warning fired.
    let _ = mailer;
    assert_eq!(log.warnings().len(), 1, "{:?}", log.warnings());
    assert!(log.warnings()[0].contains("587"), "{:?}", log.warnings());
}

#[tokio::test]
async fn an_empty_relay_host_is_still_a_refusal_and_not_a_warning() {
    // `build` refused an empty host before this check existed and still does:
    // there is nothing to warn about, because there is nothing to send through.
    let (result, log) = collecting(|| SmtpMailer::starttls("").build());
    assert!(result.is_err(), "an empty host is a configuration error");
    assert!(
        log.warnings().is_empty(),
        "the refusal is the message; a warning beside it would be noise: {:?}",
        log.warnings()
    );
}
