//! The read side: RFC 7644 §3.4.2 `filter`, pagination with a **server cap**, and
//! the `ListResponse` envelope (ADR 0039).
//!
//! An identity provider reconciles by asking. Okta asks
//! `/Users?filter=userName eq "ana@acme.example"` before every create, to find
//! out whether it already exists; Entra ID pages the whole directory with
//! `startIndex` and `count`. Both of those are a read the caller controls, which
//! is why this module is mostly about saying no.
//!
//! # What it refuses to get wrong
//!
//! **There is no unbounded page.** `count` is clamped to
//! [`MAX_PAGE_SIZE`], and a request that names no `count` gets
//! [`DEFAULT_PAGE_SIZE`] rather than everything. Without the cap, one
//! `?count=1000000` is a directory dump and a memory spike, from a caller who is
//! authenticated and therefore not suspicious.
//!
//! **Only allowlisted attributes can be filtered.** A filter on an arbitrary
//! attribute is a free-form query against the directory: it turns a provisioning
//! endpoint into an oracle that answers "does a user with this email exist" for
//! any email, and against a SQL adapter it is an unindexed scan on request. The
//! allowlist is per resource type, and anything outside it is refused with
//! `invalidFilter` rather than ignored — a filter that is silently dropped
//! returns **everything**, which is the worst possible answer to a query the
//! caller meant to narrow.
//!
//! **The clamps follow the RFC rather than inventing refusals.** §3.4.2.4 says a
//! `startIndex` below 1 is read as 1 and a negative `count` as 0, so those are
//! clamped, not rejected: a provider that sends `startIndex=0` is not attacking
//! anything and must not get a `400`. A `count` the caller cannot have is clamped
//! too, and `itemsPerPage` in the answer tells it what it actually got.
//!
//! # What it does not do
//!
//! Only `eq`, and only on one attribute. `and`, `or`, `not`, `pr`, `co`, `sw`,
//! `ew` and the comparison operators are refused rather than half-implemented,
//! for the same reason the `PATCH` path parser refuses them: a filter matched
//! loosely returns the wrong people. In practice a provider's reconcile is
//! `userName eq` or `externalId eq`, and this answers both.
//!
//! There is no `/Bulk`, and no sorting: `sortBy` and `sortOrder` are not read.
//! The order is the directory's own, which for the in-memory sink behind the
//! `testing` feature is by derived id — stable, so paging through it does not
//! show the same person twice. (Named in prose rather than linked: the type is
//! behind a feature that is off in the default documentation build, and a link
//! to it would make `cargo doc` fail for everyone who does not enable it.)

use serde::{Deserialize, Serialize};

use crate::scim::{ScimGroup, ScimUser};

/// The SCIM schema URN of a list response.
pub const LIST_RESPONSE_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";

/// The most resources one page may carry, whatever the caller asks for.
///
/// The number is a judgement, not a standard: large enough that a provider pages
/// a directory of a hundred thousand in a few hundred requests, small enough that
/// one request cannot make the service materialise an arbitrary amount.
pub const MAX_PAGE_SIZE: usize = 200;

/// The page size a caller that names none gets.
pub const DEFAULT_PAGE_SIZE: usize = 50;

/// Which resource a query is against. The filter allowlist differs per kind.
///
/// `#[non_exhaustive]`: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResourceKind {
    /// `/Users`.
    User,
    /// `/Groups`.
    Group,
}

impl ResourceKind {
    /// The attributes a caller may filter on.
    ///
    /// Lowercased, because SCIM attribute names are case-insensitive. Every
    /// entry here is something a real provider filters by, and something a SQL
    /// adapter can serve from an index — those two are the same requirement
    /// stated twice.
    #[must_use]
    pub fn filterable(self) -> &'static [&'static str] {
        match self {
            // `userName` is Okta's reconcile; `externalId` is Entra's; `active`
            // is how either asks for the deactivated.
            ResourceKind::User => &["username", "externalid", "active"],
            ResourceKind::Group => &["displayname", "externalid"],
        }
    }

    /// `"User"` or `"Group"`, as `meta.resourceType` spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ResourceKind::User => "User",
            ResourceKind::Group => "Group",
        }
    }
}

/// Why a query was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum QueryError {
    /// The filter is outside the subset this implementation serves.
    InvalidFilter(String),
    /// The filter names an attribute that is not on the resource's allowlist.
    AttributeNotFilterable {
        /// The attribute the caller asked for.
        attribute: String,
        /// Which resource it asked against.
        kind: ResourceKind,
    },
    /// `startIndex` or `count` was not a number.
    NotANumber {
        /// Which parameter.
        parameter: &'static str,
        /// What the caller sent.
        value: String,
    },
}

