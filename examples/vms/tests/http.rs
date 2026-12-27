//! The module over HTTP: the five verbs under a parent, who may reach what, and the
//! routes served against the routes published (ADR 0065).

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use seiva_core::testing::{InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator};
use seiva_core::wire::Principal;
use serde_json::{json, Value};
use tower::ServiceExt;
use vms::application::VmService;
use vms::infrastructure::{InMemoryVmRepository, KnownProjects};
use vms::interface::{openapi, vms_router, VmsController};

const ALL: [&str; 4] = ["vms.create", "vms.read", "vms.update", "vms.delete"];

/// The composition root of the test. `acme` has two projects, and `zeta` has one with a
/// name that `acme` uses too.
fn app() -> Router {
    vms_router(VmsController::new(VmService {
        projects: KnownProjects::new(&[("acme", "web"), ("acme", "db"), ("zeta", "web")]),
        repository: InMemoryVmRepository::default(),
        ids: SequenceIdGenerator::new(),
        uow: InMemoryUnitOfWork::new(),
        events: RecordingEventPublisher::new(),
    }))
}

async fn send(
    app: &Router,
    caller: &Principal,
    verb: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(verb)
        .uri(uri)
        .extension(Arc::new(caller.clone()));
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = app.clone().oneshot(request.body(body).unwrap()).await;
    let response = response.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
    let bytes = bytes.await.unwrap();
    if bytes.is_empty() {
        return (status, Value::Null);
    }
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn the_five_verbs_work_under_the_project() {
    let (app, ana) = (app(), Principal::in_tenant("ana", "acme", ALL));
    let vms = "/v1/projects/web/vms";

    let new = json!({"name": "a", "cpus": 2});
    let (status, vm) = send(&app, &ana, "POST", vms, Some(new)).await;
    assert_eq!(status, StatusCode::CREATED);
    let made =
        json!({"id": "1", "project": "web", "name": "a", "cpus": 2, "note": null, "tags": []});
    assert_eq!(vm, made);

    let one = "/v1/projects/web/vms/1";
    let (status, vm) = send(&app, &ana, "GET", one, None).await;
    assert_eq!((status, &vm), (StatusCode::OK, &made));

    // A field left out stays, a value is stored, and `null` clears.
    let edit = json!({"cpus": 4, "note": "db"});
    let (status, vm) = send(&app, &ana, "PATCH", one, Some(edit)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&vm["name"], &vm["cpus"], &vm["note"]),
        (&json!("a"), &json!(4), &json!("db"))
    );
    let (_, vm) = send(&app, &ana, "PATCH", one, Some(json!({"name": "b"}))).await;
    assert_eq!((&vm["name"], &vm["note"]), (&json!("b"), &json!("db")));
    let (_, vm) = send(&app, &ana, "PATCH", one, Some(json!({"note": null}))).await;
    assert_eq!((&vm["name"], &vm["note"]), (&json!("b"), &Value::Null));

    // `PUT` gives the whole set.
    let tags = "/v1/projects/web/vms/1/tags";
    for set in [json!(["x", "y"]), json!(["y"])] {
        let (status, vm) = send(&app, &ana, "PUT", tags, Some(json!({"tags": set}))).await;
        assert_eq!((status, &vm["tags"]), (StatusCode::OK, &set));
    }
    for (query, found) in [("", 1), ("?tag=y", 1), ("?tag=x", 0)] {
        let (status, list) = send(&app, &ana, "GET", &format!("{vms}{query}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["items"].as_array().unwrap().len(), found, "{query}");
    }

    let gone = send(&app, &ana, "DELETE", one, None).await;
    assert_eq!(gone, (StatusCode::NO_CONTENT, Value::Null));
    assert_eq!(
        send(&app, &ana, "GET", one, None).await.0,
        StatusCode::NOT_FOUND
    );
}

/// Each operation on the VM 1 of the project `project`, and the two on the project.
fn operations(project: &str, id: &str) -> Vec<(&'static str, String, Option<Value>)> {
    let vms = format!("/v1/projects/{project}/vms");
    vec![
        ("POST", vms.clone(), Some(json!({"name": "b", "cpus": 1}))),
        ("GET", vms.clone(), None),
        ("GET", format!("{vms}/{id}"), None),
        (
            "PATCH",
            format!("{vms}/{id}"),
            Some(json!({"name": "stolen"})),
        ),
        (
            "PUT",
            format!("{vms}/{id}/tags"),
            Some(json!({"tags": ["stolen"]})),
        ),
        ("DELETE", format!("{vms}/{id}"), None),
    ]
}

/// What a caller can compare between two refusals: all of it but the path it sent.
fn refusal((status, mut body): (StatusCode, Value)) -> (StatusCode, Value) {
    let problem = body.as_object_mut().unwrap();
    problem.remove("instance");
    (status, body)
}

#[tokio::test]
async fn a_caller_of_another_tenant_gets_the_404_of_what_does_not_exist() {
    let app = app();
    let ana = Principal::in_tenant("ana", "acme", ALL);
    // Every permission, in another tenant.
    let zeca = Principal::in_tenant("zeca", "zeta", ALL);
    for project in ["web", "db"] {
        let uri = format!("/v1/projects/{project}/vms");
        let new = json!({"name": "a", "cpus": 2});
        let (status, _) = send(&app, &ana, "POST", &uri, Some(new)).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    // `db` is a project of `acme` only, and nobody has `none`. The answers are the same.
    for ((verb, uri, body), (_, unknown, _)) in operations("db", "2")
        .into_iter()
        .zip(operations("none", "2"))
    {
        let theirs = refusal(send(&app, &zeca, verb, &uri, body.clone()).await);
        assert_eq!(theirs.0, StatusCode::NOT_FOUND, "{verb} {uri}");
        let nothing = refusal(send(&app, &zeca, verb, &unknown, body).await);
        assert_eq!(theirs, nothing, "{verb} {uri} tells that it exists");
    }

    // Both have a project `web`: the name is right, and the VM is still not theirs.
    for ((verb, uri, body), (_, unknown, _)) in operations("web", "1")
        .into_iter()
        .zip(operations("web", "99"))
        .skip(2)
    {
        let theirs = refusal(send(&app, &zeca, verb, &uri, body.clone()).await);
        assert_eq!(theirs.0, StatusCode::NOT_FOUND, "{verb} {uri}");
        assert_eq!(
            theirs,
            refusal(send(&app, &zeca, verb, &unknown, body).await)
        );
    }
    let (_, list) = send(&app, &zeca, "GET", "/v1/projects/web/vms", None).await;
    assert_eq!(list, json!({"items": []}));

    // A VM is not reached through another project of its own tenant either.
    let (status, _) = send(&app, &ana, "GET", "/v1/projects/db/vms/1", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Nothing changed.
    for (project, id) in [("web", 1), ("db", 2)] {
        let uri = format!("/v1/projects/{project}/vms");
        let (_, list) = send(&app, &ana, "GET", &uri, None).await;
        let vm = json!({"id": id.to_string(), "project": project, "name": "a", "cpus": 2, "note": null, "tags": []});
        assert_eq!(list, json!({"items": [vm]}));
    }
}

#[tokio::test]
async fn a_caller_with_no_tenant_or_without_the_permission_is_refused() {
    let app = app();
    let nobody = Principal::new("root", ALL);
    let needs = [
        "vms.create",
        "vms.read",
        "vms.read",
        "vms.update",
        "vms.update",
        "vms.delete",
    ];
    for ((verb, uri, body), needed) in operations("web", "1").into_iter().zip(needs) {
        let (status, _) = send(&app, &nobody, verb, &uri, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{verb} {uri} with no tenant");
        let others = ALL.into_iter().filter(|permission| *permission != needed);
        let ana = Principal::in_tenant("ana", "acme", others);
        let (status, _) = send(&app, &ana, verb, &uri, body).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{verb} {uri} without {needed}"
        );
    }
}

#[tokio::test]
async fn a_bad_value_is_refused_where_it_is_read() {
    let (app, ana) = (app(), Principal::in_tenant("ana", "acme", ALL));
    let vms = "/v1/projects/web/vms";
    let new = json!({"name": "a", "cpus": 2});
    send(&app, &ana, "POST", vms, Some(new)).await;
    let one = "/v1/projects/web/vms/1";
    for (verb, uri, body, expected) in [
        ("GET", "/v1/projects/web/vms/abc", None, 400),
        ("POST", vms, Some(json!({"name": " ", "cpus": 1})), 422),
        ("POST", vms, Some(json!({"name": "a", "cpus": 0})), 422),
        ("PATCH", one, Some(json!({"note": ""})), 422),
        ("PATCH", one, Some(json!({"owner": "zeca"})), 422),
        (
            "PUT",
            "/v1/projects/web/vms/1/tags",
            Some(json!({"tags": [""]})),
            422,
        ),
    ] {
        let (status, _) = send(&app, &ana, verb, uri, body).await;
        assert_eq!(status, expected, "{verb} {uri}");
    }
}

/// Sends the five verbs to every path of the module and some near them. What answers is
/// what the document publishes.
#[tokio::test]
async fn the_routes_served_are_the_routes_published() {
    let doc = openapi();
    let mut published = BTreeSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for verb in item.as_object().unwrap().keys() {
            published.insert(format!("{} {path}", verb.to_uppercase()));
        }
    }

    // Written here and not read from the document, so that a route it forgot is found.
    let vms = "/v1/projects/{project}/vms";
    let paths = [
        "/v1/vms".to_owned(),
        "/v1/projects/{project}".to_owned(),
        vms.to_owned(),
        format!("{vms}/{{vm}}"),
        format!("{vms}/{{vm}}/tags"),
        format!("{vms}/{{vm}}/update"),
    ];
    let (app, ana) = (app(), Principal::in_tenant("ana", "acme", ALL));
    let mut served = BTreeSet::new();
    for path in &paths {
        let uri = path.replace("{project}", "web").replace("{vm}", "1");
        for verb in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            let request = Request::builder().method(verb).uri(&uri);
            let request = request.extension(Arc::new(ana.clone()));
            let response = app.clone().oneshot(request.body(Body::empty()).unwrap());
            let response = response.await.unwrap();
            // A route of the module answers a problem or JSON. A path nobody serves
            // answers `404` with nothing, and another verb `405`.
            let known = response.headers().contains_key("content-type")
                || response.status() == StatusCode::NO_CONTENT;
            if known && response.status() != StatusCode::METHOD_NOT_ALLOWED {
                served.insert(format!("{verb} {path}"));
            }
        }
    }
    assert_eq!(served, published);
    assert_eq!(served.len(), 6);
}
