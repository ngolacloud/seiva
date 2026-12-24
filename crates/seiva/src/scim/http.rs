//! The `/Users` endpoints (ADR 0039), behind the `http` feature.
//!
//! The ADR's implementation status said "No transport. `/Users` and `/Groups` do
//! not exist". This closes the `/Users` half, over the port as it stands, and
//! leaves `/Groups` to its own slice.
//!
//! Three things the handlers here do **not** decide, because the layers below
//! already decided them:
//!
//! - **Who the caller is.** The authenticated [`Principal`](seiva::http::Principal) arrives in the request
//!   extensions, put there by `seiva::http::authn`. A router mounted without that
//!   middleware sees the anonymous principal, which holds no permission and no
//!   tenant, so every route answers `403` rather than serving a stranger: the
//!   mistake of forgetting the middleware fails closed.
//! - **Which tenant.** It comes from the token, via [`Ctx::tenant`], and never from
//!   a request body. A tenant-less caller is refused outright (ADR 0019), and one
//!   `Provisioner` is built per request for that tenant, which is what
//!   [`Provisioner`]'s own documentation asks of a transport.
//! - **What the body means.** `Provisioner` and the patch parser validate; this
//!   module only renders their verdicts.
//!
//! ## SCIM errors are not RFC 9457 problems
//!
//! The rest of this framework answers errors as RFC 9457 `application/problem+json`
//! (`seiva::http::Problem`). A SCIM client must not be told that: RFC 7644 §3.12
//! defines its own envelope, carried as `application/scim+json`, with `status` as
//! a **string** and an optional `scimType` the provider is expected to branch on.
//! Microsoft Entra and Okta both read `scimType` to decide whether to retry, to
//! quarantine the resource or to flag the attribute, so a problem document would
//! turn a precise refusal into an opaque failure. Every refusal here — including
//! the authorisation ones that reach this module as a `Problem` — is rendered into
//! the SCIM envelope instead.

use std::sync::Arc;

use crate::http::{require_permission, Ctx, RequestCtx, Scoped};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::scim::patch::PatchOp;
use crate::scim::patch::PatchSyncError;
use crate::scim::query::{ListQuery, QueryError, ResourceKind};
use crate::scim::sync::{ProvisionError, Provisioner};
use crate::scim::{
    id_from_string, DirectorySink, ScimGroup, ScimUser, SyncOutcome, GROUP_SCOPE, USER_SCOPE,
};

/// The media type every response here carries (RFC 7644 §3.1).
pub const SCIM_JSON: &str = "application/scim+json";

/// The `schemas` value of an error response (RFC 7644 §3.12).
pub const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";

/// A SCIM error, as RFC 7644 §3.12 puts it on the wire.
///
/// `status` is a string, which is the spec's own choice and not a slip: a client
/// reads the body alone when a proxy has rewritten the status line.
#[derive(Debug, Clone, Serialize)]
pub struct ScimError {
    /// Always `[ERROR_SCHEMA]`.
    pub schemas: Vec<String>,
    /// The HTTP status, as decimal text.
    pub status: String,
    /// The spec's machine-readable reason, where there is one.
    #[serde(rename = "scimType", skip_serializing_if = "Option::is_none")]
    pub scim_type: Option<String>,
    /// A human-readable detail. Never carries a token or a secret: everything
    /// written here comes from the port's own `Display`, which prints ids and
    /// attribute names.
    pub detail: String,
}

impl ScimError {
    /// An error with `status`, an optional `scim_type` and `detail`.
    #[must_use]
    pub fn new(status: u16, scim_type: Option<&str>, detail: impl Into<String>) -> Self {
        Self {
            schemas: vec![ERROR_SCHEMA.to_owned()],
            status: status.to_string(),
            scim_type: scim_type.map(ToOwned::to_owned),
            detail: detail.into(),
        }
    }

