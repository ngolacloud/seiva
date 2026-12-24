//! The `/Groups` endpoints (ADR 0039).
//!
//! The same shape as `users_transport.rs`, driven through the `Router` with
//! `oneshot`. What differs is the member object: SCIM names a member by its
//! `id`, which is the one-way derivation of an `externalId`, so every body here
//! is written the way a provider writes it rather than the way the internal model
//! holds it.

#![cfg(all(feature = "scim", feature = "http", feature = "testing"))]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use seiva::identity::Principal;
use seiva::scim::http::{groups_router, users_router};
use seiva::scim::testing::InMemoryDirectorySink;
use seiva::scim::{
    group_id, id_to_string, user_id, DirectorySink, Provisioner, ScimUser, GROUP_SCOPE, USER_SCOPE,
};
use serde_json::{json, Value};
use tower::ServiceExt;

/// A directory and both routers over it, since a group body names users.
fn app() -> (Arc<InMemoryDirectorySink>, Router) {
    let sink = Arc::new(InMemoryDirectorySink::new());
    let router = Router::new()
        .merge(users_router(Arc::clone(&sink)))
        .merge(groups_router(Arc::clone(&sink)));
    (sink, router)
}

/// An IdP token holding both provisioning scopes.
fn idp(tenant: &str) -> Principal {
    Principal::in_tenant("idp@entra", tenant, [USER_SCOPE, GROUP_SCOPE])
}

async fn send(
    router: &Router,
    principal: Principal,
    mut request: Request<Body>,
) -> (StatusCode, Option<Value>, Option<String>) {
    request.extensions_mut().insert(Arc::new(principal));
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let content_type = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    let body = if bytes.is_empty() {
        None
    } else {
        Some(serde_json::from_slice(&bytes).expect("the body is JSON"))
    };
    (status, body, content_type)
}

fn with_body(method: &str, path: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/scim+json")
        .body(Body::from(body.to_string()))
        .expect("a request")
}

fn bare(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("a request")
}

fn user_body(external_id: &str, user_name: &str) -> Value {
    json!({
        "schemas": [seiva::scim::USER_SCHEMA],
        "externalId": external_id,
        "userName": user_name,
        "active": true,
    })
}

