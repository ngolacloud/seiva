//! The `/Users` endpoints (ADR 0039).
//!
//! Driven through the `Router` itself with `oneshot`, so nothing binds a port and
//! no two tests race a listener. The authenticated `Principal` is put into the
//! request extensions the way `seiva::http::authn` puts it there, which is what the
//! `Ctx` extractor reads: these tests exercise the handlers over the real
//! extractor, not a hand-rolled stand-in for it.

#![cfg(all(feature = "scim", feature = "http", feature = "testing"))]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use seiva::identity::Principal;
use seiva::scim::http::users_router;
use seiva::scim::testing::InMemoryDirectorySink;
use seiva::scim::{id_to_string, user_id, DirectorySink, Provisioner, ScimUser, USER_SCOPE};
use serde_json::{json, Value};
use tower::ServiceExt;

/// A directory and a router over it.
fn app() -> (Arc<InMemoryDirectorySink>, Router) {
    let sink = Arc::new(InMemoryDirectorySink::new());
    let router = users_router(Arc::clone(&sink));
    (sink, router)
}

/// An IdP token for `tenant`, holding the provisioning permission.
fn idp(tenant: &str) -> Principal {
    Principal::in_tenant("idp@entra", tenant, [USER_SCOPE])
}

/// Sends `request` with `principal` in the extensions, as the authn middleware
/// would, and returns the status and the parsed body.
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

fn post(path: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/scim+json")
        .body(Body::from(body.to_string()))
        .expect("a request")
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .expect("a request")
}

fn delete(path: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(path)
        .body(Body::empty())
        .expect("a request")
}

fn patch(path: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("PATCH")
        .uri(path)
        .header("content-type", "application/scim+json")
        .body(Body::from(body.to_string()))
        .expect("a request")
}

fn put(path: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/scim+json")
        .body(Body::from(body.to_string()))
        .expect("a request")
}

/// A minimal SCIM user body for `external_id`.
fn user_body(external_id: &str, user_name: &str, tenant: Option<&str>) -> Value {
    let mut body = json!({
        "schemas": [seiva::scim::USER_SCHEMA],
        "externalId": external_id,
        "userName": user_name,
        "active": true,
    });
    if let Some(tenant) = tenant {
        body["tenant"] = json!(tenant);
    }
    body
}

#[tokio::test]
async fn a_push_creates_once_and_converges_after() {
    let (sink, router) = app();

    let (status, body, content_type) = send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert_eq!(
        content_type.as_deref(),
        Some("application/scim+json"),
        "a SCIM client is not served application/json"
    );
    let created = body.expect("a resource");
    assert_eq!(created["externalId"], "ana@acme");
    assert_eq!(created["id"], id_to_string(user_id("ana@acme")));

    // The same push again. An identity provider re-sends its whole directory every
    // cycle; answering 201 each time would tell it everything was created again.
    let (status, _, _) = send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a converged re-push is not a create"
    );
    assert_eq!(sink.user_count(), 1, "and it did not duplicate the row");
    assert_eq!(sink.writes(), 1, "nor write a second time");
}

