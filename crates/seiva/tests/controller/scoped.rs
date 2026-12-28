//! Permissions checked in the parent that the path names (ADR 0066).

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use seiva::http::{Ctx, Parents, Principal, ScopedAccess, ScopedAuthorizer};
use seiva_core::ports::PortResult;
use tower::ServiceExt;

use crate::routed::Never;

#[seiva::facade(version = "v1", path = "orgs/{org}/channels")]
pub trait Channels {
    #[requires("channels.delete")]
    #[route(DELETE, "{id}")]
    async fn delete(&self, ctx: &Ctx, org: String, id: u64) -> Result<String, Never>;
    #[public]
    #[route(GET, "{id}/title")]
    async fn title(&self, ctx: &Ctx, org: String, id: u64) -> Result<String, Never>;
}

// No parent in its own path, so its `{org}` is not one.
#[seiva::facade(version = "v1")]
pub trait Orgs {
    #[requires("orgs.read")]
    #[route(GET, "{org}/profile")]
    async fn profile(&self, ctx: &Ctx, org: String) -> Result<String, Never>;
}

#[derive(Clone)]
pub struct Service;

fn seen(ctx: &Ctx, org: &str) -> Result<String, Never> {
    Ok(format!("{} {:?} in {org}", ctx.subject(), ctx.tenant()))
}

#[seiva::controller]
impl Channels for Service {
    async fn delete(&self, ctx: &Ctx, org: String, _id: u64) -> Result<String, Never> {
        seen(ctx, &org)
    }
    async fn title(&self, ctx: &Ctx, org: String, _id: u64) -> Result<String, Never> {
        seen(ctx, &org)
    }
}

#[seiva::controller]
impl Orgs for Service {
    async fn profile(&self, ctx: &Ctx, org: String) -> Result<String, Never> {
        seen(ctx, &org)
    }
}

/// Ana runs `a`, only reads in `b`, and is not in any other.
struct Memberships;

#[async_trait::async_trait]
impl ScopedAuthorizer for Memberships {
    async fn principal_in(
        &self,
        who: &Principal,
        parents: &Parents,
    ) -> PortResult<Option<Principal>> {
        assert_eq!(parents.get("id"), None, "the id of the method is no parent");
        let permissions = match parents.get("org") {
            Some("a b") => "channels.delete",
            Some("b") => "channels.read",
            Some("down") => return Err("the database is away".into()),
            _ => return Ok(None),
        };
        let org = parents.get("org").unwrap();
        Ok(Some(Principal::in_tenant(&who.subject, org, [permissions])))
    }
}

async fn send(scoped: bool, who: Option<Principal>, verb: &str, uri: &str) -> (u16, String) {
    let mut app: Router = channels_router(Service).merge(orgs_router(Service));
    if scoped {
        app = ScopedAccess::new(Arc::new(Memberships)).protect(app);
    }
    let mut request = Request::builder().method(verb).uri(uri);
    if let Some(who) = who {
        request = request.extension(Arc::new(who));
    }
    let response = app.oneshot(request.body(Body::empty()).unwrap()).await;
    let response = response.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    (status, String::from_utf8(bytes.unwrap().to_vec()).unwrap())
}

/// The credential says `home`, and that she may delete.
fn ana() -> Option<Principal> {
    let permissions = ["channels.delete", "orgs.read"];
    Some(Principal::in_tenant("ana", "home", permissions))
}

#[tokio::test]
async fn the_permission_is_the_one_held_in_the_parent() {
    let (status, body) = send(true, ana(), "DELETE", "/v1/orgs/a%20b/channels/1").await;
    assert_eq!(
        (status, body.as_str()),
        (200, r#""ana Some(\"a b\") in a b""#)
    );
    // The credential has the permission, and it does not count here.
    assert_eq!(
        send(true, ana(), "DELETE", "/v1/orgs/b/channels/1").await.0,
        403
    );
    let (status, body) = send(true, ana(), "DELETE", "/v1/orgs/c/channels/1").await;
    assert_eq!(status, 404);
    assert!(!body.contains("channels.delete"), "{body}");
}

#[tokio::test]
async fn it_refuses_when_it_cannot_tell() {
    let (status, body) = send(true, ana(), "DELETE", "/v1/orgs/down/channels/1").await;
    assert_eq!(status, 503);
    assert!(!body.contains("database"), "{body}");
    let bad = send(true, ana(), "DELETE", "/v1/orgs/%FF/channels/1").await;
    assert_eq!(bad.0, 400);
    let nobody = send(true, None, "DELETE", "/v1/orgs/a%20b/channels/1").await;
    assert_eq!(nobody.0, 401);
}

#[tokio::test]
async fn other_routes_keep_the_rule_of_the_credential() {
    let home = r#""ana Some(\"home\") in c""#;
    for (scoped, verb, uri) in [
        (false, "DELETE", "/v1/orgs/c/channels/1"),
        (true, "GET", "/v1/orgs/c/channels/1/title"),
        (true, "GET", "/v1/orgs/c/profile"),
    ] {
        let answer = send(scoped, ana(), verb, uri).await;
        assert_eq!((answer.0, answer.1.as_str()), (200, home), "{verb} {uri}");
    }
}
