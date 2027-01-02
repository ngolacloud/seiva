# ADR 0065 — A facade method may declare its HTTP verb and path with `#[route]`, and a facade may live under a parent resource

- Status: Accepted (2026-12-27; built — see "Implementation status")
- Date: 2026-12-27
- Deciders: NgolaCloud
- Follows: ADR 0003 (layering and the facade), ADR 0007 (contract fidelity), ADR 0019 (fail-closed authorization), ADR 0048 (facade methods as agent tools)

## Context

In Seiva a module's API is a Rust trait, the *facade*. From it come the HTTP routes, the permission
check of each route, the OpenAPI document and the gRPC proto. Nobody writes a route by hand.

The route comes from the name of the method, and there are four shapes:

| Method | Route |
| --- | --- |
| `create` | `POST /v1/vms` |
| `get` | `GET /v1/vms/{id}` |
| `list` | `GET /v1/vms` |
| any other | `POST /v1/vms/<method>` |

So a generated route is never a `PUT`, a `PATCH` or a `DELETE`, and its path has at most one
parameter, at the end. An API of resources needs both: `DELETE /v1/projects/{project}/vms/{id}`.

**What it costs today**, measured on 2026-12-27 in two applications built on Seiva:

| | facade methods | outside `create`, `get`, `list` | named `update`, `delete` or `remove` |
| --- | --- | --- | --- |
| delonix-360 | 340 | 218 | 53 |
| dxstorage | 45 | 21 | 4 |

Those 57 methods are served as `POST …/update` or `POST …/delete`, with the id inside the body.
A client library, a proxy or a tool such as Terraform cannot tell that one of them is a delete that is
safe to repeat.

**An update cannot say "clear this field".** With `Option<T>`, a field left out and a field sent as
`null` both arrive as `None`. The same application works around it in two opposite ways: in its
projects module an empty string clears a date, and in its reporting and billing modules an empty string
keeps the stored secret. A number has no empty text: a zero has to stand for "none", even where
zero is a value of its own. A `PATCH` is where a client expects `null` to work.

The way out for verbs and paths today is an axum route written by hand. It is not in the OpenAPI document, and the
permission guard does not see it: the author has to remember the check. That gives up the two
guarantees the facade exists for.

**One constraint shapes the design.** `#[seiva::controller]` generates the routes from the `impl`
block, in another crate from the trait. A macro sees only the text it is put on, so the controller
cannot read an attribute written on the trait. It reads the facade's descriptor, but only when the
program runs, too late to choose the type that reads each argument.

## Decision

**A facade method may declare its verb and path with `#[route(VERB, "path")]`, and a facade may
declare the path it lives under with `path = "…"`. A method that declares nothing keeps the route it
has today. A field that an update may clear has the type `Change<T>`, which tells a field left out from
a `null`.**

```rust
#[seiva_core::facade(version = "v1", path = "projects/{project}/vms")]
pub trait Vms {
    #[requires("vms.create")]                       // POST   /v1/projects/{project}/vms
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError>;

    #[requires("vms.read")]                         // GET    /v1/projects/{project}/vms/{id}
    async fn get(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;

    #[requires("vms.update")]
    #[route(PATCH, "{id}")]                         // PATCH  /v1/projects/{project}/vms/{id}
    async fn update(&self, ctx: &Ctx, project: String, id: String, cmd: UpdateVm)
        -> Result<VmDto, VmError>;

    #[requires("vms.delete")]
    #[route(DELETE, "{id}")]                        // DELETE /v1/projects/{project}/vms/{id}
    async fn delete(&self, ctx: &Ctx, project: String, id: String) -> Result<(), VmError>;

    #[requires("vms.start")]
    #[route(POST, "{id}/start")]                    // POST   /v1/projects/{project}/vms/{id}/start
    async fn start(&self, ctx: &Ctx, project: String, id: String) -> Result<VmDto, VmError>;
}
```

1. **It is opt-in, and names gain no new meaning.** A method called `delete` with no `#[route]`
   stays `POST …/delete`. The verbs are `GET`, `POST`, `PUT`, `PATCH` and `DELETE`.
2. **The version is always the first segment.** `path` replaces the plural of the trait's name, and the
   path in `#[route]` is added after it. Neither starts with `/`. A route cannot leave its facade.
3. **Arguments are matched by name.** Each `{name}` in the path must be a parameter of the method, and
   a name with no parameter does not compile. At most one parameter may be left over, besides `&Ctx`.
   It is the query on `GET` and `DELETE`, and the validated JSON body on the others. `get` with no
   `#[route]` keeps its rule: its last parameter is the id, whatever it is called.
