//! The delivery worker's HTTP client must not follow redirects.
//!
//! `validate_egress` checks the URL the tenant REGISTERED. It cannot check where
//! a redirect points, so the sender is built with
//! `redirect(reqwest::redirect::Policy::none())` — otherwise a public endpoint
//! answering `302 Location: http://169.254.169.254/` has the signed POST
//! delivered to the cloud metadata service, and the guard is walked around
//! without ever being wrong.
//!
//! Before this test, `redirect`, `302` and `307` appeared **zero** times in every
//! test suite in the repository: the policy was one line inside `run_service`
//! and deleting it left the whole suite green.
//!
//! The redirect here points at a second path on the SAME local server, so the
//! test is decided by a request count and never reaches a real metadata address.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
    let client =
        webhook_delivery_service::delivery_http_client().expect("build the delivery client");

    let response = client
        .post(format!("http://127.0.0.1:{port}/ingest"))
        .send()
        .await
        .expect("the local server answered");

    // The 3xx is the endpoint's own answer; it is NOT followed.
    assert_eq!(
        response.status().as_u16(),
        302,
        "the delivery client followed the redirect instead of recording the 3xx — \
         `redirect(Policy::none())` is gone from `delivery_http_client`, and a tenant \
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
