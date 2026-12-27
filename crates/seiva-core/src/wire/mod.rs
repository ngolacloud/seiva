//! Transport-neutral wire-contract types for the Delonix Seiva framework.
//!
//! A module's `facade` is its versioned public contract. The write DTOs it
//! publishes carry a [`Validate`] check — a structural, synchronous validation
//! that is a *contract* concern, not a *transport* one. These types live here,
//! with **no axum, no http, no framework**, so the `facade` layer can validate
//! without depending on a transport crate (ADR 0003). `seiva::http` re-exports
//! them (`seiva::http::{Validate, ValidationError}`), so existing code keeps
//! compiling and the HTTP `Valid<T>` extractor runs the same check.
//!
//! ```
//! use seiva_core::wire::{Validate, ValidationError};
//!
//! struct CreateRecord { title: String }
//! impl Validate for CreateRecord {
//!     fn validate(&self) -> Result<(), ValidationError> {
//!         if self.title.trim().is_empty() {
//!             return Err(ValidationError::new("title must not be empty"));
//!         }
//!         Ok(())
//!     }
//! }
//! assert!(CreateRecord { title: "  ".into() }.validate().is_err());
//! ```

// `change` is the field of an update that may be cleared (ADR 0065).
//
// The request context a facade method may take as `&Ctx`, and the two pieces of
// data it carries: the authenticated caller and the validated idempotency key.
// Plain data, so they live in this core crate and a facade naming them depends
// on no transport (ADR 0003, amended 2026-12-22).
mod change;
mod ctx;
mod idempotency;
mod principal;

pub use change::Change;
pub use ctx::Ctx;
pub use idempotency::{IdempotencyKey, IDEMPOTENCY_HEADER, MAX_KEY_LEN};
pub use principal::Principal;

/// A domain-shaped validation check on a deserialized body. Keep it cheap and
/// synchronous: structural and range checks, not I/O. Business rules that need
/// ports belong in the application layer, not here.
pub trait Validate {
    /// Returns `Ok(())` when the value is acceptable, or a human-readable reason
    /// why it is not.
    fn validate(&self) -> Result<(), ValidationError>;
}

/// Why a body was rejected as invalid. A single message in this first cut; a
/// later phase can carry a per-field map.
///
/// `#[non_exhaustive]`: construct it through [`ValidationError::new`], never by
/// field literal, so a later per-field map is a non-breaking addition.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ValidationError {
    /// A human-readable reason, surfaced as the problem's `detail`.
    pub message: String,
}