4. **The status follows from the contract.** `create` answers `201`. A routed method that returns
   `Result<(), _>` answers `204` with no body. Everything else answers `200`. A path value that does
   not fit its type is a `400` problem.
5. **Permissions do not change.** `#[requires]` or `#[public]` is still required on each method, and
   the guard still covers each route. A parent in the path proves nothing: `project` is input from
   the caller. The service must check that the project is the caller's and that the VM is in that
   project, and answer `404` when it is not.
6. **One function resolves a route.** `seiva-core` gets the only code that turns a descriptor into a
   verb, a path and the source of each argument. The controller, the OpenAPI document, the check at
   boot and the CLI all call it. Today the controller and the OpenAPI generator each have a copy of
   the rule.
7. **Routes that clash stop the boot with a message.** The check compares verb and path, no longer only
   the resource. It also refuses two names for one position, such as `GET x/{id}` with
   `DELETE x/{name}`, because axum panics on those.
8. **A parent is text, not a dependency.** A `compute` module may live under `projects/{project}`
   without importing the module that owns projects. Modules still never import each other.

9. **`Change<T>` has three states.** It lives in `seiva-core`, beside `Validate`:

    | In the JSON | In Rust | Meaning |
    | --- | --- | --- |
    | the field is left out | `Change::Keep` | leave it as it is |
    | `"due": null` | `Change::Clear` | remove the value |
    | `"due": "2027-01-31"` | `Change::Set(value)` | store this one |

    ```rust
    #[derive(Debug, Default, Deserialize, Serialize, WireSchema)]
    #[serde(default)]
    pub struct UpdateVm {
        pub name: Option<String>,        // may change, and cannot be cleared
        #[serde(skip_serializing_if = "Change::is_keep")]
        pub expires_on: Change<String>,  // may change, and may be cleared
    }
    ```

    - **The type says what may be cleared.** The OpenAPI document gives `null` as an accepted value of a
      `Change<T>`, and of no other field. An `Option<T>` stays as it is today.
    - **A mistake never clears.** Without `#[serde(default)]` a field left out is a `422` that names it,
      and the document lists it as required. Writing out a `Keep` that was not skipped is an error, not
      a `null`.
    - **A value replaces the whole field**, lists and nested objects included. It is not a merge in
      depth. An empty string is a value like any other.
    - **It works in any write body**, not only in a `PATCH`, so a `POST …/update` of today may use it too.
      The domain does not see it: the application service applies it to the row it read.

**How the controller learns the source of an argument.** `#[facade]` also generates, for each argument,
an implementation of a marker trait on `VmsFacade` that says *path*, *query* or *body*. The
markers are empty types in `seiva-core`, with no transport in them. The controller names the marker,
and the compiler resolves it. `seiva::http` says how each source is read. The route is written once, on
the trait.

## Alternatives considered

- **Give `update` and `delete` a verb by convention.** No new syntax, and new projects would get it for
  free. It would change the route of 57 methods in the two applications measured, on upgrade and
  without an error. Their id is in the body, so there would also be nothing to put in the path.
- **Repeat `#[route]` on the `impl`.** The controller would then see it, with no marker types. The
  contract would be written in two places, and the second is not the contract.
- **Wrapper types in the signature, `Path<String>` and `Query<T>`, as in axum.** Visible to both macros,
  and familiar. The application layer implements the facade, so HTTP would enter the layer that must
  not know it, and gRPC and agent tools would carry wrappers that mean nothing there.
- **Keep the axum route, and add a way to register it by hand** in the OpenAPI document and the guard.
  Less to build. It leaves the check to memory, which ADR 0019 set out to end.
- **Write the OpenAPI document first and generate the trait.** It gives full control of HTTP. It moves
  the source of truth out of Rust and reverses ADR 0007.
- **`Option<Option<T>>` for a field that may be cleared.** No new type. Serde reads a `null` as the
  outer `None` unless each field names a function of its own, and forgetting it loses the difference
  without an error. `Some(None)` also says nothing to who reads it.
- **A list of the fields to change (`update_mask`), as in Google's APIs.** It suits gRPC, which cannot
  tell a missing field either. In JSON the client says everything twice, and the two may disagree.
- **JSON Patch (RFC 6902).** It can also edit inside a list. The body is then a list of operations, not
  the DTO, so neither the OpenAPI document nor `Validate` describes it.