/// Pushes a user through the transport and returns the `id` it read back — which
/// is exactly what a provider then puts in a group's `members`.
async fn push_user(router: &Router, tenant: &str, external_id: &str, user_name: &str) -> String {
    let (status, body, _) = send(
        router,
        idp(tenant),
        with_body("POST", "/Users", &user_body(external_id, user_name)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    body.expect("a resource")["id"]
        .as_str()
        .expect("an id")
        .to_owned()
}

#[tokio::test]
async fn the_group_body_a_real_provider_sends_parses_and_converges() {
    let (sink, router) = app();
    let ana = push_user(&router, "acme", "ana@acme", "ana").await;

    // Entra's own `POST /Groups`: members named by `value`, with a `display` this
    // crate stores nothing about. The model's own `ScimMember` carries an
    // `externalId`, which the spec's member object does not have at all — measured
    // as `missing field externalId` before the wire shape existed.
    let entra = json!({
        "schemas": [seiva::scim::GROUP_SCHEMA],
        "externalId": "b2d1-engineering",
        "displayName": "Engineering",
        "members": [{ "value": ana, "display": "Ana" }]
    });

    let (status, body, content_type) =
        send(&router, idp("acme"), with_body("POST", "/Groups", &entra)).await;
    let body = body.expect("a resource");
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(content_type.as_deref(), Some("application/scim+json"));
    assert_eq!(body["id"], id_to_string(group_id("b2d1-engineering")));

    // The member resolved to a key the port can index, and comes back in the
    // spec's shape rather than the model's.
    assert_eq!(body["members"][0]["value"], ana, "{body}");
    assert!(
        body["members"][0].get("externalId").is_none(),
        "the wire member is {{value}}, not {{externalId}}: {body}"
    );
    let stored = sink
        .find_group(group_id("b2d1-engineering"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(stored.members[0].external_id, "ana@acme");

    // The same push again converges.
    let (status, _, _) = send(&router, idp("acme"), with_body("POST", "/Groups", &entra)).await;
    assert_eq!(status, StatusCode::OK, "a re-push is not a create");
    assert_eq!(sink.group_count(), 1);
}

#[tokio::test]
async fn a_product_may_still_name_a_member_by_its_external_id() {
    let (sink, router) = app();
    push_user(&router, "acme", "ana@acme", "ana").await;

    // What a product pushing through `Provisioner` already writes. It needs no
    // resolution, so it is accepted even for a user the directory does not hold
    // yet — the key is the thing, and the sync converges on re-push.
    let body = json!({
        "schemas": [seiva::scim::GROUP_SCHEMA],
        "externalId": "b2d1-engineering",
        "displayName": "Engineering",
        "members": [{ "externalId": "ana@acme" }, { "externalId": "nobody@acme" }]
    });
    let (status, _, _) = send(&router, idp("acme"), with_body("POST", "/Groups", &body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let stored = sink
        .find_group(group_id("b2d1-engineering"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(stored.members.len(), 2);
}

#[tokio::test]
async fn a_member_the_directory_does_not_hold_is_refused_and_not_invented() {
    let (sink, router) = app();

    // A well-formed id for a user nobody provisioned: an out-of-order sync, or a
    // member of another tenant. The derivation does not run backwards, so there is
    // nothing to resolve it to — and inventing an `externalId` would create a
    // second, orphaned identity.
    let orphan = id_to_string(user_id("never-provisioned@acme"));
    let body = json!({
        "schemas": [seiva::scim::GROUP_SCHEMA],
        "externalId": "b2d1-engineering",
        "displayName": "Engineering",
        "members": [{ "value": orphan }]
    });
    let (status, body, _) = send(&router, idp("acme"), with_body("POST", "/Groups", &body)).await;
    let body = body.expect("a SCIM error");
    assert_eq!(status.as_u16(), 400, "{body}");
    assert_eq!(body["scimType"], "invalidValue");
    assert!(
        body["detail"]
            .as_str()
            .expect("a detail")
            .contains("Provision the user before the group"),
        "the refusal tells the provider what to do: {body}"
    );
    assert_eq!(
        sink.group_count(),
        0,
        "and no half-synced group was written"
    );
}

#[tokio::test]
async fn a_member_of_another_tenant_cannot_be_pulled_into_a_group() {
    let (sink, router) = app();

    // Seeded past the transport: another organisation's user.
    let theirs = Provisioner::new(Arc::clone(&sink), Some("other"));
    theirs
        .provision_user(&ScimUser::new("mallory@other", "mallory").in_tenant("other"))
        .await
        .expect("seeded");

    // The derivation is public, so `acme` can name the id — but not use it.
    let body = json!({
        "schemas": [seiva::scim::GROUP_SCHEMA],
        "externalId": "b2d1-engineering",
        "displayName": "Engineering",
        "members": [{ "value": id_to_string(user_id("mallory@other")) }]
    });
    let (status, body, _) = send(&router, idp("acme"), with_body("POST", "/Groups", &body)).await;
    let body = body.expect("a SCIM error");
    assert_eq!(status.as_u16(), 400, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .expect("a detail")
            .contains("not a user of this tenant"),
        "{body}"
    );
    assert_eq!(sink.group_count(), 0);
}

#[tokio::test]
async fn a_member_with_neither_key_is_refused() {
    let (_, router) = app();

    let body = json!({
        "schemas": [seiva::scim::GROUP_SCHEMA],
        "externalId": "b2d1-engineering",
        "displayName": "Engineering",
        "members": [{ "display": "Ana" }]
    });
    let (status, body, _) = send(&router, idp("acme"), with_body("POST", "/Groups", &body)).await;
    assert_eq!(status.as_u16(), 400);
    assert_eq!(
        body.expect("a SCIM error")["detail"],
        "a member carries neither `value` nor `externalId`"
    );
}

#[tokio::test]
async fn the_group_comes_back_by_its_id() {
    let (_, router) = app();
    let ana = push_user(&router, "acme", "ana@acme", "ana").await;
    send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
                "members": [{ "value": ana }]
            }),
        ),
    )
    .await;

    let id = id_to_string(group_id("b2d1-engineering"));
    let (status, body, _) = send(&router, idp("acme"), bare("GET", &format!("/Groups/{id}"))).await;
    assert_eq!(status, StatusCode::OK);
    let body = body.expect("a resource");
    assert_eq!(body["id"], id);
    assert_eq!(body["displayName"], "Engineering");
    assert_eq!(body["members"][0]["value"], ana);
}

#[tokio::test]
async fn an_empty_group_omits_members_rather_than_sending_null() {
    let (_, router) = app();
    let (status, body, _) = send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-empty",
                "displayName": "Empty",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let body = body.expect("a resource");
    assert!(
        body.get("members").is_none(),
        "an absent attribute is not a null one: {body}"
    );
}

#[tokio::test]
async fn a_membership_change_arrives_as_a_patch() {
    let (sink, router) = app();
    let ana = push_user(&router, "acme", "ana@acme", "ana").await;
    let bruno = push_user(&router, "acme", "bruno@acme", "bruno").await;
    send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
                "members": [{ "value": ana }, { "value": bruno }]
            }),
        ),
    )
    .await;

    // Removal by SCIM `id` works, because matching runs the derivation forward over
    // the members the group already holds — which is the asymmetry ADR 0039
    // records.
    let id = id_to_string(group_id("b2d1-engineering"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        with_body(
            "PATCH",
            &format!("/Groups/{id}"),
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "remove", "path": format!("members[value eq \"{bruno}\"]")}]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    let stored = sink
        .find_group(group_id("b2d1-engineering"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(stored.members.len(), 1, "bruno is out");
    assert_eq!(stored.members[0].external_id, "ana@acme");
}

#[tokio::test]
async fn adding_a_member_by_scim_id_through_patch_is_still_refused() {
    let (_, router) = app();
    let ana = push_user(&router, "acme", "ana@acme", "ana").await;
    send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
            }),
        ),
    )
    .await;

    // The whole-resource push can resolve a member by reading it; `PATCH … add`
    // goes through the patch parser, which cannot, and which refuses rather than
    // guesses. The transport does not paper over that: the two paths disagree, and
    // ADR 0039 records the disagreement as the owner's call.
    let id = id_to_string(group_id("b2d1-engineering"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        with_body(
            "PATCH",
            &format!("/Groups/{id}"),
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "add", "path": "members", "value": [{"value": ana}]}]
            }),
        ),
    )
    .await;
    let body = body.expect("a SCIM error");
    assert_eq!(status.as_u16(), 400, "{body}");
    assert_eq!(body["scimType"], "invalidValue", "{body}");
}

