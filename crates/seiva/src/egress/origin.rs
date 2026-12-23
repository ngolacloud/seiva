//! What counts as one destination.
//!
//! Two things in this module need the answer and must not disagree: the redirect
//! loop, which drops credentials when a hop leaves the origin they were minted
//! for, and the per-host breaker, which must not let a dead `:8443` take the
//! live `:443` down with it. A module of its own so the agreement is the same
//! function and not two copies of a rule that drift.
//!
//! Scheme, host and port, with the scheme's default port filled in — the
//! ordinary definition of a web origin. The owner's decision (2026-12-19)
//! applied it to the breaker too, which had been written down as "per host":
//! one notion of destination in the crate beats two.

use reqwest::Url;

/// `scheme://host:port`, with the scheme's default port filled in.
///
/// `None` when the URL carries no host, which is the only case where the answer
/// is "this is not a destination" rather than a string.
pub(crate) fn origin(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let port = url
        .port_or_known_default()
        .map_or_else(|| "-".to_owned(), |port| port.to_string());
    Some(format!("{}://{host}:{port}", url.scheme()))
}

/// Whether two URLs name the same origin.
///
/// A URL with no host is not the same origin as anything, **including another
/// URL with no host**. That is stricter than comparing the two `None`s and
/// finding them equal, and it is the safe direction: the question is only ever
/// asked to decide whether a credential may travel.
pub(crate) fn same_origin(from: &Url, to: &Url) -> bool {
    match (origin(from), origin(to)) {
        (Some(from), Some(to)) => from == to,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("a test URL parses")
    }

    #[test]
    fn the_default_port_is_filled_in() {
        assert_eq!(
            origin(&url("https://example.com/path")).as_deref(),
            Some("https://example.com:443")
        );
        assert_eq!(
            origin(&url("http://example.com/")).as_deref(),
            Some("http://example.com:80")
        );
    }

    #[test]
    fn the_path_and_query_are_not_part_of_it() {
        assert_eq!(
            origin(&url("https://example.com/one?a=1#frag")),
            origin(&url("https://example.com/two?b=2"))
        );
    }

    #[test]
    fn an_explicit_default_port_is_the_same_origin() {
        assert!(same_origin(
            &url("https://example.com/"),
            &url("https://example.com:443/")
        ));
    }

    #[test]
    fn each_of_the_three_parts_is_enough_to_differ() {
        let base = url("https://example.com:443/");
        // Scheme alone: same host, same port, two origins.
        assert!(!same_origin(&base, &url("http://example.com:443/")));
        // Host alone.
        assert!(!same_origin(&base, &url("https://elsewhere.example.net/")));
        // Port alone.
        assert!(!same_origin(&base, &url("https://example.com:8443/")));
    }

    #[test]
    fn a_url_with_no_host_is_not_an_origin_and_matches_nothing() {
        let hostless = url("data:text/plain,hello");
        assert_eq!(origin(&hostless), None);
        assert!(!same_origin(&hostless, &hostless));
        assert!(!same_origin(&hostless, &url("https://example.com/")));
    }
}
