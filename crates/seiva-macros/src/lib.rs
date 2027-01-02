//! Procedural macros for Delonix Seiva.
//!
//! See [`macro@facade`]. The design rule (ADR 0001, and the "no hidden magic"
//! principle) is that a macro keeps the user's code as written and only ADDS
//! generated items; everything it generates has a documented hand-written
//! equivalent, shown in `seiva`'s `contract` module docs.

mod model;

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::spanned::Spanned as _;
use syn::{
    Data, DeriveInput, Fields, FnArg, GenericArgument, ImplItem, ItemImpl, ItemTrait, LitStr, Pat,
    PathArguments, ReturnType, TraitItem, Type,
};

/// Makes a struct a model of `seiva::orm`: its metadata, its row decoder, the typed field
/// handles and the insert shape. See the module docs of `seiva::orm`.
#[proc_macro_derive(Model, attributes(model, field, m2m))]
pub fn derive_model(input: TokenStream) -> TokenStream {
    let ast = syn::parse_macro_input!(input as DeriveInput);
    model::expand(&ast)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// A method parameter captured from the trait: its name and canonical type.
struct ParamInfo {
    name: String,
    ty: String,
    /// Whether it is the request context, which no route reads from the wire.
    is_ctx: bool,
}

/// A facade method captured from the trait.
struct MethodInfo {
    name: String,
    requires: String,
    params: Vec<ParamInfo>,
    output: String,
    /// `#[tool(..)]`: the effect (`read`/`write`) and the description.
    tool: Option<(String, String)>,
    /// `#[route(..)]`.
    route: Option<RouteAttr>,
    /// Each `#[header(..)]`.
    headers: Vec<HeaderAttr>,
    /// The position and the marker type of each argument on the wire, or `None` when
    /// HTTP cannot serve the method.
    sources: Option<Vec<(usize, syn::Ident)>>,
}

/// `#[route(VERB, "path")]`: the verb as a variant of `contract::Verb`, and the path,
/// already checked.
struct RouteAttr {
    verb: syn::Ident,
    path: LitStr,
}

impl syn::parse::Parse for RouteAttr {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let written: syn::Ident = input.parse()?;
        let verb = match written.to_string().as_str() {
            "GET" => "Get",
            "POST" => "Post",
            "PUT" => "Put",
            "PATCH" => "Patch",
            "DELETE" => "Delete",
            _ => {
                return Err(syn::Error::new_spanned(
                    written,
                    "a route's verb is `GET`, `POST`, `PUT`, `PATCH` or `DELETE`",
                ))
            }
        };
        let verb = syn::Ident::new(verb, written.span());
        input.parse::<syn::Token![,]>()?;
        let path: LitStr = input.parse()?;
        if !input.is_empty() {
            return Err(input.error("`#[route]` takes a verb and a path, and nothing else"));
        }
        check_route_path(&path, "route", "facade's")?;
        Ok(Self { verb, path })
    }
}

/// `#[header("If-Match")]` or `#[header("If-Match", required)]`, already checked.
struct HeaderAttr {
    name: String,
    required: bool,
}

impl syn::parse::Parse for HeaderAttr {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let written: LitStr = input.parse()?;
        let name = written.value();
        let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        if name.is_empty() || !name.chars().all(token) {
            return Err(syn::Error::new_spanned(
                written,
                "this is not the name of a header",
            ));
        }
        // OpenAPI ignores the first three as parameters, and the others are how a caller
        // proves who they are, which is not the method's to read.
        const TAKEN: [&str; 5] = [
            "accept",
            "content-type",
            "authorization",
            "cookie",
            "x-api-key",
        ];
        if TAKEN.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(syn::Error::new_spanned(
                written,
                "the framework reads this header, so a method does not declare it",
            ));
        }
        let mut required = false;
        if !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            let word: syn::Ident = input.parse()?;
            if word != "required" || !input.is_empty() {
                return Err(syn::Error::new_spanned(
                    word,
                    "after its name, `#[header]` takes only `required`",
                ));
            }
            required = true;
        }
        Ok(Self { name, required })
    }
}

impl quote::ToTokens for HeaderAttr {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        let Self { name, required } = self;
        tokens.extend(quote! {
            ::seiva_core::contract::DeclaredHeader { name: #name, required: #required }
        });
    }
}

/// The name in a `{name}` segment.
fn segment_param(segment: &str) -> Option<&str> {
    segment.strip_prefix('{')?.strip_suffix('}')
}

/// Refuses a path the router would refuse at boot, or that would leave its facade.
/// `of` is what it is the path of, and `after` what comes before it.
fn check_route_path(path: &LitStr, of: &str, after: &str) -> syn::Result<()> {
    let text = path.value();
    let fail = |message: String| Err(syn::Error::new_spanned(path, message));
    if text.is_empty() {
        return Ok(());
    }
    if text.starts_with('/') {
        return fail(format!(
            "a {of}'s path is added to the {after}, so it does not start with `/`: write `{}`",
            text.trim_start_matches('/')
        ));
    }
    let mut names: Vec<&str> = Vec::new();
    for segment in text.split('/') {
        if let Some(name) = segment_param(segment) {
            if syn::parse_str::<syn::Ident>(name).is_err() {
                return fail(format!("`{{{name}}}` is not the name of a parameter"));
            }
            if names.contains(&name) {
                return fail(format!("`{{{name}}}` appears twice in the path"));
            }
            names.push(name);
        } else if segment.is_empty() || segment == "." || segment == ".." {
            return fail(format!("a {of}'s path has no empty, `.` or `..` segment"));
        } else if !segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
        {
            return fail(format!(
                "`{segment}` is neither a `{{name}}` nor plain text (letters, digits, `-`, `_`, \
                 `.` and `~`)"
            ));
        }
    }
    Ok(())
}

/// Where HTTP reads each argument that is not the context, as its position and the marker
/// type in `seiva_core::contract`. It must agree with `FacadeDescriptor::route`.
///
/// A mistake against a declared path, the facade's or the method's, is an error. A method
/// with neither, whose parameters its route cannot carry, gives `Ok(None)`: a facade may
/// never be served over HTTP.
fn arg_sources(
    sig: &syn::Signature,
    params: &[ParamInfo],
    facade: Option<&LitStr>,
    route: Option<&RouteAttr>,
) -> syn::Result<Option<Vec<(usize, syn::Ident)>>> {
    let method = sig.ident.to_string();
    let wire = params.iter().enumerate().filter(|(_, param)| !param.is_ctx);
    let mut names: Vec<String> = Vec::new();
    for path in facade.into_iter().chain(route.map(|route| &route.path)) {
        for name in path.value().split('/').filter_map(segment_param) {
            let fail = |message| Err(syn::Error::new_spanned(path, message));
            if names.iter().any(|known| known == name) {
                return fail(format!(
                    "`{{{name}}}` is already in the facade's path: give this one another name"
                ));
            }
            if !wire.clone().any(|(_, param)| param.name == name) {
                return fail(format!(
                    "`{{{name}}}` has no parameter of that name in `{method}`"
                ));
            }
            names.push(name.to_owned());
        }
    }

    // `get` adds its id to the path, whatever it is called.
    let by_name = route.is_none();
    if by_name && method == "get" {
        let mut left = wire
            .clone()
            .filter(|(_, param)| !names.contains(&param.name));
        match (left.next(), left.next()) {
            (Some((_, id)), None) => names.push(id.name.clone()),
            _ if facade.is_none() => return Ok(None),
            _ => {
                return Err(syn::Error::new_spanned(
                    sig,
                    "`get` takes one id, besides the context and the parameters in the \
                     facade's path; to read something else, declare a `#[route(..)]`",
                ))
            }
        }
    }

    let from_query = match route {
        Some(route) => route.verb == "Get" || route.verb == "Delete",
        None => method == "get" || method == "list",
    };
    let (rest, rest_is) = if from_query {
        ("FromQuery", "the query")
    } else {
        ("FromBody", "the JSON body")
    };
    let mut left_over: Option<&str> = None;
    let mut sources = Vec::new();
    for (index, param) in wire {
        let in_path = names.contains(&param.name);
        match left_over {
            Some(first) if in_path && !from_query => {
                return Err(syn::Error::new_spanned(
                    &sig.inputs,
                    format!(
                        "`{first}` is {rest_is} of this route, so it comes after `{}`, which is \
                         in the path",
                        param.name
                    ),
                ))
            }
            Some(_) if !in_path && by_name && facade.is_none() => return Ok(None),
            Some(first) if !in_path => {
                return Err(syn::Error::new_spanned(
                    &sig.inputs,
                    format!(
                        "`{first}` and `{}` are not in the path, and a route has only one \
                         parameter left for {rest_is}: put them in one DTO, or add them to the \
                         path",
                        param.name
                    ),
                ))
            }
            None if !in_path => left_over = Some(&param.name),
            _ => {}
        }
        sources.push((
            index,
            format_ident!("{}", if in_path { "FromPath" } else { rest }),
        ));
    }
    Ok(Some(sources))
}

