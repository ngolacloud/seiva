//! The S3 adapter (feature `s3`): AWS S3, and any service that speaks its API
//! (MinIO, Ceph RGW, R2) through an endpoint override.
//!
//! # Memory
//!
//! An upload is cut into parts of [`S3Config::part_size`]: an object that fits in one
//! is a single `PutObject`, a larger one is an S3 multipart upload. One part is held
//! at a time, so an upload costs that much memory whatever its size — and a declared
//! length is never trusted, only the bytes that arrive.
//!
//! # Presigned uploads
//!
//! A presigned `PUT` lets the client write straight to the bucket, so this adapter
//! never sees the bytes and cannot apply [`StoreLimits`]. Check the object with
//! [`head`](ObjectStore::head) before using it.

use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_s3::error::{DisplayErrorContext, ProvideErrorMetadata, SdkError};
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use aws_sdk_s3::Client;
use seiva_core::ports::Scope;
use tokio::io::AsyncReadExt;

use crate::storage::error::{StorageError, StorageResult};
use crate::storage::key::{resolve_key, scope_prefix, PresignVerb};
use crate::storage::meta::{ObjectMeta, ObjectRef, PresignedUrl, StoreLimits};
use crate::storage::range::{ByteRange, ResolvedRange};
use crate::storage::store::{ByteReader, MultipartUpload, ObjectStore, PartTag};

/// S3 refuses a part (other than the last) below 5 MiB.
const MIN_PART: usize = 5 * 1024 * 1024;
/// The default part size: 10 000 parts, S3's limit, then reach 78 GiB.
const DEFAULT_PART: usize = 8 * 1024 * 1024;
/// S3's limit on the number of parts.
const MAX_PARTS: i32 = 10_000;
/// The longest presigned URL S3 accepts.
const MAX_PRESIGN: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Settings for [`S3ObjectStore::connect`]. Credentials are not here: they come
/// from the AWS SDK's chain (environment, web identity, container, instance
/// profile), so they never pass through application configuration.
#[derive(Clone, Debug)]
pub struct S3Config {
    /// The bucket. It must exist.
    pub bucket: String,
    /// The region; `None` reads it from the SDK's chain.
    pub region: Option<String>,
    /// Another endpoint (MinIO, Ceph RGW, R2). It also switches to path-style
    /// addressing, which those services expect.
    pub endpoint: Option<String>,
    /// The part size of an upload, and so its memory cost. At least 5 MiB.
    pub part_size: usize,
    /// The limits every write is checked against.
    pub limits: StoreLimits,
}