- **A method for each field that can be cleared**, such as `clear_due`. It is what this ADR said in its
  first draft. It multiplies routes and permissions, and two changes stop being one transaction.
- **Do nothing.** `POST` for everything works, and some large APIs are built that way. The tools around
  HTTP then lose what they read from the verb, and the platform APIs Seiva is meant for are
  managed by such tools.

## Consequences

**Easier.** An API of resources is declared in the facade, with its permission, its OpenAPI entry and
its client. Fewer routes are written by hand. The verb tells a client which calls it may repeat.

**Harder.**

- **It is a breaking release for who builds descriptors by hand.** `MethodDescriptor` and
  `FacadeDescriptor` are plain structs with public fields, and they gain fields. Code that uses the
  macros does not change. Under the rules of [Stability](../stability.md) it takes a new minor
  version.
- **An existing API does not move for free.** A method has one route, so adding `#[route]` to a
  published one breaks its clients. The way is a new version of the facade, or a second method while
  clients move.
- **Errors get further from their cause.** A wrong type in an argument is reported against a marker
  trait. The macro must check all it can first, and say it in words.
- **More places read a verb**, and each is work of this ADR:
  - the admin console finds edit and delete by the suffixes `/update` and `/delete`;
  - `#[seiva::tools]` accepts one parameter, and a nested method has several;
  - the generated TypeScript client has to fill the path and send the verb;
  - `seiva generate operation` writes only `POST`.
- **A `null` on an `Option<T>` is still ignored.** The client is not told that the field cannot be
  cleared; only the document says so. Debt accepted on 2026-12-27: refusing it would change every
  update already published.
- **Changing a published field from `Option<T>` to `Change<T>` gives `null` a new effect.** A client
  that sends `null` for what it did not fill starts to clear data. Treat it as a break of the contract.
- **An agent may send `null` for an argument it does not mean.** On a write tool that now clears. The
  approval of ADR 0048 shows the arguments, and the tool's schema has to say what `null` does.
- **`Change<T>` needs a format that describes itself**, as JSON does. gRPC will need another way
  when Seiva serves it.

**Left out, for ADRs of their own:** `If-Match` and `ETag`, long operations that answer `202`, file
uploads, and media types other than JSON.

**How it is enforced.**

- Compile-fail tests: a `{name}` with no parameter, two parameters left over, an unknown verb, a path
  that starts with `/`, and a method with no permission.
- A test that sends a request to every route in the OpenAPI document of an example, and finds a route
  in the document for each one the router serves. It must fail when one side is broken on purpose.
- A snapshot of the routes of all the examples from before the change, equal after it.
- One example with a nested facade and all five verbs, where a caller of another tenant gets `404`.
- Tests of `Change<T>` for a field left out, a `null` and a value, on each kind of type; for a DTO
  without `#[serde(default)]`; for a `Keep` written out; and for an unknown field inside a nested value,
  which must still be refused. A round trip through the generated TypeScript client.

## Implementation status (2026-12-27)

**Built.** The six steps of the order of work are built. A method can declare its verb and path, and a facade
the path it lives under. No existing URL changed. The console at `/admin/dx` came last, on 2027-01-02; see
"the tools that read a route" below.

### Built: one function resolves a route (point 6)

`seiva_core::contract::resolve_route` gives the verb, the path, the success status and the source of each
argument. The generated controller, the OpenAPI document and the text the CLI writes read it.

- **The routes are the same.** `apps/shop-api/tests/routes_contract.rs` holds the 24 routes of the
  examples, recorded before the change. It also sends each verb to seven of the generated routers and
  compares what answers with what the document publishes. `notes` and `polls` have no generated
  controller, so only their document is checked.
- **The test fails when it should.** A changed rule, a controller that ignores the path and a document
  that ignores the verb each made it fail.
- **Two differences between the copies are gone.** The controller called the path parameter `{id}`
  whatever its name, and now uses the name in the facade, as the document did. The URL is the same; the
  route label of the metrics and the traces changes for a `get` whose parameter is not `id`. The document
  knew the context only as `Ctx` or `&Ctx`, so `&seiva::http::Ctx` came out as a request body.
- **What is left of the copy.** Nothing: since step 4 the check at boot reads the same function.

### Built: a method declares its verb and path (points 1 to 5)

`#[route(VERB, "path")]` is `MethodDescriptor::route`, and the resolver reads it. `#[facade]` implements
`ArgOf` on the facade for each argument, and the controller reads the argument by that marker.