/// The method's doc comment, one line per `///` line, trimmed and joined.
fn doc_text(attrs: &[syn::Attribute]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &nv.value
            {
                lines.push(s.value().trim().to_owned());
            }
        }
    }
    // Paragraphs keep their break; lines inside a paragraph join with a space.
    let mut out = String::new();
    for line in lines {
        if line.is_empty() {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push_str("\n\n");
            }
        } else {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push(' ');
            }
            out.push_str(&line);
        }
    }
    out.trim().to_owned()
}

/// Renders a type (or any token stream) as a canonical, space-stable string so
/// descriptor consumers (the gRPC and OpenAPI generators) can match on it.
/// `quote!` puts a space between every token; we drop the spaces that sit
/// against punctuation but keep one between two word tokens (e.g. `dyn Trait`),
/// then normalise a comma to be followed by exactly one space.
fn render_tokens(tokens: proc_macro2::TokenStream) -> String {
    let raw = tokens.to_string();
    let wordish = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' {
            let prev = out.chars().last();
            let next = *chars.peek().unwrap_or(&' ');
            if prev.is_some_and(wordish) && wordish(next) {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    // Re-insert a single space after every comma (none was kept above).
    out.split(',')
        .map(str::trim_start)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Marks a trait as a module's versioned public contract.
///
/// Applied as `#[seiva::facade(version = "v1")]` (the `version` defaults to
/// `"v1"` if omitted). The trait is re-emitted unchanged except that the
/// per-method helper attributes (`#[requires(..)]`, `#[public]`, `#[route(..)]`,
/// `#[tool(..)]`, `#[policy(..)]`, `#[cached(..)]`) are consumed.
/// `#[route(PATCH, "{id}")]` declares the HTTP verb and path of a method, which otherwise
/// come from its name (ADR 0065; see `seiva::contract::DeclaredRoute`). `path =
/// "projects/{project}/vms"` puts the whole facade under a parent (see
/// `seiva::contract::FacadeDescriptor`). `unknown_fields = "ignore"` lets HTTP drop a body
/// field that the DTO does not declare, instead of refusing it (ADR 0068). `#[tool(effect = "read" |
/// "write")]` opts a method in as an agent tool (ADR 0048 §3): the effect is
/// required, the doc comment (or `description = ".."`) is its description, and a
/// write tool cannot be `#[public]` — each a compile error otherwise. Alongside
/// it, the macro generates a
///
/// # Authorization is fail-closed
///
/// Every method must declare its access policy (OWASP API5). A method with neither
/// `#[requires("perm")]` nor `#[public]` is a **compile error**, so forgetting to
/// guard a route cannot silently expose it. `#[public]` is the explicit, auditable
/// way to serve a method without authorization.
/// zero-sized `<Trait>Facade` type implementing `seiva::contract::Facade`,
/// whose `DESCRIPTOR` lists the facade name, version, and every method with the
/// permission its `#[requires(..)]` declared. That descriptor is read by the
/// `.proto`/gRPC generator and by the `[[uses]]`/`[[allow]]` contract checks.
#[proc_macro_attribute]
pub fn facade(attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut version = String::from("v1");
    let mut path: Option<LitStr> = None;
    let mut unknown_fields = format_ident!("Refuse");
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("version") {
            version = meta.value()?.parse::<LitStr>()?.value();
            Ok(())
        } else if meta.path.is_ident("path") {
            let written = meta.value()?.parse::<LitStr>()?;
            if written.value().is_empty() {
                return Err(syn::Error::new_spanned(
                    written,
                    "a facade's path is not empty; leave `path` out to use the plural of its name",
                ));
            }
            check_route_path(&written, "facade", "version")?;
            path = Some(written);
            Ok(())
        } else if meta.path.is_ident("unknown_fields") {
            let written = meta.value()?.parse::<LitStr>()?;
            unknown_fields = match written.value().as_str() {
                "refuse" => format_ident!("Refuse"),
                "ignore" => format_ident!("Ignore"),
                _ => {
                    return Err(syn::Error::new_spanned(
                        written,
                        "expected `\"refuse\"`, the default, or `\"ignore\"`",
                    ))
                }
            };
            Ok(())
        } else {
            Err(meta.error(
                "unknown `facade` option; expected `version = \"..\"`, `path = \"..\"` or \
                 `unknown_fields = \"ignore\"`",
            ))
        }
    });
    syn::parse_macro_input!(attr with parser);

    let mut item_trait = syn::parse_macro_input!(item as ItemTrait);

    // Collect each method's name, required permission and full signature
    // (parameters + return type), and strip the helper attributes so the
    // re-emitted trait compiles as ordinary Rust.
    let mut methods: Vec<MethodInfo> = Vec::new();
    for trait_item in &mut item_trait.items {
        let TraitItem::Fn(method) = trait_item else {
            continue;
        };
        let mut requires = String::new();
        let mut is_public = false;
        let mut errors: Vec<syn::Error> = Vec::new();
        let doc = doc_text(&method.attrs);
        let mut tool: Option<(String, String)> = None;
        let mut route: Option<RouteAttr> = None;
        let mut headers: Vec<HeaderAttr> = Vec::new();
        method.attrs.retain(|attr| {
            if attr.path().is_ident("route") {
                match attr.parse_args::<RouteAttr>() {
                    Ok(_) if route.is_some() => {
                        errors.push(syn::Error::new_spanned(attr, "`#[route]` appears twice"));
                    }
                    Ok(parsed) => route = Some(parsed),
                    Err(err) => errors.push(err),
                }
                return false;
            }
            if attr.path().is_ident("header") {
                match attr.parse_args::<HeaderAttr>() {
                    Ok(new)
                        if headers
                            .iter()
                            .any(|h| h.name.eq_ignore_ascii_case(&new.name)) =>
                    {
                        errors.push(syn::Error::new_spanned(attr, "this header appears twice"));
                    }
                    Ok(new) => headers.push(new),
                    Err(err) => errors.push(err),
                }
                return false;
            }
            if attr.path().is_ident("tool") {
                // `#[tool(effect = "read" | "write", description = "..")]` — opts the
                // method in as an agent tool (ADR 0048 §3). The effect is required.
                let mut effect = String::new();
                let mut description = String::new();
                let parsed = match &attr.meta {
                    syn::Meta::List(_) => attr.parse_nested_meta(|meta| {
                        if meta.path.is_ident("effect") {
                            effect = meta.value()?.parse::<LitStr>()?.value();
                            Ok(())
                        } else if meta.path.is_ident("description") {
                            description = meta.value()?.parse::<LitStr>()?.value();
                            Ok(())
                        } else {
                            Err(meta
                                .error("unknown `tool` option; expected `effect` or `description`"))
                        }
                    }),
                    _ => Ok(()),
                };
                if let Err(err) = parsed {
                    errors.push(err);
                } else if effect != "read" && effect != "write" {
                    errors.push(syn::Error::new_spanned(
                        attr,
                        "`#[tool]` needs `effect = \"read\"` or `effect = \"write\"`: a tool's \
                         effect is a compile-time fact, not a guess",
                    ));
                } else if tool.is_some() {
                    errors.push(syn::Error::new_spanned(attr, "`#[tool]` appears twice"));
                } else {
                    tool = Some((effect, description));
                }
                return false;
            }
            if attr.path().is_ident("requires") {
                match attr.parse_args::<LitStr>() {
                    Ok(lit) => requires = lit.value(),
                    Err(err) => errors.push(err),
                }
                false
            } else if attr.path().is_ident("public") {
                // An explicit, auditable opt-out of the permission guard. Must take
                // no arguments: `#[public]`, not `#[public(..)]`.
                if !matches!(attr.meta, syn::Meta::Path(_)) {
                    errors.push(syn::Error::new_spanned(
                        attr,
                        "`#[public]` takes no arguments",
                    ));
                }
                is_public = true;
                false
            } else {
                // `policy` and `cached` are recognised contract attributes whose
                // behaviour lands in a later phase; consume them now so the
                // trait compiles, rather than leaving an unknown attribute.
                !(attr.path().is_ident("policy") || attr.path().is_ident("cached"))
            }
        });
        if let Some(err) = errors.into_iter().next() {
            return err.to_compile_error().into();
        }
        if let Some((effect, description)) = &mut tool {
            if description.trim().is_empty() {
                *description = doc.clone();
            }
            if description.trim().is_empty() {
                return syn::Error::new_spanned(
                    &method.sig,
                    format!(
                        "tool `{}` has no description: add a doc comment (or \
                         `description = \"..\"`) — a tool the model cannot understand is \
                         one it will misuse",
                        method.sig.ident
                    ),
                )
                .to_compile_error()
                .into();
            }
            if is_public && effect == "write" {
                return syn::Error::new_spanned(
                    &method.sig,
                    format!(
                        "tool `{}` writes, so it cannot be `#[public]`: an agent acts on behalf \
                         of a person, who must hold a permission for it",
                        method.sig.ident
                    ),
                )
                .to_compile_error()
                .into();
            }
        }

        // Authorization is fail-CLOSED at compile time (OWASP API5 — broken
        // function-level authorization): every facade method must state its access
        // policy. Forgetting `#[requires(..)]` no longer produces a silently public
        // route — it fails the build with an actionable message. A route meant to be
        // public says so explicitly with `#[public]`, which keeps `requires` empty —
        // the sentinel the guard reads as "no authorization" (see `permission_guard`).
        if requires.is_empty() && !is_public {
            return syn::Error::new_spanned(
                &method.sig,
                format!(
                    "facade method `{}` declares no access policy: add \
                     `#[requires(\"permission\")]` to guard it, or `#[public]` to \
                     expose it without authorization (an explicit, auditable choice)",
                    method.sig.ident
                ),
            )
            .to_compile_error()
            .into();
        }

        // Parameters: skip the `&self` receiver; capture each typed argument's
        // name and canonical type. A non-ident pattern (rare in a facade) is
        // rendered from its tokens so nothing is silently lost.
        let mut params: Vec<ParamInfo> = Vec::new();
        for input in &method.sig.inputs {
            let FnArg::Typed(pat_type) = input else {
                continue; // the receiver
            };
            let name = match pat_type.pat.as_ref() {
                Pat::Ident(pat_ident) => pat_ident.ident.to_string(),
                other => render_tokens(quote!(#other)),
            };
            let ty = &pat_type.ty;
            params.push(ParamInfo {
                name,
                ty: render_tokens(quote!(#ty)),
                is_ctx: is_ctx_type(ty),
            });
        }

        let unread = if headers.is_empty() {
            None
        } else if !params.iter().any(|param| param.is_ctx) {
            Some("declares a header, and reads it with `ctx.header(..)`: add a `&Ctx` parameter")
        } else if tool.is_some() && headers.iter().any(|header| header.required) {
            Some("is a `#[tool]`, and an agent sends no headers: it cannot require one")
        } else {
            None
        };
        if let Some(why) = unread {
            let message = format!("facade method `{}` {why}", method.sig.ident);
            return syn::Error::new_spanned(&method.sig, message)
                .to_compile_error()
                .into();
        }

        let sources = match arg_sources(&method.sig, &params, path.as_ref(), route.as_ref()) {
            Ok(sources) => sources,
            Err(err) => return err.to_compile_error().into(),
        };

        // Return type: `()` when the method returns nothing. `async fn` desugars
        // to a future, but syn reports the return type as written in the trait.
        let output = match &method.sig.output {
            ReturnType::Default => "()".to_string(),
            ReturnType::Type(_, ty) => render_tokens(quote!(#ty)),
        };

        methods.push(MethodInfo {
            name: method.sig.ident.to_string(),
            requires,
            params,
            output,
            tool,
            route,
            headers,
            sources,
        });
    }

    let vis = &item_trait.vis;
    let trait_ident = &item_trait.ident;
    let facade_ty = format_ident!("{}Facade", trait_ident);
    let name_str = trait_ident.to_string();
    let doc = format!(
        "Machine-readable contract descriptor for the `{trait_ident}` facade, \
         generated by `#[seiva::facade]`."
    );
    let method_descs = methods.iter().map(|method| {
        let MethodInfo {
            name,
            requires,
            params,
            output,
            route,
            headers,
            ..
        } = method;
        let route = match route {
            None => quote!(::core::option::Option::None),
            Some(RouteAttr { verb, path }) => quote! {
                ::core::option::Option::Some(::seiva_core::contract::DeclaredRoute {
                    verb: ::seiva_core::contract::Verb::#verb,
                    path: #path,
                })
            },
        };
        let param_descs = params.iter().map(|ParamInfo { name, ty, .. }| {
            quote! {
                ::seiva_core::contract::Param { name: #name, ty: #ty }
            }
        });
        quote! {
            ::seiva_core::contract::MethodDescriptor {
                name: #name,
                requires: #requires,
                params: &[ #(#param_descs),* ],
                output: #output,
                route: #route,
                headers: &[ #(#headers),* ],
            }
        }
    });

    let facade_path = match &path {
        None => quote!(::core::option::Option::None),
        Some(path) => quote!(::core::option::Option::Some(#path)),
    };

    // Where HTTP reads each argument, for `#[seiva::controller]` (ADR 0065). A method
    // whose parameters no route fits gets none: only a controller for it fails.
    let markers = methods.iter().filter_map(|method| {
        let sources = method.sources.as_ref()?;
        let name = &method.name;
        let key = quote!({ ::seiva_core::contract::method_key(#name) });
        let args = sources.iter().map(|(index, source)| {
            let arg_name = &method.params[*index].name;
            quote! {
                impl ::seiva_core::contract::ArgOf<#key, #index> for #facade_ty {
                    type Source = ::seiva_core::contract::#source;
                    const NAME: &'static str = #arg_name;
                }
            }
        });
        Some(quote! {
            impl ::seiva_core::contract::HttpMethod<#key> for #facade_ty {}
            #(#args)*
        })
    });

    let tool_descs = methods.iter().filter_map(|method| {
        let (effect, description) = method.tool.as_ref()?;
        let name = &method.name;
        let effect = if effect == "write" {
            quote!(::seiva_core::contract::ToolEffect::Write)
        } else {
            quote!(::seiva_core::contract::ToolEffect::Read)
        };
        Some(quote! {
            ::seiva_core::contract::ToolDescriptor { method: #name, effect: #effect, description: #description }
        })
    });

    quote! {
        // `async fn` in a public trait warns by default; a facade is a contract,
        // not a `dyn`-dispatched object, so the warning does not apply here.
        #[allow(async_fn_in_trait)]
        #item_trait

        #[doc = #doc]
        #vis struct #facade_ty;

        impl ::seiva_core::contract::Facade for #facade_ty {
            const DESCRIPTOR: ::seiva_core::contract::FacadeDescriptor =
                ::seiva_core::contract::FacadeDescriptor {
                    name: #name_str,
                    version: #version,
                    path: #facade_path,
                    unknown_fields: ::seiva_core::contract::UnknownFields::#unknown_fields,
                    methods: &[ #(#method_descs),* ],
                };
            const TOOLS: &'static [::seiva_core::contract::ToolDescriptor] = &[ #(#tool_descs),* ];
        }

        #(#markers)*

        // Register the facade in the link-time inventory so the runtime can
        // discover every mounted facade for `/openapi.json` (OWASP API9) without
        // a hand-maintained list.
        ::seiva_core::inventory::submit! {
            ::seiva_core::contract::FacadeRegistration {
                descriptor: <#facade_ty as ::seiva_core::contract::Facade>::DESCRIPTOR,
            }
        }
    }
    .into()
}

/// Derives `seiva::schema::WireSchema` for a DTO so it contributes its
/// own JSON Schema fragment to the OpenAPI generator, with no reflection (ADR
/// 0007). Applied as `#[derive(seiva::WireSchema)]` (re-exported as
/// `seiva::WireSchema`).
///
/// It implements `WireSchema` — an `object` schema whose properties are the
/// struct's fields, each field's schema composed from its type via
/// `<FieldTy as WireSchema>::schema()` — and registers the type by name in the
/// link-time schema inventory so a generator holding only a type-name string can
/// resolve the real shape. A field typed `Option<T>` is optional (left out of
/// `required`) and carries `T`'s schema.
///
/// Supports a struct with named fields — the shape of a wire DTO. A tuple
/// struct, a unit struct or an enum is rejected with a compile error, since those
/// have no field-name → schema mapping to document.
#[proc_macro_derive(WireSchema)]
pub fn derive_wire_schema(item: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(item as DeriveInput);
    let ident = &input.ident;
    let name_str = ident.to_string();

    // A generic DTO would need its schema parameterised per instantiation; the
    // by-name registry keys on a single name, so reject generics explicitly
    // rather than emit a registration that cannot be resolved.
    if !input.generics.params.is_empty() {
        return syn::Error::new_spanned(
            &input.generics,
            "WireSchema does not support generic types",
        )
        .to_compile_error()
        .into();
    }

    // The container's serde attributes that move the wire (`rename_all`,
    // `default`), parsed once and applied below so the published schema matches
    // the JSON serde actually emits (ADR 0007 fidelity, SC-1).
    let container = match parse_container_serde(&input.attrs) {
        Ok(c) => c,
        Err(e) => return e.to_compile_error().into(),
    };

    // The body of the generated `schema()`: an `object` for a struct with named
    // fields, or a string-`enum` for a C-like (unit-variant) enum.
    let schema_body = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => {
                let mut field_descs = Vec::new();
                for field in &named.named {
                    let serde = match parse_field_serde(&field.attrs) {
                        Ok(s) => s,
                        Err(e) => return e.to_compile_error().into(),
                    };
                    // `#[serde(skip)]`/`skip_serializing`: the field never appears
                    // on the wire, so it must not appear in the schema.
                    if serde.skip {
                        continue;
                    }
                    // `#[serde(flatten)]`: merged into the parent at run time (see
                    // `object_schema`); its name and `required` are unused.
                    if serde.flatten {
                        let schema_ty = field.ty.clone();
                        field_descs.push(quote! {
                            ::seiva_core::schema::Field {
                                name: "",
                                schema: <#schema_ty as ::seiva_core::schema::WireSchema>::schema,
                                required: false,
                                flatten: true,
                            }
                        });
                        continue;
                    }
                    let rust_name = field.ident.as_ref().expect("named field").to_string();
                    // Wire name: an explicit field `rename` wins; otherwise the
                    // container's `rename_all` rule, if any; otherwise the Rust name.
                    let wire_name = match serde.rename {
                        Some(name) => name,
                        None => match &container.rename_all {
                            Some(rule) => match apply_rename_all_field(rule, &rust_name) {
                                Ok(name) => name,
                                Err(msg) => {
                                    return syn::Error::new_spanned(field, msg)
                                        .to_compile_error()
                                        .into()
                                }
                            },
                            None => rust_name,
                        },
                    };
                    // An `Option<T>` field documents `T`'s schema and is optional.
                    let (schema_ty, is_option) = match generic_inner(&field.ty, "Option") {
                        Some(inner) => (inner, true),
                        None => (field.ty.clone(), false),
                    };
                    // Required unless it may legitimately be absent from the wire:
                    // an `Option`, a `default`/`skip_serializing_if`/`skip_deserializing`
                    // field, or any field under a container-level `#[serde(default)]`.
                    let is_change = generic_inner(&field.ty, "Change").is_some();
                    let absent = serde.not_required || (serde.skip_serializing_if && !is_change);
                    let required = !is_option && !absent && !container.default;
                    field_descs.push(quote! {
                        ::seiva_core::schema::Field {
                            name: #wire_name,
                            schema: <#schema_ty as ::seiva_core::schema::WireSchema>::schema,
                            required: #required,
                            flatten: false,
                        }
                    });
                }
                quote! { ::seiva_core::schema::object_schema(&[ #(#field_descs),* ]) }
            }
            _ => {
                return syn::Error::new_spanned(
                    ident,
                    "WireSchema supports a struct with named fields (a wire DTO)",
                )
                .to_compile_error()
                .into();
            }
        },
        Data::Enum(data) => {
            // Only C-like enums (every variant a unit) map faithfully to a string
            // enum. A data-carrying variant would need a `oneOf`, not yet supported.
            if let Some(bad) = data
                .variants
                .iter()
                .find(|v| !matches!(v.fields, Fields::Unit))
            {
                return syn::Error::new_spanned(
                    bad,
                    "WireSchema supports only unit-variant (C-like) enums; a data-carrying \
                     variant would need a `oneOf`, which is not yet supported",
                )
                .to_compile_error()
                .into();
            }
            // Variant wire names mirror serde: an explicit variant `rename` wins,
            // otherwise the container `rename_all` rule, otherwise the Rust name.
            let mut variant_names = Vec::new();
            for variant in &data.variants {
                let serde = match parse_field_serde(&variant.attrs) {
                    Ok(s) => s,
                    Err(e) => return e.to_compile_error().into(),
                };
                let rust_name = variant.ident.to_string();
                let wire_name = match serde.rename {
                    Some(name) => name,
                    None => match &container.rename_all {
                        Some(rule) => match apply_rename_all_variant(rule, &rust_name) {
                            Ok(name) => name,
                            Err(msg) => {
                                return syn::Error::new_spanned(variant, msg)
                                    .to_compile_error()
                                    .into()
                            }
                        },
                        None => rust_name,
                    },
                };
                variant_names.push(wire_name);
            }
            quote! { ::seiva_core::schema::enum_schema(&[ #(#variant_names),* ]) }
        }
        Data::Union(_) => {
            return syn::Error::new_spanned(ident, "WireSchema does not support a union")
                .to_compile_error()
                .into();
        }
    };

    quote! {
        impl ::seiva_core::schema::WireSchema for #ident {
            fn schema() -> ::seiva_core::serde_json::Value {
                #schema_body
            }
        }

        // Register the type by name so a generator with only a type-name string
        // (the facade descriptor carries names, not shapes) resolves the real
        // schema through `seiva::schema::registered_schema`.
        ::seiva_core::inventory::submit! {
            ::seiva_core::schema::SchemaRegistration {
                name: #name_str,
                schema: <#ident as ::seiva_core::schema::WireSchema>::schema,
            }
        }
    }
    .into()
}

/// A struct/enum container's serde attributes that move the JSON wire.
#[derive(Default)]
struct SerdeContainer {
    /// `#[serde(rename_all = "...")]` — the case rule applied to every field name.
    rename_all: Option<String>,
    /// `#[serde(default)]` (bare or `= "path"`) — makes every field optional.
    default: bool,
}

/// A field's/variant's serde attributes that move the JSON wire.
#[derive(Default)]
struct SerdeField {
    /// `#[serde(rename = "...")]` — the explicit wire name (field or variant).
    rename: Option<String>,
    /// `#[serde(skip)]`/`skip_serializing` — the field never reaches the wire.
    skip: bool,
    /// `default`/`skip_deserializing` — may be absent, so not required even though the
    /// type is not an `Option`.
    not_required: bool,
    /// `skip_serializing_if` — may be absent when written. Not required either, except
    /// on a `Change<_>`: that is a request field, and reading it without a default fails.
    skip_serializing_if: bool,
    /// `#[serde(flatten)]` — merged into the parent object.
    flatten: bool,
}

/// Parses the serde attributes on a container (struct/enum). Fails closed on
/// `#[serde(transparent)]`, which changes the wire shape to something an object
/// schema cannot express — turning a would-be silent lie into a compile error
/// (SC-1 / ADR 0007).
fn parse_container_serde(attrs: &[syn::Attribute]) -> Result<SerdeContainer, syn::Error> {
    let mut container = SerdeContainer::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename_all") {
                if meta.input.peek(syn::Token![=]) {
                    container.rename_all = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    // `rename_all(serialize = "...", deserialize = "...")`: the wire
                    // this schema documents is the serialised one, so take serialize.
                    meta.parse_nested_meta(|inner| {
                        if inner.path.is_ident("serialize") {
                            container.rename_all = Some(inner.value()?.parse::<LitStr>()?.value());
                        } else if inner.input.peek(syn::Token![=]) {
                            inner.value()?.parse::<syn::Expr>()?;
                        }
                        Ok(())
                    })?;
                }
            } else if meta.path.is_ident("default") {
                container.default = true;
                if meta.input.peek(syn::Token![=]) {
                    meta.value()?.parse::<syn::Expr>()?;
                }
            } else if meta.path.is_ident("transparent") {
                return Err(meta.error(
                    "WireSchema cannot reflect `#[serde(transparent)]`: the struct serialises as \
                     its single field, a shape an object schema cannot express. Remove it from \
                     this DTO so the published schema cannot lie.",
                ));
            } else {
                consume_unknown_serde(&meta)?;
            }
            Ok(())
        })?;
    }
    Ok(container)
}

/// Parses the serde attributes on one field or enum variant. Fails closed on
/// `with`/`serialize_with`/`deserialize_with`, which replace the value's wire
/// shape with something the schema cannot see (SC-1 / ADR 0007).
fn parse_field_serde(attrs: &[syn::Attribute]) -> Result<SerdeField, syn::Error> {
    let mut field = SerdeField::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                if meta.input.peek(syn::Token![=]) {
                    field.rename = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    // `rename(serialize = "...", deserialize = "...")`: take serialize.
                    meta.parse_nested_meta(|inner| {
                        if inner.path.is_ident("serialize") {
                            field.rename = Some(inner.value()?.parse::<LitStr>()?.value());
                        } else if inner.input.peek(syn::Token![=]) {
                            inner.value()?.parse::<syn::Expr>()?;
                        }
                        Ok(())
                    })?;
                }
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_serializing") {
                field.skip = true;
            } else if meta.path.is_ident("skip_deserializing")
                || meta.path.is_ident("skip_serializing_if")
                || meta.path.is_ident("default")
            {
                if meta.path.is_ident("skip_serializing_if") {
                    field.skip_serializing_if = true;
                } else {
                    field.not_required = true;
                }
                if meta.input.peek(syn::Token![=]) {
                    meta.value()?.parse::<syn::Expr>()?;
                }
            } else if meta.path.is_ident("flatten") {
                field.flatten = true;
            } else if meta.path.is_ident("with")
                || meta.path.is_ident("serialize_with")
                || meta.path.is_ident("deserialize_with")
            {
                return Err(meta.error(
                    "WireSchema cannot reflect `#[serde(with/serialize_with/deserialize_with)]`: it \
                     replaces the field's wire shape with something the schema cannot see. Remove \
                     the attribute, or model the field as its wire type, so the schema cannot lie.",
                ));
            } else {
                consume_unknown_serde(&meta)?;
            }
            Ok(())
        })?;
    }
    Ok(field)
}

/// Consumes an unmodelled serde key's `= value` or `(...)` group so attribute
/// parsing continues without error. An unmodelled key that does not move the wire
/// (`deny_unknown_fields`, `bound`, `crate`, enum tagging, …) is simply ignored —
/// only the wire-shape-changing ones above are rejected.
fn consume_unknown_serde(meta: &syn::meta::ParseNestedMeta) -> Result<(), syn::Error> {
    if meta.input.peek(syn::Token![=]) {
        meta.value()?.parse::<syn::Expr>()?;
    } else if meta.input.peek(syn::token::Paren) {
        meta.parse_nested_meta(|inner| {
            if inner.input.peek(syn::Token![=]) {
                inner.value()?.parse::<syn::Expr>()?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Applies a serde `rename_all` rule to a **field** name (a `snake_case` source),
/// matching `serde_derive`'s `RenameRule::apply_to_field` exactly.
fn apply_rename_all_field(rule: &str, name: &str) -> Result<String, String> {
    let out = match rule {
        "lowercase" | "snake_case" => name.to_owned(),
        "UPPERCASE" | "SCREAMING_SNAKE_CASE" => name.to_ascii_uppercase(),
        "PascalCase" => pascal_from_snake(name),
        "camelCase" => lower_first(&pascal_from_snake(name)),
        "kebab-case" => name.replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => name.to_ascii_uppercase().replace('_', "-"),
        other => return Err(unknown_rename_all(other)),
    };
    Ok(out)
}

/// Applies a serde `rename_all` rule to an enum **variant** name (a `PascalCase`
/// source), matching `serde_derive`'s `RenameRule::apply_to_variant` exactly.
fn apply_rename_all_variant(rule: &str, name: &str) -> Result<String, String> {
    let out = match rule {
        "lowercase" => name.to_ascii_lowercase(),
        "UPPERCASE" => name.to_ascii_uppercase(),
        "PascalCase" => name.to_owned(),
        "camelCase" => lower_first(name),
        "snake_case" => snake_from_pascal(name),
        "SCREAMING_SNAKE_CASE" => snake_from_pascal(name).to_ascii_uppercase(),
        "kebab-case" => snake_from_pascal(name).replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => snake_from_pascal(name)
            .to_ascii_uppercase()
            .replace('_', "-"),
        other => return Err(unknown_rename_all(other)),
    };
    Ok(out)
}

/// The compile-error message for a `rename_all` rule string WireSchema does not
/// recognise — fail closed rather than emit a name serde would not produce.
fn unknown_rename_all(rule: &str) -> String {
    format!(
        "WireSchema does not recognise `#[serde(rename_all = \"{rule}\")]`; supported rules: \
         lowercase, UPPERCASE, PascalCase, camelCase, snake_case, SCREAMING_SNAKE_CASE, \
         kebab-case, SCREAMING-KEBAB-CASE"
    )
}

/// `foo_bar` → `FooBar` (capitalise each underscore-separated segment, join).
fn pascal_from_snake(name: &str) -> String {
    name.split('_')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// `FooBar` → `foo_bar` (insert `_` before each interior uppercase, lowercase all).
fn snake_from_pascal(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i != 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Lowercases only the first character (`FooBar` → `fooBar`).
fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// The inner type `T` of a `name<T>`, or `None` if the type is not a plain `name<_>`.
/// Matches on the final path segment, so for `Option`, `std::option::Option` and
/// `core::option::Option` are recognised too.
fn generic_inner(ty: &Type, name: &str) -> Option<Type> {
    let Type::Path(type_path) = ty else {
        return None;
    };
    let segment = type_path.path.segments.last()?;
    if segment.ident != name {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        GenericArgument::Type(inner) => Some(inner.clone()),
        _ => None,
    })
}

/// Converts a `CamelCase` trait name into a `snake_case` identifier fragment, so
/// the trait `Notes` yields the router builder `notes_router` and `UserAccounts`
/// yields `user_accounts_router`.
fn to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if i != 0 {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Whether a parameter type is the framework context (`Ctx` or `&Ctx`), which a
/// generated controller skips when mapping parameters to the wire. The match is
/// on the type's final path segment, so `&Ctx`, `Ctx`, `&self::Ctx` and
/// `crate::ctx::Ctx` are all recognised.
fn is_ctx_type(ty: &Type) -> bool {
    match ty {
        Type::Reference(reference) => is_ctx_type(&reference.elem),
        Type::Path(type_path) => type_path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Ctx"),
        _ => false,
    }
}

/// Whether a type is a plain value, or an `Option` or a `Vec` of one. It has no fields to
/// refuse, and `Validate` cannot be implemented for it outside `seiva-core`.
fn is_scalar_type(ty: &Type) -> bool {
    let Type::Path(type_path) = ty else {
        return false;
    };
    let Some(last) = type_path.path.segments.last() else {
        return false;
    };
    match &last.arguments {
        syn::PathArguments::None => [
            "String", "bool", "char", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16",
            "i32", "i64", "i128", "isize", "f32", "f64",
        ]
        .iter()
        .any(|name| last.ident == name),
        syn::PathArguments::AngleBracketed(inner) => {
            (last.ident == "Option" || last.ident == "Vec")
                && inner
                    .args
                    .iter()
                    .all(|arg| matches!(arg, syn::GenericArgument::Type(ty) if is_scalar_type(ty)))
        }
        syn::PathArguments::Parenthesized(_) => false,
    }
}

/// Generates an axum [`Router`](https://docs.rs/axum)-builder from a facade trait
/// impl, mounting each method as an HTTP route whose path **version** and
/// **required permission** are read from the facade descriptor at run time — never
/// hard-coded. Apply it to the trait impl of a facade already marked with
/// [`macro@facade`]:
///
/// ```ignore
/// #[seiva::controller]
/// impl Notes for NotesService { /* the trait methods */ }
/// ```
///
/// Alongside the **re-emitted, unchanged** impl, it generates a public function
/// `fn <trait>_router(service) -> axum::Router` (the trait `Notes` yields
/// `notes_router`). Inject a service value, get back a router ready to `.merge`
/// into an application. The impl itself is not touched — "no hidden magic": the
/// macro only ADDS the builder.
///
/// # Routing convention
///
/// The **resource** is the facade's descriptor name, lowercased and pluralised:
/// a name already ending in `s` is taken as plural (`Notes` → `notes`), a
/// consonant + `y` becomes `ies` (`Inventory` → `inventories`), otherwise `s` is
/// appended (`User` → `users`). The rule is intentionally small; name a facade to
/// suit it. The **version** is `descriptor.version`
/// verbatim. The method name chooses the HTTP method and path shape:
///
/// | method name | HTTP route                          | success | request data |
/// |-------------|-------------------------------------|---------|--------------|
/// | `create`    | `POST /{version}/{resource}`        | `201`   | JSON body    |
/// | `get`       | `GET /{version}/{resource}/{id}`    | `200`   | path `{id}`  |
/// | `list`      | `GET /{version}/{resource}`         | `200`   | query (opt.) |
/// | *other*     | `POST /{version}/{resource}/{name}` | `200`   | JSON body    |
///
/// A method that declares `#[route(VERB, "path")]` in the facade has that route
/// instead (ADR 0065; see `seiva::contract::DeclaredRoute`). It answers `204` with no
/// body when it returns `Result<(), _>`.
///
/// The required permission for each route is the method's
/// `#[requires(..)]`, read from the descriptor and enforced by
/// `seiva::http::permission_guard`. A method whose `requires` is empty is
/// unguarded.
///
/// # The generated handler
///
/// For every route the handler extracts the injected service from axum state,
/// deserialises the request into the facade's parameter DTO, calls the facade
/// method, maps the error to a transport-neutral `seiva_core::wire::Problem` and
/// serialises the `Ok` value to JSON (the HTTP edge wraps the `Problem` in
/// `seiva::http::ProblemResponse` to render it — ADR 0003):
///
/// - an argument in the **body** is read with `seiva::http::Valid<T>` (a validated
///   JSON body); a write with no such argument takes no body.
/// - a `create` answers with the `Location` of what it created, when the facade has a `get`
///   on the same path with one parameter more, and the answer has a field of its name.
/// - an argument in the **path** or the **query** is read with
///   `serde::Deserialize`, and a value that does not fit its type is a `400` problem.
///
/// The facade says which is which: `#[facade]` implements
/// `seiva::contract::ArgOf` for each argument, and the compiler resolves it here.
///
/// # Simplifying assumptions (first cut)
///
/// - The facade's **own** parameter DTO is the wire type: a write DTO must
///   implement `serde::Deserialize` + `seiva::http::Validate`, a `get`/`list`
///   parameter must implement `serde::Deserialize`, and every `Ok` type must
///   implement `serde::Serialize`.
/// - The method's **error** type must implement `Into<seiva_core::wire::Problem>`,
///   so each facade maps its failures to an RFC 9457 document (define
///   `impl From<MyError> for seiva_core::wire::Problem` in the facade) WITHOUT
///   depending on any transport crate; the HTTP edge wraps it in
///   `seiva::http::ProblemResponse`.
/// - A `&Ctx`/`Ctx` parameter is a framework context and is **skipped** when
///   mapping to the wire.
/// - The service is injected as axum state, so its type must be
///   `Clone + Send + Sync + 'static`.
/// - The generated handlers return `Result<_, Problem>`; `Problem` is kept small
///   enough (its strings are `Box<str>`) that it never trips
///   `clippy::result_large_err`, so the consuming crate needs no lint allowance.
///
/// Anything outside these shapes is a **compile error**, never silently wrong
/// code:
///
/// - applied to something other than `impl Trait for Type`;
/// - without `#[route]`, a `get` method without exactly one parameter, or any other
///   with more than one;
/// - any argument passed to `#[controller]` (it takes none).
///
/// # The hand-written equivalent
///
/// For the `Notes` facade (one guarded `create`), the macro generates exactly
/// what `seiva::http`'s `notes_router` writes by hand — the route path and the
/// guard permission both taken from `NotesFacade::DESCRIPTOR`:
///
/// ```ignore
/// pub fn notes_router<__S>(service: __S) -> axum::Router
/// where
///     __S: Notes + Clone + Send + Sync + 'static,
/// {
///     let descriptor = <NotesFacade as seiva::contract::Facade>::DESCRIPTOR;
///     let create = descriptor.method("create").expect("…");
///     let route = descriptor.route(create); // POST, "/v1/notes", 201
///     axum::Router::new()
///         .route(
///             &route.path,
///             axum::routing::on(/* route.verb */, /* handler calling service.create */).layer(
///                 axum::middleware::from_fn_with_state(
///                     seiva::http::RequiredPermission(create.requires), // "notes.create"
///                     seiva::http::permission_guard,
///                 ),
///             ),
///         )
///         .with_state(service)
/// }
/// ```
#[proc_macro_attribute]
pub fn controller(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = proc_macro2::TokenStream::from(attr);
    if !attr.is_empty() {
        return syn::Error::new_spanned(attr, "`#[seiva::controller]` takes no arguments")
            .to_compile_error()
            .into();
    }

    let item_impl = syn::parse_macro_input!(item as ItemImpl);

    // The impl must name a trait (`impl Trait for Type`): the trait path drives
    // the method calls and the `<Trait>Facade` descriptor lookup.
    let Some((trait_path, _)) = item_impl.trait_.clone() else {
        return syn::Error::new_spanned(
            &item_impl.self_ty,
            "`#[seiva::controller]` expects a trait impl, e.g. `impl Notes for NotesService`",
        )
        .to_compile_error()
        .into();
    };

    // `NotesFacade` lives beside the `Notes` trait: take the trait path and
    // rename its final segment, dropping any trait generic arguments.
    let mut facade_path = trait_path.clone();
    if let Some(last) = facade_path.segments.last_mut() {
        last.ident = format_ident!("{}Facade", last.ident);
        last.arguments = syn::PathArguments::None;
    }

    let trait_ident = &trait_path.segments.last().unwrap().ident;
    let fn_name = format_ident!("{}_router", to_snake_case(&trait_ident.to_string()));
    let self_ty = &item_impl.self_ty;

    // Build one leaf `Router` per method so that two methods sharing a path (e.g.
    // `create` POST and `list` GET both on `/{v}/{resource}`) coexist via `merge`
    // while keeping their own per-method permission guard.
    let mut route_blocks: Vec<proc_macro2::TokenStream> = Vec::new();
    for impl_item in &item_impl.items {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let method_ident = &method.sig.ident;
        let method_name = method_ident.to_string();

        // Every argument in the method's DECLARED order. A `&Ctx`/`Ctx` parameter gets the
        // injected request context (the authenticated `Principal`, so a handler can scope
        // by tenant server-side). Any other is read from where the contract says:
        // `#[facade]` implements `ArgOf` on the facade with a marker for its source, and
        // the compiler resolves it. This macro sees only the `impl`, so it does not know
        // whether it is the path, the query or the body (ADR 0065).
        let key = quote!({ ::seiva::contract::method_key(#method_name) });
        let mut reads: Vec<proc_macro2::TokenStream> = Vec::new();
        let mut ordered_call: Vec<proc_macro2::TokenStream> = Vec::new();
        let mut uses_ctx = false;
        let typed = method.sig.inputs.iter().filter_map(|input| match input {
            FnArg::Typed(pat_type) => Some(pat_type),
            FnArg::Receiver(_) => None,
        });
        for (index, pat_type) in typed.enumerate() {
            let ty = pat_type.ty.as_ref();
            if is_ctx_type(ty) {
                uses_ctx = true;
                ordered_call.push(match ty {
                    Type::Reference(_) => quote!(&__ctx),
                    _ => quote!(__ctx.clone()),
                });
                continue;
            }
            let arg = format_ident!("__arg{index}");
            let of = quote!(<#facade_path as ::seiva::contract::ArgOf<#key, #index>>);
            // The span of the type, so a DTO that cannot be read is reported there.
            let read = quote::quote_spanned! {ty.span()=>
                <#of::Source as ::seiva::http::args::Read<#ty>>::read
            };
            reads.push(quote! {
                let #arg: #ty = match #read::<#facade_path, #key, #index>(&mut __incoming).await {
                    ::core::result::Result::Ok(__value) => __value,
                    ::core::result::Result::Err(__rejection) => return __rejection,
                };
            });
            ordered_call.push(quote!(#arg));
        }
        // The context first: it takes nothing from the request that another needs.
        if uses_ctx {
            reads.insert(0, quote!(let __ctx = __incoming.ctx().await;));
        }
        let servable = quote::quote_spanned! {method_ident.span()=>
            __servable::<#key, #facade_path>();
        };

        let missing = format!("facade descriptor is missing method `{method_name}`");
        route_blocks.push(quote! {
            {
                let __method = __descriptor
                    .method(#method_name)
                    .expect(#missing);
                #servable
                let __route = __descriptor.route(__method);
                let __headers = __method.headers;
                let __unknown_fields = __descriptor.unknown_fields;
                let __location = __descriptor.location_param(__method);
                let __success = ::axum::http::StatusCode::from_u16(__route.success)
                    .expect("the contract resolves a valid HTTP status");
                let __leaf: ::axum::Router<#self_ty> = ::axum::Router::new().route(
                    &__route.path,
                    ::axum::routing::on(
                        ::seiva::http::method_filter(__route.verb),
                        move |
                            ::axum::extract::State(__service): ::axum::extract::State<#self_ty>,
                            __request: ::axum::extract::Request,
                        | async move {
                            let mut __incoming = ::seiva::http::args::Incoming::new(__request)
                                .unknown_fields(__unknown_fields);
                            let __location = __incoming.location(__location);
                            if let ::core::result::Result::Err(__refused) =
                                __incoming.headers(__headers)
                            {
                                return __refused;
                            }
                            #(#reads)*
                            // Both arms yield an `axum::Response`. The error maps
                            // to a transport-neutral `seiva_core::wire::Problem` (via
                            // the facade's `Into<Problem>`) and the HTTP edge wraps
                            // it in `ProblemResponse` — so the facade never names a
                            // transport crate (ADR 0003, F1).
                            let __response: ::axum::response::Response =
                                match <#self_ty as #trait_path>::#method_ident(
                                    &__service #(, #ordered_call)*
                                ).await {
                                    ::core::result::Result::Ok(__value) =>
                                        ::seiva::http::args::success(__success, __value, __location),
                                    ::core::result::Result::Err(__err) =>
                                        ::axum::response::IntoResponse::into_response(
                                            ::seiva::http::ProblemResponse(
                                                ::core::convert::Into::into(__err),
                                            ),
                                        ),
                                };
                            __response
                        },
                    )
                    .layer(::axum::middleware::from_fn_with_state(
                        ::seiva::http::RouteGuard::new(&__descriptor, __method),
                        ::seiva::http::route_guard,
                    )),
                );
                __router = __router.merge(__leaf);
            }
        });
    }

    // Copy the impl's generics/where-clause onto the builder and add the axum
    // state bound on the concrete service type.
    let (impl_generics, _type_generics, where_clause) = item_impl.generics.split_for_impl();
    let user_predicates = where_clause.map(|wc| {
        let predicates = &wc.predicates;
        quote!(#predicates)
    });

    let fn_doc = format!(
        "Builds the `{trait_ident}` controller router, mounting each facade \
         method as an HTTP route. Generated by `#[seiva::controller]`; the route \
         version and each route's required permission come from the facade \
         descriptor at run time. Inject a `Clone + Send + Sync + 'static` service."
    );

    quote! {
        #item_impl

        #[doc = #fn_doc]
        pub fn #fn_name #impl_generics (service: #self_ty) -> ::axum::Router
        where
            #self_ty: ::core::clone::Clone
                + ::core::marker::Send
                + ::core::marker::Sync
                + 'static,
            #user_predicates
        {
            let __descriptor =
                <#facade_path as ::seiva::contract::Facade>::DESCRIPTOR;
            fn __servable<const METHOD: u64, F: ::seiva::contract::HttpMethod<METHOD>>() {}
            let mut __router: ::axum::Router<#self_ty> = ::axum::Router::new();
            #(#route_blocks)*
            __router.with_state(service)
        }
    }
    .into()
}

/// Generates the agent tools of a facade from an `impl <Facade> for <Service>`
/// block, the way `#[seiva::controller]` generates its HTTP routes (ADR 0048 §3).
///
/// It emits `pub fn <trait_snake>_tools(service) -> seiva::mcp_server::FacadeTools`:
/// a dispatcher that calls the service method named by a tool call, with the
/// caller's context (the person's `Principal`, never an agent's) and the tool's
/// JSON arguments deserialized into the method's parameter. Only the methods the
/// facade marked `#[tool(..)]` are exposed (`<Trait>Facade::TOOLS`); the
/// permission each requires, its effect and its input schema come from the
/// descriptor. Applied next to (or instead of) `#[seiva::controller]`.
///
/// One parameter that is an object is the tool's input; with several, each is an
/// argument with its name. Every parameter besides an optional `&Ctx` is
/// `serde::Deserialize`, and a DTO that HTTP reads from the body is `Validate` too: it is
/// held to the same rules, before the method runs. The contract says which one is the
/// body, so a method that takes a DTO and that no route fits declares a `#[route(..)]`.
/// The `Ok` type is `serde::Serialize` and the error type is
/// `Into<seiva_core::wire::Problem>`. The crate using it turns on the `mcp-server`
/// feature of `seiva`.
#[proc_macro_attribute]
pub fn tools(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = proc_macro2::TokenStream::from(attr);
    if !attr.is_empty() {
        return syn::Error::new_spanned(attr, "`#[seiva::tools]` takes no arguments")
            .to_compile_error()
            .into();
    }
    let item_impl = syn::parse_macro_input!(item as ItemImpl);
    let Some((trait_path, _)) = item_impl.trait_.clone() else {
        return syn::Error::new_spanned(
            &item_impl.self_ty,
            "`#[seiva::tools]` expects a trait impl, e.g. `impl Payments for PaymentsService`",
        )
        .to_compile_error()
        .into();
    };
    let mut facade_path = trait_path.clone();
    if let Some(last) = facade_path.segments.last_mut() {
        last.ident = format_ident!("{}Facade", last.ident);
        last.arguments = syn::PathArguments::None;
    }
    let trait_ident = &trait_path.segments.last().unwrap().ident;
    let fn_name = format_ident!("{}_tools", to_snake_case(&trait_ident.to_string()));
    let self_ty = &item_impl.self_ty;

    let mut arms: Vec<proc_macro2::TokenStream> = Vec::new();
    for impl_item in &item_impl.items {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let method_ident = &method.sig.ident;
        let method_name = method_ident.to_string();
        let mut ordered_call: Vec<proc_macro2::TokenStream> = Vec::new();
        // Each argument is found by its place in the facade's method, whose names the
        // tool's schema has; the names in this `impl` may differ.
        let mut decode: Vec<proc_macro2::TokenStream> = Vec::new();
        let typed = method.sig.inputs.iter().filter_map(|input| match input {
            FnArg::Typed(pat_type) => Some(pat_type.ty.as_ref()),
            FnArg::Receiver(_) => None,
        });
        for (index, ty) in typed.enumerate() {
            if is_ctx_type(ty) {
                ordered_call.push(match ty {
                    Type::Reference(_) => quote!(&__ctx),
                    _ => quote!(__ctx.clone()),
                });
                continue;
            }
            let arg = format_ident!("__arg{index}");
            // `#[facade]` says whether HTTP reads this argument from the body, with the
            // same marker the controller uses.
            let source = if is_scalar_type(ty) {
                quote!(::seiva::mcp_server::__private::Scalar)
            } else {
                quote! {
                    <#facade_path as ::seiva::contract::ArgOf<
                        { ::seiva::contract::method_key(#method_name) }, #index
                    >>::Source
                }
            };
            // The span of the type, so a DTO that cannot be read is reported there.
            let from_args = quote::quote_spanned! {ty.span()=>
                ::seiva::mcp_server::__private::from_args::<#source, #ty>
            };
            decode.push(quote! {
                let #arg: #ty = #from_args(
                    __args,
                    &<#facade_path as ::seiva::contract::Facade>::DESCRIPTOR,
                    #method_name,
                    #index,
                )?;
            });
            ordered_call.push(quote!(#arg));
        }
        arms.push(quote! {
            #method_name => {
                #(#decode)*
                let __call: ::seiva::mcp_server::__private::ToolFuture =
                    ::std::boxed::Box::pin(async move { match <#self_ty as #trait_path>::#method_ident(&__service #(, #ordered_call)*).await {
                    ::core::result::Result::Ok(__value) => ::seiva::mcp_server::__private::to_value(&__value),
                    ::core::result::Result::Err(__err) => ::core::result::Result::Err(
                        ::seiva::mcp_server::__private::failed(__err),
                    ),
                } });
                ::core::result::Result::Ok(__call)
            }
        });
    }

    let (impl_generics, _type_generics, where_clause) = item_impl.generics.split_for_impl();
    let user_predicates = where_clause.map(|wc| {
        let predicates = &wc.predicates;
        quote!(#predicates)
    });
    let fn_doc = format!(
        "The agent tools of the `{trait_ident}` facade: the methods it marked \
         `#[tool(..)]`, dispatched to this service with the caller's context. \
         Generated by `#[seiva::tools]`; serve them with `seiva::mcp_server`."
    );
    quote! {
        #item_impl

        #[doc = #fn_doc]
        pub fn #fn_name #impl_generics (service: #self_ty) -> ::seiva::mcp_server::FacadeTools
        where
            #self_ty: ::core::clone::Clone
                + ::core::marker::Send
                + ::core::marker::Sync
                + 'static,
            #user_predicates
        {
            ::seiva::mcp_server::__private::facade_tools(
                <#facade_path as ::seiva::contract::Facade>::DESCRIPTOR,
                <#facade_path as ::seiva::contract::Facade>::TOOLS,
                move |__ctx: ::seiva::mcp_server::__private::Ctx,
                      __method: &::core::primitive::str,
                      __args: &::seiva::mcp_server::__private::Value| {
                    let __service = ::core::clone::Clone::clone(&service);
                    match __method {
                        #(#arms)*
                        __other => ::core::result::Result::Err(
                            ::seiva::mcp_server::__private::unknown(__other),
                        ),
                    }
                },
            )
        }
    }
    .into()
}
