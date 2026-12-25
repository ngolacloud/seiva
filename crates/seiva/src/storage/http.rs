//! Serving an object over HTTP (feature `http`): whole, or the part a `Range`
//! header names, which is what lets a browser seek in a video.
//!
//! The caller authorises first and passes the scope; this only moves the bytes.
//! Where the store can presign, prefer redirecting to
//! [`presign`](ObjectStore::presign): the transfer then skips the application.

use axum::body::Body;
use axum::http::header::{
    HeaderValue, ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, Method, Response, StatusCode};
use seiva_core::ports::Scope;
use tokio_util::io::ReaderStream;

use crate::storage::error::{StorageError, StorageResult};
use crate::storage::range::ByteRange;
use crate::storage::store::ObjectStore;

/// The bytes read from the store per body frame.
const FRAME: usize = 64 * 1024;

/// Answers a `GET` or `HEAD` for `key`: `200` with the object, `206` with the part
/// `Range` asks for, or `416`. The body streams; nothing is buffered whole.
///
/// `X-Content-Type-Options: nosniff` is always set, because an uploaded file is
/// user content. The caller adds `Cache-Control`.
///
/// # Errors
///
/// What the store refuses ([`StorageError::NotFound`] and the rest), except an
/// unsatisfiable range, which is an answer (`416`) and not a failure.
pub async fn serve_object(
    store: &dyn ObjectStore,
    scope: Option<&Scope>,
    key: &str,
    method: &Method,
    headers: &HeaderMap,
) -> StorageResult<Response<Body>> {
    // `If-Range` compares a validator this store does not publish, so it can never
    // match, and RFC 9110 §13.1.5 then says to ignore `Range`.
    let range = headers
        .get(RANGE)
        .filter(|_| *method == Method::GET && !headers.contains_key("if-range"))
        .and_then(|value| value.to_str().ok())
        .and_then(ByteRange::parse);

    let mut response = Response::new(Body::empty());
    let (meta, length) = if *method == Method::HEAD {
        let meta = store.head(scope, key).await?;
        let length = meta.content_length;
        (meta, length)
    } else if let Some(range) = range {
        match store.get_range(scope, key, range).await {
            Ok((meta, part, reader)) => {
                *response.status_mut() = StatusCode::PARTIAL_CONTENT;
                set(&mut response, CONTENT_RANGE, &part.content_range());
                *response.body_mut() =
                    Body::from_stream(ReaderStream::with_capacity(reader, FRAME));
                (meta, part.len())
            }
            Err(StorageError::RangeNotSatisfiable { size }) => {
                *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                set(&mut response, CONTENT_RANGE, &format!("bytes */{size}"));
                return Ok(response);
            }
            Err(error) => return Err(error),
        }
    } else {
        let (meta, reader) = store.get(scope, key).await?;
        *response.body_mut() = Body::from_stream(ReaderStream::with_capacity(reader, FRAME));
        let length = meta.content_length;
        (meta, length)
    };
    set(&mut response, CONTENT_TYPE, &meta.content_type);
    set(&mut response, CONTENT_LENGTH, &length.to_string());
    set(&mut response, ACCEPT_RANGES, "bytes");
    set(&mut response, X_CONTENT_TYPE_OPTIONS, "nosniff");
    Ok(response)
}

/// Sets a header, dropping a value HTTP cannot carry (a stored content-type is
/// user input; without one the browser, told `nosniff`, downloads the file).
fn set(response: &mut Response<Body>, name: axum::http::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().insert(name, value);
    }
}
