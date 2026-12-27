//! `seiva client generate`: a typed TypeScript client from the OpenAPI document a
//! project emits.
//!
//! The output is one dependency-free file over the platform `fetch`: an interface
//! per named schema (`components.schemas`), a request and a response type per
//! operation (named from its `operationId`), and a `Client` class with one method
//! per operation. A non-2xx answer throws an `ApiError` carrying the RFC 9457
//! `Problem`. Pure: the document in, the source text out.

use serde_json::Value;

/// `catalog_list` → `CatalogList`; `notes.create` → `NotesCreate`.
fn pascal(id: &str) -> String {
    id.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// `catalog_list` → `catalogList`.
fn camel(id: &str) -> String {
    let p = pascal(id);
    let mut c = p.chars();
    c.next()
        .map(|f| f.to_ascii_lowercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// A property name as a TypeScript key: bare when it is an identifier.
fn key(name: &str) -> String {
    let ident = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident {
        name.to_owned()
    } else {
        serde_json::to_string(name).unwrap_or_default()
    }
}

/// The name of a path parameter as an argument. `body` and `query` are the other
/// arguments of a method, and a reserved word cannot name one.
fn argument(name: &str) -> String {
    const TAKEN: &[&str] = &[
        "body",
        "query",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "await",
        "arguments",
        "eval",
    ];
    let name = camel(name);
    if TAKEN.contains(&name.as_str()) {
        format!("{name}_")
    } else {
        name
    }
}

/// The TypeScript type for a JSON Schema, at `indent` levels for object bodies.
fn ts_type(schema: &Value, indent: usize) -> String {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return r.rsplit('/').next().unwrap_or("unknown").to_owned();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let lits: Vec<String> = values.iter().map(Value::to_string).collect();
        if !lits.is_empty() {
            return lits.join(" | ");
        }
    }
    for union in ["oneOf", "anyOf"] {
        if let Some(variants) = schema.get(union).and_then(Value::as_array) {
            let types: Vec<String> = variants.iter().map(|v| ts_type(v, indent)).collect();
            return types.join(" | ");
        }
    }
    let ty = match schema.get("type") {
        Some(Value::Array(types)) => {
            let parts: Vec<String> = types
                .iter()
                .filter_map(Value::as_str)
                .map(|t| {
                    let mut single = schema.clone();
                    single["type"] = Value::String(t.to_owned());
                    ts_type(&single, indent)
                })
                .collect();
            return parts.join(" | ");
        }
        Some(Value::String(t)) => t.as_str(),
        _ => "",
    };
    match ty {
        "string" => "string".to_owned(),
        "integer" | "number" => "number".to_owned(),
        "boolean" => "boolean".to_owned(),
        "null" => "null".to_owned(),
        "array" => {
            let item = schema
                .get("items")
                .map_or_else(|| "unknown".to_owned(), |i| ts_type(i, indent));
            if item.contains(' ') && !item.starts_with('{') {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            }
        }
        "object" | "" if schema.get("properties").is_some() => object_type(schema, indent),
        "object" => "Record<string, unknown>".to_owned(),
        _ => "unknown".to_owned(),
    }
}

/// `{ a: T; b?: U }` laid out one property per line.
fn object_type(schema: &Value, indent: usize) -> String {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let pad = "  ".repeat(indent + 1);
    let mut out = String::from("{\n");
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (name, prop) in props {
            // A field that accepts `null` has its format in the first alternative.
            let format = prop
                .get("format")
                .or_else(|| prop["anyOf"][0].get("format"));
            if let Some(format) = format.and_then(Value::as_str) {
                if matches!(format, "u128" | "i128" | "u64" | "i64") {
                    out.push_str(&format!(
                        "{pad}/** `{format}`: exact only up to 2^53 once `JSON.parse` reads it. */\n"
                    ));
                }
            }
            let optional = if required.contains(&name.as_str()) {
                ""
            } else {
                "?"
            };
            out.push_str(&format!(
                "{pad}{}{optional}: {};\n",
                key(name),
                ts_type(prop, indent + 1)
            ));
        }
    }
    out.push_str(&"  ".repeat(indent));
    out.push('}');
    out
}

/// The JSON body schema of a request body or a response object, if any.
fn json_schema(container: &Value) -> Option<&Value> {
    container
        .get("content")?
        .get("application/json")?
        .get("schema")
}

/// One operation, as the client renders it.
struct Op {
    method: String,
    path: String,
    name: String,
    type_base: String,
    requires: Option<String>,
    path_params: Vec<String>,
    query: Vec<(String, bool, String)>,
    body: Option<Value>,
    response: Option<Value>,
}

fn operations(doc: &Value) -> Vec<Op> {
    const METHODS: &[&str] = &["get", "post", "put", "patch", "delete"];
    let mut ops = Vec::new();
    let Some(paths) = doc.get("paths").and_then(Value::as_object) else {
        return ops;
    };
    for (path, item) in paths {
        for method in METHODS {
            let Some(op) = item.get(*method) else {
                continue;
            };
            let id = op
                .get("operationId")
                .and_then(Value::as_str)
                .map_or_else(|| format!("{method}{path}"), ToOwned::to_owned);
            let params = op
                .get("parameters")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let path_params = params
                .iter()
                .filter(|p| p.get("in").and_then(Value::as_str) == Some("path"))
                .filter_map(|p| p.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect();
            let query = params
                .iter()
                .filter(|p| p.get("in").and_then(Value::as_str) == Some("query"))
                .filter_map(|p| {
                    let name = p.get("name").and_then(Value::as_str)?.to_owned();
                    let required = p.get("required").and_then(Value::as_bool).unwrap_or(false);
                    let ty = p
                        .get("schema")
                        .map_or_else(|| "string".to_owned(), |s| ts_type(s, 2));
                    Some((name, required, ty))
                })
                .collect();
            let response = op
                .get("responses")
                .and_then(Value::as_object)
                .and_then(|r| {
                    let mut codes: Vec<&String> = r.keys().filter(|c| c.starts_with('2')).collect();
                    codes.sort();
                    codes
                        .first()
                        .and_then(|c| json_schema(&r[c.as_str()]))
                        .cloned()
                });
            ops.push(Op {
                method: method.to_uppercase(),
                path: path.clone(),
                name: camel(&id),
                type_base: pascal(&id),
                requires: op
                    .get("x-seiva-requires")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                path_params,
                query,
                body: op.get("requestBody").and_then(json_schema).cloned(),
                response,
            });
        }
    }
    ops.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    ops
}

/// The whole TypeScript client for `doc`.
pub fn typescript_client(doc: &Value) -> String {
    let title = doc
        .pointer("/info/title")
        .and_then(Value::as_str)
        .unwrap_or("Seiva API");
    let version = doc
        .pointer("/info/version")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut out = format!(
        "// Generated by `seiva client generate` from the OpenAPI document of {title} {version}.\n\
         // Do not edit: regenerate it when the facades change.\n\n"
    );

    // Named schemas.
    let mut has_problem = false;
    if let Some(schemas) = doc
        .pointer("/components/schemas")
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            has_problem |= name == "Problem";
            if let Some(desc) = schema.get("description").and_then(Value::as_str) {
                out.push_str(&format!("/** {desc} */\n"));
            }
            out.push_str(&format!("export type {name} = {};\n\n", ts_type(schema, 0)));
        }
    }
    if !has_problem {
        out.push_str(
            "/** RFC 9457 problem detail. */\nexport type Problem = { title: string; status: number; detail?: string; request_id?: string };\n\n",
        );
    }

    let ops = operations(doc);
    for op in &ops {
        if let Some(body) = &op.body {
            out.push_str(&format!(
                "export type {}Request = {};\n",
                op.type_base,
                ts_type(body, 0)
            ));
        }
        if let Some(resp) = &op.response {
            out.push_str(&format!(
                "export type {}Response = {};\n",
                op.type_base,
                ts_type(resp, 0)
            ));
        }
        if op.body.is_some() || op.response.is_some() {
            out.push('\n');
        }
    }

    out.push_str(
        r#"/** A non-2xx answer; `problem` is the server's RFC 9457 body when it sent one. */
export class ApiError extends Error {
  readonly status: number;
  readonly problem?: Problem;
  constructor(status: number, problem?: Problem) {
    super(problem?.title ?? `HTTP ${status}`);
    this.name = "ApiError";
    this.status = status;
    this.problem = problem;
  }
}

export interface ClientOptions {
  /** The service's base URL, e.g. `http://127.0.0.1:8080`. */
  baseUrl: string;
  /** A bearer token, or a function returning one per request. */
  token?: string | (() => string | Promise<string>);
  /** A `fetch` to use instead of the global one. */
  fetch?: typeof fetch;
}

export class Client {
  readonly #options: ClientOptions;

  constructor(options: ClientOptions) {
    this.#options = options;
  }

  async #request<T>(method: string, path: string, query?: Record<string, unknown>, body?: unknown): Promise<T> {
    const url = new URL(path, this.#options.baseUrl);
    for (const [name, value] of Object.entries(query ?? {})) {
      // An object in the query is sent as its fields, as the document says.
      const fields = typeof value === "object" && value !== null ? Object.entries(value) : [[name, value]];
      for (const [field, item] of fields) {
        if (item !== undefined && item !== null) url.searchParams.set(field, String(item));
      }
    }
    const headers: Record<string, string> = { accept: "application/json" };
    const token = typeof this.#options.token === "function" ? await this.#options.token() : this.#options.token;
    if (token) headers.authorization = `Bearer ${token}`;
    if (body !== undefined) headers["content-type"] = "application/json";
    const response = await (this.#options.fetch ?? fetch)(url, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    const parsed: unknown = text ? JSON.parse(text) : undefined;
    if (!response.ok) throw new ApiError(response.status, parsed as Problem | undefined);
    return parsed as T;
  }
"#,
    );
    for op in &ops {
        let mut args: Vec<String> = op
            .path_params
            .iter()
            .map(|p| format!("{}: string | number", argument(p)))
            .collect();
        if op.body.is_some() {
            args.push(format!("body: {}Request", op.type_base));
        }
        if !op.query.is_empty() {
            let fields: Vec<String> = op
                .query
                .iter()
                .map(|(n, req, ty)| format!("{}{}: {ty}", key(n), if *req { "" } else { "?" }))
                .collect();
            let all_optional = op.query.iter().all(|(_, req, _)| !req);
            args.push(format!(
                "query{}: {{ {} }}",
                if all_optional { "?" } else { "" },
                fields.join("; ")
            ));
        }
        let mut url = op.path.clone();
        for p in &op.path_params {
            url = url.replace(
                &format!("{{{p}}}"),
                &format!("${{encodeURIComponent(String({}))}}", argument(p)),
            );
        }
        let ret = if op.response.is_some() {
            format!("{}Response", op.type_base)
        } else {
            "void".to_owned()
        };
        let access = op
            .requires
            .as_deref()
            .map_or_else(|| "public".to_owned(), |r| format!("requires `{r}`"));
        out.push_str(&format!(
            "\n  /** `{} {}` — {access}. */\n  {}({}): Promise<{ret}> {{\n    return this.#request<{ret}>(\"{}\", `{url}`, {}, {});\n  }}\n",
            op.method,
            op.path,
            op.name,
            args.join(", "),
            op.method,
            if op.query.is_empty() { "undefined" } else { "query" },
            if op.body.is_some() { "body" } else { "undefined" },
        ));
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Value {
        serde_json::json!({
            "info": { "title": "shop", "version": "0.1.0" },
            "paths": {
                "/v1/notes": {
                    "get": {
                        "operationId": "notes_list",
                        "parameters": [{ "name": "limit", "in": "query", "required": false, "schema": { "type": "integer" } }],
                        "responses": { "200": { "content": { "application/json": { "schema": {
                            "type": "object", "required": ["items"],
                            "properties": { "items": { "type": "array", "items": {
                                "type": "object", "required": ["id", "title"],
                                "properties": { "id": { "type": "integer", "format": "u128" }, "title": { "type": "string" } }
                            } } }
                        } } } } },
                        "x-seiva-requires": "notes.read"
                    },
                    "post": {
                        "operationId": "notes_create",
                        "requestBody": { "content": { "application/json": { "schema": {
                            "type": "object", "required": ["title"], "properties": { "title": { "type": "string" } }
                        } } } },
                        "responses": { "201": { "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Note" } } } } }
                    }
                },
                "/v1/notes/{id}": {
                    "delete": {
                        "operationId": "notes_delete",
                        "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }],
                        "responses": { "204": { "description": "No Content" } }
                    }
                }
            },
            "components": { "schemas": {
                "Note": { "type": "object", "required": ["id"], "properties": { "id": { "type": "integer" }, "tag": { "type": ["string", "null"] } } },
                "Problem": { "type": "object", "required": ["title", "status"], "properties": { "title": { "type": "string" }, "status": { "type": "integer" } } }
            } }
        })
    }

    #[test]
    fn names_follow_the_operation_id() {
        assert_eq!(pascal("catalog_list"), "CatalogList");
        assert_eq!(camel("notes.create"), "notesCreate");
        assert_eq!(key("request_id"), "request_id");
        assert_eq!(key("content-type"), "\"content-type\"");
    }

    /// A `Change<T>` (ADR 0065): `null` is a value the client may send, and the field
    /// may be left out.
    #[test]
    fn a_field_that_can_be_cleared_takes_null() {
        use seiva_core::schema::WireSchema;
        use seiva_core::wire::Change;

        #[derive(Default, serde::Deserialize, seiva_core::WireSchema)]
        #[serde(default)]
        #[allow(dead_code)]
        struct Update {
            title: Option<String>,
            due: Change<String>,
            tags: Change<Vec<String>>,
            owner: Change<u128>,
        }
        assert_eq!(
            ts_type(&Update::schema(), 0),
            "{\n  due?: string | null;\n  \
             /** `u128`: exact only up to 2^53 once `JSON.parse` reads it. */\n  \
             owner?: number | null;\n  \
             tags?: string[] | null;\n  \
             title?: string;\n}"
        );
    }

    #[test]
    fn the_client_has_a_typed_method_per_operation() {
        let ts = typescript_client(&doc());
        assert!(
            ts.contains("export type Note = {\n  id: number;\n  tag?: string | null;\n};"),
            "{ts}"
        );
        assert!(
            ts.contains("export type NotesCreateRequest = {\n  title: string;\n};"),
            "{ts}"
        );
        assert!(
            ts.contains("export type NotesCreateResponse = Note;"),
            "{ts}"
        );
        assert!(
            ts.contains("exact only up to 2^53"),
            "u128 ids carry the precision caveat:\n{ts}"
        );
        assert!(ts.contains("/** `GET /v1/notes` — requires `notes.read`. */\n  notesList(query?: { limit?: number }): Promise<NotesListResponse>"), "{ts}");
        assert!(
            ts.contains("notesCreate(body: NotesCreateRequest): Promise<NotesCreateResponse>"),
            "{ts}"
        );
        assert!(
            ts.contains("notesDelete(id: string | number): Promise<void>"),
            "{ts}"
        );
        assert!(
            ts.contains("`/v1/notes/${encodeURIComponent(String(id))}`"),
            "{ts}"
        );
        assert!(ts.contains("— public."), "{ts}");
        assert_eq!(ts.matches("export type Problem").count(), 1);
    }

    /// A facade under a parent with the five verbs (ADR 0065).
    #[test]
    fn a_nested_facade_fills_its_path_and_sends_its_verb() {
        use seiva::contract::Facade;

        #[derive(serde::Deserialize, serde::Serialize, seiva_core::WireSchema)]
        #[allow(dead_code)]
        struct TsFilter {
            limit: Option<u32>,
        }
        #[seiva_core::facade(version = "v1", path = "projects/{project_id}/disks")]
        #[allow(dead_code)]
        trait Disks {
            #[public]
            async fn create(&self, project_id: String, cmd: String) -> Result<String, String>;
            #[public]
            async fn list(&self, project_id: String, filter: TsFilter) -> Result<String, String>;
            #[public]
            #[route(PUT, "{class}")]
            async fn replace(
                &self,
                project_id: String,
                class: u64,
                cmd: String,
            ) -> Result<String, String>;
            #[public]
            #[route(PATCH, "{id}")]
            async fn edit(
                &self,
                project_id: String,
                id: u64,
                cmd: String,
            ) -> Result<String, String>;
            #[public]
            #[route(DELETE, "{id}")]
            async fn remove(&self, project_id: String, id: u64) -> Result<(), String>;
        }
        let info = seiva::openapi::ApiInfo {
            title: "disks".into(),
            version: "1".into(),
        };
        let ts = typescript_client(&seiva::openapi::openapi_document(
            info,
            &[DisksFacade::DESCRIPTOR],
        ));
        let base = "`/v1/projects/${encodeURIComponent(String(projectId))}/disks";
        for line in [
            format!("(\"POST\", {base}`, undefined, body);"),
            format!("(\"GET\", {base}`, query, undefined);"),
            format!("(\"PUT\", {base}/${{encodeURIComponent(String(class_))}}`, undefined, body);"),
            format!("(\"PATCH\", {base}/${{encodeURIComponent(String(id))}}`, undefined, body);"),
            format!(
                "(\"DELETE\", {base}/${{encodeURIComponent(String(id))}}`, undefined, undefined);"
            ),
        ] {
            assert!(ts.contains(&line), "no {line} in:\n{ts}");
        }
        // The query's object goes as its fields.
        assert!(
            ts.contains("disksList(projectId: string | number, query?: { filter?: {"),
            "{ts}"
        );
        assert!(ts.contains("Object.entries(value)"), "{ts}");
        assert!(
            ts.contains("disksReplace(projectId: string | number, class_: string | number, body: "),
            "{ts}"
        );
        assert!(
            ts.contains(
                "disksRemove(projectId: string | number, id: string | number): Promise<void>"
            ),
            "{ts}"
        );
    }
}
