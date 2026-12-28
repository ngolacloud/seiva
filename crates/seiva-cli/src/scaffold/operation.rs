//! `seiva generate operation <module> <name>`: one more facade method, carried
//! through the three layers that see it.
//!
//! An operation named `archive` on the `catalog` module becomes:
//!
//! - in `facade`: an `ArchiveRequest` command DTO (validated) and an
//!   `ArchiveResponse` DTO, and the trait method
//!   `#[requires("catalog.archive")] async fn archive(..)`, served by the
//!   controller as `POST /v1/catalogs/archive`;
//! - in `application`: the method on the service that implements the facade, as
//!   a stub that answers, and a unit test of it;
//! - in `interface`: the controller's delegation to the service.
//!
//! With a route, such as `DELETE {id}`, the method declares it with `#[route(..)]`
//! (ADR 0065) and takes its `{name}`s as parameters. A `GET` or a `DELETE` has no
//! body, so it gets no request DTO, and a `DELETE` answers `204`. In a facade with a
//! `path`, each method also takes the parameters of that path.
//!
//! The edits are text insertions located by brace matching that skips comments,
//! strings and character literals, so a `{id}` in a doc comment cannot misplace
//! them. Pure: the three files in, the three files out.

use super::{to_pascal_case, validate_name, ModuleShape, ScaffoldError};

/// The three layer files an operation touches, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationFiles {
    /// `modules/<module>/facade/src/lib.rs` (lite: `modules/<module>/src/facade.rs`).
    pub facade: String,
    /// `modules/<module>/application/src/lib.rs` (lite: `src/application.rs`).
    pub application: String,
    /// `modules/<module>/interface/src/lib.rs` (lite: `src/interface.rs`).
    pub interface: String,
}

/// The layer files an operation edits in a layered module, relative to the
/// project root.
pub fn operation_paths(module: &str) -> [String; 3] {
    operation_paths_for_shape(module, ModuleShape::Layered)
}

/// The layer files an operation edits in a module of `shape`: the three layer
/// crates' `src/lib.rs`, or a lite module's three layer files (ADR 0058).
pub fn operation_paths_for_shape(module: &str, shape: ModuleShape) -> [String; 3] {
    ["facade", "application", "interface"].map(|layer| match shape {
        ModuleShape::Layered => format!("modules/{module}/{layer}/src/lib.rs"),
        ModuleShape::Lite => format!("modules/{module}/src/{layer}.rs"),
    })
}

/// The path the application and interface import the facade's items through:
/// the facade crate in a layered module, the sibling module in a lite one.
fn facade_path_of(module: &str, shape: ModuleShape) -> String {
    match shape {
        ModuleShape::Layered => format!("{module}_facade"),
        ModuleShape::Lite => "crate::facade".to_owned(),
    }
}

/// The method names the controller routes specially.
#[deprecated(note = "use `is_routed_name`, which asks the contract's route resolver")]
pub const ROUTED_NAMES: &[&str] = &["create", "get", "list"];

/// Whether the controller gives the method name `op` a route of its own (`create`,
/// `get`, `list`). An operation is a plain write route
/// (`POST /{version}/{resource}/{name}`), so those names are refused.
#[must_use]
pub fn is_routed_name(op: &str) -> bool {
    let route = seiva::contract::resolve_route("v1", "Module", op, &[]);
    !route.path.ends_with(&format!("/{op}"))
}

/// The verb and the path an operation declares with `#[route(..)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationRoute {
    verb: String,
    path: String,
}

impl OperationRoute {
    /// Reads `"PATCH {id}"`: a verb, then a path after the facade's (which may be empty).
    ///
    /// # Errors
    ///
    /// What is wrong with the text, for the person who typed it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut words = text.split_whitespace();
        let verb = words.next().unwrap_or_default().to_ascii_uppercase();
        if !["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&verb.as_str()) {
            return Err(format!(
                "`{text}` does not start with GET, POST, PUT, PATCH or DELETE"
            ));
        }
        let path = words.next().unwrap_or_default().to_owned();
        if words.next().is_some() {
            return Err(format!("`{text}` has more than a verb and a path"));
        }
        if path.starts_with('/') || path.ends_with('/') || path.contains("//") {
            return Err(format!(
                "`{path}` is added to the facade's path: write it without a `/` at the start or \
                 the end, such as `{{id}}`"
            ));
        }
        for segment in path.split('/').filter(|s| !s.is_empty()) {
            let fits = match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => {
                    super::validate_operation_name(name).is_ok() && !RESERVED.contains(&name)
                }
                None => segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
            };
            if !fits {
                return Err(format!(
                    "`{segment}` is not a segment: use letters, digits and `-`, or a `{{name}}` in \
                     snake_case"
                ));
            }
        }
        let mut names = placeholders(&path);
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(format!("`{path}` has one name twice"));
        }
        Ok(Self { verb, path })
    }

    fn has_body(&self) -> bool {
        !matches!(self.verb.as_str(), "GET" | "DELETE")
    }
}

