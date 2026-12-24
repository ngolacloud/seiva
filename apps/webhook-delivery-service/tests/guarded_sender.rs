//! What the delivery worker's HTTP client refuses, and what it records.
//!
//! `validate_egress` checks the URL the tenant REGISTERED. It cannot check the
//! ADDRESS, because the address is not known until something resolves the name —
//! so it is blind to a name that answers a public address to the check and
//! `169.254.169.254` to the dial. The sender therefore sends through the ADR
//! 0045 guarded client, which resolves once, runs the policy over what it got,
//! and dials the address it approved.
//!
//! Three properties are asserted here, each with the control that proves the
//! assertion can fail:
//!
//! 1. a `3xx` is NOT followed — it is the endpoint's own answer and the engine
//!    records it (a default `reqwest::Client`, same server, does follow it);
//! 2. the default policy refuses loopback and the metadata address outright, so
//!    the permit the first test needs is doing real work;
//! 3. a name whose lookup answers a blocked address is refused at the DIAL, even
//!    though `check_url` on that same name passes. This is the hole the slice
//!    exists to close, and the control is `check_url` itself saying yes.
//!
//! Before any of this, `redirect`, `302` and `307` appeared **zero** times in
//! every test suite in the repository: the redirect policy was one line inside
//! `run_service` and deleting it left the whole suite green.
//!
//! The redirect here points at a second path on the SAME local server, so the
//! test is decided by a request count and never reaches a real metadata address.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use seiva::egress::resolve::StaticResolver;
use seiva::egress::{Cidr, EgressPolicy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use webhook_delivery_service::{delivery_http_client, delivery_http_client_with};

/// `127.0.0.1/32`, and nothing wider.
fn loopback() -> Cidr {
    "127.0.0.1/32".parse().expect("a /32 parses")
}

/// The policy a test needs to reach its own server, and the smallest one that
/// does: plain `http` because the server below speaks no TLS, and exactly the
/// one loopback address it listens on. Everything else the default refuses is
/// still refused — `a_permit_reaches_no_further_than_it_says` in the guard's own
/// suite is where that is proved.
fn local_http() -> EgressPolicy {
    EgressPolicy::https_only()
        .allow_scheme("http")
        .permit_blocked_cidr(loopback())
}

/// A server that answers the first request with `302` pointing at `/followed`
/// on itself, and counts every request it receives.
async fn redirecting_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a local port");
    let port = listener.local_addr().expect("read the bound port").port();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                // One read is enough to see the request line; the body is empty.
                let Ok(read) = socket.read(&mut buf).await else {
                    return;
                };
                if read == 0 {
                    return;
                }
                let nth = counter.fetch_add(1, Ordering::SeqCst);
                let response = if nth == 0 {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/followed\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                };
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.flush().await;
            });
        }
    });

    (port, hits)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_delivery_client_does_not_follow_a_redirect() {
    let (port, hits) = redirecting_server().await;
    let client = delivery_http_client_with(local_http(), Arc::new(StaticResolver::new()))
        .expect("build the delivery client");

    let response = client
        .post(&format!("http://127.0.0.1:{port}/ingest"))
        .expect("the policy permits this one loopback address")
        .send()
        .await
        .expect("the local server answered");

    // The 3xx is the endpoint's own answer; it is NOT followed.
    assert_eq!(
        response.status().as_u16(),
        302,
        "the delivery client followed the redirect instead of recording the 3xx — \
         `never_follow()` is gone from `delivery_client_builder`, and a tenant \
         endpoint answering `302 Location: http://169.254.169.254/` now has the signed \
         POST delivered there (the egress guard only checked the REGISTERED url)"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "the delivery client made a second request, so it followed the redirect"
    );
}

/// The companion that proves the assertion above can fail: a default client,
/// against the same server, DOES follow it. Without this, a reqwest that stopped
/// following redirects by default would make the test above pass for the wrong
/// reason and the guard could be deleted unnoticed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_client_does_follow_it_so_the_policy_is_what_matters() {
    let (port, hits) = redirecting_server().await;
    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/ingest"))
        .send()
        .await
        .expect("the local server answered");

    assert_eq!(
        response.status().as_u16(),
        200,
        "a default client follows the 302"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "a default client should have made two requests (the 302 and the target)"
    );
}

