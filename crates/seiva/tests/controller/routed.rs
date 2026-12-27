//! Methods that declare their verb and path with `#[route(..)]` (ADR 0065).

use std::collections::BTreeSet;

use axum::body::Body;
use axum::extract::MatchedPath;
use axum::http::{Request, StatusCode};
use axum::middleware::{from_fn, Next};
use seiva::contract::{Facade, FacadeDescriptor};
use seiva::http::{Ctx, Principal, Problem, Validate, ValidationError, PROBLEM_JSON};
use seiva::openapi::{openapi_document, ApiInfo};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

#[derive(Debug, Clone, Deserialize, Serialize, seiva::WireSchema)]
pub struct DiskSize {
    pub gib: u32,
}

impl Validate for DiskSize {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.gib == 0 {
            return Err(ValidationError::new("gib must be above 0"));
        }
        Ok(())
    }
}

/// Reads the whole path of a route with one parameter, by the name of the field.
#[derive(Debug, Clone, Deserialize)]
pub struct VmRef {
    pub id: String,
}

/// An id with a type of its own.
#[derive(Debug, Clone, Deserialize)]
pub struct DiskId(u128);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Options {
    pub force: bool,
}

#[derive(Debug)]
pub struct Never;

impl From<Never> for Problem {
    fn from(_: Never) -> Self {
        Problem::internal("never")
    }
}

/// Each answer is the arguments the method received.
type Seen = Result<String, Never>;

#[seiva::facade(version = "v1")]
pub trait Vms {
    /// The route of its name.
    #[requires("vms.create")]
    async fn create(&self, cmd: DiskSize) -> Seen;

    /// The route of its name, and a struct for the id.
    #[requires("vms.read")]
    async fn get(&self, id: VmRef) -> Seen;

    #[requires("vms.read")]
    #[route(GET, "")]
    async fn search(&self, ctx: &Ctx, options: Options) -> Seen;

    #[requires("vms.read")]
    #[route(GET, "{id}/disks/{disk}")]
    async fn disk(&self, disk: DiskId, ctx: &Ctx, id: String) -> Seen;

    #[requires("vms.update")]
    #[route(PATCH, "{id}/disks/{disk}")]
    async fn resize(&self, ctx: &Ctx, id: String, disk: u128, cmd: DiskSize) -> Seen;

    #[requires("vms.update")]
    #[route(PUT, "{id}")]
    async fn replace(&self, id: String, cmd: DiskSize) -> Seen;

    #[requires("vms.start")]
    #[route(POST, "{id}/start")]
    async fn start(&self, id: String) -> Seen;

    #[requires("vms.delete")]
    #[route(DELETE, "{id}")]
    async fn delete(&self, options: Options, id: String) -> Result<(), Never>;

    #[public]
    #[route(GET, "regions/all")]
    async fn regions(&self) -> Seen;
}

#[derive(Clone)]
pub struct Service;

// The names differ from the contract's on purpose: the route is the contract's.
#[seiva::controller]
impl Vms for Service {
    async fn create(&self, a: DiskSize) -> Seen {
        Ok(format!("create {}", a.gib))
    }
    async fn get(&self, a: VmRef) -> Seen {
        Ok(format!("get {}", a.id))
    }
    async fn search(&self, c: &Ctx, a: Options) -> Seen {
        Ok(format!("search {} by {}", a.force, c.principal().subject))
    }
    async fn disk(&self, a: DiskId, c: &Ctx, b: String) -> Seen {
        Ok(format!("disk {} of {b} by {}", a.0, c.principal().subject))
    }
    async fn resize(&self, _: &Ctx, a: String, b: u128, d: DiskSize) -> Seen {
        Ok(format!("resize {b} of {a} to {}", d.gib))
    }
    async fn replace(&self, a: String, b: DiskSize) -> Seen {
        Ok(format!("replace {a} with {}", b.gib))
    }
    async fn start(&self, a: String) -> Seen {
        Ok(format!("start {a}"))
    }
    async fn delete(&self, b: Options, a: String) -> Result<(), Never> {
        assert_eq!((a.as_str(), b.force), ("vm 1", true));
        Ok(())
    }
    async fn regions(&self) -> Seen {
        Ok("regions".to_owned())
    }
}

struct Answer {
    status: StatusCode,
    content_type: String,
    route: Option<String>,
    body: String,
}