    /// The status as a number, for the response line.
    fn code(&self) -> StatusCode {
        self.status
            .parse::<u16>()
            .ok()
            .and_then(|n| StatusCode::from_u16(n).ok())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        let code = self.code();
        let mut response = (code, Json(self)).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(SCIM_JSON));
        if code == StatusCode::UNAUTHORIZED {
            // RFC 9110 §15.5.2; RFC 7644 §2 provisions with a bearer token.
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

impl From<ProvisionError> for ScimError {
    fn from(error: ProvisionError) -> Self {
        // `ProvisionError` carries no `status`/`scimType` of its own — the port
        // predates the transport — so the mapping lives here, next to the rules it
        // renders rather than inside a crate that names no HTTP type.
        let (status, scim_type) = match &error {
            ProvisionError::MissingExternalId
            | ProvisionError::MissingUserName
            | ProvisionError::MissingDisplayName
            | ProvisionError::MemberMissingExternalId => (400, Some("invalidValue")),
            // Not 400: the body is well-formed and the *caller* is the problem. A
            // provider told `invalidValue` would quarantine the resource and keep
            // retrying a request no correction to it can fix.
            ProvisionError::TenantMismatch { .. } => (403, None),
            ProvisionError::Sink(_) => (500, None),
        };
        Self::new(status, scim_type, error.to_string())
    }
}

impl From<PatchSyncError> for ScimError {
    fn from(error: PatchSyncError) -> Self {
        // Here the port does carry both, and they are used rather than re-derived.
        let status = error.status();
        let scim_type = error.scim_type();
        Self::new(status, scim_type, error.to_string())
    }
}

impl From<QueryError> for ScimError {
    fn from(error: QueryError) -> Self {
        Self::new(error.status(), Some(error.scim_type()), error.to_string())
    }
}

/// The query string `GET /Users` accepts. Every field is optional and parsed by
/// [`ListQuery::parse`], which is where the caps and the allowlist live.
#[derive(Debug, Default, Deserialize)]
pub struct ListParams {
    /// An RFC 7644 §3.4.2.2 filter. Only `eq` over an allowlisted attribute.
    pub filter: Option<String>,
    /// The 1-based index of the first result.
    #[serde(rename = "startIndex")]
    pub start_index: Option<String>,
    /// How many results, server-capped.
    pub count: Option<String>,
}

/// The `/Users` routes, over `sink`.
///
/// Mount it under the provisioning prefix the identity provider was given, behind
/// `seiva::http::authn` and whatever rate limiting the deployment wants:
///
/// ```no_run
/// # use std::sync::Arc;
/// # use seiva::scim::testing::InMemoryDirectorySink;
/// let sink = Arc::new(InMemoryDirectorySink::new());
/// let app = axum::Router::new().nest("/scim/v2", seiva::scim::http::users_router(sink));
/// # let _ = app;
/// ```
pub fn users_router<S>(sink: Arc<S>) -> Router
where
    S: DirectorySink + 'static,
{
    Router::new()
        .route("/Users", post(create_user::<S>).get(list_users::<S>))
        .route(
            "/Users/{id}",
            get(read_user::<S>)
                .put(replace_user::<S>)
                .patch(patch_user::<S>)
                .delete(deactivate_user::<S>),
        )
        .with_state(sink)
}

/// The caller's tenant, or the refusal that stands in for it.
///
/// Fail-closed twice over: no `scim.user` permission is a `403` (`401` when no
/// caller is authenticated), and so is a principal that holds the permission but names no tenant. The second is the one
/// worth stating — a tenant-less principal is what `Ctx` yields for an anonymous
/// caller *and* for a token a deployment forgot to scope, and treating either as
/// "every tenant" is how a provisioning surface writes into somebody else's
/// directory.
fn tenant_of(ctx: &Ctx) -> Result<String, ScimError> {
    require_permission(ctx.principal(), USER_SCOPE).map_err(|problem| {
        // `Problem::detail` is optional and `title` is the one field RFC 9457
        // always fills, so the title is what carries over. The problem document
        // itself is deliberately dropped: a SCIM client reads the SCIM envelope.
        ScimError::new(problem.status.as_u16(), None, problem.title.to_string())
    })?;
    ctx.tenant().map(ToOwned::to_owned).ok_or_else(|| {
        ScimError::new(
            403,
            None,
            "the provisioning token names no tenant; a SCIM request is never served \
             across tenants (ADR 0019)",
        )
    })
}

/// A resource the caller has been proved to own, unwrapped.
///
/// The read path goes through [`Scoped`] rather than an `if`: the directory is
/// keyed on the derived id alone, which does not carry the tenant, so a row read
/// back may belong to another organisation. `Scoped` has no `into_inner`, so a
/// handler that forgets the check cannot reach the resource to return it.
fn owned<T>(
    resource: T,
    resource_tenant: Option<&str>,
    ctx: &Ctx,
    noun: &str,
) -> Result<T, ScimError> {
    // A resource with no tenant of its own in a tenant-scoped deployment is not
    // "everyone's": it is a row the sink cannot attribute, and ADR 0019 says a
    // request never widens its own scope.
    let owner = resource_tenant.unwrap_or_default();
    Scoped::new(owner, resource)
        .owned_by(ctx.principal())
        .map_err(|_| {
            // 404, not 403: telling a provider that an id exists in another tenant
            // is an enumeration oracle over the whole fleet, and the derivation is
            // public — anyone who knows an `externalId` knows the id. The noun is
            // passed in so a group is not told it is a missing *user*, which would
            // leak which endpoint had actually found something.
            ScimError::new(404, None, format!("no such {noun}"))
        })
}

/// The resource, rendered as SCIM with the right media type and an `id`.
///
/// The `id` is **injected here**, not serialised from the model. [`ScimUser`] has
/// no `id` field on purpose — the id is derived from `externalId` every time, so
/// an inbound body has nothing to forge, and a test in `provisioning.rs` pins
/// that absence. But RFC 7644 §3.1 makes `id` a required attribute of a returned
/// resource, and an identity provider reads it from the `POST` response to build
/// every later URL: Entra sends `PATCH /Users/{id}` with exactly what it read
/// back. Serialising without it would leave a provider holding a resource it
/// cannot address.
///
/// `meta.location` is deliberately absent. It is the resource's absolute URL, and
/// this router does not know its own mount point — a product `nest`s it wherever
/// its provisioning prefix is. Writing a guess would be worse than the omission,
/// which providers tolerate.
fn resource_response(status: StatusCode, user: ScimUser) -> Response {
    let id = crate::scim::id_to_string(user.id());
    let body = match serde_json::to_value(&user) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert("id".to_owned(), serde_json::Value::String(id));
            serde_json::Value::Object(map)
        }
        // A `ScimUser` always serialises to an object; this arm exists so a future
        // change to the model cannot turn a rendering slip into a panic.
        Ok(other) => other,
        Err(error) => {
            return ScimError::new(500, None, error.to_string()).into_response();
        }
    };
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(SCIM_JSON));
    response
}