impl ValidationError {
    /// A validation error with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValidationError {}

// --- RFC 9457 Problem -------------------------------------------------------
//
// `Problem` is the error a use case maps to at the module boundary. It is pure
// DATA (an `http::StatusCode` + the RFC 9457 members) with NO axum / response
// impl, so the `facade` layer declares its error without naming a transport
// crate. The HTTP transport (`seiva::http`) wraps it in a `ProblemResponse` that
// implements `axum::IntoResponse`; another transport maps it its own way.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::ports::BoxError;
use http::StatusCode;

/// Whether a `500` may carry the internal error's text to the client. **Off by
/// default (fail-closed):** an internal error that reaches [`From<BoxError>`] is
/// logged server-side and the client sees only a generic detail, so a database or
/// adapter message (SQL, column names, paths) never leaks (OWASP API8/API5). The
/// runtime flips this from `SEIVA_EXPOSE_ERROR_DETAILS` at boot
/// ([`set_expose_error_details`]); the production config guard rejects enabling it
/// outside development.
static EXPOSE_ERROR_DETAILS: AtomicBool = AtomicBool::new(false);

/// Sets whether internal error detail is exposed to clients. Called once by the
/// runtime at boot from the validated `SEIVA_EXPOSE_ERROR_DETAILS` config value. A
/// development convenience; production must leave it off (fail-closed default).
pub fn set_expose_error_details(expose: bool) {
    EXPOSE_ERROR_DETAILS.store(expose, Ordering::Relaxed);
}

/// Whether internal error detail is currently exposed to clients.
#[must_use]
pub fn expose_error_details() -> bool {
    EXPOSE_ERROR_DETAILS.load(Ordering::Relaxed)
}

/// An RFC 9457 problem detail: a machine-readable description of an error.
///
/// Construct one with a status helper ([`Problem::forbidden`],
/// [`Problem::unprocessable_entity`], [`Problem::internal`], …) and refine it with
/// the builder methods. The transport renders it (`seiva::http` as
/// `application/problem+json`); here it is transport-neutral data.
///
/// The string members are stored as `Box<str>` rather than `String`: a problem is
/// built once and never mutated after construction, so the extra `String` capacity
/// word buys nothing, and the smaller footprint keeps the whole value comfortably
/// under clippy's `result_large_err` threshold. That is why no crate returning
/// `Result<_, Problem>` needs to silence that lint.
///
/// `#[non_exhaustive]`: build one through the status helpers ([`Problem::forbidden`],
/// …) and the builder methods, never by field literal, so new RFC 9457 members are
/// a non-breaking addition.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Problem {
    /// A URI reference identifying the problem type. Defaults to `about:blank`,
    /// which RFC 9457 treats as "no extra semantics beyond the status code".
    pub type_uri: Box<str>,
    /// A short, human-readable summary of the problem type.
    pub title: Box<str>,
    /// The HTTP status code.
    pub status: StatusCode,
    /// A human-readable explanation specific to this occurrence.
    pub detail: Option<Box<str>>,
    /// A URI reference identifying this specific occurrence (e.g. the path).
    pub instance: Option<Box<str>>,
    /// The id of the request that produced the problem, for correlation.
    pub request_id: Option<Box<str>>,
    /// RFC 9457 extension members (section 3.2): problem-type-specific data a
    /// client acts on, such as which limit was reached. Boxed and absent by
    /// default, so a problem without any stays as small as before. Set through
    /// [`Problem::with_extension`], which never lets one shadow a standard
    /// member.
    pub extensions: Option<Box<serde_json::Map<String, serde_json::Value>>>,
}

/// The members a [`Problem`] renders itself; an extension never takes one of
/// these names (RFC 9457 section 3.2: extensions add, they do not redefine).
pub const PROBLEM_MEMBERS: [&str; 6] = [
    "type",
    "title",
    "status",
    "detail",
    "instance",
    "request_id",
];

/// The problem types this framework publishes.
///
/// **These names are contract.** A client that speaks more than one language
/// translates the `type`, never the `title`: RFC 9457 says the title is a
/// human-readable summary for somebody who does not recognise the type, and a
/// translation keyed on English prose breaks the moment the prose is reworded.
/// So a name here is as public as a route, and renaming one breaks every client
/// that learned it.
///
/// Two rules keep the list honest, and both are gated by tests below:
///
/// - **The name is the type, not the place.** Two call sites that refuse for the
///   same reason carry the same type — `require_owns` and `Scoped::owned_by` both
///   answer [`RESOURCE_NOT_OWNED`](problem_type::RESOURCE_NOT_OWNED), because a
///   client has no use for knowing which
///   function in this crate said no.
/// - **`urn:` and not `https://`.** A dereferenceable URI promises a page
///   somebody has to serve and keep serving; an identifier does not need to be a
///   page to be stable.
///
/// A [`Problem::new`] with a bare status still defaults to `about:blank`, which
/// RFC 9457 defines as "no semantics beyond the status code". That is the honest
/// answer when a caller has not said what went wrong — and it is why `new` is
/// the one constructor that does not set a type.
pub mod problem_type {
    /// `401` — the credential presented did not authenticate.
    pub const UNAUTHORIZED: &str = "urn:seiva:unauthorized";
    /// `403` — the permission guard denied the caller.
    pub const FORBIDDEN: &str = "urn:seiva:forbidden";
    /// `404` — no such resource.
    pub const NOT_FOUND: &str = "urn:seiva:not-found";
    /// `409` — the request clashes with the resource's current state.
    pub const CONFLICT: &str = "urn:seiva:conflict";
    /// `422` — the body parsed but did not validate.
    pub const UNPROCESSABLE_ENTITY: &str = "urn:seiva:unprocessable-entity";
    /// `429` — a rate limit was exceeded.
    pub const TOO_MANY_REQUESTS: &str = "urn:seiva:too-many-requests";
    /// `500` — the server failed, and the cause is not the caller's to know.
    pub const INTERNAL: &str = "urn:seiva:internal";

