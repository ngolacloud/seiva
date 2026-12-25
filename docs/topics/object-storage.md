# Object storage

Files belong in object storage, not in the database or on the container's disk.
`seiva::storage` (feature `storage`) puts one port, `ObjectStore`, in front of it: local files while you
develop, S3 in production, and the same code for both.

## Store a file

```rust
let store = LocalFsObjectStore::new("./data/objects").await?;
let body = byte_reader(tokio::fs::File::open("clip.mp4").await?);
store
    .put(Some(&scope), "videos/42.mp4", body, ObjectMeta::new("video/mp4", size))
    .await?;
```

The body is a stream, so a large file does not fill the memory. Every operation takes the
[scope](data-layer/transactions.md#the-scope): each tenant's objects are apart, and a
missing scope is an error.

## Use S3

```rust
let store = S3ObjectStore::connect(S3Config::new("my-bucket").with_region("eu-west-1")).await;
```

It is behind the `storage-s3` feature, and works with AWS and with services that speak its API
(MinIO, Ceph), through `with_endpoint`. The credentials come from the usual AWS places:
environment variables, profile, or the role of the machine.

## Serve it

A video player asks for parts of a file. `serve_object` (feature `storage-http`) answers with
the range asked for:

```rust
async fn video(
    State(store): State<Arc<dyn ObjectStore>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(scope) = ctx.scope() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match serve_object(&*store, Some(&scope), &format!("videos/{id}.mp4"), &method, &headers).await {
        Ok(response) => response.into_response(),
        Err(StorageError::NotFound { .. }) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
```

The handler does not check permissions for you: decide first whether this caller may see
this object.

## Or let the client talk to the store

A signed URL lets a browser download, or upload, without the bytes passing through your
service:

```rust
let url = store
    .presign(Some(&scope), "videos/42.mp4", PresignVerb::Get, Duration::from_secs(300))
    .await?;
```

Anyone with the URL can use it until it expires, so keep it short. S3 allows 7 days at
most.

## Uploads

- **Large files:** `create_multipart`, `upload_part`, then `complete_multipart`, or
  `abort_multipart` to give up. On S3 also set a lifecycle rule that removes unfinished
  uploads.
- **Choose the key yourself**, from an id. Never use the file name the user sent.
- **Limit the size** with `with_limits`, and check the content type.

## When the store is slow or down

`ResilientStore` wraps a store with a timeout, retries and a circuit breaker, so a store
that is down does not hold your requests.

## Related

- [Durable jobs](durable-jobs.md) · [Authorization](authorization.md)
- [ADR 0032 — object storage](../adr/0032-object-storage.md)

---

*Part of the [Seiva documentation](../index.md).*