/// Sends a request as a caller that holds `permissions`.
async fn send(verb: &str, uri: &str, body: Option<&str>, permissions: &[&str]) -> Answer {
    let app = vms_router(Service).layer(from_fn(
        |request: axum::extract::Request, next: Next| async move {
            let route = request.extensions().get::<MatchedPath>().cloned();
            let mut response = next.run(request).await;
            response.extensions_mut().insert(route);
            response
        },
    ));
    let mut request = Request::builder().method(verb).uri(uri);
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let principal = Principal::new("ana", permissions.iter().copied());
    let request = request
        .extension(std::sync::Arc::new(principal))
        .body(Body::from(body.unwrap_or_default().to_owned()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let route = response.extensions().get::<Option<MatchedPath>>();
    Answer {
        status: response.status(),
        route: route.and_then(|r| r.as_ref().map(|r| r.as_str().to_owned())),
        content_type: response
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        body: {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
            String::from_utf8(bytes.await.unwrap().to_vec()).unwrap()
        },
    }
}

const ALL: &[&str] = &[
    "vms.create",
    "vms.read",
    "vms.update",
    "vms.start",
    "vms.delete",
];

#[tokio::test]
async fn each_verb_reaches_its_method_with_its_arguments() {
    let big = u128::MAX;
    let cases = [
        (
            "POST",
            "/v1/vms",
            Some(r#"{"gib":1}"#),
            201,
            "create 1".to_owned(),
        ),
        ("GET", "/v1/vms/vm%201", None, 200, "get vm 1".to_owned()),
        (
            "GET",
            "/v1/vms?force=true",
            None,
            200,
            "search true by ana".to_owned(),
        ),
        (
            "GET",
            "/v1/vms",
            None,
            200,
            "search false by ana".to_owned(),
        ),
        (
            "GET",
            &format!("/v1/vms/a%2Fb/disks/{big}"),
            None,
            200,
            format!("disk {big} of a/b by ana"),
        ),
        (
            "PATCH",
            "/v1/vms/42/disks/7",
            Some(r#"{"gib":9}"#),
            200,
            "resize 7 of 42 to 9".to_owned(),
        ),
        (
            "PUT",
            "/v1/vms/x",
            Some(r#"{"gib":2}"#),
            200,
            "replace x with 2".to_owned(),
        ),
        ("POST", "/v1/vms/x/start", None, 200, "start x".to_owned()),
        (
            "GET",
            "/v1/vms/regions/all",
            None,
            200,
            "regions".to_owned(),
        ),
    ];
    for (verb, uri, body, status, seen) in cases {
        let answer = send(verb, uri, body, ALL).await;
        assert_eq!(
            answer.status.as_u16(),
            status,
            "{verb} {uri}: {}",
            answer.body
        );
        assert_eq!(answer.body, json!(seen).to_string(), "{verb} {uri}");
    }
}

#[tokio::test]
async fn a_success_with_no_value_is_a_204_with_no_body() {
    let answer = send("DELETE", "/v1/vms/vm%201?force=true", None, ALL).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(
        (answer.body.as_str(), answer.content_type.as_str()),
        ("", "")
    );
}

#[tokio::test]
async fn a_value_that_does_not_fit_its_type_is_a_problem() {
    for (verb, uri, body, status, names) in [
        ("GET", "/v1/vms/x/disks/seven", None, 400, "disk"),
        ("GET", "/v1/vms?force=perhaps", None, 400, "force"),
        // The path is refused before the body is looked at.
        ("PATCH", "/v1/vms/x/disks/seven", Some("{"), 400, "disk"),
        (
            "PATCH",
            "/v1/vms/x/disks/7",
            Some(r#"{"gib":0}"#),
            422,
            "gib",
        ),
        ("PUT", "/v1/vms/x", None, 415, "Content-Type"),
    ] {
        let answer = send(verb, uri, body, ALL).await;
        assert_eq!(
            answer.status.as_u16(),
            status,
            "{verb} {uri}: {}",
            answer.body
        );
        assert_eq!(answer.content_type, PROBLEM_JSON, "{verb} {uri}");
        let problem: Value = serde_json::from_str(&answer.body).unwrap();
        assert_eq!(problem["status"], status);
        assert_eq!(problem["instance"], uri.split('?').next().unwrap());
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(names), "{verb} {uri}: {detail}");
    }
}

/// The guard covers a declared route too, and speaks before anything is read.
#[tokio::test]
async fn each_route_asks_for_its_own_permission() {
    for (verb, uri, permission) in [
        ("GET", "/v1/vms/x/disks/seven", "vms.read"),
        ("PATCH", "/v1/vms/x/disks/seven", "vms.update"),
        ("PUT", "/v1/vms/x", "vms.update"),
        ("POST", "/v1/vms/x/start", "vms.start"),
        ("DELETE", "/v1/vms/x", "vms.delete"),
    ] {
        let others: Vec<&str> = ALL.iter().copied().filter(|p| *p != permission).collect();
        let answer = send(verb, uri, None, &others).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{verb} {uri}");
        assert!(
            answer.body.contains(permission),
            "{verb} {uri}: {}",
            answer.body
        );
    }
}

fn document() -> Value {
    let info = ApiInfo {
        title: "vms".into(),
        version: "1".into(),
    };
    openapi_document(info, &[VmsFacade::DESCRIPTOR])
}

#[tokio::test]
async fn the_routes_served_are_the_routes_published() {
    let mut published = BTreeSet::new();
    for (path, item) in document()["paths"].as_object().unwrap() {
        for verb in item.as_object().unwrap().keys() {
            published.insert((verb.to_uppercase(), path.clone()));
        }
    }
    let methods = VmsFacade::DESCRIPTOR.methods.len();
    assert_eq!(published.len(), methods, "{published:?}");

    let mut answered = BTreeSet::new();
    for uri in [
        "/v1/vms",
        "/v1/vms/x",
        "/v1/vms/x/start",
        "/v1/vms/x/disks",
        "/v1/vms/x/disks/7",
        "/v1/vms/regions/all",
        // Where they would be without `#[route]`.
        "/v1/vms/search",
        "/v1/vms/delete",
        "/v1/vms/resize",
    ] {
        for verb in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            // `delete` checks its arguments with a panic, so it gets the ones it expects.
            let uri = match (verb, uri) {
                (
                    "DELETE",
                    "/v1/vms/x" | "/v1/vms/search" | "/v1/vms/delete" | "/v1/vms/resize",
                ) => "/v1/vms/vm%201?force=true",
                _ => uri,
            };
            let answer = send(verb, uri, None, ALL).await;
            if let Some(route) = answer.route {
                if answer.status != StatusCode::METHOD_NOT_ALLOWED {
                    answered.insert((verb.to_owned(), route));
                }
            }
        }
    }
    assert_eq!(answered, published);
}

#[test]
fn the_document_describes_a_declared_route() {
    let doc = document();
    let resize = &doc["paths"]["/v1/vms/{id}/disks/{disk}"]["patch"];
    let parameters: Vec<_> = resize["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p["in"].as_str().unwrap()))
        .collect();
    assert_eq!(parameters, [("id", "path"), ("disk", "path")]);
    let body = &resize["requestBody"]["content"]["application/json"]["schema"];
    assert_eq!(body["required"], json!(["gib"]));
    for status in ["200", "400", "401", "403", "415", "422"] {
        assert!(resize["responses"][status].is_object(), "{status}");
    }

    let delete = &doc["paths"]["/v1/vms/{id}"]["delete"];
    assert_eq!(delete["parameters"][0]["in"], "query");
    assert_eq!(
        delete["responses"]["204"],
        json!({ "description": "No Content" })
    );
    assert!(delete["responses"].get("200").is_none());
}

/// The marker the controller reads by is the source the document publishes.
#[test]
fn the_markers_agree_with_the_resolver() {
    use seiva::contract::{method_key, ArgOf, ArgSource, FromBody, FromPath, FromQuery};
    use std::any::TypeId;

    fn source<const M: u64, const I: usize>() -> (ArgSource, &'static str)
    where
        VmsFacade: ArgOf<M, I, Source: 'static>,
    {
        let id = TypeId::of::<<VmsFacade as ArgOf<M, I>>::Source>();
        let source = if id == TypeId::of::<FromPath>() {
            ArgSource::Path
        } else if id == TypeId::of::<FromQuery>() {
            ArgSource::Query
        } else {
            assert_eq!(id, TypeId::of::<FromBody>());
            ArgSource::Body
        };
        (source, <VmsFacade as ArgOf<M, I>>::NAME)
    }
    let descriptor: FacadeDescriptor = VmsFacade::DESCRIPTOR;
    let resolved = |method: &str, index: usize| {
        let method = descriptor.method(method).unwrap();
        let route = descriptor.route(method);
        (route.sources[index], method.params[index].name)
    };
    const RESIZE: u64 = method_key("resize");
    const DISK: u64 = method_key("disk");
    const DELETE: u64 = method_key("delete");
    const CREATE: u64 = method_key("create");
    const GET: u64 = method_key("get");
    assert_eq!(source::<RESIZE, 1>(), resolved("resize", 1));
    assert_eq!(source::<RESIZE, 2>(), resolved("resize", 2));
    assert_eq!(source::<RESIZE, 3>(), resolved("resize", 3));
    assert_eq!(source::<DISK, 0>(), resolved("disk", 0));
    assert_eq!(source::<DISK, 2>(), resolved("disk", 2));
    assert_eq!(source::<DELETE, 0>(), resolved("delete", 0));
    assert_eq!(source::<CREATE, 0>(), resolved("create", 0));
    assert_eq!(source::<GET, 0>(), resolved("get", 0));
}
