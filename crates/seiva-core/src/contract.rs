//! The machine-readable shape of a module's public contract.
//!
//! `#[seiva_core::facade]` turns a trait into a [`Facade`]: it keeps the trait as the
//! source of truth and generates a zero-sized `<Trait>Facade` type whose
//! [`DESCRIPTOR`](Facade::DESCRIPTOR) lists the facade's name, version and
//! methods, each with the permission it requires. Later phases read this
//! descriptor to generate the `.proto`/gRPC client and to enforce the
//! zero-trust `[[uses]]`/`[[allow]]` contract at build time — no reflection,
//! all known at compile time.
//!
//! # No hidden magic
//!
//! The macro only ADDS the descriptor. Writing it by hand is the exact
//! equivalent of the generated code:
//!
//! ```
//! use seiva_core::contract::{Facade, FacadeDescriptor, MethodDescriptor, Param};
//!
//! pub trait Notes {
//!     // async fn create(&self, cmd: CreateNote) -> Result<NoteDto, String>;
//! }
//!
//! // What `#[seiva_core::facade(version = "v1")]` generates:
//! pub struct NotesFacade;
//! impl Facade for NotesFacade {
//!     const DESCRIPTOR: FacadeDescriptor = FacadeDescriptor {
//!         name: "Notes",
//!         version: "v1",
//!         methods: &[MethodDescriptor {
//!             name: "create",
//!             requires: "notes.create",
//!             params: &[Param { name: "cmd", ty: "CreateNote" }],
//!             output: "Result<NoteDto, String>",
//!             route: None,
//!         }],
//!     };
//! }
//! ```
//!
//! For `#[seiva::controller]` the macro also says where HTTP reads each argument, with
//! an implementation of [`HttpMethod`] for the method and of [`ArgOf`] for the argument.

/// A single parameter of a facade method: its name and its Rust type, rendered
/// from the trait's tokens as it was written (e.g. `"CreateNote"`, `"&Ctx"`,
/// `"Result<NoteDto, String>"`). The receiver `&self` is not a parameter and
/// never appears. A framework context argument (e.g. a `&Ctx`) is captured like
/// any other; a transport generator decides which parameters map to the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    /// The parameter name, as written in the trait.
    pub name: &'static str,
    /// The parameter's Rust type, rendered canonically from the trait's tokens
    /// (spaces against punctuation dropped; one space after a comma).
    pub ty: &'static str,
}

impl Param {
    /// Whether this is the request context (`Ctx`, `&Ctx`, or a path that ends in
    /// `Ctx`). The transport injects it, so it is never on the wire. It is the rule
    /// `#[seiva::controller]` applies to the type itself.
    #[must_use]
    pub fn is_context(&self) -> bool {
        let mut ty = self.ty.trim();
        while let Some(referent) = ty.strip_prefix('&') {
            ty = referent.trim_start();
            if ty.starts_with('\'') {
                ty = ty.split_once(' ').map_or("", |(_, rest)| rest).trim_start();
            }
            ty = ty.strip_prefix("mut ").unwrap_or(ty).trim_start();
        }
        let path = ty.split('<').next().unwrap_or_default();
        path.rsplit("::").next().unwrap_or_default().trim() == "Ctx"
    }
}

/// A single method a facade exposes, with the permission a caller must hold and
/// its full signature (parameters and return type), so a generator can build a
/// `.proto` service, an HTTP route or an OpenAPI operation with no reflection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodDescriptor {
    /// The method name, as written in the trait.
    pub name: &'static str,
    /// The permission declared by the method's `#[requires(..)]`, or `""` when
    /// the method declared none.
    pub requires: &'static str,
    /// The method's parameters (the `&self` receiver excluded), in declaration
    /// order, each with its name and Rust type.
    pub params: &'static [Param],
    /// The method's return type, rendered canonically from the trait's tokens
    /// (`"()"` when the method returns nothing).
    pub output: &'static str,
    /// The route the method's `#[route(..)]` declares, or `None` when it has the route
    /// of its name (see [`resolve_route`]).
    pub route: Option<DeclaredRoute>,
}

