#![cfg(all(feature = "egress-client", feature = "testing"))]
//! The guarded client (ADR 0045, F3 — the pinned dial).
//!
//! Every test here is socket-free, and that is a design choice rather than a
//! convenience. The guard refuses every address a local test server could
//! listen on — that is the whole point of it — so a test that wanted a real
//! round trip would have to turn the guard off to get one, and would then be
//! testing something else. What *can* be measured without a socket is the only
//! thing this slice claims: that the resolution the dial uses is this crate's
//! resolution, and that a refusal stops the dial before it opens.
//!
//! The double answering with **no addresses** is the trick that makes it
//! socket-free: the resolver is consulted, refuses with `NoHost`, and `reqwest`
//! fails the connection without sending a packet. So `asked()` proves the
//! wiring and the error chain proves whose refusal it was.

use std::sync::Arc;
use std::time::Duration;

use seiva::resilience::BreakerConfig;

use seiva::egress::client::{GuardedClient, GuardedResolver};
use seiva::egress::resolve::StaticResolver;
use seiva::egress::{EgressError, EgressPolicy, SendError};

fn policy() -> EgressPolicy {
    EgressPolicy::https_only()
}

/// Whether `error`, or anything it is caused by, says `needle`.
///
/// `reqwest` wraps a resolver's refusal in a connect error, so the typed
/// `EgressError` does not survive the boundary — only its words do. Walking the
/// chain rather than reading `to_string()` is deliberate: the outer message is
/// "error sending request", which would make a substring check pass for any
/// failure at all.
fn chain_says(error: &(dyn std::error::Error + 'static), needle: &str) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.to_string().contains(needle) {
            return true;
        }
        source = current.source();
    }
    false
}

fn client_with(
    resolver: StaticResolver,
    policy: EgressPolicy,
) -> (GuardedClient, Arc<StaticResolver>) {
    let shared = Arc::new(resolver);
    let client = GuardedClient::builder(policy, shared.clone())
        // Short, because no test here is meant to reach a handshake: if one ever
        // does, it should fail fast and loudly rather than wait five seconds.
        .connect_timeout(Duration::from_millis(50))
        .build()
        .expect("a client builds");
    (client, shared)
}

#[tokio::test]
async fn the_dial_asks_this_crates_resolver_and_not_reqwests() {
    // The claim of the whole slice. The double answers with no addresses, so the
    // guard refuses, `reqwest` never opens a socket, and the proof that the
    // resolver was in the dial path at all is that it was asked by name.
    let (client, resolver) = client_with(StaticResolver::new().with("example.com", &[]), policy());

    let error = client
        .get("https://example.com/hook")
        .expect("the URL passes the entry check")
        .send()
        .await
        .expect_err("the resolver refuses");

    assert_eq!(
        resolver.asked(),
        vec!["example.com".to_owned()],
        "the client resolved through the guard"
    );
    assert!(
        chain_says(&error, "the destination has no host"),
        "the refusal is this crate's, not a timeout: {error:?}"
    );
}

#[tokio::test]
async fn a_name_that_resolves_into_a_blocked_range_never_connects() {
    // The gap ADR 0045 exists to close, now closed in the dial itself rather
    // than in a check somebody has to remember to run first. The name is on no
    // list and `check_url` passes it; the address is loopback.
    let resolver = StaticResolver::new().with("internal.example.com", &["127.0.0.1"]);
    let (client, asked) = client_with(resolver, policy());

    policy()
        .check_url("https://internal.example.com/hook")
        .expect("the written host alone says nothing");

    let error = client
        .get("https://internal.example.com/hook")
        .expect("the URL passes the entry check")
        .send()
        .await
        .expect_err("the resolved address is loopback");

    assert_eq!(asked.asked(), vec!["internal.example.com".to_owned()]);
    assert!(
        chain_says(&error, "blocked (private, loopback or metadata)"),
        "the guard refused the address: {error:?}"
    );
}

#[tokio::test]
async fn an_ip_literal_never_reaches_the_resolver() {
    // A MEASUREMENT, not an assertion about this crate: `reqwest`'s connector
    // builds the address directly when the host is already one, so a custom
    // resolver is never consulted. This is the hole a client that guarded only
    // its resolver would have, and it is why `GuardedClient::request` exists.
    //
    // `127.0.0.1:1` on purpose: nothing listens there, so the dial fails
    // instantly and locally, and it is the address this guard most wants to
    // refuse. If the resolver were consulted it would have refused it.
    let resolver = Arc::new(StaticResolver::new());
    let raw = reqwest::Client::builder()
        .dns_resolver(Arc::new(GuardedResolver::new(policy(), resolver.clone())))
        .connect_timeout(Duration::from_millis(50))
        .build()
        .expect("a raw client builds");

    let _ = raw.get("http://127.0.0.1:1/").send().await;

    assert!(
        resolver.asked().is_empty(),
        "an IP literal is dialled without the resolver being asked: {:?}",
        resolver.asked()
    );
}