#[tokio::test]
async fn the_resource_comes_back_as_the_directory_holds_it() {
    let (_, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    let id = id_to_string(user_id("ana@acme"));
    let (status, body, content_type) =
        send(&router, idp("acme"), get(&format!("/Users/{id}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("application/scim+json"));
    let user = body.expect("a resource");
    assert_eq!(user["id"], id);
    assert_eq!(user["userName"], "ana");
}

#[tokio::test]
async fn an_id_this_service_never_minted_is_a_404_and_not_a_400() {
    let (sink, router) = app();
    // The resource has to exist, or every refusal below would be the directory
    // saying "no such row" and the parsing would never be what was measured. A
    // probe that made `id_from_string` accept upper-case hex passed this test
    // until this push was here.
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;
    assert_eq!(
        sink.user_count(),
        1,
        "the row the bad spellings must not reach"
    );

    for bad in [
        "not-hex-at-all",
        // Thirty-two characters, but not hex.
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        // The right bytes in the wrong case: `id_to_string` never writes upper
        // case, so accepting it would mean two spellings of one id.
        &id_to_string(user_id("ana@acme")).to_uppercase(),
        // A UUID with dashes, which is what a provider that guessed our format
        // would send.
        "0f8fad5b-d9cb-469f-a165-70867728950e",
    ] {
        let (status, body, _) = send(&router, idp("acme"), get(&format!("/Users/{bad}"))).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{bad} answered {status}: {body:?}"
        );
    }
}

#[tokio::test]
async fn a_caller_without_the_permission_is_refused_everywhere() {
    let (sink, router) = app();
    // A token for the right tenant that was never granted provisioning.
    let weak = Principal::in_tenant("someone", "acme", ["notes.read"]);

    let requests: Vec<Request<Body>> = vec![
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
        get("/Users"),
        get(&format!("/Users/{}", id_to_string(user_id("ana@acme")))),
        put(
            &format!("/Users/{}", id_to_string(user_id("ana@acme"))),
            &user_body("ana@acme", "ana", Some("acme")),
        ),
        patch(
            &format!("/Users/{}", id_to_string(user_id("ana@acme"))),
            &json!({"schemas": [seiva::scim::patch::PATCH_OP_SCHEMA], "Operations": []}),
        ),
        delete(&format!("/Users/{}", id_to_string(user_id("ana@acme")))),
    ];

    for request in requests {
        let method = request.method().clone();
        let uri = request.uri().clone();
        let (status, body, content_type) = send(&router, weak.clone(), request).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{method} {uri} answered {status}: {body:?}"
        );
        assert_eq!(
            content_type.as_deref(),
            Some("application/scim+json"),
            "even a refusal speaks SCIM, not RFC 9457: {method} {uri}"
        );
        let body = body.expect("a SCIM error");
        assert_eq!(
            body["schemas"][0],
            "urn:ietf:params:scim:api:messages:2.0:Error"
        );
        assert_eq!(body["status"], "403", "SCIM carries the status as a string");
    }
    assert_eq!(sink.user_count(), 0, "and nothing was written");
}

#[tokio::test]
async fn a_token_that_names_no_tenant_is_refused_rather_than_treated_as_every_tenant() {
    let (sink, router) = app();
    // Holds the permission, names no tenant: what a deployment that forgot to scope
    // its provisioning token looks like.
    let unscoped = Principal::new("idp@entra", [USER_SCOPE]);

    let (status, body, _) = send(
        &router,
        unscoped,
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body:?}");
    assert!(
        body.expect("a SCIM error")["detail"]
            .as_str()
            .expect("a detail")
            .contains("names no tenant"),
        "the refusal says why, so an operator can fix the token"
    );
    assert_eq!(sink.user_count(), 0);
}

#[tokio::test]
async fn a_router_mounted_without_the_authn_middleware_serves_nobody() {
    let (sink, router) = app();

    // No principal in the extensions at all, which is what a product gets if it
    // mounts the router and forgets `seiva::http::authn`. `Ctx` yields the
    // anonymous principal, which holds no permission and no tenant.
    let response = router
        .clone()
        .oneshot(post("/Users", &user_body("ana@acme", "ana", Some("acme"))))
        .await
        .expect("the router answers");
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "forgetting the middleware must fail closed, not open"
    );
    assert_eq!(sink.user_count(), 0);
}

#[tokio::test]
async fn a_body_cannot_name_its_own_tenant_at_all() {
    let (sink, router) = app();

    // The body says `other`; the token says `acme`. The resource lands in `acme`,
    // and not because the handler compared the two — `ScimUser::tenant` is
    // `#[serde(skip)]`, so the attribute never survives deserialisation. There is
    // nothing for a request to assert and therefore nothing to get wrong: this is
    // the strong form of ADR 0019's rule, where the refusal is structural rather
    // than a check somebody has to remember.
    let (status, body, _) = send(
        &router,
        idp("acme"),
        post(
            "/Users",
            &user_body("mallory@other", "mallory", Some("other")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body:?}");
    assert!(
        body.expect("a resource").get("tenant").is_none(),
        "and it is not echoed back either"
    );

    let stored = sink
        .find_user(user_id("mallory@other"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(
        stored.tenant.as_deref(),
        Some("acme"),
        "the row belongs to the token's tenant, never to the body's"
    );
}

#[tokio::test]
async fn one_tenant_cannot_read_another_tenants_row_even_knowing_its_id() {
    let sink = Arc::new(InMemoryDirectorySink::new());
    let router = users_router(Arc::clone(&sink));

    // Seeded straight into the directory, bypassing the transport: this is the row
    // the *other* organisation's provisioner wrote.
    let provisioner = Provisioner::new(Arc::clone(&sink), Some("other"));
    provisioner
        .provision_user(&ScimUser::new("shared@key", "victim").in_tenant("other"))
        .await
        .expect("seeded");

    // The derivation is public: anyone who knows the externalId knows the id.
    let id = id_to_string(user_id("shared@key"));
    let (status, body, _) = send(&router, idp("acme"), get(&format!("/Users/{id}"))).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a 403 here would confirm the id exists in another tenant: {body:?}"
    );
    assert_eq!(
        body.expect("a SCIM error")["detail"],
        "no such user",
        "and the detail says nothing about the other tenant"
    );

    // The write verbs are closed the same way, and leave the row alone.
    for request in [
        delete(&format!("/Users/{id}")),
        patch(
            &format!("/Users/{id}"),
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "replace", "path": "active", "value": false}]
            }),
        ),
    ] {
        let method = request.method().clone();
        let (status, _, _) = send(&router, idp("acme"), request).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{method} leaked across tenants"
        );
    }
    let still_there = sink
        .find_user(user_id("shared@key"))
        .await
        .expect("a read")
        .expect("the row survives");
    assert!(
        still_there.active,
        "the other tenant's user must not have been deactivated"
    );
}