    /// `403` — the caller is authenticated but the resource belongs to another
    /// tenant. Distinct from [`PERMISSION_REQUIRED`]: no permission grants it.
    pub const RESOURCE_NOT_OWNED: &str = "urn:seiva:resource-not-owned";
    /// `403` — a named permission is required and the caller does not hold it.
    pub const PERMISSION_REQUIRED: &str = "urn:seiva:permission-required";
    /// `401` — the operation is guarded and no credential was presented.
    pub const AUTHENTICATION_REQUIRED: &str = "urn:seiva:authentication-required";
    /// `401` — authentication ran and rejected the credential.
    pub const CREDENTIAL_REJECTED: &str = "urn:seiva:credential-rejected";
    /// `500` — authentication could not run at all, so nothing was decided
    /// about the credential. Not the same answer as [`CREDENTIAL_REJECTED`].
    pub const AUTHENTICATION_UNAVAILABLE: &str = "urn:seiva:authentication-unavailable";

    /// `400`/`413` — the request body could not be read, or was too large. The
    /// status varies; the reason does not.
    pub const REQUEST_BODY_REJECTED: &str = "urn:seiva:request-body-rejected";
    /// `415` — the request does not declare its body as JSON.
    pub const UNSUPPORTED_MEDIA_TYPE: &str = "urn:seiva:unsupported-media-type";
    /// `422` — the body is not well-formed JSON.
    pub const MALFORMED_JSON: &str = "urn:seiva:malformed-json";
    /// `422` — the body carries a field the schema does not accept.
    pub const UNKNOWN_FIELD: &str = "urn:seiva:unknown-field";
    /// `422` — the body is well-formed and a validation rule refused it.
    pub const VALIDATION_FAILED: &str = "urn:seiva:validation-failed";

    /// `429` — this caller's own rate limit was exceeded.
    pub const RATE_LIMIT_EXCEEDED: &str = "urn:seiva:rate-limit-exceeded";
    /// `503` — the shared rate-limit store is unavailable and the policy fails
    /// closed. Nothing is known about this caller's budget.
    pub const RATE_LIMITER_UNAVAILABLE: &str = "urn:seiva:rate-limiter-unavailable";
    /// `503` — the service shed this request to stay up.
    pub const SERVICE_OVERLOADED: &str = "urn:seiva:service-overloaded";
    /// `504` — the route exceeded its own deadline.
    pub const ROUTE_TIMED_OUT: &str = "urn:seiva:route-timed-out";

    /// `400` — the `Idempotency-Key` header is missing or malformed.
    pub const IDEMPOTENCY_KEY_INVALID: &str = "urn:seiva:idempotency-key-invalid";
    /// `409` — the key was used before with a different request.
    pub const IDEMPOTENCY_KEY_REUSED: &str = "urn:seiva:idempotency-key-reused";
    /// `409` — the first request with this key is still running.
    pub const IDEMPOTENT_REQUEST_IN_PROGRESS: &str = "urn:seiva:idempotent-request-in-progress";

    /// Every published type, for a client that wants the whole list and for the
    /// tests that keep it well-formed.
    pub const ALL: [&str; 24] = [
        UNAUTHORIZED,
        FORBIDDEN,
        NOT_FOUND,
        CONFLICT,
        UNPROCESSABLE_ENTITY,
        TOO_MANY_REQUESTS,
        INTERNAL,
        RESOURCE_NOT_OWNED,
        PERMISSION_REQUIRED,
        AUTHENTICATION_REQUIRED,
        CREDENTIAL_REJECTED,
        AUTHENTICATION_UNAVAILABLE,
        REQUEST_BODY_REJECTED,
        UNSUPPORTED_MEDIA_TYPE,
        MALFORMED_JSON,
        UNKNOWN_FIELD,
        VALIDATION_FAILED,
        RATE_LIMIT_EXCEEDED,
        RATE_LIMITER_UNAVAILABLE,
        SERVICE_OVERLOADED,
        ROUTE_TIMED_OUT,
        IDEMPOTENCY_KEY_INVALID,
        IDEMPOTENCY_KEY_REUSED,
        IDEMPOTENT_REQUEST_IN_PROGRESS,
    ];
}