#[tokio::test]
async fn and_the_entry_point_is_what_refuses_a_blocked_literal() {
    // The other half of the pair above: since the resolver cannot see a literal,
    // the entry point has to. Nothing is sent, and no builder is even handed
    // back.
    let (client, resolver) = client_with(StaticResolver::new(), policy());

    for blocked in [
        "https://10.0.0.5/x",
        "https://169.254.169.254/latest/meta-data/",
        "https://127.0.0.1/x",
        "https://2130706433/x",
        "https://[::1]/x",
    ] {
        assert_eq!(
            client.get(blocked).err(),
            Some(EgressError::Blocked),
            "{blocked}"
        );
    }
    assert!(
        resolver.asked().is_empty(),
        "a refused URL costs no lookup: {:?}",
        resolver.asked()
    );
}

#[tokio::test]
async fn the_scheme_is_refused_before_anything_is_dialled() {
    // The check the resolver structurally cannot do: it is handed a hostname,
    // and a hostname has no scheme.
    let (client, resolver) = client_with(StaticResolver::new().with("example.com", &[]), policy());

    let error = client
        .get("http://example.com/hook")
        .expect_err("http is not https");
    assert!(matches!(error, EgressError::Scheme(..)), "got {error:?}");
    assert!(resolver.asked().is_empty(), "and no lookup was spent on it");
}

#[tokio::test]
async fn the_lists_refuse_at_both_doors() {
    // A denied host is refused by the entry point, and — because a redirect hop
    // will one day arrive at the resolver without passing the entry point — by
    // the resolver too. Belt and braces, asserted as such.
    let denied = policy().deny_host("example.com");
    let resolver = Arc::new(StaticResolver::new().with("example.com", &["93.184.216.34"]));
    let guard = GuardedResolver::new(denied.clone(), resolver.clone());

    assert_eq!(
        denied.check_url("https://example.com/x"),
        Err(EgressError::Denied),
        "the entry point"
    );
    assert_eq!(
        guard.addresses("example.com").await,
        Err(EgressError::Denied),
        "and the resolver, independently"
    );
    assert!(
        resolver.asked().is_empty(),
        "the host rule refuses before the lookup: {:?}",
        resolver.asked()
    );
}

#[tokio::test]
async fn the_resolvers_decision_is_readable_without_reqwest_in_the_way() {
    // `reqwest` turns a refusal into a boxed error inside a connect failure, so
    // the typed answer is only reachable here. An operator's diagnostic and a
    // test both need it.
    let resolver = Arc::new(
        StaticResolver::new()
            .with("good.example.com", &["93.184.216.34"])
            .with("inside.example.com", &["10.0.0.5"])
            .with("empty.example.com", &[])
            .unavailable("broken.example.com"),
    );
    let guard = GuardedResolver::new(policy(), resolver);

    assert_eq!(
        guard.addresses("good.example.com").await,
        Ok(vec!["93.184.216.34".parse().expect("an address")])
    );
    assert_eq!(
        guard.addresses("inside.example.com").await,
        Err(EgressError::Blocked)
    );
    assert_eq!(
        guard.addresses("empty.example.com").await,
        Err(EgressError::NoHost)
    );
    assert!(
        matches!(
            guard.addresses("broken.example.com").await,
            Err(EgressError::Unresolvable(_))
        ),
        "a lookup that did not answer is apart from a refusal"
    );
    assert_eq!(
        guard.addresses("localhost").await,
        Err(EgressError::Blocked),
        "the name rule applies at this door as well"
    );
}

#[tokio::test]
async fn the_resolver_leaves_the_port_for_reqwest_to_fill() {
    // `reqwest`'s connector overwrites the port on every address a resolver
    // returns, so inventing one is how a resolver looks right and dials port 0.
    // Zero is what its own hickory resolver returns, and this asserts we match.
    use reqwest::dns::{Name, Resolve};
    use std::str::FromStr;

    let resolver = Arc::new(StaticResolver::new().with("example.com", &["93.184.216.34"]));
    let guard = GuardedResolver::new(policy(), resolver);

    let name = Name::from_str("example.com").expect("a name");
    let addrs: Vec<_> = guard.resolve(name).await.expect("approved").collect();

    assert_eq!(addrs.len(), 1);
    assert_eq!(
        addrs[0].ip(),
        "93.184.216.34"
            .parse::<std::net::IpAddr>()
            .expect("an address")
    );
    assert_eq!(addrs[0].port(), 0, "the port is reqwest's to set");
}