/// Names the generated method uses for something else.
const RESERVED: &[&str] = &["cmd", "ctx"];

/// The names of the `{name}` segments of a path.
fn placeholders(path: &str) -> Vec<&str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
        .collect()
}

/// Adds the operation `op` to `module`'s three layer files.
///
/// # Errors
///
/// [`ScaffoldError::InvalidName`] for a name that is not snake_case or is one
/// the controller routes specially (`create`, `get`, `list`);
/// [`ScaffoldError::AlreadyPresent`] when the facade already has the method;
/// [`ScaffoldError::MissingAnchor`] when a file does not have the shape
/// `seiva module new` generates (the trait, the two impls, the facade import).
pub fn add_operation(
    module: &str,
    op: &str,
    files: &OperationFiles,
) -> Result<OperationFiles, ScaffoldError> {
    add_operation_for_shape(module, op, files, ModuleShape::Layered)
}

/// [`add_operation`] for a module of `shape`. The edit is the same in both
/// shapes — the method on the facade trait, the stub use case, the controller's
/// delegation, a test — and only two things differ: which files hold the three
/// layers, and the path the facade's types are imported through
/// (`use <m>_facade::{..}` or `use crate::facade::{..}`, ADR 0058).
///
/// # Errors
///
/// As [`add_operation`].
pub fn add_operation_for_shape(
    module: &str,
    op: &str,
    files: &OperationFiles,
    shape: ModuleShape,
) -> Result<OperationFiles, ScaffoldError> {
    add_operation_with_route(module, op, files, shape, None)
}

