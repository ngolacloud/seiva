//! `seiva client generate`: a typed TypeScript client from the OpenAPI document a
//! project emits.
//!
//! The output is one dependency-free file over the platform `fetch`: an interface
//! per named schema (`components.schemas`), a request and a response type per
//! operation (named from its `operationId`), and a `Client` class with one method
//! per operation. An answer that is not what the document says throws an `ApiError`, with
//! the RFC 9457 `Problem` when the server sent one. Pure: the document in, the source text out.

use std::collections::HashSet;

use serde_json::Value;

/// `catalog_list` → `CatalogList`; `notes.create` → `NotesCreate`.
pub fn pascal(id: &str) -> String {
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

/// The name of a path parameter as an argument. `body`, `query` and `headers` are the other
/// arguments of a method, and a reserved word cannot name one.
fn argument(name: &str) -> String {
    const TAKEN: &[&str] = &[
        "body",
        "query",
        "headers",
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
///
/// `open` is for what the server sends: its enums accept a value that this client does not
/// know, because an API adds values without a new version.
fn ts_type(schema: &Value, indent: usize, open: bool) -> String {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return r.rsplit('/').next().unwrap_or("unknown").to_owned();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let mut lits: Vec<String> = values.iter().map(Value::to_string).collect();
        // One value alone is the tag of a variant, and an open tag would tell nothing apart.
        if open && values.iter().filter(|v| v.is_string()).count() > 1 {
            lits.push("(string & {})".to_owned());
        }
        if !lits.is_empty() {
            return lits.join(" | ");
        }
    }
    for union in ["oneOf", "anyOf"] {
        if let Some(variants) = schema.get(union).and_then(Value::as_array) {
            let types: Vec<String> = variants.iter().map(|v| ts_type(v, indent, open)).collect();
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
                    ts_type(&single, indent, open)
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
                .map_or_else(|| "unknown".to_owned(), |i| ts_type(i, indent, open));
            if item.contains(' ') && !item.starts_with('{') {
                format!("({item})[]")
            } else {
                format!("{item}[]")
            }
        }
        "object" | "" if schema.get("properties").is_some() => object_type(schema, indent, open),
        "object" => {
            let value = schema
                .get("additionalProperties")
                .map_or_else(|| "unknown".to_owned(), |v| ts_type(v, indent, open));
            format!("Record<string, {value}>")
        }
        _ => "unknown".to_owned(),
    }
}

/// `{ a: T; b?: U }` laid out one property per line.
fn object_type(schema: &Value, indent: usize, open: bool) -> String {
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
                ts_type(prop, indent + 1, open)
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

/// One operation, as a client renders it.
pub struct Op {
    pub method: String,
    pub path: String,
    pub id: String,
    pub requires: Option<String>,
    pub path_params: Vec<String>,
    pub query: Vec<Param>,
    pub headers: Vec<Param>,
    pub body: Option<Value>,
    pub response: Option<Value>,
}

/// A parameter of the query or of the headers.
pub struct Param {
    pub name: String,
    pub required: bool,
    pub schema: Value,
}

/// Every operation of `doc`, by path and verb. All the generators read this one.
pub fn operations(doc: &Value) -> Vec<Op> {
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
            let declared = |of: &Value| {
                let list = of.get("parameters").and_then(Value::as_array).cloned();
                list.unwrap_or_default()
            };
            let mut params: Vec<Value> = declared(op);
            params.extend(declared(item));
            // Seiva writes them in place; a document completed by hand may point to them.
            for param in &mut params {
                if let Some(at) = param.get("$ref").and_then(Value::as_str) {
                    let at = at.trim_start_matches('#').to_owned();
                    *param = doc.pointer(&at).cloned().unwrap_or_default();
                }
            }
            let of = |location: &str| -> Vec<Param> {
                let mut found: Vec<Param> = Vec::new();
                for param in params.iter().filter(|p| p["in"] == location) {
                    let Some(name) = param["name"].as_str() else {
                        continue;
                    };
                    // The operation's own comes first, and replaces the one of its path.
                    if found.iter().all(|p| p.name != name) {
                        found.push(Param {
                            name: name.to_owned(),
                            required: param["required"].as_bool().unwrap_or(false),
                            schema: param.get("schema").cloned().unwrap_or_default(),
                        });
                    }
                }
                found
            };
            // OpenAPI gives these three to the media types and the security scheme.
            let mut headers = of("header");
            headers.retain(|h| {
                !["accept", "content-type", "authorization"]
                    .contains(&h.name.to_ascii_lowercase().as_str())
            });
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
                id,
                requires: op
                    .get("x-seiva-requires")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                path_params: of("path").into_iter().map(|p| p.name).collect(),
                query: of("query"),
                headers,
                body: op.get("requestBody").and_then(json_schema).cloned(),
                response,
            });
        }
    }
    ops.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    ops
}