/// The verb and the path a facade method declares with `#[route(VERB, "path")]`
/// (ADR 0065).
///
/// ```
/// use seiva_core::contract::{Facade, Verb};
///
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[requires("vms.delete")]
///     #[route(DELETE, "{id}")]
///     async fn delete(&self, id: String) -> Result<(), String>;
/// }
///
/// let facade = VmsFacade::DESCRIPTOR;
/// let route = facade.route(facade.method("delete").unwrap());
/// assert_eq!((route.verb, route.path.as_str()), (Verb::Delete, "/v1/vms/{id}"));
/// assert_eq!(route.success, 204);
/// ```
///
/// Each `{name}` is a parameter of the method. At most one other parameter may be left,
/// besides the context: the query on `GET` and `DELETE`, the JSON body on the others. A
/// body comes after the parameters in the path. These do not compile:
///
/// a `{name}` with no parameter,
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(DELETE, "{vm}")]
///     async fn delete(&self, id: String) -> Result<(), String>;
/// }
/// ```
/// two parameters left over,
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(PATCH, "{id}")]
///     async fn update(&self, id: String, name: String, size: u32) -> Result<(), String>;
/// }
/// ```
/// the body before the path,
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(PATCH, "{id}")]
///     async fn update(&self, name: String, id: String) -> Result<(), String>;
/// }
/// ```
/// a verb that is not one of the five,
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(FETCH, "{id}")]
///     async fn find(&self, id: String) -> Result<(), String>;
/// }
/// ```
/// a path that starts with `/`,
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[public]
///     #[route(GET, "/{id}")]
///     async fn find(&self, id: String) -> Result<(), String>;
/// }
/// ```
/// and a route with no access policy.
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Vms {
///     #[route(GET, "{id}")]
///     async fn find(&self, id: String) -> Result<(), String>;
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredRoute {
    /// The verb.
    pub verb: Verb,
    /// The path after the facade's own, with no `/` at the start. Empty for the
    /// facade's path itself.
    pub path: &'static str,
}

impl MethodDescriptor {
    /// Whether this method declared a required permission.
    pub const fn is_guarded(&self) -> bool {
        !self.requires.is_empty()
    }

    /// Whether a success carries no value: the return type is `()` or `Result<(), _>`.
    #[must_use]
    pub fn returns_nothing(&self) -> bool {
        let output = self.output.trim();
        output == "()" || output == "Result<()>" || output.starts_with("Result<(),")
    }

    /// Looks up a parameter by name.
    pub fn param(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|param| param.name == name)
    }
}

/// The full contract of a facade: its name, version and methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FacadeDescriptor {
    /// The facade name (the trait's identifier).
    pub name: &'static str,
    /// The contract version, e.g. `"v1"`. Versions live side by side.
    pub version: &'static str,
    /// Every method the facade exposes, in declaration order.
    pub methods: &'static [MethodDescriptor],
}

impl FacadeDescriptor {
    /// Looks up a method by name.
    pub fn method(&self, name: &str) -> Option<&MethodDescriptor> {
        self.methods.iter().find(|method| method.name == name)
    }

    /// The URL path segment this facade's routes are mounted under: its name,
    /// lowercased and pluralised. This is the single source of truth for the rule
    /// `#[seiva::controller]` applies, so route generation and collision detection
    /// never drift apart.
    ///
    /// - a name already ending in `s` is taken as already plural;
    /// - a consonant followed by `y` becomes `ies` (`Inventory` → `inventories`);
    /// - a name ending in `ch`, `sh`, `x` or `z` takes `es` (`Search` → `searches`);
    /// - otherwise an `s` is appended.
    #[must_use]
    pub fn resource_segment(&self) -> String {
        resource_segment(self.name)
    }

    /// The HTTP route of `method`, a method of this facade: the one it declares, or else
    /// the one of its name (see [`resolve_route`]). It is the only place that knows the
    /// rule (ADR 0065): the generated controller and the OpenAPI document read it.
    #[must_use]
    pub fn route(&self, method: &MethodDescriptor) -> Route {
        let Some(declared) = method.route else {
            return resolve_route(self.version, self.name, method.name, method.params);
        };
        let mut path = format!("/{}/{}", self.version, self.resource_segment());
        if !declared.path.is_empty() {
            path.push('/');
            path.push_str(declared.path);
        }
        let in_path = |name| {
            let mut segments = declared.path.split('/');
            segments
                .any(|part| part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) == Some(name))
        };
        let sources = method
            .params
            .iter()
            .map(|param| {
                if param.is_context() {
                    ArgSource::Context
                } else if in_path(param.name) {
                    ArgSource::Path
                } else if matches!(declared.verb, Verb::Get | Verb::Delete) {
                    ArgSource::Query
                } else {
                    ArgSource::Body
                }
            })
            .collect();
        Route {
            verb: declared.verb,
            path,
            success: match (method.returns_nothing(), method.name) {
                (true, _) => 204,
                (false, "create") => 201,
                (false, _) => 200,
            },
            sources,
        }
    }
}