#[tokio::test]
async fn every_approved_address_comes_back_and_one_bad_one_refuses_them_all() {
    // The same rule the resolved URL check has, now on the path the client
    // actually dials: a name answering a good address and a bad one is refused
    // entirely, in EITHER order, because a loop that stopped at the first
    // address that passed would approve one ordering and refuse the other.
    let good =
        Arc::new(StaticResolver::new().with("two.example.com", &["93.184.216.34", "93.184.217.1"]));
    let guard = GuardedResolver::new(policy(), good);
    let approved = guard
        .addresses("two.example.com")
        .await
        .expect("both public");
    assert_eq!(
        approved.len(),
        2,
        "every address comes back, not just the first"
    );

    for order in [
        ["93.184.216.34", "127.0.0.1"],
        ["127.0.0.1", "93.184.216.34"],
    ] {
        let mixed = Arc::new(StaticResolver::new().with("mixed.example.com", &order));
        let guard = GuardedResolver::new(policy(), mixed);
        assert_eq!(
            guard.addresses("mixed.example.com").await,
            Err(EgressError::Blocked),
            "{order:?}"
        );
    }
}

#[test]
fn the_builder_still_configures_what_no_behaviour_here_can_observe() {
    // Three lines of this crate could be deleted with the whole suite green, and
    // they were, measured: the redirect policy and both timeouts. The redirect
    // one is not a hypothetical — ADR 0045 records exactly this defect in the
    // webhook sender, where `redirect(Policy::none())` held up half an SSRF
    // guard and deleting it reddened nothing.
    //
    // It cannot be fixed here the way it was fixed there. That fix was a local
    // `302` server plus a control proving a default client follows it; this
    // guard refuses **every address a local server could listen on**, which is
    // the point of it, so the scenario cannot even be built. The behavioural
    // assertion belongs to a consumer that can reach a server, and this crate
    // has no consumer yet.
    //
    // So this reads the source, which is the repository's existing answer to a
    // line nobody can observe (`seiva-cli` asserts the ORDER of its own start-up
    // checks by reading `main.rs`). Be clear about what it buys: it proves the
    // line is **written**, not that `reqwest` honours it. That is strictly more
    // than green-on-deletion and strictly less than a round trip, and the gap is
    // the redirect slice's to close.
    let source = include_str!("../src/egress/client.rs");

    assert!(
        source.contains(".redirect(reqwest::redirect::Policy::none())"),
        "the client must not follow a redirect it has not re-validated"
    );
    assert!(
        source.contains(".connect_timeout(self.connect_timeout)"),
        "a handshake that never completes must not hold a worker for ever"
    );
    assert!(
        source.contains(".read_timeout(self.read_timeout)"),
        "a read that stalls must not hold a worker for ever"
    );
    // Same category, different file: a hop arriving for a body that cannot be
    // replayed must be an error and not a second request with the body gone.
    // Proving it needs reqwest's `stream` feature, which costs `wasm-streams`
    // in all nine lockfiles — refused, and recorded in the loop's own comment.
    assert!(
        include_str!("../src/egress/redirect.rs")
            .contains("replay.ok_or(SendError::BodyNotReplayable)?"),
        "an unreplayable body must refuse the hop, not send it empty"
    );
    // And that the defaults are the documented ones rather than drifting from
    // the prose: ten seconds is the webhook engine's own per-POST budget.
    assert_eq!(seiva::egress::client::DEFAULT_CONNECT_TIMEOUT.as_secs(), 5);
    assert_eq!(seiva::egress::client::DEFAULT_READ_TIMEOUT.as_secs(), 10);
}

#[test]
fn the_cap_reaches_the_client_from_the_builder() {
    // The loop's own tests pass a cap explicitly, which is how its rules are
    // proved; that the builder's choice travels builder → client → request used
    // to be read out of the source, because nothing observable carried it.
    // `Redirects` is `Debug`, and both types print it, so the wiring is now an
    // ordinary assertion on a value rather than on a line of text.
    let (client, _) = client_with(StaticResolver::new(), EgressPolicy::https_only());
    assert!(
        format!("{client:?}").contains("redirects: UpTo(3)"),
        "a client built without an opinion must start at the documented cap, \
         and DEFAULT_MAX_REDIRECTS is that number: {client:?}"
    );
    assert_eq!(seiva::egress::client::DEFAULT_MAX_REDIRECTS, 3);

    let five = GuardedClient::builder(EgressPolicy::https_only(), Arc::new(StaticResolver::new()))
        .max_redirects(5)
        .build()
        .expect("a client builds");
    assert!(
        format!("{five:?}").contains("redirects: UpTo(5)"),
        "the cap the builder was given must reach the client: {five:?}"
    );

    let never = GuardedClient::builder(EgressPolicy::https_only(), Arc::new(StaticResolver::new()))
        .never_follow()
        .build()
        .expect("a client builds");
    assert!(
        format!("{never:?}").contains("redirects: Never"),
        "never_follow must reach the client: {never:?}"
    );

    // And on to the request, which is the value the loop is actually driven
    // from: `GuardedRequest`'s hand-written Debug prints the same field.
    let request = never
        .post("https://example.com/")
        .expect("the policy allows it");
    assert!(
        format!("{request:?}").contains("redirects: Never"),
        "the request carries the client's choice: {request:?}"
    );
}