impl Problem {
    /// A problem with the given status and title, `type` defaulting to
    /// `about:blank` and no detail/instance/request id yet.
    pub fn new(status: StatusCode, title: impl Into<String>) -> Self {
        Self {
            type_uri: "about:blank".into(),
            title: title.into().into_boxed_str(),
            status,
            detail: None,
            instance: None,
            request_id: None,
            extensions: None,
        }
    }

    /// A `401 Unauthorized` problem (the caller presented a bearer credential that
    /// did not authenticate). The caller adds the `WWW-Authenticate` header.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Unauthorized")
            .with_detail(detail)
            .with_type(problem_type::UNAUTHORIZED)
    }

    /// A `403 Forbidden` problem (the permission guard denied the caller).
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden")
            .with_detail(detail)
            .with_type(problem_type::FORBIDDEN)
    }

    /// A `404 Not Found` problem.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found")
            .with_detail(detail)
            .with_type(problem_type::NOT_FOUND)
    }

    /// A `409 Conflict` problem (the request clashes with the current state of the
    /// resource, e.g. a unique name that is already taken).
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict")
            .with_detail(detail)
            .with_type(problem_type::CONFLICT)
    }

    /// A `422 Unprocessable Entity` problem (the body failed to parse or validate).
    pub fn unprocessable_entity(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "Unprocessable Entity")
            .with_detail(detail)
            .with_type(problem_type::UNPROCESSABLE_ENTITY)
    }

    /// A `429 Too Many Requests` problem (the caller exceeded a rate limit). The
    /// caller adds a `Retry-After` header separately.
    pub fn too_many_requests(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "Too Many Requests")
            .with_detail(detail)
            .with_type(problem_type::TOO_MANY_REQUESTS)
    }

    /// A `500 Internal Server Error` problem.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
            .with_detail(detail)
            .with_type(problem_type::INTERNAL)
    }

    /// Sets the `type` URI.
    #[must_use]
    pub fn with_type(mut self, type_uri: impl Into<String>) -> Self {
        self.type_uri = type_uri.into().into_boxed_str();
        self
    }

    /// Sets the human-readable `detail`.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into().into_boxed_str());
        self
    }

    /// Sets the `instance` URI reference.
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into().into_boxed_str());
        self
    }

    /// Sets the correlation `request_id`.
    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into().into_boxed_str());
        self
    }

    /// Sets the `request_id` when one is present, leaving it unset otherwise.
    #[must_use]
    pub fn with_request_id_opt(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id.map(String::into_boxed_str);
        self
    }

    /// Adds the extension member `name` (RFC 9457 section 3.2), replacing an
    /// earlier one of the same name. A name of a standard member
    /// ([`PROBLEM_MEMBERS`]) is ignored, so an extension can never change what
    /// `type`, `status` or the rest say; a debug build panics on it, to catch
    /// the mistake where it is made.
    #[must_use]
    pub fn with_extension(
        mut self,
        name: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        let name = name.into();
        if PROBLEM_MEMBERS.contains(&name.as_str()) {
            debug_assert!(
                false,
                "{name:?} is a standard problem member, not an extension"
            );
            return self;
        }
        self.extensions
            .get_or_insert_with(Default::default)
            .insert(name, value.into());
        self
    }

    /// The extension member `name`, if the problem carries one.
    #[must_use]
    pub fn extension(&self, name: &str) -> Option<&serde_json::Value> {
        self.extensions.as_ref().and_then(|e| e.get(name))
    }

    /// The problem document as a JSON value, omitting absent optional members. The
    /// transport serialises this (e.g. as `application/problem+json`). Extension
    /// members follow the standard ones, at the top level, as RFC 9457 places
    /// them.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("type".to_owned(), self.type_uri.as_ref().into());
        map.insert("title".to_owned(), self.title.as_ref().into());
        map.insert("status".to_owned(), self.status.as_u16().into());
        if let Some(detail) = &self.detail {
            map.insert("detail".to_owned(), detail.as_ref().into());
        }
        if let Some(instance) = &self.instance {
            map.insert("instance".to_owned(), instance.as_ref().into());
        }
        if let Some(request_id) = &self.request_id {
            map.insert("request_id".to_owned(), request_id.as_ref().into());
        }
        for (name, value) in self.extensions.iter().flat_map(|e| e.iter()) {
            // `with_extension` already refuses these; a field set by hand does
            // not get to shadow a standard member either.
            if !PROBLEM_MEMBERS.contains(&name.as_str()) {
                map.insert(name.clone(), value.clone());
            }
        }
        serde_json::Value::Object(map)
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.title)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Problem {}