/// The HTTP verb of a [`Route`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verb {
    /// `GET`
    Get,
    /// `POST`
    Post,
    /// `PUT`
    Put,
    /// `PATCH`
    Patch,
    /// `DELETE`
    Delete,
}

impl Verb {
    /// The verb as it is sent, e.g. `"GET"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Verb::Get => "GET",
            Verb::Post => "POST",
            Verb::Put => "PUT",
            Verb::Patch => "PATCH",
            Verb::Delete => "DELETE",
        }
    }
}

impl std::fmt::Display for Verb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where the transport reads an argument from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArgSource {
    /// The request context, injected by the transport.
    Context,
    /// A `{name}` of the path.
    Path,
    /// The query string.
    Query,
    /// The JSON body.
    Body,
}

/// The argument at a position is read from a `{name}` of the path. See [`ArgOf`].
pub struct FromPath;
/// The argument is the query string. See [`ArgOf`].
pub struct FromQuery;
/// The argument is the JSON body. See [`ArgOf`].
pub struct FromBody;

/// Says that HTTP can serve the method whose [`method_key`] is `METHOD`. `#[facade]`
/// implements it, and `#[seiva::controller]` asks for it.
#[diagnostic::on_unimplemented(
    message = "HTTP cannot serve this method with the parameters it has",
    label = "not a route",
    note = "without `#[route(..)]`, `get` takes exactly one id, and any other method takes at \
            most one parameter, besides the context",
    note = "to read more from the path, declare it: `#[route(GET, \"{{id}}/disks/{{disk}}\")]`"
)]
pub trait HttpMethod<const METHOD: u64> {}

/// Says where HTTP reads one argument of a facade method, as a type (ADR 0065).
///
/// `#[facade]` implements it on the facade for each argument that is not the context, and
/// `#[seiva::controller]` names it. The controller sees only the `impl`, where a parameter
/// may have another name and no `#[route(..)]` is written, so the compiler carries the
/// answer from one macro to the other. It is always the [`ArgSource`] the route gives.
///
/// `METHOD` is the [`method_key`] of the method, and `INDEX` counts its parameters from 0,
/// the context included and `&self` not.
pub trait ArgOf<const METHOD: u64, const INDEX: usize> {
    /// [`FromPath`], [`FromQuery`] or [`FromBody`].
    type Source;
    /// The parameter's name in the contract.
    const NAME: &'static str;
}

/// The number that stands for a method's name in [`ArgOf`], because a name cannot be a
/// `const` parameter. Two names of one facade with the same number would not compile.
#[must_use]
pub const fn method_key(name: &str) -> u64 {
    // FNV-1a.
    let bytes = name.as_bytes();
    let mut key: u64 = 0xcbf2_9ce4_8422_2325;
    let mut at = 0;
    while at < bytes.len() {
        key = (key ^ bytes[at] as u64).wrapping_mul(0x0100_0000_01b3);
        at += 1;
    }
    key
}

/// How HTTP reaches a facade method.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Route {
    /// The verb.
    pub verb: Verb,
    /// The path template, e.g. `/v1/notes/{id}`.
    pub path: String,
    /// The status of a success.
    pub success: u16,
    /// Where each argument comes from, in the order of the method's parameters.
    pub sources: Vec<ArgSource>,
}

/// The route a method has by its name, when it declares none with `#[route(..)]`.
/// [`FacadeDescriptor::route`] is the route of a method in either case.
///
/// | method | route | status | arguments |
/// | --- | --- | --- | --- |
/// | `create` | `POST /{version}/{resource}` | 201 | body |
/// | `get` | `GET /{version}/{resource}/{id}` | 200 | the first is the path, the rest the query |
/// | `list` | `GET /{version}/{resource}` | 200 | query |
/// | any other | `POST /{version}/{resource}/{method}` | 200 | body |
///
/// `{id}` has the name of the parameter, and `{resource}` comes from
/// [`resource_segment`].
///
/// ```
/// use seiva_core::contract::{resolve_route, Param, Verb};
///
/// let route = resolve_route("v1", "Notes", "get", &[Param { name: "id", ty: "u64" }]);
/// assert_eq!((route.verb, route.path.as_str()), (Verb::Get, "/v1/notes/{id}"));
/// ```
#[must_use]
pub fn resolve_route(version: &str, facade: &str, method: &str, params: &[Param]) -> Route {
    let base = format!("/{version}/{}", resource_segment(facade));
    let (verb, mut path, success) = match method {
        "create" => (Verb::Post, base, 201),
        "get" | "list" => (Verb::Get, base, 200),
        other => (Verb::Post, format!("{base}/{other}"), 200),
    };
    let mut wants_id = method == "get";
    let sources = params
        .iter()
        .map(|param| {
            if param.is_context() {
                ArgSource::Context
            } else if std::mem::take(&mut wants_id) {
                path.push_str(&format!("/{{{}}}", param.name));
                ArgSource::Path
            } else if verb == Verb::Get {
                ArgSource::Query
            } else {
                ArgSource::Body
            }
        })
        .collect();
    Route {
        verb,
        path,
        success,
        sources,
    }
}

