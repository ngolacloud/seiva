//! `S3ObjectStore` against a real S3 API. Skipped without `SEIVA_S3_TEST_ENDPOINT`;
//! `REQUIRED=1` turns the skip into a failure (CI). Locally:
//!
//! ```text
//! docker run -d -p 127.0.0.1:7070:7070 -e ROOT_ACCESS_KEY=test -e ROOT_SECRET_KEY=testsecret \
//!   --tmpfs /data versity/versitygw --port :7070 posix /data
//! AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=testsecret \
//!   SEIVA_S3_TEST_ENDPOINT=http://127.0.0.1:7070 cargo test -p seiva --features storage-s3 --test storage_s3_live
//! ```

#![cfg(feature = "storage-s3")]

use std::io::Cursor;
use std::time::Duration;

use seiva::storage::{
    byte_reader, ByteRange, ByteReader, ObjectMeta, ObjectStore, PresignVerb, S3Config,
    S3ObjectStore, StorageError, StoreLimits,
};
use seiva_core::ports::Scope;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MIB: usize = 1024 * 1024;

fn reader(bytes: Vec<u8>) -> ByteReader {
    byte_reader(Cursor::new(bytes))
}

/// Bytes that differ at every offset a part boundary could shift.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

async fn all(mut body: ByteReader) -> Vec<u8> {
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes).await.expect("read the body");
    bytes
}

/// A store on a bucket of its own, or `None` when no server was given.
async fn store(name: &str, limits: StoreLimits) -> Option<S3ObjectStore> {
    let Ok(endpoint) = std::env::var("SEIVA_S3_TEST_ENDPOINT") else {
        assert!(
            std::env::var("REQUIRED").is_err(),
            "REQUIRED=1 and no SEIVA_S3_TEST_ENDPOINT"
        );
        eprintln!("skipped: SEIVA_S3_TEST_ENDPOINT is not set");
        return None;
    };
    let bucket = format!("seiva-{name}-{}", std::process::id());
    let shared = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-east-1"))
        .http_client(
            aws_smithy_http_client::Builder::new()
                .tls_provider(aws_smithy_http_client::tls::Provider::Rustls(
                    aws_smithy_http_client::tls::rustls_provider::CryptoMode::Ring,
                ))
                .build_https(),
        )
        .load()
        .await;
    let admin = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::config::Builder::from(&shared)
            .endpoint_url(&endpoint)
            .force_path_style(true)
            .build(),
    );
    admin
        .create_bucket()
        .bucket(&bucket)
        .send()
        .await
        .expect("create the test bucket");
    let config = S3Config::new(bucket)
        .with_region("us-east-1")
        .with_endpoint(endpoint)
        .with_limits(limits);
    Some(S3ObjectStore::connect(config).await)
}

#[tokio::test]
async fn objects_round_trip_whole_and_by_range_and_stay_in_their_tenant() {
    let Some(store) = store("objects", StoreLimits::default()).await else {
        return;
    };
    let acme = Scope::tenant("acme").unwrap();
    let globex = Scope::tenant("globex").unwrap();
    // One small object, one that needs three parts.
    for (key, len) in [("v/small.mp4", 10), ("v/large.mp4", 17 * MIB + 3)] {
        let bytes = pattern(len);
        let meta = ObjectMeta::new("video/mp4", 0).with_meta("video", "42");
        let put = store
            .put(Some(&acme), key, reader(bytes.clone()), meta)
            .await
            .unwrap();
        assert_eq!(put.content_length, len as u64);
        let (meta, body) = store.get(Some(&acme), key).await.unwrap();
        assert_eq!(meta.content_type, "video/mp4");
        assert_eq!(meta.user_metadata["video"], "42");
        assert!(all(body).await == bytes, "{key} came back changed");
        let range = ByteRange::parse("bytes=-7").unwrap();
        let (_, part, body) = store.get_range(Some(&acme), key, range).await.unwrap();
        assert_eq!(part.total, len as u64);
        assert_eq!(all(body).await, bytes[len - 7..]);
    }
    let past = ByteRange::parse("bytes=10-").unwrap();
    assert!(matches!(
        store.get_range(Some(&acme), "v/small.mp4", past).await,
        Err(StorageError::RangeNotSatisfiable { size: 10 })
    ));

    let keys = |refs: Vec<seiva::storage::ObjectRef>| -> Vec<String> {
        refs.into_iter().map(|r| r.key).collect()
    };
    let listed = store.list(Some(&acme), "v/").await.unwrap();
    assert_eq!(keys(listed), ["v/large.mp4", "v/small.mp4"]);
    assert!(store.list(Some(&globex), "").await.unwrap().is_empty());
    assert!(matches!(
        store.get(Some(&globex), "v/small.mp4").await,
        Err(StorageError::NotFound)
    ));
    assert!(matches!(
        store.head(None, "v/small.mp4").await,
        Err(StorageError::MissingScope)
    ));
    store.delete(Some(&acme), "v/small.mp4").await.unwrap();
    store.delete(Some(&acme), "v/small.mp4").await.unwrap();
    assert!(matches!(
        store.head(Some(&acme), "v/small.mp4").await,
        Err(StorageError::NotFound)
    ));
}