impl S3Config {
    /// `bucket`, everything else by default.
    pub fn new(bucket: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            region: None,
            endpoint: None,
            part_size: DEFAULT_PART,
            limits: StoreLimits::default(),
        }
    }

    /// A region.
    #[must_use]
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// An S3-compatible endpoint, e.g. `http://127.0.0.1:9000`.
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// Other limits.
    #[must_use]
    pub fn with_limits(mut self, limits: StoreLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// An [`ObjectStore`] over an S3 bucket.
#[derive(Clone, Debug)]
pub struct S3ObjectStore {
    client: Client,
    bucket: String,
    part_size: usize,
    limits: StoreLimits,
}

impl S3ObjectStore {
    /// Builds the client from the SDK's credential chain. No request is sent.
    pub async fn connect(config: S3Config) -> Self {
        let http = aws_smithy_http_client::Builder::new()
            .tls_provider(aws_smithy_http_client::tls::Provider::Rustls(
                aws_smithy_http_client::tls::rustls_provider::CryptoMode::Ring,
            ))
            .build_https();
        let mut loader =
            aws_config::defaults(aws_config::BehaviorVersion::latest()).http_client(http);
        if let Some(region) = config.region.clone() {
            loader = loader.region(aws_config::Region::new(region));
        }
        let shared = loader.load().await;
        let mut s3 = aws_sdk_s3::config::Builder::from(&shared);
        if let Some(endpoint) = &config.endpoint {
            s3 = s3.endpoint_url(endpoint).force_path_style(true);
        }
        Self::from_client(Client::from_conf(s3.build()), config)
    }

    /// Over a client the caller built; `region` and `endpoint` are then the
    /// client's, and those of `config` are ignored.
    #[must_use]
    pub fn from_client(client: Client, config: S3Config) -> Self {
        Self {
            client,
            bucket: config.bucket,
            part_size: config.part_size.max(MIN_PART),
            limits: config.limits,
        }
    }

    /// Reads up to `max` bytes, short only at the end of the stream.
    async fn read_up_to(body: &mut ByteReader, max: usize) -> StorageResult<Vec<u8>> {
        let mut buffer = Vec::new();
        body.take(max as u64).read_to_end(&mut buffer).await?;
        Ok(buffer)
    }

    async fn put_part(
        &self,
        key: &str,
        upload_id: &str,
        number: i32,
        bytes: Vec<u8>,
    ) -> StorageResult<String> {
        let sent = self
            .client
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .part_number(number)
            .body(ByteStream::from(bytes))
            .send()
            .await
            .map_err(refused)?;
        sent.e_tag
            .ok_or_else(|| StorageError::Backend("S3 returned no ETag for a part".into()))
    }

    async fn start(&self, key: &str, meta: &ObjectMeta) -> StorageResult<String> {
        self.client
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .content_type(&meta.content_type)
            .set_metadata(Some(meta.user_metadata.clone().into_iter().collect()))
            .send()
            .await
            .map_err(refused)?
            .upload_id
            .ok_or_else(|| StorageError::Backend("S3 returned no upload id".into()))
    }

    async fn finish(
        &self,
        key: &str,
        upload_id: &str,
        parts: Vec<CompletedPart>,
    ) -> StorageResult<()> {
        self.client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(
                CompletedMultipartUpload::builder()
                    .set_parts(Some(parts))
                    .build(),
            )
            .send()
            .await
            .map_err(refused)?;
        Ok(())
    }

    async fn abandon(&self, key: &str, upload_id: &str) -> StorageResult<()> {
        let aborted = self
            .client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .send()
            .await
            .map_err(refused);
        match aborted {
            Ok(_) | Err(StorageError::NoSuchUpload) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Streams the parts of one upload: `first` is already read, `body` is the rest.
    async fn stream_parts(
        &self,
        key: &str,
        upload_id: &str,
        first: Vec<u8>,
        body: &mut ByteReader,
    ) -> StorageResult<(u64, Vec<CompletedPart>)> {
        let max = self.limits.max_object_size;
        let (mut total, mut parts, mut bytes) = (0u64, Vec::new(), first);
        for number in 1..=MAX_PARTS {
            total += bytes.len() as u64;
            if total > max {
                return Err(StorageError::TooLarge { size: total, max });
            }
            let last = bytes.len() < self.part_size;
            let etag = self.put_part(key, upload_id, number, bytes).await?;
            parts.push(completed(number, etag));
            if last {
                return Ok((total, parts));
            }
            bytes = Self::read_up_to(body, self.part_size).await?;
            if bytes.is_empty() {
                return Ok((total, parts));
            }
        }
        Err(StorageError::TooLarge {
            size: total,
            max: self.part_size as u64 * MAX_PARTS as u64,
        })
    }
}

fn completed(number: i32, etag: String) -> CompletedPart {
    CompletedPart::builder()
        .part_number(number)
        .e_tag(etag)
        .build()
}

fn meta_of(
    content_type: Option<String>,
    length: Option<i64>,
    user: std::collections::HashMap<String, String>,
) -> ObjectMeta {
    ObjectMeta {
        content_type: content_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
        content_length: length.and_then(|n| u64::try_from(n).ok()).unwrap_or(0),
        user_metadata: user.into_iter().collect(),
    }
}

/// The HTTP status of a refusal, if the server answered at all.
fn status_of<E>(error: &SdkError<E, aws_sdk_s3::config::http::HttpResponse>) -> Option<u16> {
    error.raw_response().map(|raw| raw.status().as_u16())
}

/// `bytes 0-499/1234`, refusing anything a [`ResolvedRange`] must never be.
fn parse_content_range(value: &str) -> Option<ResolvedRange> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let part = ResolvedRange {
        start: start.parse().ok()?,
        end: end.parse().ok()?,
        total: total.parse().ok()?,
    };
    (part.start <= part.end && part.end < part.total).then_some(part)
}

/// An SDK failure as the port's error. A `HEAD` refusal has no body to carry a code;
/// the SDK gives its `404` the code `NotFound`.
fn refused<E>(error: SdkError<E, aws_sdk_s3::config::http::HttpResponse>) -> StorageError
where
    E: ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    if let SdkError::ServiceError(service) = &error {
        match service.err().code() {
            Some("NoSuchUpload") => return StorageError::NoSuchUpload,
            Some("NoSuchKey" | "NotFound") => return StorageError::NotFound,
            // The rest is a failure, a missing bucket included: that is configuration,
            // not a missing object.
            _ => {}
        }
    }
    StorageError::Backend(format!("S3: {}", DisplayErrorContext(&error)).into())
}

#[async_trait]
impl ObjectStore for S3ObjectStore {
    async fn put(
        &self,
        scope: Option<&Scope>,
        key: &str,
        mut body: ByteReader,
        meta: ObjectMeta,
    ) -> StorageResult<ObjectMeta> {
        self.limits.validate_meta(&meta)?;
        let resolved = resolve_key(scope, key)?;
        let first = Self::read_up_to(&mut body, self.part_size).await?;
        let written = if first.len() < self.part_size {
            let size = first.len() as u64;
            let max = self.limits.max_object_size;
            if size > max {
                return Err(StorageError::TooLarge { size, max });
            }
            self.client
                .put_object()
                .bucket(&self.bucket)
                .key(&resolved)
                .content_type(&meta.content_type)
                .set_metadata(Some(meta.user_metadata.clone().into_iter().collect()))
                .body(ByteStream::from(first))
                .send()
                .await
                .map_err(refused)?;
            size
        } else {
            let upload = self.start(&resolved, &meta).await?;
            let sent = match self
                .stream_parts(&resolved, &upload, first, &mut body)
                .await
            {
                Ok((total, parts)) => self.finish(&resolved, &upload, parts).await.map(|()| total),
                Err(error) => Err(error),
            };
            match sent {
                Ok(total) => total,
                Err(error) => {
                    // The parts of an unfinished upload are billed until aborted. The
                    // original failure is the one worth reporting.
                    if let Err(abort) = self.abandon(&resolved, &upload).await {
                        tracing::warn!(%abort, key = %resolved, "could not abort an S3 upload");
                    }
                    return Err(error);
                }
            }
        };
        Ok(ObjectMeta {
            content_length: written,
            ..meta
        })
    }

    async fn get(
        &self,
        scope: Option<&Scope>,
        key: &str,
    ) -> StorageResult<(ObjectMeta, ByteReader)> {
        let object = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(resolve_key(scope, key)?)
            .send()
            .await
            .map_err(refused)?;
        let meta = meta_of(
            object.content_type,
            object.content_length,
            object.metadata.unwrap_or_default(),
        );
        Ok((meta, Box::pin(Box::pin(object.body.into_async_read()))))
    }

    async fn get_range(
        &self,
        scope: Option<&Scope>,
        key: &str,
        range: ByteRange,
    ) -> StorageResult<(ObjectMeta, ResolvedRange, ByteReader)> {
        // One request: `Content-Range` carries the size of the very object whose bytes
        // follow. Asking for the size first would let a replacement slip in between.
        let header = match range {
            ByteRange::From { start, end } => {
                format!(
                    "bytes={start}-{}",
                    end.map_or(String::new(), |e| e.to_string())
                )
            }
            ByteRange::Last(n) => format!("bytes=-{n}"),
        };
        let object = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(resolve_key(scope, key)?)
            .range(header)
            .send()
            .await;
        let object = match object {
            Ok(object) => object,
            Err(error) if status_of(&error) == Some(416) => {
                // Only this answer needs the size asked for separately.
                let size = self.head(scope, key).await?.content_length;
                return Err(StorageError::RangeNotSatisfiable { size });
            }
            Err(error) => return Err(refused(error)),
        };
        let part = object
            .content_range
            .as_deref()
            .and_then(parse_content_range)
            .ok_or_else(|| StorageError::Backend("S3 ignored the requested range".into()))?;
        let mut meta = meta_of(
            object.content_type,
            None,
            object.metadata.unwrap_or_default(),
        );
        meta.content_length = part.total;
        let reader: ByteReader = Box::pin(Box::pin(object.body.into_async_read()));
        Ok((meta, part, reader))
    }

    async fn head(&self, scope: Option<&Scope>, key: &str) -> StorageResult<ObjectMeta> {
        let object = self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(resolve_key(scope, key)?)
            .send()
            .await
            .map_err(refused)?;
        Ok(meta_of(
            object.content_type,
            object.content_length,
            object.metadata.unwrap_or_default(),
        ))
    }

    async fn delete(&self, scope: Option<&Scope>, key: &str) -> StorageResult<()> {
        let deleted = self
            .client
            .delete_object()
            .bucket(&self.bucket)
            .key(resolve_key(scope, key)?)
            .send()
            .await
            .map_err(refused);
        match deleted {
            Ok(_) | Err(StorageError::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn list(&self, scope: Option<&Scope>, prefix: &str) -> StorageResult<Vec<ObjectRef>> {
        let root = format!("{}/", scope_prefix(scope)?);
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(format!("{root}{prefix}"))
            .into_paginator()
            .send();
        let mut found = Vec::new();
        while let Some(page) = pages.next().await {
            for object in page.map_err(refused)?.contents.unwrap_or_default() {
                let Some(key) = object.key.as_deref().and_then(|k| k.strip_prefix(&root)) else {
                    continue;
                };
                found.push(ObjectRef {
                    key: key.to_owned(),
                    size: object.size.and_then(|n| u64::try_from(n).ok()).unwrap_or(0),
                });
            }
        }
        found.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(found)
    }

    async fn presign(
        &self,
        scope: Option<&Scope>,
        key: &str,
        verb: PresignVerb,
        ttl: Duration,
    ) -> StorageResult<PresignedUrl> {
        let resolved = resolve_key(scope, key)?;
        let expiry = PresigningConfig::expires_in(ttl.min(MAX_PRESIGN))
            .map_err(|e| StorageError::Backend(Box::new(e)))?;
        let signed = match verb {
            PresignVerb::Get => self
                .client
                .get_object()
                .bucket(&self.bucket)
                .key(resolved)
                .presigned(expiry)
                .await
                .map_err(refused)?,
            PresignVerb::Put => self
                .client
                .put_object()
                .bucket(&self.bucket)
                .key(resolved)
                .presigned(expiry)
                .await
                .map_err(refused)?,
        };
        Ok(PresignedUrl::new(signed.uri()))
    }

    async fn create_multipart(
        &self,
        scope: Option<&Scope>,
        key: &str,
        meta: ObjectMeta,
    ) -> StorageResult<MultipartUpload> {
        self.limits.validate_meta(&meta)?;
        let resolved_key = resolve_key(scope, key)?;
        let upload_id = self.start(&resolved_key, &meta).await?;
        Ok(MultipartUpload {
            upload_id,
            resolved_key,
            meta,
        })
    }

    /// The part is held in memory while it is sent, so one larger than
    /// [`S3Config::part_size`] is refused.
    async fn upload_part(
        &self,
        upload: &MultipartUpload,
        part_number: u32,
        mut body: ByteReader,
    ) -> StorageResult<PartTag> {
        let number = i32::try_from(part_number)
            .ok()
            .filter(|n| (1..=MAX_PARTS).contains(n))
            .ok_or(StorageError::InvalidKey {
                reason: "part number outside 1..=10000",
            })?;
        let bytes = Self::read_up_to(&mut body, self.part_size + 1).await?;
        if bytes.len() > self.part_size {
            return Err(StorageError::TooLarge {
                size: bytes.len() as u64,
                max: self.part_size as u64,
            });
        }
        let etag = self
            .put_part(&upload.resolved_key, &upload.upload_id, number, bytes)
            .await?;
        Ok(PartTag { part_number, etag })
    }

    /// S3 learns the total only when it assembles the parts, so an object over the
    /// limit is deleted after the fact.
    async fn complete_multipart(
        &self,
        upload: MultipartUpload,
        parts: Vec<PartTag>,
    ) -> StorageResult<ObjectMeta> {
        let parts = parts
            .into_iter()
            .map(|part| completed(i32::try_from(part.part_number).unwrap_or(0), part.etag))
            .collect();
        let key = &upload.resolved_key;
        self.finish(key, &upload.upload_id, parts).await?;
        let object = self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(refused)?;
        let size = object
            .content_length
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);
        let max = self.limits.max_object_size;
        if size > max {
            self.client
                .delete_object()
                .bucket(&self.bucket)
                .key(key)
                .send()
                .await
                .map_err(refused)?;
            return Err(StorageError::TooLarge { size, max });
        }
        Ok(ObjectMeta {
            content_length: size,
            ..upload.meta
        })
    }

    async fn abort_multipart(&self, upload: MultipartUpload) -> StorageResult<()> {
        self.abandon(&upload.resolved_key, &upload.upload_id).await
    }
}
