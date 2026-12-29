//! What an API that was already published needs to keep: the `Location` of a `201` (ADR 0065),
//! and body fields that the DTO does not declare (ADR 0068).

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use seiva::contract::{Facade, FacadeDescriptor};
use seiva::http::{Validate, ValidationError};
use seiva::openapi::{openapi_document, ApiInfo};
use seiva::WireSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::routed::Never;

#[derive(Deserialize, Serialize, WireSchema)]
pub struct Channel {
    slug: String,
    logo: Option<Logo>,
    strict: Option<Strict>,
}

#[derive(Deserialize, Serialize, WireSchema)]
#[serde(deny_unknown_fields)]
pub struct Strict {
    n: u8,
}

#[derive(Deserialize, Serialize, WireSchema)]
pub struct Logo {
    url: String,
}

impl Validate for Channel {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.slug == "bad" {
            return Err(ValidationError::new("a bad slug"));
        }
        Ok(())
    }
}

#[derive(Serialize, WireSchema)]
pub struct Numbered {
    id: u128,
}

/// A published API: it ignores what it does not know.
#[seiva::facade(
    version = "api",
    path = "orgs/{org}/channels",
    unknown_fields = "ignore"
)]
pub trait Channels {
    #[public]
    async fn create(&self, org: String, cmd: Channel) -> Result<Channel, Never>;
    #[public]
    async fn get(&self, org: String, slug: String) -> Result<Channel, Never>;
}

/// Generated ids have 128 bits. This one keeps the default for unknown fields.
#[seiva::facade(version = "v1")]
pub trait Counters {
    #[public]
    async fn create(&self, cmd: Channel) -> Result<Numbered, Never>;
    #[public]
    async fn get(&self, id: u128) -> Result<Numbered, Never>;
    #[public]
    async fn reset(&self, cmd: Channel) -> Result<Numbered, Never>;
}

/// The answer may have no `code`, and `create` still works.
#[seiva::facade(version = "v1")]
pub trait Drafts {
    #[public]
    async fn create(&self, cmd: Channel) -> Result<Draft, Never>;
    #[public]
    async fn get(&self, code: String) -> Result<Draft, Never>;
}

#[derive(Serialize, WireSchema)]
pub struct Draft {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    code: String,
    ready: bool,
}

#[derive(Clone)]
pub struct Service;

#[seiva::controller]
impl Channels for Service {
    async fn create(&self, _org: String, cmd: Channel) -> Result<Channel, Never> {
        Ok(cmd)
    }
    async fn get(&self, _org: String, slug: String) -> Result<Channel, Never> {
        Ok(Channel {
            slug,
            logo: None,
            strict: None,
        })
    }
}

#[seiva::controller]
impl Counters for Service {
    async fn create(&self, _cmd: Channel) -> Result<Numbered, Never> {
        Ok(Numbered { id: u128::MAX })
    }
    async fn get(&self, id: u128) -> Result<Numbered, Never> {
        Ok(Numbered { id })
    }
    async fn reset(&self, _cmd: Channel) -> Result<Numbered, Never> {
        Ok(Numbered { id: 1 })
    }
}

#[seiva::controller]
impl Drafts for Service {
    async fn create(&self, cmd: Channel) -> Result<Draft, Never> {
        Ok(Draft {
            code: cmd.slug,
            ready: false,
        })
    }
    async fn get(&self, code: String) -> Result<Draft, Never> {
        Ok(Draft { code, ready: false })
    }
}

async fn post(app: Router, path: &str, body: Value) -> (u16, Option<String>, Value) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let location = response.headers().get("location");
    let location = location.map(|value| value.to_str().unwrap().to_owned());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
    let body = serde_json::from_slice(&bytes.await.unwrap()).unwrap();
    (status, location, body)
}

fn slug(slug: &str) -> Value {
    json!({ "slug": slug })
}