/// `POST /Users` — create or converge.
///
/// `201` when the directory did not hold the resource, `200` when it did. The
/// distinction is [`SyncOutcome`]'s, not this module's: an identity provider
/// re-pushing its whole directory hourly must not be told it created everything
/// again.
async fn create_user<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    body: Result<Json<ScimUser>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(user) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    match provisioner.provision_user(&user).await {
        Ok((id, outcome)) => {
            let status = if outcome == SyncOutcome::Created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            read_back(&provisioner, id, &ctx, status).await
        }
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `GET /Users/{id}`.
async fn read_user<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Some(id) = id_from_string(&id) else {
        // Not 400: an id this service never minted names no resource, and `404` is
        // what RFC 7644 §3.4.1 answers for one. A `400` would tell a provider to
        // fix a request that is syntactically its own id.
        return ScimError::new(404, None, "no such user").into_response();
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    read_back(&provisioner, id, &ctx, StatusCode::OK).await
}

/// `PUT /Users/{id}` — replace.
///
/// The path id has to be the one the body derives, because the id *is* the
/// `externalId` derivation: a `PUT` that renamed the key would create a second
/// resource under the old URL's name and leave the first orphaned.
async fn replace_user<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    body: Result<Json<ScimUser>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(user) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };
    let Some(target) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such user").into_response();
    };
    if user.external_id.trim().is_empty() {
        return ScimError::from(ProvisionError::MissingExternalId).into_response();
    }
    if user.id() != target {
        return ScimError::new(
            400,
            Some("mutability"),
            "the body's externalId does not derive the id in the path; the id is the \
             derivation of externalId and cannot be reassigned",
        )
        .into_response();
    }

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    match provisioner.provision_user(&user).await {
        Ok((id, _)) => read_back(&provisioner, id, &ctx, StatusCode::OK).await,
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `PATCH /Users/{id}` (RFC 7644 §3.5.2).
async fn patch_user<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    body: Result<Json<PatchOp>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(patch) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };
    let Some(target) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such user").into_response();
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    // Two things in one read. The tenant is checked on the row *before* the patch
    // is applied — reading it back afterwards would already have written another
    // organisation's data — and the row is where the `externalId` comes from,
    // because `patch_user` is keyed on it and the derivation does not run
    // backwards. Resolving it by reading is sound for a resource that exists: it
    // is the same forward move ADR 0039 uses to remove a group member by SCIM id.
    // It is also why *adding* a member by id stays refused — there is no row to
    // read it from yet.
    let external_id = match provisioner.sink().find_user(target).await {
        Ok(Some(existing)) => {
            if let Err(error) = owned((), existing.tenant.as_deref(), &ctx, "user") {
                return error.into_response();
            }
            existing.external_id
        }
        Ok(None) => return ScimError::new(404, None, "no such user").into_response(),
        Err(error) => return ScimError::new(500, None, error.to_string()).into_response(),
    };

    match provisioner.patch_user(&external_id, &patch).await {
        Ok((id, _, _)) => read_back(&provisioner, id, &ctx, StatusCode::OK).await,
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `DELETE /Users/{id}` — deactivate, never delete.
///
/// `204` with no body, which is what RFC 7644 §3.6 asks for. The row and its audit
/// trail stay: ADR 0039's third obligation on a sink, and the reason this is not a
/// hard delete.
async fn deactivate_user<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Some(target) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such user").into_response();
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    // Same read, same two reasons: the tenant check and the `externalId` the port
    // is keyed on.
    let external_id = match provisioner.sink().find_user(target).await {
        Ok(Some(existing)) => {
            if let Err(error) = owned((), existing.tenant.as_deref(), &ctx, "user") {
                return error.into_response();
            }
            existing.external_id
        }
        Ok(None) => return ScimError::new(404, None, "no such user").into_response(),
        Err(error) => return ScimError::new(500, None, error.to_string()).into_response(),
    };

    match provisioner.deprovision_user(&external_id).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `GET /Users` — refused, and this is the honest answer rather than an empty page.
///
/// [`ListQuery::parse`] still runs first, so a provider learns about a bad filter
/// as a `400` with the right `scimType` before it learns the listing is missing:
/// the query layer is built and tested, and telling a caller "not implemented"
/// about a request that was also malformed hides a bug it can fix.
///
/// Then `501`. [`DirectorySink`] has no method that enumerates: `find_user` and
/// `find_group` take one id, and `list_users` exists only on the in-memory double,
/// where it reads the double's own `BTreeMap`. There is nothing for a real adapter
/// to be asked. A `200` with an empty `ListResponse` would be the dangerous answer
/// — an identity provider reconciling its directory reads an empty page as "every
/// user I know is gone" and can follow it with a deprovisioning sweep.
async fn list_users<S>(
    State(_sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Query(params): Query<ListParams>,
) -> Response
where
    S: DirectorySink + 'static,
{
    if let Err(error) = tenant_of(&ctx) {
        return error.into_response();
    }
    if let Err(error) = ListQuery::parse(
        ResourceKind::User,
        params.filter.as_deref(),
        params.start_index.as_deref(),
        params.count.as_deref(),
    ) {
        return ScimError::from(error).into_response();
    }

    ScimError::new(
        501,
        None,
        "listing is not served: the DirectorySink port has no method that enumerates \
         a directory, so there is nothing to page over. An empty page would read as \
         an empty directory to a provider reconciling it. See ADR 0039's \
         implementation status.",
    )
    .into_response()
}

/// Reads the resource back and answers with it, or `404`.
///
/// Every write answers with the stored resource rather than the submitted one, so
/// what a provider gets back is what the directory holds — including the `meta`
/// the sink filled in and any attribute it normalised.
async fn read_back<S>(
    provisioner: &Provisioner<Arc<S>>,
    id: crate::scim::Id,
    ctx: &Ctx,
    status: StatusCode,
) -> Response
where
    S: DirectorySink + 'static,
{
    match provisioner.sink().find_user(id).await {
        Ok(Some(user)) => {
            // The row's own tenant, not the caller's: reading it back from the
            // caller's would make the check tautological and let a write that
            // landed in another organisation's row be echoed to whoever asked.
            let owner = user.tenant.clone();
            match owned(user, owner.as_deref(), ctx, "user") {
                Ok(user) => resource_response(status, user),
                Err(error) => error.into_response(),
            }
        }
        Ok(None) => ScimError::new(404, None, "no such user").into_response(),
        Err(error) => ScimError::new(500, None, error.to_string()).into_response(),
    }
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

/// A group member **as SCIM puts it on the wire** (RFC 7643 §4.2.1).
///
/// [`ScimMember`](crate::scim::ScimMember) is not this shape and was never meant to be:
/// it carries an `externalId`, which the spec's member object does not have at
/// all. The spec's member is `{"value": "<the member's id>", "$ref": …,
/// "display": …}`, and Microsoft Entra sends exactly that. Measured: a real
/// `POST /Groups` body is refused `missing field externalId` by the model.
///
/// So the wire shape lives here, in the transport, next to the `id` the transport
/// also injects on the way out. The model keeps its internal shape and its tests.
///
/// Both spellings are accepted. `externalId` is what a product pushing through
/// `Provisioner` already writes; `value` is what a provider sends.
#[derive(Debug, Clone, Deserialize)]
pub struct WireMember {
    /// The member's SCIM `id` — the derivation of its `externalId`, which does
    /// not run backwards. Resolved by **reading** the user it names.
    #[serde(default)]
    pub value: Option<String>,
    /// The member's `externalId`, when the caller is a product rather than a
    /// provider.
    #[serde(default, rename = "externalId")]
    pub external_id: Option<String>,
    /// A display name the provider may send. Carried nowhere: this module stores
    /// the key and nothing else about a member.
    #[serde(default)]
    pub display: Option<String>,
}

/// A group body as it arrives, before its members are resolved.
#[derive(Debug, Clone, Deserialize)]
pub struct WireGroup {
    /// The SCIM schema URNs.
    pub schemas: Vec<String>,
    /// The provider's own key.
    #[serde(rename = "externalId")]
    pub external_id: String,
    /// The group's name.
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// The members, in the spec's own shape.
    #[serde(default)]
    pub members: Vec<WireMember>,
}

/// The `/Groups` routes, over `sink`. Mount it beside [`users_router`].
pub fn groups_router<S>(sink: Arc<S>) -> Router
where
    S: DirectorySink + 'static,
{
    Router::new()
        .route("/Groups", post(create_group::<S>).get(list_groups::<S>))
        .route(
            "/Groups/{id}",
            get(read_group::<S>)
                .put(replace_group::<S>)
                .patch(patch_group::<S>)
                .delete(delete_group::<S>),
        )
        .with_state(sink)
}

/// The caller's tenant for a group request, or the refusal.
///
/// Same two refusals as [`tenant_of`], against [`GROUP_SCOPE`]:
/// a product may well hand an identity provider one scope and not the other.
fn group_tenant_of(ctx: &Ctx) -> Result<String, ScimError> {
    require_permission(ctx.principal(), GROUP_SCOPE).map_err(|problem| {
        ScimError::new(problem.status.as_u16(), None, problem.title.to_string())
    })?;
    ctx.tenant().map(ToOwned::to_owned).ok_or_else(|| {
        ScimError::new(
            403,
            None,
            "the provisioning token names no tenant; a SCIM request is never served \
             across tenants (ADR 0019)",
        )
    })
}

/// Turns a wire body into a [`ScimGroup`], resolving every member.
///
/// A member named by `value` is named by its SCIM `id`, and the derivation does
/// not run backwards — the same wall ADR 0039 records for `PATCH … add members`.
/// It is resolved by **reading the user** it names, which is sound because the id
/// is the forward derivation of that user's own `externalId`: the directory is
/// the mapping table for the resources it already holds.
///
/// A member the directory does not hold is **refused**, not invented. A provider
/// normally provisions users before the groups that contain them, so an
/// unresolvable member means either an out-of-order sync or a member of another
/// tenant; guessing an `externalId` from the id is impossible and inventing one
/// would create a second, orphaned identity.
async fn resolve_group<S>(
    wire: WireGroup,
    tenant: &str,
    sink: &Arc<S>,
    ctx: &Ctx,
) -> Result<ScimGroup, ScimError>
where
    S: DirectorySink + 'static,
{
    let mut group = ScimGroup::new(&wire.external_id, &wire.display_name).in_tenant(tenant);
    group.schemas = wire.schemas;
    group.members.clear();

    for member in wire.members {
        let external_id = match (&member.external_id, &member.value) {
            // An explicit `externalId` wins: it needs no resolution and a product
            // that sends both means the one it can actually key on.
            (Some(external_id), _) => external_id.clone(),
            (None, Some(value)) => resolve_member_value(value, sink, ctx).await?,
            (None, None) => {
                return Err(ScimError::new(
                    400,
                    Some("invalidValue"),
                    "a member carries neither `value` nor `externalId`",
                ));
            }
        };
        group
            .members
            .push(crate::scim::ScimMember::user(&external_id));
    }
    Ok(group)
}

/// One member's `value`, resolved to an `externalId` by reading the user.
async fn resolve_member_value<S>(value: &str, sink: &Arc<S>, ctx: &Ctx) -> Result<String, ScimError>
where
    S: DirectorySink + 'static,
{
    let Some(id) = id_from_string(value) else {
        return Err(ScimError::new(
            400,
            Some("invalidValue"),
            format!("member {value:?} is not an id this service minted"),
        ));
    };
    match sink.find_user(id).await {
        Ok(Some(user)) => {
            // The member has to be one of *this* tenant's users. Without the check
            // a group could name a user of another organisation, and the group's
            // own tenant would then say nothing about who is in it.
            let owner = user.tenant.clone();
            let user = owned(user, owner.as_deref(), ctx, "user").map_err(|_| {
                ScimError::new(
                    400,
                    Some("invalidValue"),
                    format!("member {value:?} is not a user of this tenant"),
                )
            })?;
            Ok(user.external_id)
        }
        Ok(None) => Err(ScimError::new(
            400,
            Some("invalidValue"),
            format!(
                "member {value:?} names a user this directory does not hold; the id is \
                 the one-way derivation of an externalId, so there is nothing to \
                 resolve it to. Provision the user before the group that contains it."
            ),
        )),
        Err(error) => Err(ScimError::new(500, None, error.to_string())),
    }
}

/// A group rendered for the wire: the injected `id`, and members as SCIM spells
/// them.
///
/// Serialising a [`ScimGroup`] straight out would emit
/// `"members": [{"externalId": …}]`, which is not the spec's member object and
/// which a provider reading back its own group would not recognise. Each member is
/// rendered as `{"value": "<its id>"}`, the forward derivation again.
fn group_response(status: StatusCode, group: ScimGroup) -> Response {
    let id = crate::scim::id_to_string(group.id());
    let members: Vec<serde_json::Value> = group
        .members
        .iter()
        .map(|member| serde_json::json!({ "value": crate::scim::id_to_string(member.id()) }))
        .collect();
    let body = match serde_json::to_value(&group) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert("id".to_owned(), serde_json::Value::String(id));
            if members.is_empty() {
                map.remove("members");
            } else {
                map.insert("members".to_owned(), serde_json::Value::Array(members));
            }
            serde_json::Value::Object(map)
        }
        Ok(other) => other,
        Err(error) => return ScimError::new(500, None, error.to_string()).into_response(),
    };
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(SCIM_JSON));
    response
}

