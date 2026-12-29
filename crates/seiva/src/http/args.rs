//! How `#[seiva::controller]` reads the arguments of a facade method (ADR 0065).
//!
//! `#[facade]` says where an argument comes from with a marker type of
//! [`seiva_core::contract`], which knows no transport. [`Read`] says how HTTP reads each
//! one. The generated handler calls it; code written by hand uses axum's extractors.

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;

use axum::body::Body;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, RawPathParams, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use seiva_core::contract::{ArgOf, DeclaredHeader, FromBody, FromPath, FromQuery};
use serde::de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::http::ctx::{Ctx, RequestCtx};
use crate::http::idempotency::{IdempotencyKey, IDEMPOTENCY_HEADER};
use crate::http::problem::{Problem, ProblemResponse};
use crate::http::request_id::RequestIdExt;
use crate::http::valid::{Valid, Validate};

/// The request whose arguments are being read.
///
/// A method that no route fits is refused where the controller is written. Without
/// `#[route(..)]`, `get` takes one id:
///
/// ```compile_fail
/// #[seiva::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     async fn get(&self, project: String, id: String) -> Result<String, seiva::http::Problem>;
/// }
///
/// #[derive(Clone)]
/// pub struct Service;
///
/// #[seiva::controller]
/// impl Vms for Service {
///     async fn get(&self, project: String, id: String) -> Result<String, seiva::http::Problem> {
///         Ok(project + &id)
///     }
/// }
/// ```
/// The same method with its route compiles:
/// ```
/// #[seiva::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(GET, "{project}/{id}")]
///     async fn get(&self, project: String, id: String) -> Result<String, seiva::http::Problem>;
/// }
///
/// #[derive(Clone)]
/// pub struct Service;
///
/// #[seiva::controller]
/// impl Vms for Service {
///     async fn get(&self, project: String, id: String) -> Result<String, seiva::http::Problem> {
///         Ok(project + &id)
///     }
/// }
/// ```
pub struct Incoming {
    /// `None` once the body was read. `#[facade]` keeps the body last.
    request: Option<(Parts, Body)>,
    /// The headers the method declares, with their values.
    headers: Vec<(&'static str, String)>,
}

impl Incoming {
    /// Takes a request apart.
    #[must_use]
    pub fn new(request: Request) -> Self {
        Self {
            request: Some(request.into_parts()),
            headers: Vec::new(),
        }
    }

    /// Reads the headers the method declares, for [`Ctx::header`]. A required one that is
    /// missing, and one that is not text, are a `400`.
    #[allow(clippy::result_large_err)] // The generated handler returns it as it is.
    pub fn headers(&mut self, declared: &'static [DeclaredHeader]) -> Result<(), Response> {
        for header in declared {
            let sent = self.parts().headers.get_all(header.name).iter();
            // Several lines of one header mean the same as one with commas (RFC 9110, 5.3).
            let lines: Result<Vec<_>, _> = sent.map(|value| value.to_str()).collect();
            let value = match lines {
                Ok(lines) if lines.is_empty() => None,
                Ok(lines) => Some(lines.join(", ")),
                Err(_) => return Err(self.refuse_header(header.name, "is not text")),
            };
            match value {
                None if header.required => {
                    return Err(self.refuse_header(header.name, "is required"));
                }
                None => {}
                // `Ctx` treats a bad key as no key, and then a declared one would be ignored.
                Some(value)
                    if header.name.eq_ignore_ascii_case(IDEMPOTENCY_HEADER)
                        && IdempotencyKey::parse(&value).is_err() =>
                {
                    return Err(self.refuse_header(header.name, "is not a valid key"));
                }
                Some(value) => self.headers.push((header.name, value)),
            }
        }
        Ok(())
    }

    fn refuse_header(&mut self, name: &str, why: &str) -> Response {
        self.refuse(
            StatusCode::BAD_REQUEST,
            format!("the header `{name}` {why}"),
        )
    }

    /// The request context.
    pub async fn ctx(&mut self) -> Ctx {
        let headers = std::mem::take(&mut self.headers);
        match RequestCtx::from_request_parts(self.parts(), &()).await {
            Ok(RequestCtx(ctx)) => headers
                .into_iter()
                .fold(ctx, |ctx, (name, value)| ctx.with_header(name, value)),
            Err(never) => match never {},
        }
    }

    fn parts(&mut self) -> &mut Parts {
        let (parts, _) = self.request.as_mut().expect("the body is read last");
        parts
    }