/// Maps the framework's opaque port error into a problem.
///
/// A port error that is **already a client-facing [`Problem`]** is recovered
/// verbatim, status and all: a pipeline behavior or handler that returned a
/// [`Problem`] boxed as the port's `BoxError` (a `403` from an authorize behavior,
/// a `409` from an idempotency behavior) keeps its status instead of being
/// flattened to `500`. Only an explicitly-constructed [`Problem`] matches this
/// path — an opaque adapter/database error does not downcast and maps to `500`.
///
/// For every other error the internal `Display` is **not** sent to the client by
/// default: it is logged server-side (correlate via the response's `request_id`)
/// and the client receives a generic detail, so an adapter/database message never
/// leaks (OWASP API8). Setting `SEIVA_EXPOSE_ERROR_DETAILS` (development only)
/// flips [`set_expose_error_details`] and the real text is surfaced.
impl From<BoxError> for Problem {
    fn from(error: BoxError) -> Self {
        match error.downcast::<Problem>() {
            Ok(problem) => *problem,
            Err(error) => {
                if expose_error_details() {
                    Problem::internal(error.to_string())
                } else {
                    tracing::error!(error = %error, "internal error mapped to 500");
                    Problem::internal("an internal error occurred")
                }
            }
        }
    }
}

// Regression guard for the `result_large_err` win: should a future field push
// `Problem` back over clippy's 128-byte threshold, the blanket allows return and
// the `check` CI job fails on the integration test again. Fail the build here
// instead, at the type, with a message pointing at the cause.
const _: () = assert!(
    std::mem::size_of::<Problem>() <= 112,
    "Problem must stay small enough that Result<_, Problem> does not trip \
     clippy::result_large_err; box or restructure a field before growing it",
);

#[cfg(test)]
mod tests {