/// `POST /Groups`.
async fn create_group<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    body: Result<Json<WireGroup>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match group_tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(wire) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };
    let group = match resolve_group(wire, &tenant, &sink, &ctx).await {
        Ok(group) => group,
        Err(error) => return error.into_response(),
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    match provisioner.provision_group(&group).await {
        Ok((id, outcome)) => {
            let status = if outcome == SyncOutcome::Created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            read_group_back(&provisioner, id, &ctx, status).await
        }
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `GET /Groups/{id}`.
async fn read_group<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match group_tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Some(id) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such group").into_response();
    };
    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    read_group_back(&provisioner, id, &ctx, StatusCode::OK).await
}

/// `PUT /Groups/{id}` — replace, with the same immutable key as `/Users`.
async fn replace_group<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    body: Result<Json<WireGroup>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match group_tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(wire) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };
    let Some(target) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such group").into_response();
    };
    if wire.external_id.trim().is_empty() {
        return ScimError::from(ProvisionError::MissingExternalId).into_response();
    }
    if crate::scim::group_id(&wire.external_id) != target {
        return ScimError::new(
            400,
            Some("mutability"),
            "the body's externalId does not derive the id in the path; the id is the \
             derivation of externalId and cannot be reassigned",
        )
        .into_response();
    }
    let group = match resolve_group(wire, &tenant, &sink, &ctx).await {
        Ok(group) => group,
        Err(error) => return error.into_response(),
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    match provisioner.provision_group(&group).await {
        Ok((id, _)) => read_group_back(&provisioner, id, &ctx, StatusCode::OK).await,
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `PATCH /Groups/{id}` — the membership changes an identity provider actually
/// sends.
async fn patch_group<S>(
    State(sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(id): Path<String>,
    body: Result<Json<PatchOp>, axum::extract::rejection::JsonRejection>,
) -> Response
where
    S: DirectorySink + 'static,
{
    let tenant = match group_tenant_of(&ctx) {
        Ok(tenant) => tenant,
        Err(error) => return error.into_response(),
    };
    let Json(patch) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ScimError::new(400, Some("invalidSyntax"), rejection.body_text())
                .into_response()
        }
    };
    let Some(target) = id_from_string(&id) else {
        return ScimError::new(404, None, "no such group").into_response();
    };

    let provisioner = Provisioner::new(Arc::clone(&sink), Some(&tenant));
    // The tenant check and the `externalId` the port is keyed on, in one read and
    // before anything is written.
    let external_id = match provisioner.sink().find_group(target).await {
        Ok(Some(existing)) => {
            // `owned` renders its refusal as "no such user"; a group asked about by
            // id deserves the same silence in its own words.
            if owned((), existing.tenant.as_deref(), &ctx, "group").is_err() {
                return ScimError::new(404, None, "no such group").into_response();
            }
            existing.external_id
        }
        Ok(None) => return ScimError::new(404, None, "no such group").into_response(),
        Err(error) => return ScimError::new(500, None, error.to_string()).into_response(),
    };

    match provisioner.patch_group(&external_id, &patch).await {
        Ok((id, _, _)) => read_group_back(&provisioner, id, &ctx, StatusCode::OK).await,
        Err(error) => ScimError::from(error).into_response(),
    }
}

/// `DELETE /Groups/{id}` — refused, because the port cannot.
///
/// [`DirectorySink`] has `upsert_group` and `find_group` and nothing else: no
/// `set_group_active` to mirror `set_user_active`, and no removal. `Provisioner`
/// has no `deprovision_group` either. There is no call to make, so this answers
/// `501` rather than `204` — and `204` is the answer that would do damage, because
/// a provider that is told a group was deleted stops sending it and an operator
/// then sees a group the directory still holds with every member it had.
///
/// Users are different on purpose: ADR 0039's third obligation is "deactivate,
/// never delete", and a *user* has an `active` flag to clear. A group has none,
/// which is why this is the owner's call and not a missing line of code.
async fn delete_group<S>(
    State(_sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Path(_id): Path<String>,
) -> Response
where
    S: DirectorySink + 'static,
{
    if let Err(error) = group_tenant_of(&ctx) {
        return error.into_response();
    }
    ScimError::new(
        501,
        None,
        "deleting a group is not served: DirectorySink has no group removal and no \
         `set_group_active` to mirror `set_user_active`, so there is nothing to \
         call. Answering 204 would tell a provider the group is gone while the \
         directory still holds it. See ADR 0039's implementation status.",
    )
    .into_response()
}

/// `GET /Groups` — refused for the same reason as `GET /Users`.
async fn list_groups<S>(
    State(_sink): State<Arc<S>>,
    RequestCtx(ctx): RequestCtx,
    Query(params): Query<ListParams>,
) -> Response
where
    S: DirectorySink + 'static,
{
    if let Err(error) = group_tenant_of(&ctx) {
        return error.into_response();
    }
    if let Err(error) = ListQuery::parse(
        ResourceKind::Group,
        params.filter.as_deref(),
        params.start_index.as_deref(),
        params.count.as_deref(),
    ) {
        return ScimError::from(error).into_response();
    }

    ScimError::new(
        501,
        None,
        "listing is not served: the DirectorySink port has no method that enumerates \
         a directory, so there is nothing to page over. An empty page would read as \
         an empty directory to a provider reconciling it. See ADR 0039's \
         implementation status.",
    )
    .into_response()
}

/// Reads the group back and answers with it.
async fn read_group_back<S>(
    provisioner: &Provisioner<Arc<S>>,
    id: crate::scim::Id,
    ctx: &Ctx,
    status: StatusCode,
) -> Response
where
    S: DirectorySink + 'static,
{
    match provisioner.sink().find_group(id).await {
        Ok(Some(group)) => {
            let owner = group.tenant.clone();
            match owned(group, owner.as_deref(), ctx, "group") {
                Ok(group) => group_response(status, group),
                Err(error) => error.into_response(),
            }
        }
        Ok(None) => ScimError::new(404, None, "no such group").into_response(),
        Err(error) => ScimError::new(500, None, error.to_string()).into_response(),
    }
}