- **Tested on a facade with the five verbs**, in `crates/seiva/tests/controller/routed.rs`: values from
  the path, the query and the body, in an `impl` with other parameter names; the `204`; the `400`; the
  permission of each route; the routes served against the routes published; and the markers against the
  resolver.
- **The compile-fail tests of this ADR are in the documentation of `DeclaredRoute`.** Each message was
  also read by hand, because such a test passes on any error.
- **Each test was seen to fail** with the code broken on purpose: a path value taken by position, a `204`
  published with content, a wrong source, a `200` in place of the `204`, an ignored `#[route]`, and each
  of two checks removed from the macro.
- **One rule was added.** A JSON body comes after the parameters in the path, because the arguments are
  read in order and the body ends the request. The macro says so.
- **A bad value in a path or a query is now a problem document** on every generated route. It was plain
  text, with the same status.

### Built: a facade under a parent, and the check at boot (points 2, 7 and 8)

`path = "…"` is `FacadeDescriptor::path`, and `resource_segment` returns it in place of the plural.
`route_collisions` and `route_collision_report` compare the routes, and name the methods.

- **Tested on a facade under `projects/{project}`**, in `crates/seiva/tests/controller/nested.rs`: `create`,
  `get`, `list`, a method with no verb of its own and a `#[route]`; the guard of each; and the document.
- **The check was compared with axum itself**, on each pair of 33 routes: it refuses a pair when axum
  panics on it, and only then.
- **Each test was seen to fail** with the code broken on purpose: a `path` that is ignored, a check blind to
  the names, to the verb or to a repeated route, a `get` that takes the parent for its id, and each of
  three checks removed from the macro.
- **Two facades may now share a path** while their routes differ. Before, the same resource was enough to
  stop the boot.
- **With a `path`, every mistake is a compile error at the facade.** Without one, a method that HTTP cannot
  serve is still refused only where a controller is written, as a facade may never be served over HTTP.
- **The check that the parent belongs to the caller** is the service's work. `examples/vms` shows it.

### Built: a field that can be cleared (point 9)

`seiva_core::wire::Change<T>` has the three states, and `is_keep`, `value` and `apply_to`.

- **Tested on each kind of type:** text, numbers up to `u128`, a boolean, enums, lists, a nested object
  and a newtype; in a flattened struct; for a DTO without `#[serde(default)]`; for a `Keep` written
  out; and through `Valid<T>`, where an unknown field inside the value is still refused.
- **The document tells the truth about a missing default.** `skip_serializing_if` alone no longer makes
  a `Change<T>` optional in the schema, because reading it without a default fails.
- **The generated TypeScript client was run against a service**, by hand, in Node: a field left out, a
  `null` and a value arrived as the three states. The test that stays checks only the types it writes.
- **Correction, 2026-12-27.** The second prototype below read "any value" and handed it to `T`. That
  fails for a newtype such as `struct UserRef(String)`, which it had not tried. `Change<T>` asks serde
  for a newtype and then for an `Option`, so `T` reads its own type, and a missing field is still an
  error.

### Built: the tools that read a route (step 5)

- **The admin console finds the operations by the facade and the version**, and edit and delete by verb and
  path. It asks for the parent of a nested facade first, sends each value with its type, and offers to clear
  a `Change<T>`. A field of that type that did not change is left out.
- **It refuses an empty value, `.` and `..` in a path**, which would reach another route.
- **Tested in Chromium**, in `e2e/admin/disks.mjs`, on a facade under `projects/{project}` with `POST`, `GET`,
  `PATCH`, `PUT` and `DELETE`. That test runs on demand and not in CI, as the console's other ones.
- **An agent tool with several parameters takes one argument for each**, by its name in the facade. A tool
  with one parameter keeps its schema, but an `Option` is no longer required.
- **The TypeScript client already sent each verb and filled each path.** Two faults were found: an object in
  the query was sent as `[object Object]`, and a path parameter called `body` or `class` gave a file that does
  not compile. The client was run in Node against the service of the console's test, by hand.
- **`seiva generate operation --route "PATCH {id}"`** writes the verb and the path, and takes the parameters
  of the facade's `path`. What it wrote in a new project compiled and passed its tests, by hand.
- **Each test was seen to fail** with the code broken on purpose.
- **Not done.** The second console, `/admin/dx`, still knows only the names `/update` and `/delete`. Its
  script is built in another repository and copied here (ADR 0016).
