//! The redirect loop: the same resolve-and-pin validation on every hop.
//!
//! `reqwest` can follow a redirect by itself, and ADR 0045 refuses to let it:
//! an allowed, public URL that answers `302 Location: http://169.254.169.254/`
//! walks the request straight past a guard that only ever looked at the first
//! URL. So the client turns `reqwest`'s own following **off** and drives the
//! chain here, running the policy over each hop before it is dialled.
//!
//! Everything in this module is a function of the answer and the URL it came
//! from — status, `Location`, method, headers — and none of it opens a socket.
//! That is deliberate, and it is what the last slice could not manage: the
//! guard refuses every address a local test server could listen on, so a loop
//! written straight onto `reqwest::Client::execute` would have been
//! unassertable in this module, exactly like the three configuration lines that
//! had to be asserted by reading the source. Here the exchange is a parameter.
//! The tests hand [`follow`] a closure that answers with a crafted `302` and
//! never touches the network, so the cap, the re-validation, the credential
//! stripping and the method rule are all proved by behaviour.

use std::future::Future;

use reqwest::header::{HeaderMap, AUTHORIZATION, COOKIE, LOCATION, PROXY_AUTHORIZATION};
use reqwest::{Method, Request, Response, StatusCode};

use crate::resilience::BreakerError;

use crate::egress::breaker::Breakers;
use crate::egress::client::{Redirects, SendError};
use crate::egress::origin::{origin, same_origin};
use crate::egress::EgressPolicy;

/// Whether this answer is a hop rather than the reply.
///
/// `300 Multiple Choices` and `304 Not Modified` are **not** hops: the first
/// has no single destination and the second is an answer about a cached copy.
/// A `3xx` that is not in this set is returned to the caller as it stands.
pub(crate) fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Drop everything that authenticates the caller to the previous origin.
///
/// A bearer token minted for `api.example.com` is not for whoever answers at
/// the other end of a `302`, and handing it over is how a redirect becomes a
/// credential leak rather than an SSRF.
pub(crate) fn strip_credentials(headers: &mut HeaderMap) {
    headers.remove(AUTHORIZATION);
    headers.remove(COOKIE);
    headers.remove(PROXY_AUTHORIZATION);
}

/// What method the next hop carries, or a refusal.
///
/// `307` and `308` preserve the method and the body, so they are followed as
/// they stand. `301`, `302` and `303` historically turn a `POST` into a `GET`
/// and throw the body away — which, for a webhook sender, means delivering an
/// empty `GET` where a signed payload was going, silently. The owner's decision
/// (2026-12-19) is to refuse instead: a destination that wants the body moved
/// can say `307`. A `GET` or `HEAD` has no body to lose and follows all five.
pub(crate) fn next_method(status: StatusCode, method: &Method) -> Result<Method, SendError> {
    match status.as_u16() {
        307 | 308 => Ok(method.clone()),
        301..=303 => {
            if method == Method::GET || method == Method::HEAD {
                Ok(method.clone())
            } else {
                Err(SendError::MethodWouldChange {
                    status: status.as_u16(),
                    method: method.to_string(),
                })
            }
        }
        // `is_redirect` is the only caller's gate, and it admits exactly the
        // five above.
        other => unreachable!("not a redirect status: {other}"),
    }
}

/// Whether this transport failure is really this module's guard refusing.
///
/// `GuardedResolver` returns an [`EgressError`](crate::egress::EgressError) and
/// `reqwest` wraps it in a connect error, so the typed error is still reachable
/// through `source()`. Walking for the **type** and not for words in the message
/// is deliberate: the outer message is always "error sending request", and a
/// substring check would either match everything or break the first time a
/// wording changed.
pub(crate) fn is_policy_refusal(error: &reqwest::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current
            .downcast_ref::<crate::egress::EgressError>()
            .is_some()
        {
            return true;
        }
        source = current.source();
    }
    false
}