    /// The problem for a value that does not fit its type, with axum's status and text.
    fn refuse(&mut self, status: StatusCode, detail: String) -> Response {
        let parts = self.parts();
        ProblemResponse(
            Problem::new(status, status.canonical_reason().unwrap_or("Bad Request"))
                .with_detail(detail)
                .with_instance(parts.uri.path().to_owned())
                .with_request_id_opt(parts.extensions.request_id()),
        )
        .into_response()
    }
}

/// Reads a `T` from the source the marker stands for.
#[diagnostic::on_unimplemented(
    message = "HTTP cannot read a `{T}` as this argument",
    label = "this type cannot be read here",
    note = "from the path or the query a type needs `serde::Deserialize`; a body needs \
            `seiva_core::wire::Validate` too"
)]
pub trait Read<T>: Sized {
    /// Reads the argument that `F` describes as `ArgOf<METHOD, INDEX>`.
    fn read<F: ArgOf<METHOD, INDEX>, const METHOD: u64, const INDEX: usize>(
        incoming: &mut Incoming,
    ) -> impl Future<Output = Result<T, Response>> + Send;
}

impl<T: DeserializeOwned + Send> Read<T> for FromPath {
    /// A path with one parameter is read as axum's `Path<T>`: `T` is the value, or a
    /// struct with a field of that name. With more parameters, `T` is the value.
    async fn read<F: ArgOf<METHOD, INDEX>, const METHOD: u64, const INDEX: usize>(
        incoming: &mut Incoming,
    ) -> Result<T, Response> {
        let parts = incoming.parts();
        let several = RawPathParams::from_request_parts(parts, &())
            .await
            .is_ok_and(|params| params.iter().nth(1).is_some());
        let value = if several {
            Path::<Named<T, F, METHOD, INDEX>>::from_request_parts(parts, &())
                .await
                .map(|Path(named)| named.0)
        } else {
            Path::from_request_parts(parts, &())
                .await
                .map(|Path(value)| value)
        };
        value.map_err(|error| incoming.refuse(error.status(), error.body_text()))
    }
}

impl<T: DeserializeOwned + Send> Read<T> for FromQuery {
    async fn read<F: ArgOf<METHOD, INDEX>, const METHOD: u64, const INDEX: usize>(
        incoming: &mut Incoming,
    ) -> Result<T, Response> {
        match Query::from_request_parts(incoming.parts(), &()).await {
            Ok(Query(value)) => Ok(value),
            Err(error) => Err(incoming.refuse(error.status(), error.body_text())),
        }
    }
}

impl<T: DeserializeOwned + Validate + Send> Read<T> for FromBody {
    async fn read<F: ArgOf<METHOD, INDEX>, const METHOD: u64, const INDEX: usize>(
        incoming: &mut Incoming,
    ) -> Result<T, Response> {
        let (parts, body) = incoming.request.take().expect("the body is read once");
        match Valid::from_request(Request::from_parts(parts, body), &()).await {
            Ok(Valid(value)) => Ok(value),
            Err(problem) => Err(problem.into_response()),
        }
    }
}

/// One value of a path with several, found by the name the contract gives it.
struct Named<T, F, const METHOD: u64, const INDEX: usize>(T, PhantomData<fn() -> F>);

impl<'de, T, F, const METHOD: u64, const INDEX: usize> Deserialize<'de>
    for Named<T, F, METHOD, INDEX>
where
    T: Deserialize<'de>,
    F: ArgOf<METHOD, INDEX>,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Find<T>(&'static str, PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Find<T> {
            type Value = T;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a path with `{}`", self.0)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut path: A) -> Result<T, A::Error> {
                let mut found = None;
                while let Some(name) = path.next_key::<String>()? {
                    if name == self.0 {
                        found = Some(path.next_value()?);
                    } else {
                        path.next_value::<IgnoredAny>()?;
                    }
                }
                found.ok_or_else(|| serde::de::Error::missing_field(self.0))
            }
        }

        let value = deserializer.deserialize_map(Find(F::NAME, PhantomData))?;
        Ok(Self(value, PhantomData))
    }
}

/// The answer to a success: the value as JSON, or nothing at all on a `204`.
pub fn success<T: Serialize>(status: StatusCode, value: T) -> Response {
    if status == StatusCode::NO_CONTENT {
        return status.into_response();
    }
    (status, Json(value)).into_response()
}
