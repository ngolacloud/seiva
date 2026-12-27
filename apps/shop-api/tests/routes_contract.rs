//! The routes of the examples, as they are published and as they are served
//! (ADR 0065, step 1).
//!
//! `ROUTES` was recorded before the route rule moved to one function, so it says that
//! the move changed no route. The second test compares the two sides that must agree:
//! what `/openapi.json` publishes and what the generated controllers answer.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{MatchedPath, Request};
use axum::http::StatusCode;
use axum::middleware::{from_fn, Next};
use axum::response::Response;
use seiva::contract::{registered_facades, Facade, FacadeDescriptor};
use seiva::http::Principal;
use seiva::openapi::{openapi_document, ApiInfo};
use tower::ServiceExt;

/// `VERB path status input` for each operation; the input is `body`, or the name of
/// each parameter with where it comes from.
const ROUTES: &[&str] = &[
    "GET /v1/bookmarks 200",
    "GET /v1/catalogs 200",
    "GET /v1/catalogs/{id} 200 path:id",
    "GET /v1/notifications 200",
    "GET /v1/orders 200",
    "GET /v1/orders/{id} 200 path:id",
    "GET /v1/payments/{id} 200 path:id",
    "GET /v1/polls 200",
    "POST /v1/accounts/create_user 200 body",
    "POST /v1/accounts/get_user 200 body",
    "POST /v1/bookmarks 201 body",
    "POST /v1/catalogs/add_product 200 body",
    "POST /v1/inventories/available 200 body",
    "POST /v1/inventories/receive 200 body",
    "POST /v1/inventories/reserve 200 body",
    "POST /v1/notes 201 body",
    "POST /v1/notifications/send 200 body",
    "POST /v1/orders/place 200 body",
    "POST /v1/payments/charge 200 body",
    "POST /v1/polls/add_choice 200 body",
    "POST /v1/polls/ask 200 body",
    "POST /v1/polls/detail 200 body",
    "POST /v1/polls/results 200 body",
    "POST /v1/polls/vote 200 body",
];

const VERBS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// The facades with a generated controller, mounted by [`served`].
const SERVED: [&str; 7] = [
    "Accounts",
    "Bookmarks",
    "Catalog",
    "Inventory",
    "Notifications",
    "Orders",
    "Payments",
];

fn facades() -> Vec<FacadeDescriptor> {
    // Naming them links the two facades that no router here brings in.
    let _linked = (
        notes_facade::NotesFacade::DESCRIPTOR,
        polls_facade::PollsFacade::DESCRIPTOR,
    );
    registered_facades()
}

fn document(facades: &[FacadeDescriptor]) -> serde_json::Value {
    let info = ApiInfo {
        title: "examples".into(),
        version: "1".into(),
    };
    openapi_document(info, facades)
}

/// Every operation of the document: verb, path and the operation object.
fn operations(doc: &serde_json::Value) -> Vec<(String, String, serde_json::Value)> {
    let mut found = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (verb, operation) in item.as_object().unwrap() {
            found.push((verb.to_uppercase(), path.clone(), operation.clone()));
        }
    }
    found
}

/// Every module that has a generated controller, in one router.
fn served() -> axum::Router {
    use bookmarks::infrastructure as bk;
    let accounts =
        accounts_interface::accounts_router(accounts_interface::AccountsController::new(
            accounts_infrastructure::InMemoryCredentialRepository::new(),
        ));
    let bookmarks =
        bookmarks::interface::bookmarks_router(bookmarks::interface::BookmarksController::new(
            bk::InMemoryRecordRepository::new(),
            bk::CounterIdGenerator::default(),
            bk::DirectUnitOfWork,
            bk::LoggingEventPublisher,
        ));
    shop_api::build_app()
        .router
        .merge(accounts)
        .merge(bookmarks)
}

#[test]
fn the_examples_publish_the_routes_they_always_had() {
    let mut routes: Vec<String> = operations(&document(&facades()))
        .into_iter()
        .map(|(verb, path, operation)| {
            let success = operation["responses"]
                .as_object()
                .unwrap()
                .keys()
                .find(|status| status.starts_with('2'))
                .unwrap()
                .clone();
            let mut line = format!("{verb} {path} {success}");
            if operation.get("requestBody").is_some() {
                line.push_str(" body");
            }
            for parameter in operation["parameters"].as_array().into_iter().flatten() {
                line.push_str(&format!(
                    " {}:{}",
                    parameter["in"].as_str().unwrap(),
                    parameter["name"].as_str().unwrap()
                ));
            }
            line
        })
        .collect();
    routes.sort();
    assert_eq!(routes, ROUTES, "\n{routes:#?}");
}

/// Sends each verb to every path a facade could answer on, and reads from axum the
/// route that took it. What answers must be exactly what the document publishes.
#[tokio::test]
async fn the_routes_served_are_the_routes_published() {
    let facades: Vec<FacadeDescriptor> = facades()
        .into_iter()
        .filter(|facade| SERVED.contains(&facade.name))
        .collect();
    assert_eq!(facades.len(), SERVED.len());

    let published: BTreeSet<(String, String)> = operations(&document(&facades))
        .into_iter()
        .map(|(verb, path, _)| (verb, path))
        .collect();

    // The candidates do not come from the document, so a route it forgot is found too.
    let mut candidates = BTreeSet::new();
    for facade in &facades {
        let base = format!("/{}/{}", facade.version, facade.resource_segment());
        candidates.insert(format!("{base}/1"));
        for method in facade.methods {
            candidates.insert(format!("{base}/{}", method.name));
            candidates.insert(format!("{base}/1/{}", method.name));
        }
        candidates.insert(base);
    }

    /// Puts the route axum matched on the response.
    async fn name_the_route(request: Request, next: Next) -> Response {
        let matched = request.extensions().get::<MatchedPath>().cloned();
        let mut response = next.run(request).await;
        response.extensions_mut().insert(matched);
        response
    }
    let router = served().layer(from_fn(name_the_route));

    // The guard answers before axum's own `405`, so a caller that lacks a permission
    // could not tell a route from another verb on its path. This one holds them all:
    // the token for the shop, the principal for the two modules mounted beside it.
    let principal = Arc::new(Principal::in_tenant(
        "tester",
        "demo",
        facades
            .iter()
            .flat_map(|facade| facade.methods)
            .map(|method| method.requires),
    ));

    let mut answered = BTreeSet::new();
    for path in &candidates {
        for verb in VERBS {
            let request = Request::builder()
                .method(verb)
                .uri(path)
                .header("authorization", "Bearer shop-token")
                .extension(Arc::clone(&principal))
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            let matched = response.extensions().get::<Option<MatchedPath>>().unwrap();
            if let Some(matched) = matched {
                if response.status() != StatusCode::METHOD_NOT_ALLOWED {
                    answered.insert((verb.to_owned(), matched.as_str().to_owned()));
                }
            }
        }
    }
    assert_eq!(answered, published);
}