#[tokio::test]
async fn an_upload_in_parts_survives_a_new_client_and_the_limit_is_enforced() {
    let limits = StoreLimits {
        max_object_size: 12 * MIB as u64,
        ..StoreLimits::default()
    };
    let Some(store) = store("parts", limits).await else {
        return;
    };
    let acme = Scope::tenant("acme").unwrap();
    let meta = || ObjectMeta::new("video/mp4", 0);
    let bytes = pattern(6 * MIB);
    let upload = store
        .create_multipart(Some(&acme), "up.mp4", meta())
        .await
        .unwrap();
    // Out of order, as parallel uploads arrive.
    let (head, tail) = bytes.split_at(5 * MIB);
    let two = store
        .upload_part(&upload, 2, reader(tail.to_vec()))
        .await
        .unwrap();
    let one = store
        .upload_part(&upload, 1, reader(head.to_vec()))
        .await
        .unwrap();
    let done = store
        .complete_multipart(upload.clone(), vec![one, two])
        .await
        .unwrap();
    assert_eq!(done.content_length, bytes.len() as u64);
    let (_, body) = store.get(Some(&acme), "up.mp4").await.unwrap();
    assert!(all(body).await == bytes);
    store.abort_multipart(upload.clone()).await.unwrap();
    assert!(matches!(
        store.upload_part(&upload, 1, reader(vec![0])).await,
        Err(StorageError::NoSuchUpload)
    ));

    // The declared length says 0; the stream carries more than the limit.
    let over = store
        .put(Some(&acme), "over.mp4", reader(pattern(13 * MIB)), meta())
        .await;
    assert!(matches!(over, Err(StorageError::TooLarge { .. })));
    assert!(matches!(
        store.head(Some(&acme), "over.mp4").await,
        Err(StorageError::NotFound)
    ));
}

#[tokio::test]
async fn a_presigned_url_is_honoured_by_the_server_and_only_for_its_key() {
    let Some(store) = store("presign", StoreLimits::default()).await else {
        return;
    };
    let acme = Scope::tenant("acme").unwrap();
    let ttl = Duration::from_secs(60);
    let put = store
        .presign(Some(&acme), "direct.txt", PresignVerb::Put, ttl)
        .await
        .unwrap();
    assert_eq!(http("PUT", put.as_str(), "hello").await.0, 200);
    let get = store
        .presign(Some(&acme), "direct.txt", PresignVerb::Get, ttl)
        .await
        .unwrap();
    let (status, body) = http("GET", get.as_str(), "").await;
    assert_eq!(status, 200);
    assert!(body.ends_with("hello"), "{body}");
    let other = get.as_str().replace("direct.txt", "other.txt");
    assert_eq!(http("GET", &other, "").await.0, 403);
}

/// One plain HTTP/1.1 request, so the URL is used exactly as a client would.
async fn http(method: &str, url: &str, body: &str) -> (u16, String) {
    let rest = url.strip_prefix("http://").expect("a plain-HTTP endpoint");
    let (host, path) = rest.split_once('/').expect("a path");
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let request = format!(
        "{method} /{path} HTTP/1.1\r\nhost: {host}\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    (status, answer)
}