/// The resource path segment for a facade `name` (see
/// [`FacadeDescriptor::resource_segment`]). Free function so [`resolve_route`], the
/// collision check and the CLI share one rule.
#[must_use]
pub fn resource_segment(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if lower.ends_with('s') {
        lower
    } else if lower.ends_with('y')
        && bytes.len() >= 2
        && !matches!(bytes[bytes.len() - 2], b'a' | b'e' | b'i' | b'o' | b'u')
    {
        format!("{}ies", &lower[..lower.len() - 1])
    } else if ["ch", "sh", "x", "z"]
        .iter()
        .any(|end| lower.ends_with(end))
    {
        format!("{lower}es")
    } else {
        format!("{lower}s")
    }
}

/// Every `(version, resource)` pair that two or more facades would mount on,
/// i.e. a route-prefix collision that makes `Router::merge` panic at startup.
///
/// The pluralisation rule is not injective (`Account` and `Accounts` both yield
/// `accounts`), so distinct facade names can collide. Call this over
/// [`registered_facades`] at boot to fail fast with an actionable message instead
/// of a bare axum panic; an empty result means the mounted facades are collision
/// free. Returned pairs are `"<version>/<resource>"`, sorted and deduplicated.
#[must_use]
pub fn route_collisions(facades: &[FacadeDescriptor]) -> Vec<String> {
    use std::collections::HashMap;
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for facade in facades {
        let key = (facade.version.to_owned(), facade.resource_segment());
        *seen.entry(key).or_insert(0) += 1;
    }
    let mut collisions: Vec<String> = seen
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|((version, resource), _)| format!("{version}/{resource}"))
        .collect();
    collisions.sort();
    collisions
}

/// A human-readable report of the route-prefix collisions among `facades`, or
/// `None` when they are collision free.
///
/// [`route_collisions`] answers *whether* two facades collide; this answers
/// *which*, because `v1/accounts` on its own does not tell the reader that the
/// facades `Account` and `Accounts` both pluralise to it. Call it in the
/// composition root **before** the module routers are merged: `Router::merge`
/// panics while mounting, so a check that only runs inside a serve function
/// never gets to speak.
#[must_use]
pub fn route_collision_report(facades: &[FacadeDescriptor]) -> Option<String> {
    use std::collections::BTreeMap;
    let mut by_mount: BTreeMap<(String, String), BTreeMap<&str, usize>> = BTreeMap::new();
    for facade in facades {
        *by_mount
            .entry((facade.version.to_owned(), facade.resource_segment()))
            .or_default()
            .entry(facade.name)
            .or_insert(0) += 1;
    }
    let lines: Vec<String> = by_mount
        .into_iter()
        .filter(|(_, names)| names.values().sum::<usize>() > 1)
        .map(|((version, resource), names)| {
            let listed: Vec<String> = names
                .into_iter()
                .map(|(name, count)| {
                    if count > 1 {
                        format!("{name} (registered {count} times)")
                    } else {
                        name.to_owned()
                    }
                })
                .collect();
            format!("  /{version}/{resource} <- {}", listed.join(", "))
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "two or more facades mount on the same route prefix, so `Router::merge` \
         panics while the composition root mounts the modules:\n{}\n  \
         the segment is the facade name lowercased and pluralised, so distinct \
         names collide (`Account` and `Accounts` both give `accounts`): rename \
         one of the facades, or give it its own contract version.",
        lines.join("\n")
    ))
}

