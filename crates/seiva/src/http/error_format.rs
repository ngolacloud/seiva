//! An error body of the product's own, for an API that published one (ADR 0067).

use std::sync::{Arc, OnceLock};

use axum::extract::{Request, State};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::HeaderValue;
use axum::middleware::{from_fn_with_state, Next};
use axum::response::Response;
use axum::Router;
use serde::Serialize;
use serde_json::Value;

use crate::http::problem::Problem;
use crate::http::request_id::REQUEST_ID_HEADER;
use crate::http::CachedOpenApi;
use crate::schema::WireSchema;

type Render = dyn Fn(&Problem) -> Value + Send + Sync;

/// Answers every error of a router in the shape a product already published, in place of
/// RFC 9457, and describes that shape in the OpenAPI document.
///
/// The body and its schema come from one type, so they cannot disagree.
///
/// ```
/// use seiva::http::ErrorFormat;
///
/// #[derive(serde::Serialize, seiva::WireSchema)]
/// struct ApiFailure {
///     error: String,
///     code: String,
///     #[serde(skip_serializing_if = "Option::is_none")]
///     request_id: Option<String>,
/// }
///
/// let format = ErrorFormat::json(|problem| ApiFailure {
///     error: problem.detail.as_deref().unwrap_or(&problem.title).to_owned(),
///     code: problem.type_uri.trim_start_matches("urn:seiva:").to_owned(),
///     request_id: problem.request_id.as_deref().map(str::to_owned),
/// });
/// # let router = axum::Router::new();
/// let app = format.apply(router); // the last thing done to the router
/// ```
///
/// The status is always the problem's, and the headers stay (`Retry-After`,
/// `WWW-Authenticate`). An error that Seiva did not write as a [`Problem`], such as the
/// empty `404` of a path with no route, is not touched.
#[derive(Clone)]
pub struct ErrorFormat {
    render: Arc<Render>,
    schema: fn() -> Value,
    /// `/openapi.json` with this format, written once.
    document: Arc<OnceLock<CachedOpenApi>>,
}

impl ErrorFormat {
    /// Errors are the `E` that `render` makes of a problem, as `application/json`.
    pub fn json<E: Serialize + WireSchema>(
        render: impl Fn(&Problem) -> E + Send + Sync + 'static,
    ) -> Self {
        Self {
            render: Arc::new(move |problem| {
                serde_json::to_value(render(problem)).unwrap_or_else(|error| {
                    tracing::error!(%error, "an error body could not be written as JSON");
                    Value::Object(serde_json::Map::new())
                })
            }),
            schema: E::schema,
            document: Arc::default(),
        }
    }

    /// The router, answering in this format. Call it last: it covers the routes and the
    /// middleware already in `router`, and `/openapi.json` with them.
    pub fn apply(self, router: Router) -> Router {
        router.layer(from_fn_with_state(self, reformat))
    }

    /// Describes this format in an OpenAPI document. For the document the service prints
    /// for `seiva openapi`; the served one has it already.
    pub fn describe(&self, document: &mut Value) {
        crate::openapi::replace_error_schema(document, "application/json", (self.schema)());
    }

    /// `/openapi.json` in this format.
    pub(crate) fn document(&self) -> &CachedOpenApi {
        self.document.get_or_init(|| {
            let mut document = crate::http::openapi_document();
            self.describe(&mut document);
            CachedOpenApi::new(&document)
        })
    }
}

/// The middleware of [`ErrorFormat::apply`]. The problem comes beside the response, so
/// nothing is parsed.
async fn reformat(State(format): State<ErrorFormat>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    request.extensions_mut().insert(format.clone());
    let mut response = next.run(request).await;
    let Some(mut problem) = response.extensions_mut().remove::<Problem>() else {
        return response;
    };
    // The error of a use case knows neither of these; the edge does.
    if problem.instance.is_none() {
        problem = problem.with_instance(path);
    }
    if problem.request_id.is_none() {
        let id = response.headers().get(REQUEST_ID_HEADER);
        let id = id.and_then(|id| id.to_str().ok()).map(str::to_owned);
        problem = problem.with_request_id_opt(id);
    }
    let body = (format.render)(&problem).to_string();
    let headers = response.headers_mut();
    headers.remove(CONTENT_LENGTH);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    *response.body_mut() = body.into();
    response
}