#[test]
fn there_is_no_unguarded_way_out_of_this_client() {
    // ADR 0045: "there is no supported path to an unguarded outbound client".
    // `request` used to return `reqwest`'s own `RequestBuilder`, whose `.send()`
    // is exactly that path — one unvalidated exchange, redirects included.
    //
    // The type system is what enforces this now: `GuardedRequest` has no
    // `reqwest` terminal on it, so `.send()` can only be this crate's. A type
    // cannot be asserted at run time, so what is asserted is that no public
    // function hands the inner builder or client back out.
    let source = include_str!("../src/egress/client.rs");

    assert!(
        source.contains("pub fn request(&self, method: Method, url: &str) -> Result<GuardedRequest, EgressError>"),
        "the entry point must hand out this crate's request type and not reqwest's"
    );
    for leak in [
        "pub fn inner(",
        "pub fn client(",
        "pub fn into_inner(",
        "pub fn builder_mut(",
    ] {
        assert!(
            !source.contains(leak),
            "`{leak}` would hand the unguarded client back out"
        );
    }
}

#[tokio::test]
async fn a_policy_refusal_is_distinguishable_from_a_broken_host() {
    // MEASUREMENT, and the design of the breaker rests on the answer. The
    // resolver's refusal travels out through `reqwest`'s connector as a
    // `reqwest::Error`, and a breaker wrapping the exchange counts every `Err`
    // as the destination failing. If a refusal cannot be told apart from a
    // refused connection, a host the policy forbids opens its own breaker and
    // the precise reason is replaced by "the circuit breaker is open".
    let (client, _resolver) = client_with(
        StaticResolver::new().with("blocked.example.com", &["127.0.0.1"]),
        EgressPolicy::https_only(),
    );

    let error = client
        .get("https://blocked.example.com/")
        .expect("the URL itself is allowed; the ADDRESS is not")
        .send()
        .await
        .expect_err("a name resolving into loopback must be refused");

    let SendError::Send(error) = error else {
        panic!("the refusal arrives as a transport error, got {error:?}");
    };

    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    let mut downcast = None;
    let mut depth = 0;
    while let Some(current) = source {
        if let Some(egress) = current.downcast_ref::<EgressError>() {
            downcast = Some(format!("{egress}"));
            break;
        }
        depth += 1;
        source = current.source();
    }

    assert!(
        downcast.is_some(),
        "no EgressError in the source chain after {depth} links; \
         the breaker cannot tell a forbidden host from a broken one"
    );
}

#[tokio::test]
async fn a_forbidden_destination_never_opens_its_breaker() {
    // The consequence of the measurement above, asserted as behaviour. A
    // breaker that tripped on the guard's own refusal would, after one attempt
    // at this threshold, answer `BreakerOpen` instead of `Blocked` — and the
    // operator reading the log would be told the host is down when the truth is
    // that the platform will not dial it.
    let resolver = Arc::new(StaticResolver::new().with("blocked.example.com", &["127.0.0.1"]));
    let client = GuardedClient::builder(EgressPolicy::https_only(), resolver.clone())
        .connect_timeout(Duration::from_millis(50))
        .with_breaker(BreakerConfig {
            failure_threshold: 1,
            ..BreakerConfig::default()
        })
        .build()
        .expect("a client builds");

    for attempt in 1..=5 {
        let error = client
            .get("https://blocked.example.com/")
            .expect("the URL is allowed; the address is not")
            .send()
            .await
            .expect_err("a name resolving into loopback must be refused");

        match error {
            SendError::Send(error) => assert!(
                chain_says(&error, "blocked (private, loopback or metadata)"),
                "attempt {attempt} must still carry the real reason"
            ),
            SendError::BreakerOpen { origin } => panic!(
                "attempt {attempt}: a forbidden host opened a breaker for {origin}; \
                 the reason an operator needs was replaced by the breaker's"
            ),
            other => panic!("attempt {attempt}: unexpected {other:?}"),
        }
    }

    assert_eq!(
        resolver.asked().len(),
        5,
        "every attempt must reach the resolver, which is where the refusal is"
    );
}