/// Send a request and follow its chain, validating every hop.
///
/// `exchange` is how a request becomes an answer. In the client it is
/// `reqwest::Client::execute`; in the tests it is a closure, which is the only
/// reason the loop's rules can be proved at all in a crate whose whole purpose
/// is to refuse the addresses a test server would listen on.
///
/// The request handed in has already been through [`EgressPolicy::check_url`]
/// at the client's door; every later hop goes through it here, and the pinned
/// dial underneath re-resolves and re-checks the addresses of whatever host
/// the hop names.
pub(crate) async fn follow<F, Fut>(
    policy: &EgressPolicy,
    redirects: Redirects,
    breakers: Option<&Breakers>,
    mut request: Request,
    exchange: F,
) -> Result<Response, SendError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, reqwest::Error>>,
{
    let mut hops: u32 = 0;

    loop {
        // Cloned before the send, because sending consumes the request and a
        // hop has to replay it. A body that cannot be cloned is a stream, and
        // that only becomes a problem if a hop actually arrives.
        let replay = request.try_clone();
        let from = request.url().clone();
        let method = request.method().clone();

        // Each hop asks the breaker of ITS OWN destination — the owner's
        // decision (2026-12-19), and the only reading that holds: a destination
        // that redirects to a host whose breaker is open must not reach it by
        // the back door, and a chain must not charge its failures to the first
        // host in it.
        //
        // The breaker wraps the exchange and nothing else, which is what makes
        // "only transport and timeouts count" a property of the wiring rather
        // than a rule somebody has to remember: `reqwest` returns
        // `Ok(Response)` for every status it managed to read, so a `500` never
        // reaches the breaker as a failure.
        let response = match breakers.and_then(|breakers| breakers.for_url(&from)) {
            Some(breaker) => {
                // The guard's own refusal must not count against the
                // destination: a host whose name resolves into a blocked range
                // is forbidden, not broken. Letting it trip its own breaker
                // would replace `Blocked` — the precise reason — with "the
                // circuit breaker is open" after a few attempts, and would make
                // the breaker's state a mix of two different facts.
                //
                // The refusal travels out through `reqwest`'s connector as a
                // `reqwest::Error`, so it is wrapped as a SUCCESS for the
                // breaker and unwrapped on the way out. That it can be told
                // apart at all is measured, not assumed — see
                // `a_policy_refusal_is_distinguishable_from_a_broken_host` in
                // `tests/client.rs`, which fails if the typed error ever stops
                // surviving the chain.
                let outcome = breaker
                    .call(async {
                        match exchange(request).await {
                            Err(error) if is_policy_refusal(&error) => Ok(Err(error)),
                            other => other.map(Ok),
                        }
                    })
                    .await;
                match outcome {
                    Ok(Ok(response)) => response,
                    Ok(Err(refusal)) => return Err(SendError::Send(refusal)),
                    Err(BreakerError::Open) => {
                        return Err(SendError::BreakerOpen {
                            origin: origin(&from).unwrap_or_else(|| from.to_string()),
                        })
                    }
                    Err(BreakerError::Inner(error)) => return Err(SendError::Send(error)),
                }
            }
            None => exchange(request).await.map_err(SendError::Send)?,
        };
        let status = response.status();

        // `Never` answers before the `Location` is even read: the caller asked
        // for the destination's own answer, and nothing is dialled for a hop it
        // will not take, so there is nothing here for the policy to vet.
        let Redirects::UpTo(max_redirects) = redirects else {
            return Ok(response);
        };

        if !is_redirect(status) {
            return Ok(response);
        }

        // A `301` with no `Location` is the server's answer, not a destination.
        let Some(location) = response.headers().get(LOCATION) else {
            return Ok(response);
        };
        let location = location.to_str().map_err(|_| SendError::BadLocation {
            location: String::from_utf8_lossy(location.as_bytes()).into_owned(),
            reason: "not text".to_owned(),
        })?;
        // Relative by design: `Location: /elsewhere` is the common form.
        let target = from
            .join(location)
            .map_err(|error| SendError::BadLocation {
                location: location.to_owned(),
                reason: error.to_string(),
            })?;

        // The policy runs before the cap on purpose. Both refuse, and they say
        // different things to whoever reads the log: a chain reaching for a
        // blocked address is an attack signal, and a chain that is merely long
        // is a nuisance. Reporting the nuisance would hide the signal.
        policy
            .check_url(target.as_str())
            .map_err(|error| SendError::Hop {
                target: target.to_string(),
                source: error,
            })?;

        if hops == max_redirects {
            return Err(SendError::TooManyRedirects {
                cap: max_redirects,
                target: target.to_string(),
            });
        }

        let next_method = next_method(status, &method)?;
        // The one arm of this loop no test here proves. Making `try_clone`
        // answer `None` needs a streaming body, which needs reqwest's `stream`
        // feature; measured, that feature adds `wasm-streams` to all nine
        // lockfiles that carry this module — a package that is never compiled on
        // any target this framework ships, pulled in to prove one `ok_or`. The
        // trade was refused. `tests/client.rs` asserts the line is written,
        // which is the same weaker proof the redirect-policy line gets and
        // carries the same caveat.
        let mut next = replay.ok_or(SendError::BodyNotReplayable)?;
        *next.url_mut() = target.clone();
        *next.method_mut() = next_method;
        if !same_origin(&from, &target) {
            strip_credentials(next.headers_mut());
        }

        request = next;
        hops += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use reqwest::header::{HeaderName, HeaderValue, AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION};
    use reqwest::Url;

    use crate::resilience::time::{ManualTimeSource, TimeSource};
    use crate::resilience::{BreakerConfig, BreakerState};

    use super::*;
    use crate::egress::{Cidr, EgressPolicy};

    /// A policy that allows the public names these tests use and nothing local.
    fn policy() -> EgressPolicy {
        EgressPolicy::https_only().allow_scheme("http")
    }

    fn request(method: Method, url: &str) -> Request {
        Request::new(method, Url::parse(url).expect("a test URL parses"))
    }

    /// Builds an answer without a socket. `reqwest::Response` is `From` an
    /// `http::Response`, which is the whole reason this loop can be proved.
    fn answer(status: u16, location: Option<&str>) -> Response {
        let mut builder = http::Response::builder().status(status);
        if let Some(location) = location {
            builder = builder.header(LOCATION, location);
        }
        Response::from(builder.body("").expect("a test response builds"))
    }

    /// A `reqwest::Error` a test can hold.
    ///
    /// There is no public constructor for one, so the only way to get a transport
    /// failure to hand to the breaker is to cause a real one. A refused
    /// connection on loopback port 1 is immediate, opens nothing, and is the
    /// same trick `tests/client.rs` uses to measure what `reqwest` does with an
    /// IP literal. Each call yields one error, because the type is not `Clone`.
    async fn transport_error() -> reqwest::Error {
        reqwest::Client::builder()
            .build()
            .expect("a raw client builds")
            .get("http://127.0.0.1:1/")
            .send()
            .await
            .expect_err("port 1 on loopback refuses")
    }

    async fn transport_errors(count: usize) -> Vec<reqwest::Error> {
        let mut errors = Vec::with_capacity(count);
        for _ in 0..count {
            errors.push(transport_error().await);
        }
        errors
    }

    /// Records what the loop asked for, in order, and answers from a script.
    struct Exchange {
        script: RefCell<Vec<Result<Response, reqwest::Error>>>,
        seen: RefCell<Vec<Request>>,
    }

    impl Exchange {
        fn new(script: Vec<Response>) -> Self {
            Self::of(script.into_iter().map(Ok).collect())
        }

        fn of(script: Vec<Result<Response, reqwest::Error>>) -> Self {
            Self {
                script: RefCell::new(script.into_iter().rev().collect()),
                seen: RefCell::new(Vec::new()),
            }
        }

        fn run(&self, request: Request) -> Result<Response, reqwest::Error> {
            self.seen.borrow_mut().push(
                request
                    .try_clone()
                    .expect("these tests never use a stream body"),
            );
            self.script
                .borrow_mut()
                .pop()
                .expect("the loop asked for one exchange more than the script has")
        }

        fn urls(&self) -> Vec<String> {
            self.seen
                .borrow()
                .iter()
                .map(|request| request.url().to_string())
                .collect()
        }
    }

    async fn drive(
        max_redirects: u32,
        request: Request,
        script: Vec<Response>,
    ) -> (Result<Response, SendError>, Exchange) {
        let exchange = Exchange::new(script);
        let outcome = {
            let exchange = &exchange;
            follow(
                &policy(),
                Redirects::UpTo(max_redirects),
                None,
                request,
                |request| async move { exchange.run(request) },
            )
            .await
        };
        (outcome, exchange)
    }

    #[tokio::test]
    async fn an_answer_that_is_not_a_redirect_comes_straight_back() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![answer(200, None)],
        )
        .await;

        assert_eq!(outcome.expect("a 200 is an answer").status(), 200);
        assert_eq!(exchange.urls(), vec!["https://example.com/"]);
    }

    #[tokio::test]
    async fn a_hop_is_dialled_and_the_second_answer_is_the_one_returned() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/one"),
            vec![
                answer(302, Some("https://example.com/two")),
                answer(200, None),
            ],
        )
        .await;

        assert_eq!(outcome.expect("the chain ends at the 200").status(), 200);
        assert_eq!(
            exchange.urls(),
            vec!["https://example.com/one", "https://example.com/two"],
            "the second dial must be the destination the Location named"
        );
    }

    #[tokio::test]
    async fn a_hop_to_a_blocked_address_is_refused_and_never_dialled() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![answer(
                302,
                Some("http://169.254.169.254/latest/meta-data/"),
            )],
        )
        .await;

        match outcome {
            Err(SendError::Hop { target, source }) => {
                assert!(
                    target.contains("169.254.169.254"),
                    "the refusal must name where the chain was going, got {target}"
                );
                assert!(matches!(source, crate::egress::EgressError::Blocked));
            }
            other => panic!("the metadata address must be refused, got {other:?}"),
        }
        assert_eq!(
            exchange.urls().len(),
            1,
            "the blocked hop must not be dialled at all"
        );
    }

    #[tokio::test]
    async fn the_cap_stops_a_chain_that_keeps_going() {
        let (outcome, exchange) = drive(
            2,
            request(Method::GET, "https://example.com/0"),
            vec![
                answer(302, Some("https://example.com/1")),
                answer(302, Some("https://example.com/2")),
                answer(302, Some("https://example.com/3")),
            ],
        )
        .await;

        match outcome {
            Err(SendError::TooManyRedirects { cap, target }) => {
                assert_eq!(cap, 2);
                assert_eq!(target, "https://example.com/3");
            }
            other => panic!("a chain of three hops under a cap of two must stop, got {other:?}"),
        }
        assert_eq!(
            exchange.urls(),
            vec![
                "https://example.com/0",
                "https://example.com/1",
                "https://example.com/2"
            ],
            "a cap of two means two hops taken and the third refused"
        );
    }

    async fn drive_never(
        request: Request,
        script: Vec<Response>,
    ) -> (Result<Response, SendError>, Exchange) {
        let exchange = Exchange::new(script);
        let outcome = {
            let exchange = &exchange;
            follow(
                &policy(),
                Redirects::Never,
                None,
                request,
                |request| async move { exchange.run(request) },
            )
            .await
        };
        (outcome, exchange)
    }

    #[tokio::test]
    async fn never_follow_returns_the_redirect_as_the_answer() {
        let (outcome, exchange) = drive_never(
            request(Method::GET, "https://example.com/"),
            vec![answer(302, Some("https://example.com/elsewhere"))],
        )
        .await;

        let response = outcome.expect("a 302 is an answer, not a failure");
        assert_eq!(response.status().as_u16(), 302);
        assert_eq!(
            response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("https://example.com/elsewhere"),
            "the caller may read the Location; it is data, not a destination"
        );
        assert_eq!(
            exchange.urls(),
            vec!["https://example.com/"],
            "exactly one dial: the hop was never taken"
        );
    }

    #[tokio::test]
    async fn never_follow_does_not_vet_a_location_it_will_not_dial() {
        // The one place `Never` and `UpTo(0)` genuinely differ, and the reason
        // the two are not the same value: a `302` towards a blocked address
        // comes back as the destination's own answer, because nothing is
        // dialled for it. `UpTo(0)` on the same script is `SendError::Hop` —
        // asserted next door in `a_blocked_hop_is_reported_before_the_cap_is`.
        let (outcome, exchange) = drive_never(
            request(Method::GET, "https://example.com/"),
            vec![answer(
                302,
                Some("http://169.254.169.254/latest/meta-data/"),
            )],
        )
        .await;

        let response = outcome.expect("nothing was dialled, so nothing was refused");
        assert_eq!(response.status().as_u16(), 302);
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn never_follow_leaves_an_ordinary_answer_alone() {
        let (outcome, exchange) = drive_never(
            request(Method::GET, "https://example.com/"),
            vec![answer(200, None)],
        )
        .await;

        assert_eq!(outcome.expect("a 200 comes back").status().as_u16(), 200);
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_cap_of_zero_refuses_the_first_hop() {
        let (outcome, exchange) = drive(
            0,
            request(Method::GET, "https://example.com/"),
            vec![answer(302, Some("https://example.com/elsewhere"))],
        )
        .await;

        assert!(matches!(
            outcome,
            Err(SendError::TooManyRedirects { cap: 0, .. })
        ));
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_blocked_hop_is_reported_before_the_cap_is() {
        // Both refuse. The policy's refusal is the one an operator needs to
        // see, so it is the one reported.
        let (outcome, _) = drive(
            0,
            request(Method::GET, "https://example.com/"),
            vec![answer(302, Some("http://127.0.0.1/"))],
        )
        .await;

        match outcome {
            Err(SendError::Hop { .. }) => {}
            other => panic!("a blocked hop over the cap must read as blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_relative_location_is_resolved_against_the_url_it_came_from() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/deep/path/here"),
            vec![answer(302, Some("/elsewhere")), answer(200, None)],
        )
        .await;

        assert!(outcome.is_ok());
        assert_eq!(
            exchange.urls()[1],
            "https://example.com/elsewhere",
            "a root-relative Location must land at the root of the same origin"
        );
    }

    #[tokio::test]
    async fn a_location_that_is_not_a_url_is_an_error_and_not_a_dial() {
        // It takes an *absolute* URL to fail the parser: a valid scheme and
        // then something that cannot be a host.
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![answer(302, Some("https://[not-an-address]/"))],
        )
        .await;

        match outcome {
            Err(SendError::BadLocation { location, .. }) => {
                assert_eq!(location, "https://[not-an-address]/");
            }
            other => panic!("an unreadable Location must be an error, got {other:?}"),
        }
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_location_that_is_not_even_text_is_an_error() {
        // A header value may hold bytes that are not UTF-8. The guard must say
        // so rather than lossily guess at a destination.
        let mut response = http::Response::builder().status(302);
        response = response.header(
            LOCATION,
            HeaderValue::from_bytes(&[0xff, 0xfe]).expect("a header value of raw bytes"),
        );
        let script = vec![Response::from(
            response.body("").expect("a test response builds"),
        )];

        let (outcome, exchange) =
            drive(3, request(Method::GET, "https://example.com/"), script).await;

        match outcome {
            Err(SendError::BadLocation { reason, .. }) => assert_eq!(reason, "not text"),
            other => panic!("a non-text Location must be an error, got {other:?}"),
        }
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn nonsense_that_is_not_absolute_becomes_a_path_on_the_same_origin() {
        // Measured, and worth writing down because the obvious guess is wrong:
        // `Url::join` refuses almost nothing. `ht!tp://...` has no valid scheme,
        // so it is read as a RELATIVE reference and percent-encoded onto the
        // current origin. That is safe — the result goes through `check_url` and
        // the pinned dial like any other hop, and it stays on a host the policy
        // already allowed — but it is not an error, and a reader who assumed
        // `BadLocation` covered garbage would be wrong.
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![answer(302, Some("ht!tp://[not a url")), answer(200, None)],
        )
        .await;

        assert!(outcome.is_ok());
        let hop = &exchange.urls()[1];
        assert!(
            hop.starts_with("https://example.com/"),
            "garbage must stay on the origin it came from, got {hop}"
        );
    }

    #[tokio::test]
    async fn a_redirect_without_a_location_is_the_answer() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![answer(301, None)],
        )
        .await;

        assert_eq!(
            outcome
                .expect("a 301 with nowhere to go is an answer")
                .status(),
            301
        );
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_302_to_a_post_is_refused_rather_than_turned_into_a_get() {
        let (outcome, exchange) = drive(
            3,
            request(Method::POST, "https://example.com/"),
            vec![answer(302, Some("https://example.com/elsewhere"))],
        )
        .await;

        match outcome {
            Err(SendError::MethodWouldChange { status, method }) => {
                assert_eq!(status, 302);
                assert_eq!(method, "POST");
            }
            other => panic!("a 302 to a POST must refuse, got {other:?}"),
        }
        assert_eq!(
            exchange.urls().len(),
            1,
            "nothing must be delivered to the new destination"
        );
    }

    #[tokio::test]
    async fn a_307_to_a_post_keeps_the_method() {
        let (outcome, exchange) = drive(
            3,
            request(Method::POST, "https://example.com/"),
            vec![
                answer(307, Some("https://example.com/elsewhere")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        let methods: Vec<String> = exchange
            .seen
            .borrow()
            .iter()
            .map(|request| request.method().to_string())
            .collect();
        assert_eq!(methods, vec!["POST", "POST"]);
    }

    #[tokio::test]
    async fn a_303_to_a_get_is_followed_as_a_get() {
        let (outcome, exchange) = drive(
            3,
            request(Method::GET, "https://example.com/"),
            vec![
                answer(303, Some("https://example.com/elsewhere")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        assert_eq!(exchange.urls().len(), 2);
    }

    #[tokio::test]
    async fn credentials_do_not_cross_into_another_origin() {
        let mut first = request(Method::GET, "https://example.com/");
        first
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
        first
            .headers_mut()
            .insert(COOKIE, HeaderValue::from_static("session=secret"));
        first.headers_mut().insert(
            PROXY_AUTHORIZATION,
            HeaderValue::from_static("Basic secret"),
        );
        first.headers_mut().insert(
            HeaderName::from_static("x-api-version"),
            HeaderValue::from_static("7"),
        );

        let (outcome, exchange) = drive(
            3,
            first,
            vec![
                answer(302, Some("https://elsewhere.example.net/")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        let seen = exchange.seen.borrow();
        let hop = seen[1].headers();
        assert!(
            hop.get(AUTHORIZATION).is_none(),
            "the bearer must not travel"
        );
        assert!(hop.get(COOKIE).is_none(), "the cookie must not travel");
        assert!(
            hop.get(PROXY_AUTHORIZATION).is_none(),
            "the proxy credential must not travel"
        );
        assert_eq!(
            hop.get(HeaderName::from_static("x-api-version"))
                .map(|value| value.to_str().expect("ASCII")),
            Some("7"),
            "a header that is not a credential must survive the hop"
        );
    }

    #[tokio::test]
    async fn credentials_do_travel_within_one_origin() {
        let mut first = request(Method::GET, "https://example.com/one");
        first
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));

        let (outcome, exchange) = drive(
            3,
            first,
            vec![
                answer(302, Some("https://example.com:443/two")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        let seen = exchange.seen.borrow();
        assert_eq!(
            seen[1]
                .headers()
                .get(AUTHORIZATION)
                .map(|value| value.to_str().expect("ASCII")),
            Some("Bearer secret"),
            "an explicit :443 is the same origin as the default port"
        );
    }

    #[tokio::test]
    async fn an_http_to_https_upgrade_on_the_same_host_still_loses_them() {
        let mut first = request(Method::GET, "http://example.com/");
        first
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));

        let (outcome, exchange) = drive(
            3,
            first,
            vec![answer(301, Some("https://example.com/")), answer(200, None)],
        )
        .await;

        assert!(outcome.is_ok());
        let seen = exchange.seen.borrow();
        assert!(
            seen[1].headers().get(AUTHORIZATION).is_none(),
            "scheme is part of origin, so the upgrade drops the credential"
        );
    }

    #[tokio::test]
    async fn the_scheme_alone_is_enough_to_lose_them() {
        // Separately from the port: `http://host:443` and `https://host:443`
        // agree on host and port and are still two origins. Without this case
        // the port comparison carries the scheme's weight and a probe that
        // deletes the scheme comparison goes unnoticed — measured.
        let mut first = request(Method::GET, "http://example.com:443/");
        first
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));

        let (outcome, exchange) = drive(
            3,
            first,
            vec![
                answer(302, Some("https://example.com:443/")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        assert!(
            exchange.seen.borrow()[1]
                .headers()
                .get(AUTHORIZATION)
                .is_none(),
            "same host, same port, different scheme: still another origin"
        );
    }

    #[tokio::test]
    async fn the_port_alone_is_enough_to_lose_them() {
        let mut first = request(Method::GET, "https://example.com/");
        first
            .headers_mut()
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));

        let (outcome, exchange) = drive(
            3,
            first,
            vec![
                answer(302, Some("https://example.com:8443/")),
                answer(200, None),
            ],
        )
        .await;

        assert!(outcome.is_ok());
        assert!(
            exchange.seen.borrow()[1]
                .headers()
                .get(AUTHORIZATION)
                .is_none(),
            "a different port is a different origin, whatever is listening there"
        );
    }

    // --- the per-destination breaker -------------------------------------

    fn breakers(failure_threshold: u32) -> (Breakers, Arc<ManualTimeSource>) {
        let clock = Arc::new(ManualTimeSource::new());
        let config = BreakerConfig {
            failure_threshold,
            ..BreakerConfig::default()
        };
        (
            Breakers::with_clock(config, Arc::clone(&clock) as Arc<dyn TimeSource>),
            clock,
        )
    }

    async fn drive_with(
        breakers: &Breakers,
        request: Request,
        script: Vec<Result<Response, reqwest::Error>>,
    ) -> (Result<Response, SendError>, Exchange) {
        let exchange = Exchange::of(script);
        let outcome = {
            let exchange = &exchange;
            follow(
                &policy(),
                Redirects::UpTo(3),
                Some(breakers),
                request,
                |request| async move { exchange.run(request) },
            )
            .await
        };
        (outcome, exchange)
    }

    #[tokio::test]
    async fn a_destination_that_keeps_failing_opens_its_own_breaker() {
        let (breakers, _clock) = breakers(2);
        let mut errors = transport_errors(2).await;

        for _ in 0..2 {
            let (outcome, exchange) = drive_with(
                &breakers,
                request(Method::GET, "https://example.com/"),
                vec![Err(errors.pop().expect("two errors"))],
            )
            .await;
            assert!(matches!(outcome, Err(SendError::Send(_))));
            assert_eq!(exchange.urls().len(), 1, "the dial was attempted");
        }

        // The third call must not reach the exchange at all. An empty script
        // would panic if it did, which is the assertion underneath the match.
        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com/"),
            vec![],
        )
        .await;
        match outcome {
            Err(SendError::BreakerOpen { origin }) => {
                assert_eq!(origin, "https://example.com:443");
            }
            other => panic!("two failures at a threshold of two must open it, got {other:?}"),
        }
        assert!(
            exchange.urls().is_empty(),
            "an open breaker must not dial at all"
        );
    }

    #[tokio::test]
    async fn an_open_breaker_leaves_every_other_destination_alone() {
        let (breakers, _clock) = breakers(1);
        let (outcome, _) = drive_with(
            &breakers,
            request(Method::GET, "https://broken.example.com/"),
            vec![Err(transport_error().await)],
        )
        .await;
        assert!(matches!(outcome, Err(SendError::Send(_))));

        // Same scheme, same port, different host: untouched.
        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://fine.example.com/"),
            vec![Ok(answer(200, None))],
        )
        .await;
        assert_eq!(outcome.expect("the other host answers").status(), 200);
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_port_is_a_destination_of_its_own() {
        // The decision said "per host"; the crate keys on origin, so a dead
        // :8443 must not take the live :443 with it.
        let (breakers, _clock) = breakers(1);
        let (outcome, _) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com:8443/"),
            vec![Err(transport_error().await)],
        )
        .await;
        assert!(matches!(outcome, Err(SendError::Send(_))));

        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com/"),
            vec![Ok(answer(200, None))],
        )
        .await;
        assert_eq!(
            outcome.expect(":443 is a different destination").status(),
            200
        );
        assert_eq!(exchange.urls().len(), 1);
    }

    #[tokio::test]
    async fn a_500_is_a_success_for_this_breaker() {
        // The engine's per-endpoint breaker is the one that judges a `5xx`. This
        // one asks only whether the destination answered at all, and ten `500`s
        // are ten answers.
        let (breakers, _clock) = breakers(1);
        for _ in 0..10 {
            let (outcome, exchange) = drive_with(
                &breakers,
                request(Method::GET, "https://example.com/"),
                vec![Ok(answer(500, None))],
            )
            .await;
            assert_eq!(outcome.expect("a 500 is an answer").status(), 500);
            assert_eq!(exchange.urls().len(), 1, "it was dialled every time");
        }
        assert_eq!(
            breakers
                .for_url(&Url::parse("https://example.com/").expect("a URL"))
                .expect("a host")
                .state(),
            BreakerState::Closed
        );
    }

    #[tokio::test]
    async fn the_cooldown_admits_a_probe_and_a_success_closes_it() {
        let (breakers, clock) = breakers(1);
        let (outcome, _) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com/"),
            vec![Err(transport_error().await)],
        )
        .await;
        assert!(matches!(outcome, Err(SendError::Send(_))));

        // Still open before the cooldown is out.
        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com/"),
            vec![],
        )
        .await;
        assert!(matches!(outcome, Err(SendError::BreakerOpen { .. })));
        assert!(exchange.urls().is_empty());

        // The default cooldown is thirty seconds.
        clock.advance_millis(30_001);
        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://example.com/"),
            vec![Ok(answer(200, None))],
        )
        .await;
        assert_eq!(outcome.expect("the probe is admitted").status(), 200);
        assert_eq!(exchange.urls().len(), 1, "the probe really dialled");
        assert_eq!(
            breakers
                .for_url(&Url::parse("https://example.com/").expect("a URL"))
                .expect("a host")
                .state(),
            BreakerState::Closed,
            "one successful probe closes it at the default success_threshold"
        );
    }

    #[tokio::test]
    async fn each_hop_asks_the_breaker_of_its_own_destination() {
        let (breakers, _clock) = breakers(1);
        // Break the SECOND host first.
        let (outcome, _) = drive_with(
            &breakers,
            request(Method::GET, "https://second.example.com/"),
            vec![Err(transport_error().await)],
        )
        .await;
        assert!(matches!(outcome, Err(SendError::Send(_))));

        // Now reach it through a redirect from a host whose breaker is closed.
        // If only the first destination were consulted, this would dial the
        // broken host by the back door.
        let (outcome, exchange) = drive_with(
            &breakers,
            request(Method::GET, "https://first.example.com/"),
            vec![Ok(answer(302, Some("https://second.example.com/")))],
        )
        .await;
        match outcome {
            Err(SendError::BreakerOpen { origin }) => {
                assert_eq!(origin, "https://second.example.com:443");
            }
            other => panic!("the hop's own breaker must refuse it, got {other:?}"),
        }
        assert_eq!(
            exchange.urls(),
            vec!["https://first.example.com/"],
            "the first host was dialled, the broken one was not"
        );
    }

    #[tokio::test]
    async fn without_a_breaker_nothing_is_ever_refused_for_being_broken() {
        // The `None` path: a client built without `with_breaker` holds no map
        // and no lock, and a destination may fail for ever.
        for _ in 0..10 {
            let (outcome, exchange) = drive(
                3,
                request(Method::GET, "https://example.com/"),
                vec![answer(500, None)],
            )
            .await;
            assert_eq!(outcome.expect("no breaker to refuse it").status(), 500);
            assert_eq!(exchange.urls().len(), 1);
        }
    }

    #[test]
    fn the_statuses_that_are_hops_and_the_ones_that_are_not() {
        for status in [301u16, 302, 303, 307, 308] {
            assert!(
                is_redirect(StatusCode::from_u16(status).expect("a status")),
                "{status} is a hop"
            );
        }
        // 300 has no single destination; 304 is an answer about a cached copy.
        for status in [200u16, 300, 304, 400, 500] {
            assert!(
                !is_redirect(StatusCode::from_u16(status).expect("a status")),
                "{status} is not a hop"
            );
        }
    }

    #[test]
    fn the_cidr_lists_reach_a_hop_too() {
        // Not a separate code path — the proof that the hop goes through the
        // whole of `check_url` and not a reduced copy of it.
        let policy = EgressPolicy::https_only()
            .deny_cidr("93.184.216.0/24".parse::<Cidr>().expect("a range"));
        assert!(policy.check_url("https://93.184.216.34/").is_err());
    }
}
