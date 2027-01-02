//! A typed, validated JSON body extractor.
//!
//! [`Valid<T>`] is the `Valid<Json<T>>`-style extractor: it reads the request
//! body as JSON into `T`, then runs `T`'s [`Validate`] check. A body not declared
//! as JSON is a `415` [`Problem`], and a parse failure or a validation failure is
//! a `422`; otherwise the handler receives a value already known to be
//! well-formed and valid.

use std::fmt::Display;

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use serde::de::{DeserializeOwned, Deserializer};

use crate::http::problem::{problem_type, Problem, ProblemResponse};
use crate::http::request_id::RequestIdExt;
use seiva_core::contract::UnknownFields;

// `Validate`/`ValidationError` are transport-neutral contract types: they moved to
// `seiva-core` so a module's `facade` validates without depending on this HTTP
// crate (ADR 0003). Re-exported here, so `seiva::http::{Validate, ValidationError}`
// and the `Valid<T>` extractor below are unchanged for every existing caller.
pub use seiva_core::wire::{Validate, ValidationError};

/// Whether the request declares its body as JSON: `application/json` or
/// `application/<name>+json`, with any parameters.
fn declares_json(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let media_type = value.split(';').next().unwrap_or_default().trim();
    let Some((kind, subtype)) = media_type.split_once('/') else {
        return false;
    };
    let subtype = subtype.to_ascii_lowercase();
    kind.eq_ignore_ascii_case("application")
        && (subtype == "json"
            || subtype
                .strip_suffix("+json")
                .is_some_and(|name| !name.is_empty()))
}

/// A request body that deserialized into `T` and passed `T`'s [`Validate`]
/// check. Destructure it as `Valid(value)` in a handler.
#[derive(Debug, Clone, Copy)]
pub struct Valid<T>(pub T);

impl<T, S> FromRequest<S> for Valid<T>
where
    T: DeserializeOwned + Validate,
    S: Send + Sync,
{
    // The HTTP edge wrapper: a `Problem` built below is rendered through it. The
    // `?` operator converts `Problem` into it via `From<Problem>`.
    type Rejection = ProblemResponse;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Self::read(request, state, UnknownFields::Refuse).await
    }
}

impl<T: DeserializeOwned + Validate> Valid<T> {
    /// The extractor, with the facade's rule for the fields `T` does not declare.
    pub(crate) async fn read<S: Send + Sync>(
        request: Request,
        state: &S,
        unknown_fields: UnknownFields,
    ) -> Result<Self, ProblemResponse> {
        let request_id = request.extensions().request_id();
        let instance = request.uri().path().to_owned();
        // A browser sends a cross-origin `text/plain` or form body, or one with no
        // type, without a CORS preflight. Reading those as JSON would let another
        // site write on behalf of a user whose credential the browser attaches by
        // itself, such as a cookie (CSRF). Checked before the body is read.
        if !declares_json(request.headers()) {
            return Err(
                Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported Media Type")
                    .with_type(problem_type::UNSUPPORTED_MEDIA_TYPE)
                    .with_detail(
                        "the request body must be sent with `Content-Type: application/json`",
                    )
                    .with_instance(instance)
                    .with_request_id_opt(request_id)
                    .into(),
            );
        }

        // Use axum's `Bytes` extractor rather than `into_body()` + `to_bytes(_,
        // usize::MAX)`: `Bytes` honours the router's `DefaultBodyLimit`, so an
        // oversized body is rejected before it is buffered into memory (OWASP
        // API4 — resource exhaustion). Reading with `usize::MAX` silently
        // bypassed that limit for every generated write route.
        let bytes = Bytes::from_request(request, state).await.map_err(|error| {
            // Keep the rejection's own status (a limit breach is `413 Payload Too
            // Large`, a read failure `400`); the body text is axum's fixed,
            // non-sensitive message. The title tracks the status.
            let status = error.status();
            Problem::new(status, status.canonical_reason().unwrap_or("Bad Request"))
                .with_type(problem_type::REQUEST_BODY_REJECTED)
                .with_detail(error.body_text())
                .with_instance(instance.clone())
                .with_request_id_opt(request_id.clone())
        })?;

        read_body(
            &mut serde_json::Deserializer::from_slice(&bytes),
            unknown_fields,
        )
        .map(Valid)
        .map_err(|problem| {
            problem
                .with_instance(instance)
                .with_request_id_opt(request_id)
                .into()
        })
    }
}

