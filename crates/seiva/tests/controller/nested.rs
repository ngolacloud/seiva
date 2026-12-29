//! A facade that lives under a parent, `#[facade(path = "..")]`, and the check at boot
//! (ADR 0065).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::{on, MethodFilter};
use axum::Router;
use seiva::contract::{
    route_collisions, DeclaredRoute, Facade, FacadeDescriptor, MethodDescriptor, Param, Verb,
};
use seiva::http::{Ctx, Principal, Validate, ValidationError};
use seiva::openapi::{openapi_document, ApiInfo};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::routed::Never;

#[derive(Debug, Clone, Deserialize, Serialize, seiva::WireSchema)]
pub struct Size {
    pub gib: u32,
}

impl Validate for Size {
    fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub on: bool,
}

type Seen = Result<String, Never>;

// Each kind of method under a parent: those with the route of their name, and one that
// declares its own.
#[seiva::facade(version = "v2", path = "projects/{project}/disks")]
pub trait Disks {
    #[requires("disks.create")]
    async fn create(&self, ctx: &Ctx, project: String, cmd: Size) -> Seen;
    #[requires("disks.read")]
    async fn get(&self, ctx: &Ctx, project: String, disk: u64) -> Seen;
    #[requires("disks.read")]
    async fn list(&self, project: String, filter: Filter) -> Seen;
    #[requires("disks.update")]
    async fn attach(&self, project: String, cmd: Size) -> Seen;
    #[requires("disks.delete")]
    #[route(DELETE, "{disk}")]
    async fn delete(&self, project: String, disk: u64) -> Result<(), Never>;
}

#[derive(Clone)]
pub struct Service;

#[seiva::controller]
impl Disks for Service {
    async fn create(&self, _: &Ctx, a: String, b: Size) -> Seen {
        Ok(format!("create {} in {a}", b.gib))
    }
    async fn get(&self, _: &Ctx, a: String, b: u64) -> Seen {
        Ok(format!("get {b} in {a}"))
    }
    async fn list(&self, a: String, b: Filter) -> Seen {
        Ok(format!("list {} in {a}", b.on))
    }
    async fn attach(&self, a: String, b: Size) -> Seen {
        Ok(format!("attach {} in {a}", b.gib))
    }
    async fn delete(&self, a: String, b: u64) -> Result<(), Never> {
        assert_eq!((a.as_str(), b), ("acme", 7));
        Ok(())
    }
}

async fn send(verb: &str, uri: &str, body: &str, permissions: &[&str]) -> (u16, String) {
    let principal = Principal::new("ana", permissions.iter().copied());
    let request = Request::builder()
        .method(verb)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(std::sync::Arc::new(principal))
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = disks_router(Service).oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
    let text = String::from_utf8(bytes.await.unwrap().to_vec()).unwrap();
    (status, text)
}

#[tokio::test]
async fn every_method_is_served_under_the_parent() {
    let all = ["disks.create", "disks.read", "disks.update", "disks.delete"];
    let size = r#"{"gib":3}"#;
    for (verb, uri, status, seen) in [
        ("POST", "/v2/projects/acme/disks", 201, "create 3 in acme"),
        ("GET", "/v2/projects/acme/disks/7", 200, "get 7 in acme"),
        (
            "GET",
            "/v2/projects/acme/disks?on=true",
            200,
            "list true in acme",
        ),
        (
            "POST",
            "/v2/projects/acme/disks/attach",
            200,
            "attach 3 in acme",
        ),
    ] {
        let answer = send(verb, uri, size, &all).await;
        assert_eq!(answer, (status, json!(seen).to_string()), "{verb} {uri}");
    }
    let gone = send("DELETE", "/v2/projects/acme/disks/7", "", &all).await;
    assert_eq!(gone, (204, String::new()));
    // It is no longer at the plural of its name.
    assert_eq!(send("GET", "/v2/disks", "", &all).await.0, 404);
}

