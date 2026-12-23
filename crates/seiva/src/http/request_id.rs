//! Per-request correlation id.
//!
//! [`RequestIdLayer`] (and the equivalent [`request_id`] middleware function)
//! assigns every request a [`RequestId`] (honouring an inbound `x-request-id`
//! when present), stores it in the request extensions for extractors and the
//! permission guard to read, and echoes it on the response.
//! [`Problem`](crate::http::problem::Problem) carries it in the body so a client can
//! quote one id to an operator.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{ready, Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use pin_project_lite::pin_project;
use tower_layer::Layer;
use tower_service::Service;

/// The header carrying the correlation id, in and out.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// A request's correlation id, stored in the request extensions by
/// [`request_id`] and readable by extractors via [`RequestIdExt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

impl RequestId {
    /// The id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Mints a fresh id without pulling in a UUID dependency: the wall-clock time in
/// nanoseconds, salted by a monotonic process-wide counter so two requests in the
/// same nanosecond still differ.
fn mint() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    encode(nanos, seq)
}

/// Writes `nanos` as 32 and `seq` as 16 lower-case hex digits: the same text as
/// `format!("{nanos:032x}{seq:016x}")`, in one exact-size allocation and without
/// the formatting machinery (this runs on every request).
fn encode(nanos: u128, seq: u64) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(48);
    for shift in (0..32).rev() {
        out.push(char::from(HEX[((nanos >> (shift * 4)) & 0xf) as usize]));
    }
    for shift in (0..16).rev() {
        out.push(char::from(HEX[((seq >> (shift * 4)) & 0xf) as usize]));
    }
    out
}

/// Picks the request's id (a non-empty inbound `x-request-id`, else a fresh
/// one), stores it in the extensions and returns the header value to echo. An
/// inbound header is echoed by cloning its value (a reference-count bump); a
/// minted id costs one `String` for the extension and one copy for the header.
fn assign<B>(request: &mut axum::http::Request<B>) -> Option<HeaderValue> {
    let inbound = request.headers().get(REQUEST_ID_HEADER).and_then(|value| {
        value
            .to_str()
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| (s.to_owned(), value.clone()))
    });
    let (id, header) = match inbound {
        Some((id, value)) => (id, Some(value)),
        None => {
            let id = mint();
            let header = HeaderValue::from_str(&id).ok();
            (id, header)
        }
    };
    request.extensions_mut().insert(RequestId(id));
    header
}

/// Convenience to read the [`RequestId`] out of a set of request extensions.
pub trait RequestIdExt {
    /// The correlation id, if the [`request_id`] middleware ran.
    fn request_id(&self) -> Option<String>;
}

impl RequestIdExt for axum::http::Extensions {
    fn request_id(&self) -> Option<String> {
        self.get::<RequestId>().map(|id| id.0.clone())
    }
}

/// Middleware that assigns a [`RequestId`], stores it in the extensions and
/// echoes it on the response's `x-request-id` header. Reuses an inbound
/// `x-request-id` when the client sent a syntactically valid one.
///
/// Mount it with [`axum::middleware::from_fn`]; the framework mounts the
/// allocation-lighter [`RequestIdLayer`], which behaves the same.
pub async fn request_id(mut request: Request, next: Next) -> Response {
    let header = assign(&mut request);
    let mut response = next.run(request).await;
    if let Some(value) = header {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

/// A tower [`Layer`] doing what [`request_id`] does, without the boxed future
/// and per-request service clone of `from_fn`. `Router::layer(RequestIdLayer)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestIdLayer;

impl<S> Layer<S> for RequestIdLayer {
    type Service = RequestIdService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RequestIdService { inner }
    }
}

/// The service [`RequestIdLayer`] wraps around a route.
#[derive(Debug, Clone)]
pub struct RequestIdService<S> {
    inner: S,
}

impl<S, B, R> Service<axum::http::Request<B>> for RequestIdService<S>
where
    S: Service<axum::http::Request<B>, Response = axum::http::Response<R>>,
{
    type Response = axum::http::Response<R>;
    type Error = S::Error;
    type Future = RequestIdFuture<S::Future>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut request: axum::http::Request<B>) -> Self::Future {
        let header = assign(&mut request);
        RequestIdFuture {
            inner: self.inner.call(request),
            header,
        }
    }
}

pin_project! {
    /// The response future of [`RequestIdService`]: echoes the id once the
    /// inner service answers.
    #[derive(Debug)]
    pub struct RequestIdFuture<F> {
        #[pin]
        inner: F,
        header: Option<HeaderValue>,
    }
}

impl<F, R, E> Future for RequestIdFuture<F>
where
    F: Future<Output = Result<axum::http::Response<R>, E>>,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let mut response = ready!(this.inner.poll(cx))?;
        if let Some(value) = this.header.take() {
            response.headers_mut().insert(REQUEST_ID_HEADER, value);
        }
        Poll::Ready(Ok(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::{Extension, Router};
    use tower::ServiceExt;

    #[test]
    fn encode_writes_the_same_text_as_the_format_it_replaced() {
        for (nanos, seq) in [
            (0u128, 0u64),
            (1, 1),
            (u128::MAX, u64::MAX),
            (1_765_200_000_123_456_789, 42),
            (0xdead_beef, 0x0123_4567_89ab_cdef),
        ] {
            assert_eq!(encode(nanos, seq), format!("{nanos:032x}{seq:016x}"));
        }
    }

    fn app() -> Router {
        Router::new()
            .route(
                "/",
                get(|Extension(id): Extension<RequestId>| async move { id.0 }),
            )
            .layer(RequestIdLayer)
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn the_layer_mints_an_id_and_echoes_the_one_the_handler_saw() {
        let response = app()
            .oneshot(axum::http::Request::new(Body::empty()))
            .await
            .unwrap();
        let header = response.headers()[REQUEST_ID_HEADER]
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(header.len(), 48);
        assert!(header.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(body_text(response).await, header);
    }

    #[tokio::test]
    async fn the_layer_reuses_an_inbound_id_and_ignores_an_empty_one() {
        let inbound = axum::http::Request::builder()
            .header(REQUEST_ID_HEADER, "abc-123")
            .body(Body::empty())
            .unwrap();
        let response = app().oneshot(inbound).await.unwrap();
        assert_eq!(response.headers()[REQUEST_ID_HEADER], "abc-123");
        assert_eq!(body_text(response).await, "abc-123");

        let empty = axum::http::Request::builder()
            .header(REQUEST_ID_HEADER, "")
            .body(Body::empty())
            .unwrap();
        let response = app().oneshot(empty).await.unwrap();
        assert_eq!(response.headers()[REQUEST_ID_HEADER].len(), 48);
    }
}
