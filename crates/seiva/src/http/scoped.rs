//! Permissions that depend on the parent a route lives under (ADR 0066).
//!
//! A facade with `path = "orgs/{org}/channels"` serves one person who may have a
//! different role in each organization. A [`ScopedAuthorizer`] says who that person is
//! **there**, and the guard of each route asks it before the service runs.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{FromRequestParts, RawPathParams, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Router};
use seiva_core::contract::{FacadeDescriptor, MethodDescriptor};
use seiva_core::ports::PortResult;

use crate::http::guard::{enforce, RequiredPermission};
use crate::http::problem::{problem_type, Problem, ProblemResponse};
use crate::http::request_id::RequestIdExt;
use crate::identity::Principal;

/// The parents in the path of a request: `{org}` and its value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parents(HashMap<String, String>);

impl Parents {
    /// The value of the parent `name`, as the facade's `path` calls it.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

/// Says who a caller is inside the parent that a path names.
#[async_trait]
pub trait ScopedAuthorizer: Send + Sync {
    /// The caller as they are under `parents`: the tenant, and the permissions they hold
    /// **there**. `None` when they are not a member, and the answer is then a `404`.
    ///
    /// It is asked for each guarded route of a facade with a parent, whatever the parent
    /// is called. For one that is not a tenant of yours, return `principal.clone()`, which
    /// keeps the permissions of the credential. Anything not recognized should be `None`.
    ///
    /// # Errors
    ///
    /// When the membership cannot be read. The request is refused with a `503`.
    async fn principal_in(
        &self,
        principal: &Principal,
        parents: &Parents,
    ) -> PortResult<Option<Principal>>;
}

/// Puts a [`ScopedAuthorizer`] in front of the routes of a router.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use seiva::http::{Parents, Principal, ScopedAccess, ScopedAuthorizer};
/// # use seiva_core::ports::PortResult;
/// struct Memberships;
///
/// #[async_trait::async_trait]
/// impl ScopedAuthorizer for Memberships {
///     async fn principal_in(&self, who: &Principal, parents: &Parents) -> PortResult<Option<Principal>> {
///         let Some(org) = parents.get("org") else { return Ok(None) };
///         let role: Option<Vec<String>> = None; // read it from the database
///         Ok(role.map(|permissions| Principal::in_tenant(&who.subject, org, permissions)))
///     }
/// }
///
/// # let modules = axum::Router::new();
/// let modules = ScopedAccess::new(Arc::new(Memberships)).protect(modules);
/// ```
#[derive(Clone)]
pub struct ScopedAccess(Arc<dyn ScopedAuthorizer>);

impl ScopedAccess {
    /// Asks `authorizer`.
    #[must_use]
    pub fn new(authorizer: Arc<dyn ScopedAuthorizer>) -> Self {
        Self(authorizer)
    }

    /// The router, with each generated route under a parent asking the authorizer. It
    /// covers the routes already in `router`, so call it after the modules are merged.
    pub fn protect(self, router: Router) -> Router {
        router.layer(Extension(self))
    }
}

/// On a response: the tenant the request acted in, for [`audit`](crate::http::audit()), which
/// runs before the authorizer and sees only the tenant of the credential.
#[derive(Clone)]
pub(crate) struct ActedIn(pub(crate) Option<String>);

/// What the guard of one generated route checks. For the code `#[seiva::controller]` writes.
#[doc(hidden)]
#[derive(Clone)]
pub struct RouteGuard {
    required: RequiredPermission,
    /// The names in the facade's own path. Those of the method's path are not parents.
    parents: Arc<[&'static str]>,
}

impl RouteGuard {
    /// The guard of `method`.
    #[must_use]
    pub fn new(facade: &FacadeDescriptor, method: &MethodDescriptor) -> Self {
        let parents = facade
            .path
            .unwrap_or_default()
            .split('/')
            .filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}'))
            .collect();
        Self {
            required: RequiredPermission(method.requires),
            parents,
        }
    }
}

/// [`permission_guard`](crate::http::permission_guard), after asking the
/// [`ScopedAuthorizer`] when the route has a parent and the router has one.
#[doc(hidden)]
pub async fn route_guard(
    State(guard): State<RouteGuard>,
    mut request: Request,
    next: Next,
) -> Response {
    if !guard.required.0.is_empty() && !guard.parents.is_empty() {
        if let Some(access) = request.extensions().get::<ScopedAccess>().cloned() {
            request = match access.enter(&guard.parents, request).await {
                Ok(request) => request,
                Err(refused) => return *refused,
            };
            let tenant = request.extensions().get::<Arc<Principal>>();
            let tenant = ActedIn(tenant.and_then(|principal| principal.tenant.clone()));
            let mut response = enforce(guard.required, request, next).await;
            response.extensions_mut().insert(tenant);
            return response;
        }
    }
    enforce(guard.required, request, next).await
}

impl ScopedAccess {
    /// The request with the caller as they are under its parents.
    async fn enter(
        &self,
        names: &[&'static str],
        request: Request,
    ) -> Result<Request, Box<Response>> {
        let caller = request.extensions().get::<Arc<Principal>>().cloned();
        // Nobody to ask about: the guard answers `401`.
        let Some(caller) = caller.filter(|caller| !caller.is_anonymous()) else {
            return Ok(request);
        };
        let (mut parts, body) = request.into_parts();
        let parents = RawPathParams::from_request_parts(&mut parts, &())
            .await
            .map(|params| {
                params
                    .iter()
                    .filter(|(name, _)| names.contains(name))
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect()
            });
        let problem = match parents {
            Err(_) => Problem::new(StatusCode::BAD_REQUEST, "Bad Request")
                .with_detail("the path is not valid UTF-8"),
            Ok(parents) => match self.0.principal_in(&caller, &Parents(parents)).await {
                Ok(Some(principal)) => {
                    parts.extensions.insert(Arc::new(principal));
                    return Ok(Request::from_parts(parts, body));
                }
                // The same answer as for a parent that does not exist.
                Ok(None) => Problem::not_found("the resource does not exist"),
                Err(error) => {
                    tracing::error!(%error, "the membership of a caller could not be read");
                    Problem::new(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
                        .with_detail("the authorization service failed")
                        .with_type(problem_type::AUTHENTICATION_UNAVAILABLE)
                }
            },
        };
        let problem = problem
            .with_instance(parts.uri.path().to_owned())
            .with_request_id_opt(parts.extensions.request_id());
        Err(Box::new(ProblemResponse(problem).into_response()))
    }
}