- **Correction and end of that debt, 2027-01-02.** The item above was wrong: `/admin/dx` knew neither name. It
  never offered to edit or delete, it found no operation of a nested facade, and its forms had no fields, so
  they always sent `{}`. The new script does what `/admin` does. It comes from `ngolacloud/dxjs` at commit
  `b0a3bf8`, and `e2e/admin/dx-disks.mjs` tests it in Chromium under the page's own CSP, also on demand.

### Built: a method declares the headers it reads (added on 2026-12-28)

`#[header("If-Match")]`, or `#[header("If-Match", required)]`, on a method that takes a `&Ctx`. The value comes from
`ctx.header("If-Match")`, and only for a declared name, so the document lists every header a method depends on. A
missing required header is a `400`, as is a declared `Idempotency-Key` that is not a valid key. It is an
attribute and not a parameter, because a header means nothing to gRPC or to an agent tool: a `#[tool]` cannot require
one. The names that carry a credential, and `Accept` and `Content-Type`, are refused. What a version in `If-Match`
means, and the `ETag` of an answer, stay for an ADR of their own.

### Built: the `Location` of a `create` (added on 2026-12-29)

A `201` says where the new resource is ([issue 318](https://github.com/ngolacloud/seiva/issues/318)). It is derived and
not declared: the facade has a `get` on the path of the `create` with one parameter more, and the answer has a field of
its name. The path is the one the client sent, so a router nested under a prefix keeps it. The document has the header
only when the field is always in the answer. A proxy that removes a prefix from the path is not seen here.

### Built: the example, and the pages (step 6)

`examples/vms` is a lite module (ADR 0058) under `projects/{project}/vms`, with `POST`, `GET`, `PATCH`, `PUT`
and `DELETE`, and a `Change<T>`. It keeps the VMs in memory, and no application of this repository mounts it.

- **Each use case checks the parent.** It asks the port `Projects` whether the tenant has the project, and
  the repository takes the tenant and the project in every call. A caller with no tenant gets `403`.
- **A caller of another tenant gets `404`** on the six operations, with every permission. The body is the
  one of a project or a VM that does not exist, also when both tenants have a project of the same name.
- **The routes served are the routes published**, in the example's own test, which sends the five verbs to
  its paths and to some near them.
- **Each test was seen to fail** with the code broken on purpose: a parent that is not checked, a tenant or a
  project that is ignored, a caller with no tenant let through, a `Change<T>` not applied, a wrong verb, a
  wrong permission, and a verb missing from the document only or from the router only.
- **The pages on routing and on validation** point to it, in both languages.

### Measured before writing

A prototype outside the repository, on axum 0.8.9, with the marker written by hand in place of the
macro:

- The controller side knew only the signature of the `impl`, with other parameter names, and read two
  path values and a validated body. `PATCH /v1/projects/acme/vms/7` answered `200`, an id that is not
  a number `400`, an invalid body `422`, and another verb `405`.
- `GET projects/{id}` and `GET projects/{project}/vms` are accepted together, and so are
  `POST x/archive` and `POST x/{id}`.
- `GET x/{id}` with `DELETE x/{name}` panics, which is the reason for point 7.

A second prototype, on serde, for `Change<T>`:

- A field left out, a `null` and a value gave the three states, for text, numbers, a boolean, an enum, a
  list and a nested object. An unknown field inside the nested object was still seen, so `Valid<T>` can
  go on refusing it.
- **Written the obvious way, by reading an `Option<T>`, it clears data.** Serde turns a missing field
  into `None` for such a type, so a field left out came out as *clear*. `Change<T>` must read the value
  directly, and then the same mistake is the error `missing field`.

The layers that need no change were read in the code: the TypeScript generator already writes
`T | null` for a schema with two alternatives, `Valid<T>` already takes `application/merge-patch+json`, CORS already allows the five verbs, and the audit of ADR 0013 already records `PUT`, `PATCH` and
`DELETE`.

### Order of work

1. The resolver in `seiva-core`, with the controller, OpenAPI and the CLI on it, and no route changed. **Built.**
2. `Change<T>`, which depends on nothing else here. **Built.**
3. `#[route]` and the markers. **Built.**
4. `path = "…"` on the facade, and the check at boot. **Built.**
5. The console, the agent tools, the TypeScript client and `seiva generate operation`. **Built.**
6. The example, and the pages on routing and validation, in both languages. **Built.**

---

*Part of the [Seiva documentation](../index.md).*