impl QueryError {
    /// The SCIM `scimType` (RFC 7644 §3.12).
    #[must_use]
    pub fn scim_type(&self) -> &'static str {
        match self {
            QueryError::InvalidFilter(_) | QueryError::AttributeNotFilterable { .. } => {
                "invalidFilter"
            }
            QueryError::NotANumber { .. } => "invalidValue",
        }
    }

    /// The HTTP status the transport slice should answer with. Always `400`:
    /// each of these is the caller's to correct, and RFC 7644 §3.12 puts which
    /// mistake it was in `scimType`.
    #[must_use]
    pub fn status(&self) -> u16 {
        400
    }
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::InvalidFilter(filter) => {
                write!(f, "unsupported or malformed filter {filter:?}")
            }
            QueryError::AttributeNotFilterable { attribute, kind } => write!(
                f,
                "{} cannot be filtered on {}; allowed: {}",
                attribute,
                kind.as_str(),
                kind.filterable().join(", ")
            ),
            QueryError::NotANumber { parameter, value } => {
                write!(f, "{parameter} must be a number, not {value:?}")
            }
        }
    }
}

impl std::error::Error for QueryError {}

/// The result of parsing a query.
pub type QueryResult<T> = Result<T, QueryError>;

/// A parsed `filter`: one allowlisted attribute, `eq`, one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimFilter {
    attribute: String,
    value: String,
}

impl ScimFilter {
    /// The attribute, lowercased. Guaranteed to be on the resource's allowlist:
    /// an adapter translating this to SQL can match it against a fixed set of
    /// columns and needs no further validation.
    #[must_use]
    pub fn attribute(&self) -> &str {
        &self.attribute
    }

    /// The value, as the caller wrote it. **Not** case-folded: an `externalId` is
    /// the provider's own key and case matters in it.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Parses `attr eq "value"` for `kind`.
    ///
    /// # Errors
    ///
    /// [`QueryError::InvalidFilter`] for anything outside that one shape, and
    /// [`QueryError::AttributeNotFilterable`] for an attribute off the
    /// allowlist — the two are kept apart so a provider can tell "I asked
    /// something you do not understand" from "I asked about a column you will not
    /// search".
    pub fn parse(filter: &str, kind: ResourceKind) -> QueryResult<Self> {
        let raw = filter.trim();
        let invalid = || QueryError::InvalidFilter(filter.to_owned());

        let mut words = raw.splitn(3, ' ');
        let attribute = words.next().ok_or_else(invalid)?;
        let operator = words.next().ok_or_else(invalid)?;
        let value = words.next().ok_or_else(invalid)?;
        if !operator.eq_ignore_ascii_case("eq") {
            return Err(invalid());
        }

        // A quoted string, or the bare `true`/`false` a provider writes for
        // `active`. Anything else — a bare word, an unterminated quote, a second
        // clause after an `and` — is refused.
        let value = match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            Some(inner) if !inner.contains('"') => inner.to_owned(),
            Some(_) => return Err(invalid()),
            None if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false") => {
                value.to_ascii_lowercase()
            }
            None => return Err(invalid()),
        };

        let attribute = attribute.to_ascii_lowercase();
        if attribute.is_empty() {
            return Err(invalid());
        }
        if !kind.filterable().contains(&attribute.as_str()) {
            return Err(QueryError::AttributeNotFilterable { attribute, kind });
        }
        Ok(Self { attribute, value })
    }

    /// Whether `user` satisfies the filter.
    ///
    /// The same answer a SQL adapter must give for the same filter; a test over
    /// this and a live test over the adapter are testing one contract.
    #[must_use]
    pub fn matches_user(&self, user: &ScimUser) -> bool {
        match self.attribute.as_str() {
            // `userName` is a login. SCIM makes it case-insensitive for
            // uniqueness, and a provider that stored `Ana@` and asks for `ana@`
            // must find its own user, or it creates a duplicate.
            "username" => user.user_name.eq_ignore_ascii_case(&self.value),
            "externalid" => user.external_id == self.value,
            "active" => user.active == (self.value == "true"),
            _ => false,
        }
    }

    /// Whether `group` satisfies the filter.
    #[must_use]
    pub fn matches_group(&self, group: &ScimGroup) -> bool {
        match self.attribute.as_str() {
            "displayname" => group.display_name.eq_ignore_ascii_case(&self.value),
            "externalid" => group.external_id == self.value,
            _ => false,
        }
    }
}

/// A parsed, clamped `/Users` or `/Groups` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery {
    kind: ResourceKind,
    filter: Option<ScimFilter>,
    start_index: usize,
    count: usize,
}

impl ListQuery {
    /// Everything of `kind`, first page, default size.
    #[must_use]
    pub fn all(kind: ResourceKind) -> Self {
        Self {
            kind,
            filter: None,
            start_index: 1,
            count: DEFAULT_PAGE_SIZE,
        }
    }