#[tokio::test]
async fn the_location_of_a_201_leads_to_what_was_created() {
    // Nested, as a product mounts it under a prefix.
    let app = Router::new().nest("/tv", channels_router(Service));
    for (name, segment) in [("rtp", "rtp"), ("a/b?c é", "a%2Fb%3Fc%20%C3%A9")] {
        let (status, location, _) =
            post(app.clone(), "/tv/api/orgs/o%201/channels", slug(name)).await;
        let expected = format!("/tv/api/orgs/o%201/channels/{segment}");
        assert_eq!((status, location.as_deref()), (201, Some(&*expected)));
        let read = Request::get(expected).body(Body::empty()).unwrap();
        let read = app.clone().oneshot(read).await.unwrap();
        let bytes = axum::body::to_bytes(read.into_body(), usize::MAX).await;
        let read: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert_eq!(read["slug"], name);
    }
    let (_, location, _) = post(counters_router(Service), "/v1/counters", slug("x")).await;
    let expected = format!("/v1/counters/{}", u128::MAX);
    assert_eq!(location, Some(expected));
}

#[tokio::test]
async fn there_is_no_location_when_nothing_names_what_was_created() {
    for name in ["", ".", ".."] {
        let (status, location, _) = post(drafts_router(Service), "/v1/drafts", slug(name)).await;
        assert_eq!((status, location), (201, None), "{name:?}");
    }
    let app = counters_router(Service);
    let (status, location, _) = post(app, "/v1/counters/reset", slug("x")).await;
    assert_eq!((status, location), (200, None));
}

#[test]
fn the_document_promises_only_a_location_that_is_always_sent() {
    let created = |facade: FacadeDescriptor, path: &str| {
        let info = ApiInfo {
            title: "t".into(),
            version: "1".into(),
        };
        let document = openapi_document(info, &[facade]);
        document["paths"][path]["post"]["responses"]["201"].clone()
    };
    let channels = created(ChannelsFacade::DESCRIPTOR, "/api/orgs/{org}/channels");
    let format = &channels["headers"]["Location"]["schema"]["format"];
    assert_eq!(format, "uri-reference", "{channels}");
    let drafts = created(DraftsFacade::DESCRIPTOR, "/v1/drafts");
    assert_eq!(drafts["description"], "Created");
    assert!(drafts.get("headers").is_none(), "{drafts}");
}

#[tokio::test]
async fn a_published_api_goes_on_ignoring_what_it_does_not_know() {
    let sent = json!({ "slug": "rtp", "new": 1, "logo": { "url": "u", "alt": "a" } });
    let path = "/api/orgs/a/channels";
    let (status, _, body) = post(channels_router(Service), path, sent.clone()).await;
    let kept = json!({ "slug": "rtp", "logo": { "url": "u" }, "strict": null });
    assert_eq!((status, body), (201, kept));
    // It is still validated, and still has to fit. A DTO that refuses by itself still does.
    let strict = json!({ "slug": "x", "strict": { "n": 1, "m": 2 } });
    for wrong in [
        slug("bad"),
        json!({ "slug": 1 }),
        json!({ "slugg": "x" }),
        strict,
    ] {
        let (status, _, body) = post(channels_router(Service), path, wrong).await;
        assert_eq!(status, 422, "{body}");
    }
    // The default is to refuse.
    let (status, _, body) = post(counters_router(Service), "/v1/counters", sent).await;
    assert_eq!(
        (status, &body["type"]),
        (422, &json!("urn:seiva:unknown-field"))
    );
}

#[test]
fn a_location_never_names_another_host() {
    let of = |path: &str| {
        let request = Request::post(path).body(Body::empty()).unwrap();
        seiva::http::args::Incoming::new(request).location(Some("id"))
    };
    assert!(of("//evil.example/v1/drafts").is_none());
    assert!(of("/\\evil.example/v1/drafts").is_none());
    assert!(of("/v1/drafts").is_some());
}