/// [`add_operation_for_shape`] with the verb and the path that the method declares.
/// Without a route, the operation is `POST /{version}/{resource}/{op}`.
///
/// # Errors
///
/// As [`add_operation`], and [`ScaffoldError::InvalidName`] for a name in the route
/// that the facade's own path already has.
pub fn add_operation_with_route(
    module: &str,
    op: &str,
    files: &OperationFiles,
    shape: ModuleShape,
    declared: Option<&OperationRoute>,
) -> Result<OperationFiles, ScaffoldError> {
    validate_name(module)?;
    super::validate_operation_name(op)?;
    if is_routed_name(op) {
        return Err(ScaffoldError::InvalidName(op.to_owned()));
    }
    let trait_name = to_pascal_case(module);
    let op_pascal = to_pascal_case(op);
    let request = format!("{op_pascal}Request");
    let response = format!("{op_pascal}Response");
    let [facade_path, application_path, interface_path] = operation_paths_for_shape(module, shape);
    let import = facade_path_of(module, shape);

    // --- facade --------------------------------------------------------------
    let (open, close) =
        trait_body(&files.facade, &trait_name).ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("pub trait {trait_name} {{ .. }}"),
            what: facade_path.clone(),
        })?;
    let body = &files.facade[open..close];
    if declares_fn(body, op) {
        return Err(ScaffoldError::AlreadyPresent(format!(
            "`{op}` in the `{trait_name}` facade"
        )));
    }
    let error = error_type(body).ok_or_else(|| ScaffoldError::MissingAnchor {
        anchor: format!("a `-> Result<_, Error>` method in `{trait_name}`"),
        what: facade_path.clone(),
    })?;
    let parent = facade_attr(&files.facade, "path");
    let parent = parent.as_deref().unwrap_or_default();
    let (verb, path) = operation_url(&files.facade, &trait_name, op, declared);
    // The parent's parameters, then the route's: the body comes last.
    let mut names = placeholders(parent);
    for name in placeholders(declared.map_or("", |route| &route.path)) {
        if names.contains(&name) {
            return Err(ScaffoldError::InvalidName(name.to_owned()));
        }
        names.push(name);
    }
    let params: Vec<(&str, String)> = names
        .into_iter()
        .map(|name| {
            (
                name,
                param_type(body, name).unwrap_or_else(|| "String".to_owned()),
            )
        })
        .collect();
    let has_body = declared.is_none_or(OperationRoute::has_body);
    let no_content = verb == "DELETE";
    let mut typed: Vec<String> = params.iter().map(|(n, ty)| format!("{n}: {ty}")).collect();
    let mut args: Vec<&str> = params.iter().map(|(n, _)| *n).collect();
    let mut imports: Vec<&str> = Vec::new();
    if has_body {
        typed.push(format!("cmd: {request}"));
        args.push("cmd");
        imports.push(&request);
    }
    if !no_content {
        imports.push(&response);
    }
    let output = if no_content { "()" } else { response.as_str() };
    let signature = format!(
        "async fn {op}(&self{}) -> Result<{output}, {error}>",
        typed.iter().map(|p| format!(", {p}")).collect::<String>()
    );
    let attribute = declared.map_or_else(String::new, |route| {
        format!("    #[route({}, \"{}\")]\n", route.verb, route.path)
    });
    let method = format!(
        "\n    /// The `{op}` operation (guarded; `{verb} {path}`).\n    \
         /// Describe what it does here: this line is its OpenAPI summary.\n    \
         #[requires(\"{module}.{op}\")]\n\
         {attribute}    \
         {signature};\n"
    );
    let request_dto = format!(
        "\n/// Command DTO: the JSON body of `{op}`, validated by the controller's\n\
         /// `Valid<T>` extractor. Add the fields the command carries.\n\
         #[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]\n\
         pub struct {request} {{}}\n\
         \n\
         impl Validate for {request} {{\n    \
         fn validate(&self) -> Result<(), ValidationError> {{\n        \
         Ok(())\n    \
         }}\n\
         }}\n"
    );
    let response_dto = format!(
        "\n/// Response DTO: what `{op}` returns. Replace `accepted` with the real shape.\n\
         #[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]\n\
         pub struct {response} {{\n    \
         /// Whether the command was accepted.\n    \
         pub accepted: bool,\n\
         }}\n"
    );
    let mut dtos = String::new();
    if has_body {
        dtos.push_str(&request_dto);
    }
    if !no_content {
        dtos.push_str(&response_dto);
    }
    let mut facade = files.facade.clone();
    let trait_end = close + 1;
    if !dtos.is_empty() {
        facade.insert_str(trait_end, &format!("\n{}", dtos.trim_end_matches('\n')));
    }
    facade.insert_str(close, &method);
    let facade = ensure_line_end(&facade);

    // --- application ---------------------------------------------------------
    let (_, app_close) =
        impl_body(&files.application, &trait_name).ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("impl<..> {trait_name} for .. {{ .. }}"),
            what: application_path.clone(),
        })?;
    let unused = match args.as_slice() {
        [] => String::new(),
        [only] => format!("let _ = {only};\n        "),
        many => format!("let _ = ({});\n        ", many.join(", ")),
    };
    let answer = if no_content {
        "()".to_owned()
    } else {
        format!("{response} {{ accepted: true }}")
    };
    let mut application = files.application.clone();
    application.insert_str(
        app_close,
        &format!(
            "\n    {signature} {{\n        \
             // The `{op}` use case: replace this stub with the domain call. A write\n        \
             // runs inside `self.uow.transaction(..)` (ADR 0021), as `create` does.\n        \
             {unused}\
             Ok({answer})\n    \
             }}\n"
        ),
    );
    let application = add_facade_imports(&application, &import, &imports).ok_or_else(|| {
        ScaffoldError::MissingAnchor {
            anchor: format!("use {import}::{{..}};"),
            what: application_path.clone(),
        }
    })?;
    let application = add_test(
        &application,
        op,
        &params,
        has_body.then_some(request.as_str()),
        no_content,
    );

    // --- interface -----------------------------------------------------------
    let (if_open, if_close) =
        impl_body(&files.interface, &trait_name).ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("#[controller] impl<..> {trait_name} for .. {{ .. }}"),
            what: interface_path.clone(),
        })?;
    let receiver = delegation_receiver(&files.interface[if_open..if_close]).ok_or_else(|| {
        ScaffoldError::MissingAnchor {
            anchor: "a delegating method (`self.0.create(cmd).await`)".to_owned(),
            what: interface_path.clone(),
        }
    })?;
    let mut interface = files.interface.clone();
    interface.insert_str(
        if_close,
        &format!(
            "\n    {signature} {{\n        {receiver}.{op}({}).await\n    }}\n",
            args.join(", ")
        ),
    );
    let interface = add_facade_imports(&interface, &import, &imports).ok_or_else(|| {
        ScaffoldError::MissingAnchor {
            anchor: format!("use {import}::{{..}};"),
            what: interface_path.clone(),
        }
    })?;

    Ok(OperationFiles {
        facade,
        application,
        interface,
    })
}