/// The named schemas that a response can hold, at any depth.
fn answered(doc: &Value) -> HashSet<String> {
    fn refs(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(at) = map.get("$ref").and_then(Value::as_str) {
                    out.extend(at.rsplit('/').next().map(ToOwned::to_owned));
                }
                map.values().for_each(|v| refs(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
            _ => {}
        }
    }
    let mut queue = Vec::new();
    for item in doc["paths"]
        .as_object()
        .into_iter()
        .flat_map(|p| p.values())
    {
        for op in item.as_object().into_iter().flat_map(|i| i.values()) {
            refs(&op["responses"], &mut queue);
        }
    }
    let mut seen = HashSet::new();
    while let Some(name) = queue.pop() {
        if seen.insert(name.clone()) {
            refs(&doc["components"]["schemas"][&name], &mut queue);
            refs(&doc["components"]["responses"][&name], &mut queue);
        }
    }
    seen
}

/// `{ a: T; b?: U }`, on one line: the query or the headers of a method.
fn argument_object(params: &[Param]) -> String {
    let fields: Vec<String> = params
        .iter()
        .map(|p| {
            let optional = if p.required { "" } else { "?" };
            let ty = if p.schema.is_null() {
                "string".to_owned()
            } else {
                ts_type(&p.schema, 2, false)
            };
            format!("{}{optional}: {ty}", key(&p.name))
        })
        .collect();
    format!("{{ {} }}", fields.join("; "))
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
    let answered = answered(doc);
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
            out.push_str(&format!(
                "export type {name} = {};\n\n",
                ts_type(schema, 0, answered.contains(name))
            ));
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
                pascal(&op.id),
                ts_type(body, 0, false)
            ));
        }
        if let Some(resp) = &op.response {
            out.push_str(&format!(
                "export type {}Response = {};\n",
                pascal(&op.id),
                ts_type(resp, 0, true)
            ));
        }
        if op.body.is_some() || op.response.is_some() {
            out.push('\n');
        }
    }

    out.push_str(
        r#"/**
 * An answer that is not what the document says. `problem` is the RFC 9457 body, when the
 * server sent one; a proxy in front of it does not.
 */
export class ApiError extends Error {
  readonly status: number;
  readonly problem?: Problem;
  /** The headers of the answer, such as `Retry-After`. */
  readonly headers: Headers;
  constructor(status: number, problem?: Problem, headers?: Headers, message?: string) {
    super(message ?? problem?.title ?? `HTTP ${status}`);
    this.name = "ApiError";
    this.status = status;
    this.problem = problem;
    this.headers = headers ?? new Headers();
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

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

export class Client {
  readonly #options: ClientOptions;

  constructor(options: ClientOptions) {
    this.#options = options;
  }

  /**
   * One call, with the status and the headers of its answer beside the data:
   * `const { data, headers } = await api.withResponse((api) => api.notesCreate(note))`.
   */
  async withResponse<T>(call: (client: Client) => Promise<T>): Promise<{ data: T; status: number; headers: Headers }> {
    let status = 0;
    let headers = new Headers();
    const send = this.#options.fetch ?? fetch;
    const client = new Client({
      ...this.#options,
      fetch: async (input, init) => {
        const response = await send(input, init);
        ({ status, headers } = response);
        return response;
      },
    });
    const data = await call(client);
    return { data, status, headers };
  }

  async #request<T>(
    method: string,
    path: string,
    query?: Record<string, unknown>,
    body?: unknown,
    declared?: Record<string, unknown>,
  ): Promise<T> {
    const url = new URL(path, this.#options.baseUrl);
    for (const [name, value] of Object.entries(query ?? {})) {
      // An object in the query is sent as its fields, as the document says.
      const fields: [string, unknown][] =
        typeof value === "object" && value !== null ? Object.entries(value) : [[name, value]];
      for (const [field, item] of fields) {
        if (item !== undefined && item !== null) url.searchParams.set(field, String(item));
      }
    }
    const headers: Record<string, string> = { accept: "application/json" };
    for (const [name, value] of Object.entries(declared ?? {})) {
      if (value !== undefined && value !== null) headers[name] = String(value);
    }
    const token = typeof this.#options.token === "function" ? await this.#options.token() : this.#options.token;
    if (token) headers.authorization = `Bearer ${token}`;
    if (body !== undefined) headers["content-type"] = "application/json";
    const response = await (this.#options.fetch ?? fetch)(url, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    const parsed = parseJson(text);
    if (!response.ok) {
      const json = /^application\/([^;]+\+)?json\b/i.test(response.headers.get("content-type") ?? "");
      const problem = json && typeof parsed === "object" && parsed !== null ? (parsed as Problem) : undefined;
      throw new ApiError(response.status, problem, response.headers);
    }
    if (text && parsed === undefined) {
      const message = `HTTP ${response.status} with a body that is not JSON`;
      throw new ApiError(response.status, undefined, response.headers, message);
    }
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
            args.push(format!("body: {}Request", pascal(&op.id)));
        }
        // A required argument cannot come after an optional one.
        let mut objects = [("query", &op.query), ("headers", &op.headers)];
        let optional = |params: &[Param]| params.iter().all(|p| !p.required);
        objects.sort_by_key(|(_, params)| optional(params));
        for (name, params) in objects {
            if !params.is_empty() {
                let mark = if optional(params) { "?" } else { "" };
                args.push(format!("{name}{mark}: {}", argument_object(params)));
            }
        }
        let mut url = op.path.clone();
        for p in &op.path_params {
            url = url.replace(
                &format!("{{{p}}}"),
                &format!("${{encodeURIComponent(String({}))}}", argument(p)),
            );
        }
        let ret = if op.response.is_some() {
            format!("{}Response", pascal(&op.id))
        } else {
            "void".to_owned()
        };
        let access = op
            .requires
            .as_deref()
            .map_or_else(|| "public".to_owned(), |r| format!("requires `{r}`"));
        out.push_str(&format!(
            "\n  /** `{} {}` — {access}. */\n  {}({}): Promise<{ret}> {{\n    return this.#request<{ret}>(\"{}\", `{url}`, {}, {}{});\n  }}\n",
            op.method,
            op.path,
            camel(&op.id),
            args.join(", "),
            op.method,
            if op.query.is_empty() { "undefined" } else { "query" },
            if op.body.is_some() { "body" } else { "undefined" },
            if op.headers.is_empty() { "" } else { ", headers" },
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
            ts_type(&Update::schema(), 0, false),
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

    /// What a document completed by hand may hold: headers, a map and enums.
    fn completed() -> Value {
        serde_json::json!({
            "info": { "title": "jobs", "version": "1" },
            "paths": { "/v1/jobs": {
                "parameters": [{ "$ref": "#/components/parameters/Trace" }],
                "post": {
                    "operationId": "jobs_create",
                    "parameters": [
                        { "name": "Idempotency-Key", "in": "header", "required": true, "schema": { "type": "string" } },
                        { "name": "Authorization", "in": "header", "required": true },
                        { "name": "dry", "in": "query", "schema": { "type": "boolean" } }
                    ],
                    "requestBody": { "content": { "application/json": { "schema": { "$ref": "#/components/schemas/NewJob" } } } },
                    "responses": { "202": { "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Job" } } } } }
                }
            } },
            "components": {
                "parameters": { "Trace": { "name": "X-Trace", "in": "header", "schema": { "type": "integer" } } },
                "schemas": {
                    "Job": { "type": "object", "required": ["labels", "state", "after"], "properties": {
                        "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                        "state": { "$ref": "#/components/schemas/State" },
                        "after": { "type": "array", "items": { "$ref": "#/components/schemas/Job" } },
                        "tag": { "type": "string", "enum": ["job"] }
                    } },
                    "NewJob": { "type": "object", "required": ["kind"], "properties": {
                        "kind": { "type": "string", "enum": ["import", "export"] },
                        "extra": { "type": "object" }
                    } },
                    "State": { "type": "string", "enum": ["queued", "running"] }
                }
            }
        })
    }

    #[test]
    fn declared_headers_are_an_argument_before_the_optional_ones() {
        let ts = typescript_client(&completed());
        assert!(
            ts.contains(
                "jobsCreate(body: JobsCreateRequest, headers: { \"Idempotency-Key\": string; \
                 \"X-Trace\"?: number }, query?: { dry?: boolean }): Promise<JobsCreateResponse>"
            ),
            "{ts}"
        );
        assert!(
            ts.contains("(\"POST\", `/v1/jobs`, query, body, headers);"),
            "{ts}"
        );
    }

    #[test]
    fn a_map_keeps_its_value_type_and_only_an_answer_has_open_enums() {
        let ts = typescript_client(&completed());
        for line in [
            "labels: Record<string, string>;",
            "extra?: Record<string, unknown>;",
            "export type State = \"queued\" | \"running\" | (string & {});",
            "kind: \"import\" | \"export\";",
            "tag?: \"job\";",
        ] {
            assert!(ts.contains(line), "no `{line}` in:\n{ts}");
        }
    }

    /// Runs the client in Node, which reads TypeScript since 22.18, and checks its types with
    /// the `tsc` that `SEIVA_TSC` names, because Node ignores them. With `SEIVA_TSC` set, the
    /// absence of Node is a failure.
    #[test]
    fn the_client_sends_and_reads_what_the_server_does() {
        let has = |node: &std::process::Output| node.stdout.starts_with(b"strip");
        let node = std::process::Command::new("node")
            .args(["-p", "process.features.typescript"])
            .output();
        if !node.as_ref().is_ok_and(has) {
            assert!(
                std::env::var_os("SEIVA_TSC").is_none(),
                "no Node that reads TypeScript: {node:?}"
            );
            eprintln!("skipping: no Node that reads TypeScript");
            return;
        }
        let dir = std::env::temp_dir().join(format!("seiva-client-ts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("api.ts"), typescript_client(&completed())).unwrap();
        std::fs::write(
            dir.join("run.mts"),
            r#"
import assert from "node:assert/strict";
import { ApiError, Client } from "./api.ts";

let answer: () => Response;
let sent: Headers;
const api = new Client({
  baseUrl: "http://service.test",
  fetch: async (_url, init) => {
    sent = new Headers(init?.headers);
    return answer();
  },
});
const call = (client: Client) => client.jobsCreate({ kind: "import" }, { "Idempotency-Key": "k1" });
const refused = async (body: string | null, status: number, headers: Record<string, string>) => {
  answer = () => new Response(body, { status, headers });
  const error = await call(api).then(() => assert.fail("it was accepted"), (e) => e);
  assert(error instanceof ApiError, String(error));
  assert.equal(error.status, status);
  return error;
};
const html = { "content-type": "text/html" };
const problem = { "content-type": "application/problem+json", "retry-after": "7" };

assert.equal((await refused("<html>Bad gateway</html>", 502, html)).problem, undefined);
assert.equal((await refused(null, 503, {})).problem, undefined);
assert.equal((await refused('{"title":"cut', 500, problem)).problem, undefined);
const limited = await refused('{"title":"Slow down","status":429}', 429, problem);
assert.equal(limited.problem?.title, "Slow down");
assert.equal(limited.headers.get("retry-after"), "7");
assert.match((await refused("<html>Sign in</html>", 200, html)).message, /not JSON/);

assert.equal(sent!.get("idempotency-key"), "k1");
assert.equal(sent!.has("x-trace"), false);
answer = () => Response.json({ state: "paused" }, { status: 202, headers: { location: "/v1/jobs/1" } });
assert.equal((await call(api)).state, "paused");
const full = await api.withResponse(call);
assert.deepEqual([full.data.state, full.status, full.headers.get("location")], ["paused", 202, "/v1/jobs/1"]);
"#,
        )
        .unwrap();
        let ran = std::process::Command::new("node")
            .arg(dir.join("run.mts"))
            .output()
            .unwrap();
        std::fs::write(
            dir.join("types.mts"),
            r#"
import type { Job, State } from "./api.ts";
declare const job: Job;
const team: string = job.labels["team"];
const next: State = "paused";
const name = (s: State): string => {
  switch (s) {
    case "queued": return "q";
    default: return s;
  }
};
void [team, next, name];
"#,
        )
        .unwrap();
        let typed = std::env::var_os("SEIVA_TSC").map(|tsc| {
            std::process::Command::new(tsc)
                .args(["--strict", "--noEmit", "--target", "es2022"])
                .args(["--module", "nodenext", "--lib", "es2022,dom,dom.iterable"])
                .args(["--allowImportingTsExtensions", "--typeRoots", "."])
                .args(["api.ts", "types.mts"])
                .current_dir(&dir)
                .output()
                .unwrap()
        });
        std::fs::remove_dir_all(&dir).unwrap();
        for output in std::iter::once(ran).chain(typed) {
            let text = [output.stdout, output.stderr].concat();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&text)
            );
        }
    }
}