#[tokio::test]
async fn the_guard_covers_each_route_under_the_parent() {
    for (verb, uri, permission) in [
        ("POST", "/v2/projects/acme/disks", "disks.create"),
        ("GET", "/v2/projects/acme/disks/7", "disks.read"),
        ("GET", "/v2/projects/acme/disks", "disks.read"),
        ("POST", "/v2/projects/acme/disks/attach", "disks.update"),
        ("DELETE", "/v2/projects/acme/disks/7", "disks.delete"),
    ] {
        let (status, body) = send(verb, uri, "", &["disks.other"]).await;
        assert_eq!(status, StatusCode::FORBIDDEN.as_u16(), "{verb} {uri}");
        assert!(body.contains(permission), "{verb} {uri}: {body}");
    }
}

#[test]
fn the_document_has_the_parent_as_a_parameter_of_each_method() {
    let info = ApiInfo {
        title: "disks".into(),
        version: "1".into(),
    };
    let doc = openapi_document(info, &[DisksFacade::DESCRIPTOR]);
    let paths: Vec<&String> = doc["paths"].as_object().unwrap().keys().collect();
    assert_eq!(
        paths,
        [
            "/v2/projects/{project}/disks",
            "/v2/projects/{project}/disks/attach",
            "/v2/projects/{project}/disks/{disk}",
        ]
    );
    for item in doc["paths"].as_object().unwrap().values() {
        for operation in item.as_object().unwrap().values() {
            let first: &Value = &operation["parameters"][0];
            assert_eq!(
                (&first["name"], &first["in"]),
                (&json!("project"), &json!("path"))
            );
        }
    }
    let create = &doc["paths"]["/v2/projects/{project}/disks"]["post"];
    let body = &create["requestBody"]["content"]["application/json"]["schema"];
    assert_eq!(body["required"], json!(["gib"]));
}

/// Whether axum takes both routes in one router.
fn axum_takes(a: (Verb, &'static str), b: (Verb, &'static str)) -> bool {
    std::panic::catch_unwind(|| {
        let router = |(verb, path): (Verb, &str)| {
            let method = Method::from_bytes(verb.as_str().as_bytes()).unwrap();
            let filter = MethodFilter::try_from(method).unwrap();
            Router::<()>::new().route(&format!("/v1/xs/{path}"), on(filter, || async {}))
        };
        router(a).merge(router(b))
    })
    .is_ok()
}

/// The check at boot refuses what axum would panic on, and nothing else.
#[test]
fn the_check_at_boot_agrees_with_axum() {
    const NONE: &[Param] = &[];
    let paths = [
        "a",
        "b",
        "a/b",
        "{id}",
        "{name}",
        "{id}/a",
        "{name}/a",
        "{id}/{x}",
        "{x}/{id}",
        "a/{id}",
        "{id}/a/{x}",
    ];
    let verbs = [Verb::Get, Verb::Post, Verb::Delete];
    let routes: Vec<(Verb, &'static str)> = verbs
        .iter()
        .flat_map(|verb| paths.iter().map(|path| (*verb, *path)))
        .collect();

    // axum reports with a panic: keep the expected ones out of the output.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut wrong = Vec::new();
    let mut refused = 0;
    for a in &routes {
        for b in &routes {
            let methods: Vec<MethodDescriptor> = [a, b]
                .iter()
                .map(|(verb, path)| MethodDescriptor {
                    name: "m",
                    requires: "",
                    params: NONE,
                    output: "()",
                    route: Some(DeclaredRoute { verb: *verb, path }),
                    headers: &[],
                })
                .collect();
            let facade = FacadeDescriptor {
                name: "X",
                version: "v1",
                path: None,
                unknown_fields: seiva::contract::UnknownFields::Refuse,
                methods: Box::leak(methods.into_boxed_slice()),
            };
            let accepted = route_collisions(&[facade]).is_empty();
            refused += usize::from(!accepted);
            if accepted != axum_takes(*a, *b) {
                wrong.push(format!("{a:?} {b:?}: the check says {accepted}"));
            }
        }
    }
    std::panic::set_hook(hook);
    assert_eq!(wrong, Vec::<String>::new());
    assert!(
        refused > routes.len(),
        "both kinds of clash are in the cases"
    );
}