    /// Builds a query from the **already URL-decoded** query-string values an
    /// HTTP extractor hands over.
    ///
    /// `start_index` and `count` are clamped as RFC 7644 §3.4.2.4 prescribes: a
    /// `startIndex` below 1 reads as 1, a `count` below 0 as 0. A `count` above
    /// [`MAX_PAGE_SIZE`] is clamped to it rather than refused — the RFC lets a
    /// server return fewer than asked, and `itemsPerPage` says what it returned.
    ///
    /// # Errors
    ///
    /// [`QueryError::NotANumber`] for an unparsable `startIndex` or `count`, or
    /// anything [`ScimFilter::parse`] reports.
    pub fn parse(
        kind: ResourceKind,
        filter: Option<&str>,
        start_index: Option<&str>,
        count: Option<&str>,
    ) -> QueryResult<Self> {
        let filter = match filter.map(str::trim).filter(|f| !f.is_empty()) {
            Some(raw) => Some(ScimFilter::parse(raw, kind)?),
            None => None,
        };

        let start_index = match start_index.map(str::trim).filter(|v| !v.is_empty()) {
            None => 1,
            Some(raw) => {
                let parsed: i64 = raw.parse().map_err(|_| QueryError::NotANumber {
                    parameter: "startIndex",
                    value: raw.to_owned(),
                })?;
                usize::try_from(parsed.max(1)).unwrap_or(1)
            }
        };

        let count = match count.map(str::trim).filter(|v| !v.is_empty()) {
            None => DEFAULT_PAGE_SIZE,
            Some(raw) => {
                let parsed: i64 = raw.parse().map_err(|_| QueryError::NotANumber {
                    parameter: "count",
                    value: raw.to_owned(),
                })?;
                usize::try_from(parsed.max(0))
                    .unwrap_or(0)
                    .min(MAX_PAGE_SIZE)
            }
        };

        Ok(Self {
            kind,
            filter,
            start_index,
            count,
        })
    }

    /// Which resource this asks about.
    #[must_use]
    pub fn kind(&self) -> ResourceKind {
        self.kind
    }

    /// The filter, if the caller sent one.
    #[must_use]
    pub fn filter(&self) -> Option<&ScimFilter> {
        self.filter.as_ref()
    }

    /// The 1-based index of the first resource wanted.
    #[must_use]
    pub fn start_index(&self) -> usize {
        self.start_index
    }

    /// How many resources this page may carry — already clamped to
    /// [`MAX_PAGE_SIZE`].
    #[must_use]
    pub fn count(&self) -> usize {
        self.count
    }

    /// The 0-based offset, for an adapter writing `OFFSET`.
    #[must_use]
    pub fn offset(&self) -> usize {
        self.start_index - 1
    }
}

/// An RFC 7644 §3.4.2 list response.
///
/// `total_results` is the size of the **whole** filtered set, not of this page:
/// that is how a provider knows to ask for the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListResponse<T> {
    /// Carries [`LIST_RESPONSE_SCHEMA`].
    pub schemas: Vec<String>,
    /// How many resources match, across every page.
    #[serde(rename = "totalResults")]
    pub total_results: usize,
    /// The 1-based index of the first resource in `resources`.
    #[serde(rename = "startIndex")]
    pub start_index: usize,
    /// How many this page actually carries — which is what the caller got, not
    /// what it asked for.
    #[serde(rename = "itemsPerPage")]
    pub items_per_page: usize,
    /// The page itself. Capitalised on the wire, as the RFC spells it.
    #[serde(rename = "Resources")]
    pub resources: Vec<T>,
}

impl<T> ListResponse<T> {
    /// Builds the envelope around `resources`, which is already the page.
    #[must_use]
    pub fn new(total_results: usize, start_index: usize, resources: Vec<T>) -> Self {
        Self {
            schemas: vec![LIST_RESPONSE_SCHEMA.to_owned()],
            total_results,
            start_index,
            items_per_page: resources.len(),
            resources,
        }
    }
}

/// Applies a query's window to an already-filtered, already-ordered set.
///
/// `matching` is the whole filtered set; this takes the slice the query asks for
/// and reports the full size alongside it. A `count` of zero returns an empty
/// page with the true `totalResults`, which is how a provider asks "how many are
/// there?" without fetching them — and `start_index` past the end returns an
/// empty page rather than an error, because a provider paging a directory that
/// shrank underneath it has done nothing wrong.
#[must_use]
pub fn paginate<T: Clone>(matching: &[T], query: &ListQuery) -> ListResponse<T> {
    let total = matching.len();
    let page = matching
        .iter()
        .skip(query.offset())
        .take(query.count())
        .cloned()
        .collect();
    ListResponse::new(total, query.start_index(), page)
}