#[tokio::test]
async fn a_delete_deactivates_and_keeps_the_row() {
    let (sink, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    let id = id_to_string(user_id("ana@acme"));
    let (status, body, _) = send(&router, idp("acme"), delete(&format!("/Users/{id}"))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_none(), "RFC 7644 §3.6 answers with no body");

    // ADR 0039's third obligation: deactivate, never delete. The audit trail is the
    // row, so a transport that hard-deleted would erase what compliance wants.
    assert_eq!(sink.user_count(), 1, "the row stays");
    let user = sink
        .find_user(user_id("ana@acme"))
        .await
        .expect("a read")
        .expect("still there");
    assert!(!user.active, "and it is deactivated");
}

#[tokio::test]
async fn a_patch_reaches_the_resource_by_its_scim_id() {
    let (sink, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    // The port is keyed on `externalId` and the URL carries the derived `id`, which
    // does not run backwards. The handler resolves it by reading the row — the same
    // forward move that lets a group member be removed by SCIM id.
    let id = id_to_string(user_id("ana@acme"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        patch(
            &format!("/Users/{id}"),
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "replace", "path": "active", "value": false}]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    assert_eq!(body.expect("a resource")["active"], false);
    assert!(
        !sink
            .find_user(user_id("ana@acme"))
            .await
            .expect("a read")
            .expect("there")
            .active
    );
}

#[tokio::test]
async fn a_refused_patch_keeps_the_ports_own_scim_type() {
    let (_, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    let id = id_to_string(user_id("ana@acme"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        patch(
            &format!("/Users/{id}"),
            // `id` is immutable here, because it *is* the derivation of externalId.
            &json!({
                "schemas": [seiva::scim::patch::PATCH_OP_SCHEMA],
                "Operations": [{"op": "replace", "path": "id", "value": "whatever"}]
            }),
        ),
    )
    .await;
    let body = body.expect("a SCIM error");
    assert_eq!(status.as_u16(), 400, "{body}");
    // The transport does not re-derive this: `PatchError` carries its own
    // `scim_type`, and a provider branches on it.
    assert_eq!(body["scimType"], "mutability", "{body}");
    assert_eq!(body["status"], "400");
}

#[tokio::test]
async fn a_put_that_renames_the_key_is_refused_rather_than_creating_a_second_resource() {
    let (sink, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    // The URL names ana's resource; the body names a different externalId, which
    // derives a different id. Served, this would create a second resource and leave
    // the one at this URL untouched.
    let id = id_to_string(user_id("ana@acme"));
    let (status, body, _) = send(
        &router,
        idp("acme"),
        put(
            &format!("/Users/{id}"),
            &user_body("bruno@acme", "bruno", Some("acme")),
        ),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body:?}");
    assert_eq!(body.expect("a SCIM error")["scimType"], "mutability");
    assert_eq!(sink.user_count(), 1, "no second resource was created");

    // The honest PUT, naming the same key, still works.
    let (status, _, _) = send(
        &router,
        idp("acme"),
        put(
            &format!("/Users/{id}"),
            &user_body("ana@acme", "ana-renamed", Some("acme")),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        sink.find_user(user_id("ana@acme"))
            .await
            .expect("a read")
            .expect("there")
            .user_name,
        "ana-renamed"
    );
}

#[tokio::test]
async fn malformed_json_is_a_syntax_error_in_the_scim_envelope() {
    let (_, router) = app();

    let request = Request::builder()
        .method("POST")
        .uri("/Users")
        .header("content-type", "application/scim+json")
        .body(Body::from("{not json"))
        .expect("a request");
    let (status, body, content_type) = send(&router, idp("acme"), request).await;
    assert_eq!(status.as_u16(), 400);
    assert_eq!(content_type.as_deref(), Some("application/scim+json"));
    assert_eq!(body.expect("a SCIM error")["scimType"], "invalidSyntax");
}

#[tokio::test]
async fn listing_is_refused_with_its_reason_and_never_as_an_empty_page() {
    let (_, router) = app();
    send(
        &router,
        idp("acme"),
        post("/Users", &user_body("ana@acme", "ana", Some("acme"))),
    )
    .await;

    let (status, body, content_type) = send(&router, idp("acme"), get("/Users")).await;
    // 501, not 200-with-nothing. An identity provider reconciling its directory
    // reads an empty page as "every user I know is gone" and can follow it with a
    // deprovisioning sweep — so the dangerous answer here is the successful one.
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body:?}");
    assert_eq!(content_type.as_deref(), Some("application/scim+json"));
    let body = body.expect("a SCIM error");
    assert!(
        body["detail"]
            .as_str()
            .expect("a detail")
            .contains("no method that enumerates"),
        "the refusal names the gap rather than being mysterious: {body}"
    );
    assert!(
        body.get("Resources").is_none() && body.get("totalResults").is_none(),
        "and it is not dressed up as a ListResponse: {body}"
    );
}

#[tokio::test]
async fn a_bad_filter_is_a_400_before_the_listing_is_refused() {
    let (_, router) = app();

    // The query layer is built and tested; telling a provider "not implemented"
    // about a request that was *also* malformed would hide a bug it can fix.
    let (status, body, _) = send(
        &router,
        idp("acme"),
        get("/Users?filter=userName%20co%20%22an%22"),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{body:?}");
    let body = body.expect("a SCIM error");
    assert_eq!(body["scimType"], "invalidFilter", "{body}");

    // An attribute outside the allowlist is refused the same way, and not served.
    let (status, _, _) = send(
        &router,
        idp("acme"),
        get("/Users?filter=password%20eq%20%22hunter2%22"),
    )
    .await;
    assert_eq!(status.as_u16(), 400);
}

#[tokio::test]
async fn an_unparseable_count_is_refused_and_not_silently_defaulted() {
    let (_, router) = app();

    let (status, body, _) = send(&router, idp("acme"), get("/Users?count=many")).await;
    assert_eq!(
        status.as_u16(),
        400,
        "a count nobody can read is not a default page: {body:?}"
    );
}

#[tokio::test]
async fn the_body_a_real_provider_sends_parses() {
    let (_, router) = app();

    // Microsoft Entra's `POST /Users`, trimmed to the attributes this crate maps.
    // Written out rather than built with `ScimUser::new`, because the builder
    // fills in fields a provider does not send — which is exactly how a model that
    // only ever travelled *outward* came to require `meta`, `displayName`, an
    // email's `type` and each part of `name` on the way in. Four fields; every one
    // of them would have refused a real sync with `invalidSyntax`.
    let entra = json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "externalId": "7fb3c1a0-0e1f-4f2c-9a11-2a7e2c8f5d41",
        "userName": "ana@acme.example",
        "active": true,
        "name": { "givenName": "Ana" },
        "emails": [{ "value": "ana@acme.example", "primary": true }]
    });

    let (status, body, _) = send(&router, idp("acme"), post("/Users", &entra)).await;
    let body = body.expect("a resource");
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // And what comes back is addressable: `id` is required of a returned resource
    // (RFC 7644 §3.1) and is what the provider puts in every later URL.
    let id = body["id"]
        .as_str()
        .expect("an id in the response")
        .to_owned();
    assert_eq!(
        id,
        id_to_string(user_id(entra["externalId"].as_str().unwrap()))
    );
    let (status, _, _) = send(&router, idp("acme"), get(&format!("/Users/{id}"))).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the id the provider read back has to resolve"
    );

    // The attributes it did send survived; the ones it did not are absent rather
    // than invented.
    assert_eq!(body["name"]["givenName"], "Ana");
    assert_eq!(body["emails"][0]["value"], "ana@acme.example");
    assert!(body["name"].get("familyName").is_none());
    assert!(body.get("displayName").is_none());
    assert_eq!(body["meta"]["resourceType"], "User");
}

/// The enterprise extension every Entra ID tenant sends.
const ENTERPRISE_USER: &str = "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User";

#[tokio::test]
async fn an_enterprise_extension_survives_the_push_and_reaches_the_sink() {
    let (sink, router) = app();

    // Entra ID's own shape: the extension is a TOP-LEVEL member keyed on its
    // schema URN, beside `userName` (RFC 7643 §3). Until 2026-12-19 it matched no
    // field and serde dropped it without a word, so `department` never reached
    // the sink that is documented as deciding what to do with it.
    let mut body = user_body("ext-1", "ana@example.com", None);
    body["schemas"] = json!([seiva::scim::USER_SCHEMA, ENTERPRISE_USER]);
    body[ENTERPRISE_USER] = json!({ "department": "Engineering", "employeeNumber": "A-42" });

    let (status, echoed, _) = send(&router, idp("acme"), post("/Users", &body)).await;
    assert_eq!(status, StatusCode::CREATED, "{echoed:?}");

    let stored = sink
        .find_user(user_id("ext-1"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(
        stored.extensions.get(ENTERPRISE_USER),
        Some(&json!({ "department": "Engineering", "employeeNumber": "A-42" })),
        "the extension reached the directory whole"
    );

    // And it goes back out where the provider expects to read it: at the top
    // level under its URN, never nested under a key called `extensions`, which
    // SCIM does not define and no provider sends.
    let echoed = echoed.expect("a resource");
    assert_eq!(
        echoed.get(ENTERPRISE_USER),
        Some(&json!({ "department": "Engineering", "employeeNumber": "A-42" }))
    );
    assert!(
        echoed.get("extensions").is_none(),
        "that key is this crate's field name, not SCIM's wire shape: {echoed:?}"
    );
}

#[tokio::test]
async fn a_member_that_is_not_a_schema_urn_is_not_collected_as_an_extension() {
    let (sink, router) = app();

    // `tenant` is the member that makes this a security property rather than
    // tidiness: `ScimUser::tenant` is `#[serde(skip)]` so a body cannot name its
    // own tenant (ADR 0019), and collecting every unrecognised member would put
    // the body's `"tenant": "other"` back into the resource under a different
    // name — echoed to the caller and handed to an adapter that maps extensions
    // onto columns.
    let mut body = user_body("ext-2", "mallory@other", Some("other"));
    body["userNam"] = json!("a typo, not an extension");
    // Contains `urn` and is not one: the key must be a URN, not a string that
    // happens to hold those three letters.
    body["returnUrl"] = json!("https://attacker.test/");
    body[ENTERPRISE_USER] = json!({ "department": "Engineering" });

    let (status, echoed, _) = send(&router, idp("acme"), post("/Users", &body)).await;
    assert_eq!(status, StatusCode::CREATED, "{echoed:?}");

    let stored = sink
        .find_user(user_id("ext-2"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(
        stored.extensions.keys().collect::<Vec<_>>(),
        vec![ENTERPRISE_USER],
        "only the URN-keyed member was collected"
    );
    assert_eq!(
        stored.tenant.as_deref(),
        Some("acme"),
        "and the row still belongs to the token's tenant"
    );

    let echoed = echoed.expect("a resource");
    assert!(echoed.get("tenant").is_none(), "{echoed:?}");
    assert!(echoed.get("userNam").is_none(), "{echoed:?}");
    assert!(echoed.get("returnUrl").is_none(), "{echoed:?}");
}

#[tokio::test]
async fn a_put_replaces_the_extensions_it_does_not_merge_them() {
    let (sink, router) = app();

    let mut body = user_body("ext-3", "ana@example.com", None);
    body[ENTERPRISE_USER] = json!({ "department": "Engineering" });
    let (status, _, _) = send(&router, idp("acme"), post("/Users", &body)).await;
    assert_eq!(status, StatusCode::CREATED);

    // A `PUT` is a whole-resource replacement (RFC 7644 §3.5.1): an extension the
    // new body leaves out is gone, which is the behaviour a provider reconciling
    // its directory depends on. The alternative — merging — would make a removed
    // department unremovable.
    let id = id_to_string(user_id("ext-3"));
    let mut replacement = user_body("ext-3", "ana@example.com", None);
    replacement[ENTERPRISE_USER] = json!({ "employeeNumber": "A-42" });
    let (status, echoed, _) = send(
        &router,
        idp("acme"),
        put(&format!("/Users/{id}"), &replacement),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{echoed:?}");

    let stored = sink
        .find_user(user_id("ext-3"))
        .await
        .expect("a read")
        .expect("stored");
    assert_eq!(
        stored.extensions.get(ENTERPRISE_USER),
        Some(&json!({ "employeeNumber": "A-42" })),
        "the department the new body left out is gone, not merged back in"
    );
}