fn ensure_line_end(text: &str) -> String {
    if text.ends_with('\n') {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

/// When `src[i..]` starts a comment, a string or a character literal, the index
/// just past it; `None` when `i` is code.
fn skip_non_code(src: &[u8], i: usize) -> Option<usize> {
    let at = |k: usize| src.get(k).copied();
    match (at(i)?, at(i + 1)) {
        (b'/', Some(b'/')) => {
            let end = src[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(src.len(), |p| i + p);
            Some(end)
        }
        (b'/', Some(b'*')) => {
            let mut depth = 0usize;
            let mut k = i;
            while k + 1 < src.len() {
                if src[k] == b'/' && src[k + 1] == b'*' {
                    depth += 1;
                    k += 2;
                } else if src[k] == b'*' && src[k + 1] == b'/' {
                    depth -= 1;
                    k += 2;
                    if depth == 0 {
                        return Some(k);
                    }
                } else {
                    k += 1;
                }
            }
            Some(src.len())
        }
        (b'r', Some(b'#' | b'"')) if i == 0 || !is_ident(src[i - 1]) => {
            let hashes = src[i + 1..].iter().take_while(|&&c| c == b'#').count();
            if at(i + 1 + hashes) != Some(b'"') {
                return None;
            }
            let close: Vec<u8> = std::iter::once(b'"')
                .chain(std::iter::repeat_n(b'#', hashes))
                .collect();
            let start = i + 2 + hashes;
            let end = src[start..]
                .windows(close.len())
                .position(|w| w == close.as_slice())
                .map_or(src.len(), |p| start + p + close.len());
            Some(end)
        }
        (b'"', _) => {
            let mut k = i + 1;
            while k < src.len() {
                match src[k] {
                    b'\\' => k += 2,
                    b'"' => return Some(k + 1),
                    _ => k += 1,
                }
            }
            Some(src.len())
        }
        (b'\'', Some(b'\\')) => {
            // `'\''`: the escaped character is at i + 2, the closing quote after it.
            let end = src[i + 3..]
                .iter()
                .position(|&c| c == b'\'')
                .map_or(src.len(), |p| i + 4 + p);
            Some(end)
        }
        (b'\'', Some(_)) if at(i + 2) == Some(b'\'') => Some(i + 3),
        _ => None,
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// The index of the first `{` in code at or after `from`.
fn next_open_brace(src: &str, from: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if let Some(end) = skip_non_code(bytes, i) {
            i = end;
            continue;
        }
        if bytes[i] == b'{' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The index of the `}` matching the `{` at `open`.
fn matching_brace(src: &str, open: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if let Some(end) = skip_non_code(bytes, i) {
            i = end;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Every code position (outside comments and literals) where `needle` starts.
fn code_matches(src: &str, needle: &str) -> Vec<usize> {
    let bytes = src.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = skip_non_code(bytes, i) {
            i = end;
            continue;
        }
        if src[i..].starts_with(needle) {
            found.push(i);
        }
        i += 1;
    }
    found
}

/// `(open, close)` of `pub trait <name> { .. }`.
fn trait_body(src: &str, name: &str) -> Option<(usize, usize)> {
    let at = code_matches(src, &format!("pub trait {name} "))
        .into_iter()
        .chain(code_matches(src, &format!("pub trait {name}{{")))
        .next()?;
    let open = next_open_brace(src, at)?;
    Some((open, matching_brace(src, open)?))
}

/// `(open, close)` of the first `impl<..> <name> for <type> { .. }`.
fn impl_body(src: &str, name: &str) -> Option<(usize, usize)> {
    let needle = format!(" {name} for ");
    for at in code_matches(src, &needle) {
        let line_start = src[..at].rfind('\n').map_or(0, |p| p + 1);
        if src[line_start..at].trim_start().starts_with("impl") {
            let open = next_open_brace(src, at)?;
            return Some((open, matching_brace(src, open)?));
        }
    }
    None
}

/// Whether `body` declares `fn <name>(`.
fn declares_fn(body: &str, name: &str) -> bool {
    !code_matches(body, &format!("fn {name}(")).is_empty()
}

/// The error type of the first `-> Result<T, E>` in `body`: `E`, read after the
/// last comma at the top level of the angle brackets.
fn error_type(body: &str) -> Option<String> {
    let at = code_matches(body, "-> Result<").into_iter().next()?;
    let start = at + "-> Result<".len();
    let mut depth = 1usize;
    let mut last_comma = None;
    for (k, c) in body[start..].char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => {
                depth -= 1;
                if depth == 0 {
                    let comma = last_comma?;
                    let error = body[start + comma + 1..start + k].trim();
                    return (!error.is_empty()).then(|| error.to_owned());
                }
            }
            ',' if depth == 1 => last_comma = Some(k),
            _ => {}
        }
    }
    None
}

/// The verb and the URL of the operation `op` of the facade `trait_name`, for a
/// person to read.
#[must_use]
pub fn operation_url(
    facade: &str,
    trait_name: &str,
    op: &str,
    declared: Option<&OperationRoute>,
) -> (String, String) {
    let version = facade_attr(facade, "version").unwrap_or_else(|| "v1".to_owned());
    let base = facade_attr(facade, "path")
        .unwrap_or_else(|| seiva::contract::resource_segment(trait_name));
    match declared {
        None => {
            let by_name = seiva::contract::resolve_route(&version, trait_name, op, &[]);
            (by_name.verb.to_string(), format!("/{version}/{base}/{op}"))
        }
        Some(route) if route.path.is_empty() => (route.verb.clone(), format!("/{version}/{base}")),
        Some(route) => (
            route.verb.clone(),
            format!("/{version}/{base}/{}", route.path),
        ),
    }
}

/// The value of `key` in `#[facade(version = "v1", path = "..")]`.
fn facade_attr(src: &str, key: &str) -> Option<String> {
    let at = code_matches(src, "#[facade(")
        .into_iter()
        .chain(code_matches(src, "::facade("))
        .next()?;
    let rest = &src[at..];
    let rest = &rest[..rest.find(")]")?];
    // `key` as a word followed by `=`: a path may have the word `version` in it.
    let value = rest.match_indices(key).find_map(|(i, _)| {
        let before = rest[..i].chars().next_back()?;
        let after = rest[i + key.len()..].trim_start().strip_prefix('=')?;
        (before == '(' || before == ',' || before.is_whitespace()).then_some(after)
    })?;
    let value = value.trim_start().strip_prefix('"')?;
    Some(value[..value.find('"')?].to_owned())
}

/// The type another method of the trait gives to the parameter `name`.
fn param_type(body: &str, name: &str) -> Option<String> {
    let needle = format!("{name}:");
    let at = code_matches(body, &needle)
        .into_iter()
        .find(|&at| at == 0 || !is_ident(body.as_bytes()[at - 1]))?;
    let rest = &body[at + needle.len()..];
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            ',' | ')' if depth == 0 => {
                let ty = rest[..i].trim();
                return (!ty.is_empty()).then(|| ty.to_owned());
            }
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Adds `names` to `use <import>::{..};` (`<module>_facade` or `crate::facade`),
/// keeping the list's existing order.
fn add_facade_imports(src: &str, import: &str, names: &[&str]) -> Option<String> {
    let at = code_matches(src, &format!("use {import}::{{"))
        .into_iter()
        .next()?;
    let open = next_open_brace(src, at)?;
    let close = matching_brace(src, open)?;
    let list = src[open + 1..close].trim().trim_end_matches(',');
    let mut items: Vec<String> = list
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    for name in names {
        if !items.iter().any(|i| i == name) {
            items.push((*name).to_owned());
        }
    }
    Some(format!(
        "{}{}{}",
        &src[..=open],
        items.join(", "),
        &src[close..]
    ))
}

/// The expression a controller method delegates through: `self.0` in
/// `self.0.create(cmd).await`.
fn delegation_receiver(body: &str) -> Option<String> {
    let at = code_matches(body, "self.").into_iter().next()?;
    let rest = &body[at..];
    let end = rest.find(".await")?;
    let call = &rest[..end];
    let paren = call.rfind('(')?;
    let dot = call[..paren].rfind('.')?;
    Some(call[..dot].to_owned())
}

/// A unit test of the stub, in `mod tests` when it has the scaffold's `service()` and
/// the parameters have a value that is known here.
fn add_test(
    src: &str,
    op: &str,
    params: &[(&str, String)],
    request: Option<&str>,
    no_content: bool,
) -> String {
    let mut args = Vec::new();
    for (name, ty) in params {
        args.push(match ty.as_str() {
            "String" => format!("\"{name}\".to_owned()"),
            "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64"
            | "i128" | "isize" => "1".to_owned(),
            _ => return src.to_owned(),
        });
    }
    args.extend(request.map(|request| format!("{request} {{}}")));
    let args = args.join(", ");
    let Some(at) = code_matches(src, "mod tests {").into_iter().next() else {
        return src.to_owned();
    };
    let Some(open) = next_open_brace(src, at) else {
        return src.to_owned();
    };
    let Some(close) = matching_brace(src, open) else {
        return src.to_owned();
    };
    if code_matches(&src[open..close], "fn service(").is_empty() {
        return src.to_owned();
    }
    let check = if no_content {
        format!("service().{op}({args}).await.unwrap();")
    } else {
        format!(
            "let response = service().{op}({args}).await.unwrap();\n        \
             assert!(response.accepted);"
        )
    };
    let test = format!(
        "\n    #[tokio::test]\n    \
         async fn {op}_answers() {{\n        \
         // Replace with the use case's real rules once the stub is implemented.\n        \
         {check}\n    \
         }}\n"
    );
    let mut out = src.to_owned();
    out.insert_str(close, &test);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACADE: &str = r#"use seiva_core::{facade, WireSchema};
use seiva_core::wire::{Problem, Validate, ValidationError};
use serde::{Deserialize, Serialize};

/// The `catalog` module's versioned public contract.
#[facade(version = "v1")]
pub trait Catalog {
    /// Create a record (guarded; `POST /v1/catalogs`). A brace in a comment: {id}
    #[requires("catalog.create")]
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError>;

    /// List records (guarded; `GET /v1/catalogs`).
    #[requires("catalog.read")]
    async fn list(&self) -> Result<RecordList, RecordError>;
}
"#;

    const APPLICATION: &str = r#"use catalog_facade::{Catalog, CreateRecord, RecordDto, RecordError, RecordList};

impl<R, G, U, E> Catalog for RecordService<R, G, U, E>
where
    R: RecordRepository + Sync,
{
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {
        let s = "}"; // a closing brace in a string
        self.create_record(cmd).await.map_err(to_record_error)
    }
}

fn to_record_error(err: BoxError) -> RecordError {
    RecordError::Internal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> RecordService<FakeRepo, Ids, Uow, Events> {
        todo!()
    }
}
"#;

    const INTERFACE: &str = r#"use catalog_facade::{
    Catalog, CatalogFacade, CreateRecord, RecordDto, RecordError, RecordList,
};

#[controller]
impl<R, G, U, E> Catalog for CatalogController<R, G, U, E>
where
    R: RecordRepository + Send + Sync + 'static,
{
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {
        self.0.create(cmd).await
    }
}

pub fn openapi() -> serde_json::Value {
    todo!()
}
"#;

    fn files() -> OperationFiles {
        OperationFiles {
            facade: FACADE.to_owned(),
            application: APPLICATION.to_owned(),
            interface: INTERFACE.to_owned(),
        }
    }

    #[test]
    fn an_operation_reaches_the_three_layers() {
        let out = add_operation("catalog", "archive", &files()).unwrap();

        let (open, close) = trait_body(&out.facade, "Catalog").unwrap();
        let body = &out.facade[open..close];
        assert!(body.contains(
            "    #[requires(\"catalog.archive\")]\n    async fn archive(&self, cmd: ArchiveRequest) -> Result<ArchiveResponse, RecordError>;"
        ), "{}", out.facade);
        assert!(
            body.contains("`POST /v1/catalogs/archive`"),
            "{}",
            out.facade
        );
        // The DTOs land after the trait, never inside it.
        let dto = out.facade.find("pub struct ArchiveRequest {}").unwrap();
        assert!(dto > close, "{}", out.facade);
        assert!(out.facade.contains("impl Validate for ArchiveRequest"));
        assert!(out.facade.contains("pub accepted: bool,"));

        let (_, app_close) = impl_body(&out.application, "Catalog").unwrap();
        let fn_at = out.application.find("async fn archive(").unwrap();
        assert!(
            fn_at < app_close,
            "the method lands inside the facade impl:\n{}",
            out.application
        );
        assert!(out.application.contains(
            "use catalog_facade::{Catalog, CreateRecord, RecordDto, RecordError, RecordList, ArchiveRequest, ArchiveResponse};"
        ), "{}", out.application);
        assert!(out
            .application
            .contains("let response = service().archive(ArchiveRequest {}).await.unwrap();"));
        assert!(
            out.application.find("async fn archive_answers").unwrap()
                > out.application.find("mod tests {").unwrap()
        );

        let (_, if_close) = impl_body(&out.interface, "Catalog").unwrap();
        let delegate = out.interface.find("self.0.archive(cmd).await").unwrap();
        assert!(delegate < if_close, "{}", out.interface);
        assert!(
            out.interface
                .contains("RecordList, ArchiveRequest, ArchiveResponse}"),
            "{}",
            out.interface
        );
    }

    #[test]
    fn the_scaffolded_module_has_the_shape_the_generator_edits() {
        for admin in [false, true] {
            let generated = crate::scaffold::module_files("catalog", admin).unwrap();
            let read = |path: &str| {
                generated
                    .iter()
                    .find(|f| f.path == path)
                    .map(|f| f.contents.clone())
                    .unwrap_or_else(|| panic!("module new no longer writes {path}"))
            };
            let [facade, application, interface] = operation_paths("catalog");
            let files = OperationFiles {
                facade: read(&facade),
                application: read(&application),
                interface: read(&interface),
            };
            let out = add_operation("catalog", "archive", &files)
                .unwrap_or_else(|e| panic!("admin={admin}: {e}"));
            assert!(
                out.application.contains("async fn archive_answers"),
                "the test is added"
            );
            assert!(out.interface.contains(".archive(cmd).await"));
        }
    }

    /// A lite module (ADR 0058) gets the same edit in its three layer files: the
    /// generator's own output for the shape, imported through `crate::facade`.
    #[test]
    fn a_lite_module_gets_the_same_operation_in_its_layer_files() {
        let generated = crate::scaffold::lite_module_files("catalog", false).unwrap();
        let paths = operation_paths_for_shape("catalog", ModuleShape::Lite);
        assert_eq!(
            paths,
            [
                "modules/catalog/src/facade.rs",
                "modules/catalog/src/application.rs",
                "modules/catalog/src/interface.rs",
            ]
        );
        let text = |path: &str| {
            generated
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.contents.clone())
                .unwrap()
        };
        let files = OperationFiles {
            facade: text(&paths[0]),
            application: text(&paths[1]),
            interface: text(&paths[2]),
        };
        let out = add_operation_for_shape("catalog", "archive", &files, ModuleShape::Lite).unwrap();
        assert!(out.facade.contains("pub struct ArchiveRequest {}"));
        for layer in [&out.application, &out.interface] {
            let import = &layer[layer.find("use crate::facade::{").expect("the lite import")..];
            let import = &import[..import.find('}').unwrap()];
            assert!(
                import.contains("ArchiveRequest") && import.contains("ArchiveResponse"),
                "{import}"
            );
            assert!(
                !layer.contains("catalog_facade"),
                "no layer-crate path in a lite file"
            );
        }
        assert!(out.interface.contains(".archive(cmd).await"));
        assert!(out.application.contains("async fn archive_answers"));

        // The layered entry point does not find the lite import, and says where.
        match add_operation("catalog", "archive", &files) {
            Err(ScaffoldError::MissingAnchor { anchor, .. }) => {
                assert_eq!(anchor, "use catalog_facade::{..};");
            }
            other => panic!("expected a missing anchor, got {other:?}"),
        }
    }

    #[test]
    fn an_existing_or_routed_name_is_refused() {
        let once = add_operation("catalog", "archive", &files()).unwrap();
        assert!(matches!(
            add_operation("catalog", "archive", &once),
            Err(ScaffoldError::AlreadyPresent(_))
        ));
        #[allow(deprecated)]
        for routed in ROUTED_NAMES.iter().copied() {
            assert!(matches!(
                add_operation("catalog", routed, &files()),
                Err(ScaffoldError::InvalidName(_))
            ));
        }
        assert!(matches!(
            add_operation("catalog", "Archive", &files()),
            Err(ScaffoldError::InvalidName(_))
        ));
    }

    #[test]
    fn a_file_without_the_scaffold_shape_is_reported_not_guessed() {
        let mut broken = files();
        broken.interface = "pub fn nothing() {}\n".to_owned();
        match add_operation("catalog", "archive", &broken) {
            Err(ScaffoldError::MissingAnchor { what, .. }) => {
                assert_eq!(what, "modules/catalog/interface/src/lib.rs");
            }
            other => panic!("expected MissingAnchor, got {other:?}"),
        }
    }

    #[test]
    fn braces_in_comments_strings_and_chars_are_not_code() {
        let src = "fn f() { let a = '{'; let q = '\\''; let b = \"}\"; /* } */ // }\n let c = r#\"}\"#; }";
        let open = next_open_brace(src, 0).unwrap();
        assert_eq!(matching_brace(src, open), Some(src.len() - 1));
        let lifetimes = "impl<'a> X<'a> { fn f(&'a self) {} }";
        let open = next_open_brace(lifetimes, 0).unwrap();
        assert_eq!(matching_brace(lifetimes, open), Some(lifetimes.len() - 1));
    }

    #[test]
    fn the_error_type_is_read_after_the_last_top_level_comma() {
        assert_eq!(
            error_type("async fn a(&self) -> Result<Vec<(u8, u16)>, MyError>;").as_deref(),
            Some("MyError")
        );
        assert_eq!(error_type("fn x();"), None);
    }

    fn route(text: &str) -> OperationRoute {
        OperationRoute::parse(text).unwrap()
    }

    #[test]
    fn a_route_is_declared_and_its_names_become_parameters() {
        let facade = FACADE.replace(
            "    async fn list(",
            "    async fn get(&self, id: u64) -> Result<RecordDto, RecordError>;\n    async fn list(",
        );
        let files = OperationFiles { facade, ..files() };
        let add = |op, text| {
            add_operation_with_route(
                "catalog",
                op,
                &files,
                ModuleShape::Layered,
                Some(&route(text)),
            )
            .unwrap()
        };

        // A body: the id, whose type comes from `get`, then the command.
        let out = add("rename", "patch {id}");
        assert!(out.facade.contains(
            "    #[requires(\"catalog.rename\")]\n    #[route(PATCH, \"{id}\")]\n    async fn rename(&self, id: u64, cmd: RenameRequest) -> Result<RenameResponse, RecordError>;"
        ), "{}", out.facade);
        assert!(
            out.facade.contains("`PATCH /v1/catalogs/{id}`"),
            "{}",
            out.facade
        );
        assert!(out.interface.contains("self.0.rename(id, cmd).await"));
        assert!(out.application.contains("let _ = (id, cmd);"));
        assert!(out
            .application
            .contains("service().rename(1, RenameRequest {}).await"));

        // No body and no answer: neither DTO.
        let out = add("delete", "DELETE {id}");
        assert!(
            out.facade
                .contains("    async fn delete(&self, id: u64) -> Result<(), RecordError>;"),
            "{}",
            out.facade
        );
        for text in [&out.facade, &out.application, &out.interface] {
            assert!(
                !text.contains("DeleteRequest") && !text.contains("DeleteResponse"),
                "{text}"
            );
        }
        assert!(out.interface.contains("self.0.delete(id).await"));
        assert!(out
            .application
            .contains("        service().delete(1).await.unwrap();"));

        // An answer and no body.
        let out = add("search", "GET search");
        assert!(
            out.facade
                .contains("    async fn search(&self) -> Result<SearchResponse, RecordError>;"),
            "{}",
            out.facade
        );
        assert!(!out.facade.contains("SearchRequest"));
        assert!(!out.application.contains("let _ = "), "{}", out.application);
    }

    #[test]
    fn a_nested_facade_gives_the_operation_its_parent() {
        let facade = FACADE
            .replace(
                "#[facade(version = \"v1\")]",
                "#[facade(\n    path = \"projects/{project}/version/{zone}/items\",\n    version = \"v2\",\n)]",
            )
            .replace("list(&self)", "list(&self, project: ProjectId, zone: String)");
        let files = OperationFiles { facade, ..files() };
        let out = add_operation("catalog", "archive", &files).unwrap();
        assert!(
            out.facade
                .contains("`POST /v2/projects/{project}/version/{zone}/items/archive`"),
            "{}",
            out.facade
        );
        assert!(
            out.facade.contains(
                "async fn archive(&self, project: ProjectId, zone: String, cmd: ArchiveRequest)"
            ),
            "{}",
            out.facade
        );
        assert!(out
            .interface
            .contains("self.0.archive(project, zone, cmd).await"));
        // No value of a `ProjectId` is known here, so no test that would not compile.
        assert!(!out.application.contains("archive_answers"));

        let twice = add_operation_with_route(
            "catalog",
            "move_to",
            &files,
            ModuleShape::Layered,
            Some(&route("POST {zone}/move")),
        );
        assert!(matches!(twice, Err(ScaffoldError::InvalidName(name)) if name == "zone"));
    }

    #[test]
    fn a_route_that_the_macro_would_refuse_is_refused_first() {
        assert_eq!(
            route("PUT"),
            OperationRoute {
                verb: "PUT".into(),
                path: String::new()
            }
        );
        for bad in [
            "",
            "{id}",
            "FETCH {id}",
            "GET /{id}",
            "GET {id}/",
            "GET a//b",
            "GET {id}/{id}",
            "GET {Id}",
            "GET {}",
            "GET x{id}",
            "GET {id} more",
            "PUT {cmd}",
            "GET a\"b",
        ] {
            assert!(OperationRoute::parse(bad).is_err(), "{bad:?} was accepted");
        }
    }
}