    #[test]
    fn every_published_type_is_a_well_formed_stable_name() {
        for t in problem_type::ALL {
            let name = t
                .strip_prefix("urn:seiva:")
                .unwrap_or_else(|| panic!("`{t}` is not under `urn:seiva:`"));
            assert!(!name.is_empty(), "`{t}` has no name");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "`{t}` is not lower-case kebab: a type is an identifier, not prose"
            );
            assert!(
                !name.starts_with('-') && !name.ends_with('-') && !name.contains("--"),
                "`{t}` has a stray hyphen"
            );
        }
    }

    #[test]
    fn no_two_problems_share_a_type() {
        let mut seen: Vec<&str> = problem_type::ALL.to_vec();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(
            seen.len(),
            before,
            "two entries of ALL are the same name; a duplicate makes the key useless to a client"
        );
    }

    #[test]
    fn every_constant_in_the_module_is_listed_in_all() {
        // The one thing the compiler cannot check: a constant added above and
        // forgotten below is a published type no client can discover. Counted
        // from the source, because there is no reflection to count it with.
        let source = include_str!("mod.rs");
        let start = source
            .find("pub mod problem_type {")
            .expect("the module is there");
        let body = &source[start..];
        let end = body.find("\n}\n").expect("the module closes");
        let declared = body[..end]
            .lines()
            .filter(|l| l.trim_start().starts_with("pub const ") && !l.contains("ALL:"))
            .count();
        assert_eq!(
            declared,
            problem_type::ALL.len(),
            "{declared} constants are declared but ALL lists {}; add it to ALL",
            problem_type::ALL.len()
        );
    }

    #[test]
    fn each_named_constructor_stamps_its_own_type() {
        // The point of the whole change: a client translating the type never
        // meets `about:blank` on a problem this framework built for it.
        let cases: [(Problem, &str); 7] = [
            (Problem::unauthorized("d"), problem_type::UNAUTHORIZED),
            (Problem::forbidden("d"), problem_type::FORBIDDEN),
            (Problem::not_found("d"), problem_type::NOT_FOUND),
            (Problem::conflict("d"), problem_type::CONFLICT),
            (
                Problem::unprocessable_entity("d"),
                problem_type::UNPROCESSABLE_ENTITY,
            ),
            (
                Problem::too_many_requests("d"),
                problem_type::TOO_MANY_REQUESTS,
            ),
            (Problem::internal("d"), problem_type::INTERNAL),
        ];
        for (problem, expected) in cases {
            assert_eq!(&*problem.type_uri, expected);
            assert_ne!(&*problem.type_uri, "about:blank");
        }
    }

    #[test]
    fn a_bare_new_still_says_about_blank_and_that_is_the_honest_answer() {
        // RFC 9457: `about:blank` means "no semantics beyond the status code".
        // A caller who has not said what went wrong should not be given a name
        // that claims they did.
        let p = Problem::new(StatusCode::IM_A_TEAPOT, "Teapot");
        assert_eq!(&*p.type_uri, "about:blank");
        assert_eq!(
            &*p.with_type(problem_type::CONFLICT).type_uri,
            problem_type::CONFLICT,
            "and with_type is how a caller says it"
        );
    }
    use super::*;

    struct Name(String);

    impl Validate for Name {
        fn validate(&self) -> Result<(), ValidationError> {
            if self.0.trim().is_empty() {
                return Err(ValidationError::new("name must not be empty"));
            }
            Ok(())
        }
    }

    #[test]
    fn validate_rejects_and_accepts() {
        assert!(Name("   ".into()).validate().is_err());
        assert!(Name("ada".into()).validate().is_ok());
    }

    #[test]
    fn extensions_render_beside_the_standard_members_and_never_over_them() {
        let p = Problem::conflict("an organisation has at most 3 domains")
            .with_type("urn:example:limit-exceeded")
            .with_extension("code", "LIMIT_EXCEEDED")
            .with_extension("effective_value", 3)
            .with_extension("effective_value", 4);
        let json = p.to_json();
        assert_eq!(json["status"], 409);
        assert_eq!(json["type"], "urn:example:limit-exceeded");
        assert_eq!(json["code"], "LIMIT_EXCEEDED");
        assert_eq!(json["effective_value"], 4, "the last one set wins");
        assert_eq!(
            p.extension("code"),
            Some(&serde_json::json!("LIMIT_EXCEEDED"))
        );
        assert_eq!(p.extension("absent"), None);

        // Set by hand, a standard name is still not rendered over the member.
        let mut forged = Problem::conflict("x");
        let mut map = serde_json::Map::new();
        map.insert("status".into(), 200.into());
        forged.extensions = Some(Box::new(map));
        assert_eq!(forged.to_json()["status"], 409);
    }

    #[test]
    fn a_problem_without_extensions_renders_as_before() {
        let json = Problem::forbidden("no").to_json();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert!(Problem::forbidden("no").extensions.is_none());
    }

    #[test]
    #[cfg(not(debug_assertions))]
    fn a_standard_name_is_not_an_extension() {
        let p = Problem::conflict("x").with_extension("status", 200);
        assert_eq!(p.to_json()["status"], 409);
        assert!(p.extensions.is_none());
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "standard problem member")]
    fn a_standard_name_as_an_extension_is_caught_in_debug() {
        let _ = Problem::conflict("x").with_extension("status", 200);
    }

    #[test]
    fn validation_error_carries_the_message_as_display() {
        let error = ValidationError::new("bad");
        assert_eq!(error.message, "bad");
        assert_eq!(error.to_string(), "bad");
    }
}