/// A facade's registration in the link-time inventory.
///
/// `#[seiva_core::facade]` emits one `inventory::submit!` of this per facade, so
/// every facade *linked into a binary* is discoverable through
/// [`registered_facades`] without a hand-maintained list. This is how the
/// runtime's `/openapi.json` lists every mounted facade (OWASP API9: Improper
/// Inventory Management) rather than a single hard-coded one.
pub struct FacadeRegistration {
    /// The registered facade's contract.
    pub descriptor: FacadeDescriptor,
}

inventory::collect!(FacadeRegistration);

/// Every facade registered by `#[seiva_core::facade]` and linked into the current
/// binary, sorted by `(name, version)` so the order is deterministic regardless
/// of link order.
///
/// A standalone tool (the `seiva` CLI) sees only the facades compiled into it,
/// not a user project's own crates; the *runtime* binary that mounts the modules
/// sees them all, so its generated document is the complete one.
#[must_use]
pub fn registered_facades() -> Vec<FacadeDescriptor> {
    let mut facades: Vec<FacadeDescriptor> = inventory::iter::<FacadeRegistration>
        .into_iter()
        .map(|registration| registration.descriptor)
        .collect();
    facades.sort_by(|a, b| (a.name, a.version).cmp(&(b.name, b.version)));
    facades
}

/// Implemented by the `<Trait>Facade` type that `#[seiva_core::facade]` generates.
/// Read [`DESCRIPTOR`](Facade::DESCRIPTOR) to inspect the contract without any
/// macro expansion.
pub trait Facade {
    /// The contract of this facade, known at compile time.
    const DESCRIPTOR: FacadeDescriptor;

    /// The methods exposed as agent tools with `#[tool(..)]` (ADR 0048 §3).
    /// Empty unless the facade opts methods in: nothing is a tool by default.
    const TOOLS: &'static [ToolDescriptor] = &[];
}

/// What calling a tool does — declared on every `#[tool]`, a compile-time fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolEffect {
    /// Reads; changes nothing.
    Read,
    /// Changes something. A write tool waits for a person's approval by default.
    Write,
}

impl ToolEffect {
    /// `"read"` or `"write"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ToolEffect::Read => "read",
            ToolEffect::Write => "write",
        }
    }
}

