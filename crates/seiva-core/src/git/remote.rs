//! A remote, and the reason its URL is not a `String` the port passes around.
//!
//! A push URL is routinely `https://x-access-token:ghp_…@github.com/org/repo` —
//! the credential is *in* the URL. Every path a framework touches then becomes a
//! way to publish it: an error message, a `Debug` line in a log, a span field, a
//! retry's context. So the credential is held apart from the rest of the URL and
//! **never** rendered: [`Remote`]'s `Debug` and `Display` print the URL with the
//! userinfo replaced, and the secret is reachable only through
//! [`Remote::credential`], which a caller has to ask for by name.
//!
//! This is the same discipline the rest of the framework applies to a bearer
//! token: a `Principal` carries a loggable subject and never the token.

use std::fmt;

/// A push/fetch target: a name, a URL, and the credential the URL would
/// otherwise carry in plain sight.
#[derive(Clone, PartialEq, Eq)]
pub struct Remote {
    name: String,
    /// The URL with any `user:password@` removed.
    url: String,
    /// The userinfo that was in the URL, if any, as `(user, secret)`.
    credential: Option<(String, String)>,
}

impl Remote {
    /// A remote called `name` at `url`.
    ///
    /// If `url` carries `user:secret@`, it is **split off**: the stored URL no
    /// longer contains it, and nothing that renders this value can leak it.
    #[must_use]
    pub fn new(name: impl Into<String>, url: impl Into<String>) -> Self {
        let url = url.into();
        let (url, credential) = split_userinfo(&url);
        Self {
            name: name.into(),
            url,
            credential,
        }
    }

    /// The remote's name, e.g. `origin`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The URL **without** any credential: safe to log, to show, to put in an
    /// error.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The credential the URL carried, as `(user, secret)`.
    ///
    /// Reachable only by name, so a backend that needs it asks for it and
    /// nothing else can reach it by accident. An adapter rebuilds the
    /// authenticated URL at the moment of use and does not keep it.
    #[must_use]
    pub fn credential(&self) -> Option<(&str, &str)> {
        self.credential
            .as_ref()
            .map(|(u, s)| (u.as_str(), s.as_str()))
    }

    /// Whether a credential came with the URL.
    #[must_use]
    pub fn is_authenticated(&self) -> bool {
        self.credential.is_some()
    }
}

/// Renders the URL with the userinfo replaced, never the secret.
impl fmt::Display for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.credential {
            Some((user, _)) => write!(f, "{}", with_userinfo(&self.url, user)),
            None => f.write_str(&self.url),
        }
    }
}

/// Deliberately hand-written: a derived `Debug` would print the secret, and a
/// `Remote` ends up in a log line, a span field or an error's context sooner or
/// later.
impl fmt::Debug for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Remote")
            .field("name", &self.name)
            .field("url", &format_args!("{self}"))
            .field("authenticated", &self.credential.is_some())
            .finish()
    }
}

/// `scheme://user:secret@host/path` → (`scheme://host/path`, Some((user, secret))).
///
/// Only the authority's userinfo is considered: a `@` later in the path is part
/// of the path, and a `:` in the path is not a password separator.
fn split_userinfo(url: &str) -> (String, Option<(String, String)>) {
    let Some((scheme, rest)) = url.split_once("://") else {
        return (url.to_owned(), None);
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return (url.to_owned(), None);
    };
    let (user, secret) = match userinfo.split_once(':') {
        Some((u, s)) => (u.to_owned(), s.to_owned()),
        // `user@host` with no password: there is nothing secret to hold apart,
        // and pretending otherwise would hide a username from a log for no gain.
        None => return (url.to_owned(), None),
    };
    (format!("{scheme}://{host}{path}"), Some((user, secret)))
}

/// Put `user` back in front of the host, with the secret written as `***`.
fn with_userinfo(url: &str, user: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{user}:***@{rest}"),
        None => url.to_owned(),
    }
}