#[tokio::test]
async fn a_put_that_renames_the_key_is_refused() {
    let (sink, router) = app();
    send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
            }),
        ),
    )
    .await;

    let id = id_to_string(group_id("b2d1-engineering"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        with_body(
            "PUT",
            &format!("/Groups/{id}"),
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-something-else",
                "displayName": "Engineering",
            }),
        ),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body:?}");
    assert_eq!(body.expect("a SCIM error")["scimType"], "mutability");
    assert_eq!(sink.group_count(), 1, "no second group was created");

    // The honest PUT renames the display name and keeps the key.
    let (status, _, _) = send(
        &router,
        idp("acme"),
        with_body(
            "PUT",
            &format!("/Groups/{id}"),
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Platform",
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        sink.find_group(group_id("b2d1-engineering"))
            .await
            .expect("a read")
            .expect("there")
            .display_name,
        "Platform"
    );
}

#[tokio::test]
async fn deleting_a_group_is_refused_rather_than_answered_204() {
    let (sink, router) = app();
    send(
        &router,
        idp("acme"),
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
            }),
        ),
    )
    .await;

    // `204` is the dangerous answer: a provider told the group is gone stops
    // sending it, and an operator then sees a group the directory still holds with
    // every member it had.
    let id = id_to_string(group_id("b2d1-engineering"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        bare("DELETE", &format!("/Groups/{id}")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body:?}");
    assert!(
        body.expect("a SCIM error")["detail"]
            .as_str()
            .expect("a detail")
            .contains("no group removal"),
        "the refusal names the gap"
    );
    assert_eq!(sink.group_count(), 1, "and the group is still there");
}

#[tokio::test]
async fn listing_groups_is_refused_with_its_reason() {
    let (_, router) = app();

    let (status, body, _) = send(&router, idp("acme"), bare("GET", "/Groups")).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body:?}");
    let body = body.expect("a SCIM error");
    assert!(body["detail"]
        .as_str()
        .expect("a detail")
        .contains("no method that enumerates"));
    assert!(
        body.get("Resources").is_none(),
        "not dressed up as a ListResponse: {body}"
    );
}