/// A facade method exposed as an agent tool (ADR 0048 §3).
///
/// Declared on the facade with `#[tool(effect = "read" | "write")]` next to the
/// method's `#[requires(..)]`; the tool's description is the method's doc comment
/// (or `description = ".."`), its input schema is the method parameter's
/// `WireSchema`, and its permission is the method's `requires`.
///
/// ```
/// #[seiva_core::facade(version = "v1")]
/// pub trait Payments {
///     /// Refund a captured payment, fully or partly.
///     #[requires("payments.refund")]
///     #[tool(effect = "write")]
///     async fn refund(&self, cmd: String) -> Result<String, String>;
/// }
/// use seiva_core::contract::{Facade, ToolEffect};
/// let tool = &PaymentsFacade::TOOLS[0];
/// assert_eq!((tool.method, tool.effect), ("refund", ToolEffect::Write));
/// assert_eq!(tool.description, "Refund a captured payment, fully or partly.");
/// ```
///
/// The effect is required:
///
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Payments {
///     /// Refund a payment.
///     #[requires("payments.refund")]
///     #[tool]
///     async fn refund(&self, cmd: String) -> Result<String, String>;
/// }
/// ```
///
/// A tool needs a description the model can read:
///
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Payments {
///     #[requires("payments.refund")]
///     #[tool(effect = "write")]
///     async fn refund(&self, cmd: String) -> Result<String, String>;
/// }
/// ```
///
/// And a write tool is never public:
///
/// ```compile_fail
/// #[seiva_core::facade(version = "v1")]
/// pub trait Payments {
///     /// Refund a payment.
///     #[public]
///     #[tool(effect = "write")]
///     async fn refund(&self, cmd: String) -> Result<String, String>;
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolDescriptor {
    /// The facade method.
    pub method: &'static str,
    /// What calling it does.
    pub effect: ToolEffect,
    /// What it does, for the model.
    pub description: &'static str,
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_route, route_collision_report, route_collisions, ArgSource, FacadeDescriptor,
        Param, Verb,
    };

    const CTX: Param = Param {
        name: "ctx",
        ty: "&Ctx",
    };
    const ID: Param = Param {
        name: "note_id",
        ty: "u64",
    };
    const CMD: Param = Param {
        name: "cmd",
        ty: "CreateNote",
    };

    #[test]
    fn each_kind_of_method_has_its_route() {
        use ArgSource::{Body, Context, Path, Query};
        type Case = (
            &'static str,
            &'static [Param],
            Verb,
            &'static str,
            u16,
            &'static [ArgSource],
        );
        let cases: &[Case] = &[
            (
                "create",
                &[CTX, CMD],
                Verb::Post,
                "/v2/notes",
                201,
                &[Context, Body],
            ),
            (
                "get",
                &[CTX, ID],
                Verb::Get,
                "/v2/notes/{note_id}",
                200,
                &[Context, Path],
            ),
            (
                "get",
                &[ID, CMD],
                Verb::Get,
                "/v2/notes/{note_id}",
                200,
                &[Path, Query],
            ),
            ("get", &[], Verb::Get, "/v2/notes", 200, &[]),
            (
                "list",
                &[CMD, CTX],
                Verb::Get,
                "/v2/notes",
                200,
                &[Query, Context],
            ),
            // A name gains no verb of its own: it stays a `POST` (ADR 0065, point 1).
            (
                "delete",
                &[ID],
                Verb::Post,
                "/v2/notes/delete",
                200,
                &[Body],
            ),
        ];
        for (method, params, verb, path, success, sources) in cases {
            let route = resolve_route("v2", "Note", method, params);
            assert_eq!(
                (
                    route.verb,
                    route.path.as_str(),
                    route.success,
                    &route.sources[..]
                ),
                (*verb, *path, *success, *sources),
                "{method}"
            );
        }
    }

    #[test]
    fn the_context_is_known_however_it_is_written() {
        let is_context = |ty| Param { name: "x", ty }.is_context();
        for ty in [
            "Ctx",
            "&Ctx",
            "&'a Ctx",
            "&mut Ctx",
            "&seiva::http::Ctx",
            "& crate::http :: Ctx",
            "wire::Ctx",
        ] {
            assert!(is_context(ty), "{ty}");
        }
        for ty in ["CtxDto", "Option<Ctx>", "MyCtx", "u64", "&str", ""] {
            assert!(!is_context(ty), "{ty}");
        }
    }

    fn facade(name: &'static str, version: &'static str) -> FacadeDescriptor {
        FacadeDescriptor {
            name,
            version,
            methods: &[],
        }
    }

    #[test]
    fn collision_free_facades_report_nothing() {
        let facades = [facade("Notes", "v1"), facade("Inventory", "v1")];
        assert_eq!(route_collision_report(&facades), None);
        assert!(route_collisions(&facades).is_empty());
    }

    #[test]
    fn the_report_names_the_facades_that_share_a_prefix() {
        // `Account` and `Accounts` both pluralise to `accounts`: the pair that
        // `route_collisions` can only report as the opaque string `v1/accounts`.
        let facades = [
            facade("Account", "v1"),
            facade("Accounts", "v1"),
            facade("Notes", "v1"),
        ];
        let report = route_collision_report(&facades).expect("the pair collides");
        assert!(
            report.contains("/v1/accounts <- Account, Accounts"),
            "the report names both facades and their mount:\n{report}"
        );
        assert!(
            !report.contains("Notes"),
            "a facade that does not collide is not named:\n{report}"
        );
        assert!(
            report.contains("rename"),
            "the report says what to do about it:\n{report}"
        );
        assert_eq!(route_collisions(&facades), vec!["v1/accounts".to_owned()]);
    }

    #[test]
    fn the_same_prefix_under_two_versions_is_no_collision() {
        let facades = [facade("Notes", "v1"), facade("Notes", "v2")];
        assert_eq!(route_collision_report(&facades), None);
    }

    #[test]
    fn a_facade_linked_twice_is_reported_with_its_count() {
        let facades = [facade("Notes", "v1"), facade("Notes", "v1")];
        let report = route_collision_report(&facades).expect("two registrations collide");
        assert!(
            report.contains("Notes (registered 2 times)"),
            "a duplicate registration says so rather than listing the name twice:\n{report}"
        );
    }

    #[test]
    fn every_colliding_mount_gets_its_own_line() {
        let facades = [
            facade("Account", "v1"),
            facade("Accounts", "v1"),
            facade("Inventory", "v2"),
            facade("Inventories", "v2"),
        ];
        let report = route_collision_report(&facades).expect("two pairs collide");
        assert!(
            report.contains("/v1/accounts <- Account, Accounts"),
            "{report}"
        );
        assert!(
            report.contains("/v2/inventories <- Inventories, Inventory"),
            "the `y` -> `ies` rule collides the same way:\n{report}"
        );
    }
}
