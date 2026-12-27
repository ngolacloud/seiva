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
    let version = facade_version(&files.facade).unwrap_or_else(|| "v1".to_owned());
    let route = seiva::contract::resolve_route(&version, &trait_name, op, &[]);
    let (verb, path) = (route.verb, route.path);
    let method = format!(
        "\n    /// The `{op}` operation (guarded; `{verb} {path}`).\n    \
         /// Describe what it does here: this line is its OpenAPI summary.\n    \
         #[requires(\"{module}.{op}\")]\n    \
         async fn {op}(&self, cmd: {request}) -> Result<{response}, {error}>;\n"
    );
    let dtos = format!(
        "\n/// Command DTO: the JSON body of `{op}`, validated by the controller's\n\
         /// `Valid<T>` extractor. Add the fields the command carries.\n\
         #[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]\n\
         pub struct {request} {{}}\n\
         \n\
         impl Validate for {request} {{\n    \
         fn validate(&self) -> Result<(), ValidationError> {{\n        \
         Ok(())\n    \
         }}\n\
         }}\n\
         \n\
         /// Response DTO: what `{op}` returns. Replace `accepted` with the real shape.\n\
         #[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]\n\
         pub struct {response} {{\n    \
         /// Whether the command was accepted.\n    \
         pub accepted: bool,\n\
         }}\n"
    );
    let mut facade = files.facade.clone();
    let trait_end = close + 1;
    facade.insert_str(trait_end, &format!("\n{}", dtos.trim_end_matches('\n')));
    facade.insert_str(close, &method);
    let facade = ensure_line_end(&facade);

    // --- application ---------------------------------------------------------
    let signature = format!("async fn {op}(&self, cmd: {request}) -> Result<{response}, {error}>");
    let (_, app_close) =
        impl_body(&files.application, &trait_name).ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("impl<..> {trait_name} for .. {{ .. }}"),
            what: application_path.clone(),
        })?;
    let mut application = files.application.clone();
    application.insert_str(
        app_close,
        &format!(
            "\n    {signature} {{\n        \
             // The `{op}` use case: replace this stub with the domain call. A write\n        \
             // runs inside `self.uow.transaction(..)` (ADR 0021), as `create` does.\n        \
             let _ = cmd;\n        \
             Ok({response} {{ accepted: true }})\n    \
             }}\n"
        ),
    );
    let application = add_facade_imports(&application, &import, &[&request, &response])
        .ok_or_else(|| ScaffoldError::MissingAnchor {
            anchor: format!("use {import}::{{..}};"),
            what: application_path.clone(),
        })?;
    let application = add_test(&application, op, &request);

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
        &format!("\n    {signature} {{\n        {receiver}.{op}(cmd).await\n    }}\n"),
    );
    let interface =
        add_facade_imports(&interface, &import, &[&request, &response]).ok_or_else(|| {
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

/// The `version` of `#[facade(version = "v1")]`.
fn facade_version(src: &str) -> Option<String> {
    let at = code_matches(src, "#[facade(").into_iter().next()?;
    let rest = &src[at..];
    let v = rest.find("version")?;
    let open = rest[v..].find('"')? + v + 1;
    let close = rest[open..].find('"')? + open;
    Some(rest[open..close].to_owned())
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

/// A unit test of the stub, in `mod tests` when it has the scaffold's `service()`.
fn add_test(src: &str, op: &str, request: &str) -> String {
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
    let test = format!(
        "\n    #[tokio::test]\n    \
         async fn {op}_answers() {{\n        \
         // Replace with the use case's real rules once the stub is implemented.\n        \
         let response = service().{op}({request} {{}}).await.unwrap();\n        \
         assert!(response.accepted);\n    \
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
}