#[tokio::test]
async fn a_bad_group_filter_is_a_400_before_the_501() {
    let (_, router) = app();

    // `displayName` is filterable on a group; `userName` is not, and this is where
    // the group endpoint has to use `ResourceKind::Group` rather than `User`.
    let (status, body, _) = send(
        &router,
        idp("acme"),
        bare("GET", "/Groups?filter=userName%20eq%20%22ana%22"),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body:?}");
    assert_eq!(body.expect("a SCIM error")["scimType"], "invalidFilter");

    // And the one that *is* filterable gets as far as the 501.
    let (status, _, _) = send(
        &router,
        idp("acme"),
        bare("GET", "/Groups?filter=displayName%20eq%20%22Engineering%22"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn the_group_scope_is_its_own_and_not_the_user_one() {
    let (sink, router) = app();

    // A token given only the user scope, which is a thing a product does: an IdP
    // that provisions people but not groups.
    let users_only = Principal::in_tenant("idp@entra", "acme", [USER_SCOPE]);
    for request in [
        with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
            }),
        ),
        bare("GET", "/Groups"),
        bare(
            "GET",
            &format!("/Groups/{}", id_to_string(group_id("b2d1-engineering"))),
        ),
        bare(
            "DELETE",
            &format!("/Groups/{}", id_to_string(group_id("b2d1-engineering"))),
        ),
    ] {
        let method = request.method().clone();
        let uri = request.uri().clone();
        let (status, body, content_type) = send(&router, users_only.clone(), request).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {uri} answered {status}: {body:?}"
        );
        assert_eq!(content_type.as_deref(), Some("application/scim+json"));
    }
    assert_eq!(sink.group_count(), 0);

    // And the user endpoints still work for that same token, so the refusal is the
    // scope and not the router.
    let (status, _, _) = send(
        &router,
        users_only,
        with_body("POST", "/Users", &user_body("ana@acme", "ana")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn one_tenant_cannot_reach_another_tenants_group() {
    let (sink, router) = app();
    let theirs = Provisioner::new(Arc::clone(&sink), Some("other"));
    theirs
        .provision_group(
            &seiva::scim::ScimGroup::new("shared-key", "Theirs")
                .in_tenant("other")
                .with_member("mallory@other"),
        )
        .await
        .expect("seeded");

    let id = id_to_string(group_id("shared-key"));
    for request in [
        bare("GET", &format!("/Groups/{id}")),
        with_body(
            "PATCH",
            &format!("/Groups/{id}"),
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "replace", "path": "displayName", "value": "Mine now"}]
            }),
        ),
    ] {
        let method = request.method().clone();
        let (status, body, _) = send(&router, idp("acme"), request).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{method} leaked across tenants: {body:?}"
        );
        assert_eq!(
            body.expect("a SCIM error")["detail"],
            "no such group",
            "and says nothing about the other tenant"
        );
    }
    assert_eq!(
        sink.find_group(group_id("shared-key"))
            .await
            .expect("a read")
            .expect("there")
            .display_name,
        "Theirs",
        "the other tenant's group was not renamed"
    );
}

#[tokio::test]
async fn a_router_mounted_without_the_authn_middleware_serves_no_groups() {
    let (sink, router) = app();

    let response = router
        .clone()
        .oneshot(with_body(
            "POST",
            "/Groups",
            &json!({
                "schemas": [seiva::scim::GROUP_SCHEMA],
                "externalId": "b2d1-engineering",
                "displayName": "Engineering",
            }),
        ))
        .await
        .expect("the router answers");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(sink.group_count(), 0);
}