/// Reads a body DTO: it must fit `T`, carry no field `T` does not declare, and pass
/// [`Validate`]. HTTP and the agent tools both read a body here, so what one refuses the
/// other refuses too. The exception is a facade with `unknown_fields = "ignore"`, which is
/// for clients in the field: only HTTP ignores them (ADR 0068).
///
/// An unknown field is refused and not dropped (OWASP API6, mass assignment), so a client
/// cannot smuggle a server-controlled one (`role`, `tenant`, `is_admin`) past a DTO that
/// omits `#[serde(deny_unknown_fields)]`.
pub(crate) fn read_body<'de, T, D>(
    deserializer: D,
    unknown_fields: UnknownFields,
) -> Result<T, Problem>
where
    T: DeserializeOwned + Validate,
    D: Deserializer<'de>,
    D::Error: Display,
{
    let mut unknown_field: Option<String> = None;
    // Its own name, for the log: the path may have a key of a map, and that is data.
    let mut own_name = String::new();
    let value: T = serde_ignored::deserialize(deserializer, |path| {
        if unknown_field.is_none() {
            if let serde_ignored::Path::Map { key, .. } = &path {
                own_name.clone_from(key);
            }
            // The path has a `?` for each `Option` or newtype it goes through, which
            // is not in the JSON the client sent.
            let path = path.to_string();
            let named: Vec<&str> = path.split('.').filter(|part| *part != "?").collect();
            unknown_field = Some(named.join("."));
        }
    })
    .map_err(|error| {
        Problem::unprocessable_entity(format!("invalid JSON body: {error}"))
            .with_type(problem_type::MALFORMED_JSON)
    })?;

    if let Some(field) = unknown_field {
        if unknown_fields == UnknownFields::Ignore {
            // The client wrote the name: it is cut and escaped.
            let field: String = own_name.chars().take(64).collect();
            let dto = std::any::type_name::<T>();
            tracing::info!(dto, ?field, "a field of a request body was ignored");
        } else {
            return Err(Problem::unprocessable_entity(format!(
                "unknown field `{field}` is not accepted"
            ))
            .with_type(problem_type::UNKNOWN_FIELD));
        }
    }

    value.validate().map_err(|error| {
        Problem::unprocessable_entity(error.to_string()).with_type(problem_type::VALIDATION_FAILED)
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[derive(Debug, serde::Deserialize)]
    struct Dto {
        name: String,
    }

    impl Validate for Dto {
        fn validate(&self) -> Result<(), ValidationError> {
            if self.name.is_empty() {
                return Err(ValidationError::new("name must not be empty"));
            }
            Ok(())
        }
    }

    async fn extract(json: &str) -> Result<Valid<Dto>, ProblemResponse> {
        extract_as(Some("application/json"), json).await
    }

    async fn extract_as(
        content_type: Option<&str>,
        json: &str,
    ) -> Result<Valid<Dto>, ProblemResponse> {
        let mut request = Request::builder().uri("/v1/things");
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        let request = request.body(Body::from(json.to_owned())).unwrap();
        Valid::<Dto>::from_request(request, &()).await
    }

    #[tokio::test]
    async fn accepts_every_spelling_of_a_json_content_type() {
        for content_type in [
            "application/json",
            "application/json; charset=utf-8",
            "Application/JSON ;charset=UTF-8",
            "application/merge-patch+json",
            "application/vnd.api+json; ext=x",
        ] {
            let valid = extract_as(Some(content_type), r#"{"name":"widget"}"#).await;
            assert!(valid.is_ok(), "{content_type} must be accepted");
        }
    }

    #[tokio::test]
    async fn refuses_a_body_that_is_not_declared_as_json_with_415() {
        // The first three are what a browser sends across origins without a CORS
        // preflight; so is a body with no type at all.
        for content_type in [
            Some("text/plain"),
            Some("application/x-www-form-urlencoded"),
            Some("multipart/form-data; boundary=x"),
            Some("text/plain; application/json"),
            Some("text/plain, application/json"),
            Some("text/plain;+json"),
            Some("text/json"),
            Some("application/jsonp"),
            Some("application/+json"),
            Some(""),
            None,
        ] {
            let err = extract_as(content_type, r#"{"name":"widget"}"#)
                .await
                .expect_err(&format!("{content_type:?} must be refused"));
            assert_eq!(
                err.0.status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{content_type:?}"
            );
        }
    }

    #[tokio::test]
    async fn accepts_a_body_with_exactly_the_declared_fields() {
        let valid = extract(r#"{"name":"widget"}"#)
            .await
            .expect("should accept");
        assert_eq!(valid.0.name, "widget");
    }

    #[tokio::test]
    async fn rejects_an_unknown_field_as_422_mass_assignment_guard() {
        // A client smuggling a server-controlled field the DTO does not declare is
        // refused, not silently dropped (OWASP API6).
        let err = extract(r#"{"name":"widget","is_admin":true}"#)
            .await
            .expect_err("unknown field must be rejected");
        assert_eq!(err.0.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(err
            .0
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("is_admin"));
    }

    /// A `Change<T>` (ADR 0065) keeps its three states through the extractor, and hides
    /// neither an unknown field inside its value nor a value that fails `validate`.
    #[tokio::test]
    async fn a_change_keeps_its_states_and_the_guards() {
        use seiva_core::wire::Change::{self, Clear, Keep, Set};

        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Address {
            city: String,
        }
        #[derive(Debug, Default, serde::Deserialize)]
        #[serde(default)]
        struct Update {
            address: Change<Address>,
        }
        impl Validate for Update {
            fn validate(&self) -> Result<(), ValidationError> {
                match self.address.value() {
                    Some(address) if address.city.is_empty() => {
                        Err(ValidationError::new("city must not be empty"))
                    }
                    _ => Ok(()),
                }
            }
        }
        async fn update(json: &str) -> Result<Change<Address>, String> {
            let request = Request::builder()
                .header("content-type", "application/json")
                .body(Body::from(json.to_owned()))
                .unwrap();
            match Valid::<Update>::from_request(request, &()).await {
                Ok(valid) => Ok(valid.0.address),
                Err(problem) => {
                    assert_eq!(problem.0.status, StatusCode::UNPROCESSABLE_ENTITY);
                    Err(problem.0.detail.unwrap_or_default().into())
                }
            }
        }

        assert_eq!(update("{}").await, Ok(Keep));
        assert_eq!(update(r#"{"address":null}"#).await, Ok(Clear));
        let luanda = Address {
            city: "Luanda".into(),
        };
        let set = update(r#"{"address":{"city":"Luanda"}}"#).await;
        assert_eq!(set, Ok(Set(luanda)));

        for (json, names) in [
            (
                r#"{"address":{"city":"Luanda","owner":"me"}}"#,
                "`address.owner`",
            ),
            (r#"{"address":{"city":""}}"#, "city must not be empty"),
            (r#"{"address":7}"#, "invalid JSON body"),
        ] {
            let detail = update(json).await.unwrap_err();
            assert!(detail.contains(names), "{json}: {detail}");
        }
    }

    #[tokio::test]
    async fn still_runs_the_validate_check() {
        let err = extract(r#"{"name":""}"#)
            .await
            .expect_err("empty name invalid");
        assert_eq!(err.0.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}