/// The permit the first test hands in is not decoration: without it the delivery
/// client refuses that very URL, and it refuses the metadata address under both
/// schemes. A `302` towards either is therefore never dialled — the client does
/// not follow, and would not be allowed to if it did.
#[tokio::test]
async fn the_default_policy_refuses_loopback_and_the_metadata_address() {
    let client = delivery_http_client().expect("build the delivery client");

    for url in [
        "http://127.0.0.1:8080/ingest",
        "https://127.0.0.1:8443/ingest",
        "http://169.254.169.254/latest/meta-data/",
        "https://169.254.169.254/latest/meta-data/",
        "http://[::1]:8080/ingest",
        "https://10.0.0.5/internal",
    ] {
        assert!(
            client.post(url).is_err(),
            "the delivery client built a request for {url}, which the default \
             policy must refuse before anything is sent"
        );
    }

    // The control: a URL the policy allows DOES produce a request, so the loop
    // above is not passing because `post` refuses everything.
    assert!(
        client.post("https://receiver.example.com/ingest").is_ok(),
        "a public https destination must still be allowed"
    );
}

/// Did this failure come from the guard, or from the network?
///
/// By TYPE, never by message: the refusal travels out of the connector wrapped
/// in a `reqwest::Error`, and `EgressError` survives the chain. A test that
/// matched on wording would pass the day the wording changed and keep passing
/// while the guard was gone.
fn is_policy_refusal(error: &seiva::egress::SendError) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = source {
        if error.downcast_ref::<seiva::egress::EgressError>().is_some() {
            return true;
        }
        source = error.source();
    }
    false
}

/// A client that fails fast, so a control aimed at an address nobody answers
/// does not spend the five-second default on proving it.
fn impatient(policy: EgressPolicy, resolver: StaticResolver) -> seiva::egress::GuardedClient {
    webhook_delivery_service::delivery_client_builder(policy, Arc::new(resolver))
        .connect_timeout(Duration::from_millis(100))
        .build()
        .expect("build the delivery client")
}

/// The hole the slice closes. `validate_egress` says yes to the NAME — it has
/// nothing else to look at — and the guarded client then refuses the ADDRESS the
/// lookup answered. Without the pinned dial the signed POST would arrive at the
/// cloud metadata service and the reply would land in the tenant's ledger.
#[tokio::test]
async fn a_name_that_resolves_to_a_blocked_address_is_refused_at_the_dial() {
    let url = "https://rebind.example.com/ingest";

    // The control, and the whole reason this test exists: the check the engine
    // runs before the sender passes this URL. The name is public, the scheme is
    // https, and there is nothing in the string to refuse.
    EgressPolicy::https_only()
        .check_url(url)
        .expect("the registered-URL check cannot see the address, and says yes");

    let client = impatient(
        EgressPolicy::https_only(),
        StaticResolver::new().with("rebind.example.com", &["169.254.169.254"]),
    );

    let error = client
        .post(url)
        .expect("the URL passes the first door, exactly as validate_egress did")
        .send()
        .await
        .expect_err("the dial must not reach a blocked address");

    assert!(
        is_policy_refusal(&error),
        "the POST failed, but not because the guard refused it — a test that \
         accepted any failure here would pass on an unroutable address and keep \
         passing with the guard removed: {error}"
    );
}

/// The control for the test above. Same client, same resolver shape, an address
/// the policy ALLOWS: the send still fails, because nothing listens on port 1,
/// but it fails at the SOCKET. Without this, the assertion above would be
/// satisfied by any failure at all.
///
/// The allowed address is the permitted loopback and not a public one on
/// purpose: `203.0.113.7` was the first try and the guard refused it, because
/// `is_blocked_v4` blocks the documentation ranges — TEST-NET-1, 2 and 3 — and
/// so does every other address a test could aim at without leaving the machine.
/// A control that reached the real internet would be no control at all in CI.
#[tokio::test]
async fn an_allowed_address_fails_at_the_socket_instead() {
    let client = impatient(
        EgressPolicy::https_only().permit_blocked_cidr(loopback()),
        StaticResolver::new().with("ok.example.com", &["127.0.0.1"]),
    );

    let error = client
        // Port 1 on loopback: a refusal from the kernel, with no listener and no
        // waiting.
        .post("https://ok.example.com:1/ingest")
        .expect("a permitted destination is allowed")
        .send()
        .await
        .expect_err("nothing listens on port 1");

    assert!(
        !is_policy_refusal(&error),
        "the guard refused an address its policy permits: {error}"
    );
}
