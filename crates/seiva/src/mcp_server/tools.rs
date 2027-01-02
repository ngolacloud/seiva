//! The tools of a set of facades: names, schemas, permissions and dispatch.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::contract::{FacadeDescriptor, Param, ToolDescriptor, ToolEffect};
use crate::http::valid::read_body;
use crate::http::Ctx;
use seiva_core::contract::{FromBody, FromPath, FromQuery, UnknownFields};
use seiva_core::wire::{Problem, Validate};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

/// Why a tool call did not produce a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolFailure {
    message: String,
}

impl ToolFailure {
    /// A failure with this message (no argument values in it).
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ToolFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolFailure {}

/// What `#[seiva::tools]` hands over: the future of one call.
pub type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, ToolFailure>> + Send>>;

/// Reads a method's arguments and, when they are good, gives the call that is ready to
/// run. Nothing of the method runs until the future is polled.
type Dispatch = dyn Fn(Ctx, &str, &Value) -> Result<ToolFuture, ToolFailure> + Send + Sync;

/// The tools of one facade, as `#[seiva::tools]` generates them.
#[derive(Clone)]
pub struct FacadeTools {
    descriptor: FacadeDescriptor,
    tools: &'static [ToolDescriptor],
    dispatch: Arc<Dispatch>,
}

impl FacadeTools {
    /// The facade's descriptor, its `#[tool]` methods and the dispatcher.
    ///
    /// A dispatcher written by hand reads its arguments inside the future, so a write
    /// with invalid ones is refused only after its approval. `#[seiva::tools]` reads
    /// them before.
    pub fn new<F>(
        descriptor: FacadeDescriptor,
        tools: &'static [ToolDescriptor],
        dispatch: F,
    ) -> Self
    where
        F: Fn(Ctx, String, Value) -> ToolFuture + Send + Sync + 'static,
    {
        Self::prepared(descriptor, tools, move |ctx, method, args| {
            Ok(dispatch(ctx, method.to_owned(), args.clone()))
        })
    }

    /// As [`new`](Self::new), with a dispatcher that reads the arguments first.
    pub(crate) fn prepared<F>(
        descriptor: FacadeDescriptor,
        tools: &'static [ToolDescriptor],
        dispatch: F,
    ) -> Self
    where
        F: Fn(Ctx, &str, &Value) -> Result<ToolFuture, ToolFailure> + Send + Sync + 'static,
    {
        Self {
            descriptor,
            tools,
            dispatch: Arc::new(dispatch),
        }
    }

    /// The facade's descriptor.
    pub fn descriptor(&self) -> &FacadeDescriptor {
        &self.descriptor
    }
}

/// One tool, as listed to a client.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// `<facade>_<method>` in snake case: `payments_refund`.
    pub name: String,
    /// The facade.
    pub facade: &'static str,
    /// The facade method.
    pub method: &'static str,
    /// What it does, for the model.
    pub description: &'static str,
    /// Read or write.
    pub effect: ToolEffect,
    /// The permission a caller must hold (`""` for a public read tool).
    pub requires: &'static str,
    /// The JSON Schema of its arguments.
    pub input_schema: Value,
}

/// Every tool of a service, by name.
#[derive(Clone, Default)]
pub struct ToolSet {
    tools: BTreeMap<String, (Tool, Arc<Dispatch>)>,
}

/// Why a tool set could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSetError(pub String);

impl fmt::Display for ToolSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot build the tool set: {}", self.0)
    }
}

impl std::error::Error for ToolSetError {}

impl ToolSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a facade's tools. Two tools with the same name are refused, as is a
    /// `#[tool]` the descriptor does not know.
    pub fn with(mut self, facade: FacadeTools) -> Result<Self, ToolSetError> {
        for t in facade.tools {
            let method = facade.descriptor.method(t.method).ok_or_else(|| {
                ToolSetError(format!(
                    "`{}` is not a method of `{}`",
                    t.method, facade.descriptor.name
                ))
            })?;
            let name = format!("{}_{}", snake(facade.descriptor.name), t.method);
            if name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(ToolSetError(format!(
                    "tool name `{name}` is not a valid MCP tool name"
                )));
            }
            if self.tools.contains_key(&name) {
                return Err(ToolSetError(format!("tool `{name}` is defined twice")));
            }
            let tool = Tool {
                name: name.clone(),
                facade: facade.descriptor.name,
                method: t.method,
                description: t.description,
                effect: t.effect,
                requires: method.requires,
                input_schema: input_schema(method.params),
            };
            self.tools.insert(name, (tool, facade.dispatch.clone()));
        }
        Ok(self)
    }

    /// Every tool, by name.
    pub fn tools(&self) -> impl Iterator<Item = &Tool> {
        self.tools.values().map(|(t, _)| t)
    }

    /// The tool called `name`.
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name).map(|(t, _)| t)
    }

    /// How many tools there are.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Call `name` in-process as `principal` — for an agent in the same process
    /// (`seiva::agent`). The tool's `#[requires]` is checked here: a tool the
    /// principal may not use fails as unknown. Approving a write is the caller's
    /// job (the agent's approver); nothing here asks a person. Call
    /// [`check`](Self::check) before asking one.
    pub async fn invoke(
        &self,
        name: &str,
        principal: &crate::identity::Principal,
        args: Value,
    ) -> Result<Value, ToolFailure> {
        self.permitted(name, principal, &args)?.await
    }

    /// Whether [`invoke`](Self::invoke) would run `name` with these arguments: the tool
    /// exists for the principal, and the arguments are valid. Nothing runs. It lets a
    /// caller refuse an invalid write before asking a person to approve it.
    pub fn check(
        &self,
        name: &str,
        principal: &crate::identity::Principal,
        args: &Value,
    ) -> Result<(), ToolFailure> {
        self.permitted(name, principal, args).map(drop)
    }

    fn permitted(
        &self,
        name: &str,
        principal: &crate::identity::Principal,
        args: &Value,
    ) -> Result<ToolFuture, ToolFailure> {
        self.get(name)
            .filter(|t| t.requires.is_empty() || principal.has(t.requires))
            .and_then(|_| self.prepare(name, Ctx::new(principal.clone()), args))
            .unwrap_or_else(|| Err(ToolFailure::new(format!("unknown tool `{name}`"))))
    }

    /// Read `args` for a call of `name` as the caller of `ctx`; the future runs it. The
    /// caller's permission is the server's to check before this.
    pub(crate) fn prepare(
        &self,
        name: &str,
        ctx: Ctx,
        args: &Value,
    ) -> Option<Result<ToolFuture, ToolFailure>> {
        let (tool, dispatch) = self.tools.get(name)?;
        Some(dispatch(ctx, tool.method, args))
    }
}

/// `PaymentMethods` → `payment_methods`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The method's wire parameters (the `&Ctx` excluded).
fn wire_params(params: &[Param]) -> Vec<&Param> {
    params.iter().filter(|p| !p.is_context()).collect()
}

/// `T` of an `Option<T>`: a parameter that a caller may leave out.
fn optional(ty: &str) -> Option<&str> {
    ty.trim().strip_prefix("Option<")?.strip_suffix('>')
}

/// The schema of a named type: a `WireSchema` registration, or the scalar the
/// name says.
fn type_schema(ty: &str) -> Value {
    if let Some(inner) = optional(ty) {
        return type_schema(inner);
    }
    if let Some(schema) = crate::schema::registered_schema(ty) {
        return schema;
    }
    match ty.trim_start_matches('&').trim() {
        "String" | "str" => json!({"type": "string"}),
        "bool" => json!({"type": "boolean"}),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => {
            json!({"type": "integer"})
        }
        "f32" | "f64" => json!({"type": "number"}),
        _ => json!({}),
    }
}

/// Whether the parameter's own object schema is the tool's input (its fields are
/// the arguments) rather than one argument named after the parameter.
fn flattened(param: &Param) -> bool {
    crate::schema::registered_schema(param.ty)
        .is_some_and(|s| s.get("type").and_then(Value::as_str) == Some("object"))
}

/// A tool's input schema. One parameter that is an object is the input itself. In
/// any other case each parameter is a property with its name, so that a field of a
/// command never hides the parent it is under (`project`, `cmd`).
pub(crate) fn input_schema(params: &[Param]) -> Value {
    let wire = wire_params(params);
    if let [only] = wire.as_slice() {
        if flattened(only) {
            return type_schema(only.ty);
        }
    }
    let properties: serde_json::Map<String, Value> = wire
        .iter()
        .map(|p| (p.name.to_owned(), type_schema(p.ty)))
        .collect();
    let required: Vec<&str> = wire
        .iter()
        .filter(|p| optional(p.ty).is_none())
        .map(|p| p.name)
        .collect();
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

/// How a tool reads a `T` that the contract takes from the source the marker stands for:
/// by the rules HTTP has for that source ([`crate::http::args::Read`]).
///
/// A body without its rules does not compile:
/// ```compile_fail
/// #[derive(serde::Deserialize)]
/// pub struct Refund { pub cents: u64 }
///
/// #[seiva::facade(version = "v1")]
/// pub trait Payments {
///     #[requires("payments.refund")]
///     #[tool(effect = "write", description = "Refund a payment.")]
///     async fn refund(&self, cmd: Refund) -> Result<u64, seiva::http::Problem>;
/// }
///
/// #[derive(Clone)]
/// pub struct Service;
///
/// #[seiva::tools]
/// impl Payments for Service {
///     async fn refund(&self, cmd: Refund) -> Result<u64, seiva::http::Problem> { Ok(cmd.cents) }
/// }
/// ```
/// With them it does, and a scalar needs none:
/// ```
/// # use seiva::http::{Validate, ValidationError};
/// #[derive(serde::Deserialize)]
/// pub struct Refund { pub cents: u64 }
///
/// impl Validate for Refund {
///     fn validate(&self) -> Result<(), ValidationError> { Ok(()) }
/// }
///
/// #[seiva::facade(version = "v1")]
/// pub trait Payments {
///     #[requires("payments.refund")]
///     #[tool(effect = "write", description = "Refund a payment.")]
///     async fn refund(&self, cmd: Refund) -> Result<u64, seiva::http::Problem>;
///     #[requires("payments.cancel")]
///     #[tool(effect = "write", description = "Cancel a payment.")]
///     async fn cancel(&self, id: String) -> Result<String, seiva::http::Problem>;
/// }
///
/// #[derive(Clone)]
/// pub struct Service;
///
/// #[seiva::tools]
/// impl Payments for Service {
///     async fn refund(&self, cmd: Refund) -> Result<u64, seiva::http::Problem> { Ok(cmd.cents) }
///     async fn cancel(&self, id: String) -> Result<String, seiva::http::Problem> { Ok(id) }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "an agent tool cannot read a `{T}` as this argument",
    label = "this type cannot be read here",
    note = "from the path or the query a type needs `serde::Deserialize`; a body needs \
            `seiva_core::wire::Validate` too, as over HTTP"
)]
pub trait ReadArg<T>: Sized {
    /// Reads the value.
    fn read(value: Value) -> Result<T, ToolFailure>;
}

/// The source of a `String`, a number or a `bool`, whatever it is over HTTP: a scalar has
/// no fields and no rule of its own.
pub struct Scalar;

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ToolFailure> {
    serde_json::from_value(value)
        .map_err(|e| ToolFailure::new(format!("it does not match the tool's schema: {e}")))
}

impl<T: DeserializeOwned> ReadArg<T> for Scalar {
    fn read(value: Value) -> Result<T, ToolFailure> {
        decode(value)
    }
}

impl<T: DeserializeOwned> ReadArg<T> for FromPath {
    fn read(value: Value) -> Result<T, ToolFailure> {
        decode(value)
    }
}

impl<T: DeserializeOwned> ReadArg<T> for FromQuery {
    fn read(value: Value) -> Result<T, ToolFailure> {
        decode(value)
    }
}

impl<T: DeserializeOwned + Validate> ReadArg<T> for FromBody {
    fn read(value: Value) -> Result<T, ToolFailure> {
        read_body(value, UnknownFields::Refuse).map_err(failed)
    }
}

/// Read the argument at `index` among `method`'s parameters from the source `S`, the
/// same way [`input_schema`] described it.
pub(crate) fn from_args<S: ReadArg<T>, T>(
    args: &Value,
    descriptor: &FacadeDescriptor,
    method: &str,
    index: usize,
) -> Result<T, ToolFailure> {
    let params = descriptor.method(method).map_or(&[][..], |m| m.params);
    let param = params.get(index).ok_or_else(|| unknown(method))?;
    let whole = wire_params(params).len() == 1 && flattened(param);
    if whole {
        return S::read(args.clone())
            .map_err(|e| ToolFailure::new(format!("the arguments were refused: {e}")));
    }
    let value = args.get(param.name).cloned().unwrap_or(Value::Null);
    S::read(value).map_err(|e| {
        ToolFailure::new(format!(
            "the arguments were refused at `{}`: {e}",
            param.name
        ))
    })
}

pub(crate) fn to_value<T: Serialize>(value: &T) -> Result<Value, ToolFailure> {
    serde_json::to_value(value)
        .map_err(|e| ToolFailure::new(format!("the result cannot be encoded: {e}")))
}

pub(crate) fn failed<E: Into<Problem>>(error: E) -> ToolFailure {
    ToolFailure::new(error.into().to_string())
}

pub(crate) fn unknown(method: &str) -> ToolFailure {
    ToolFailure::new(format!("no tool dispatch for method `{method}`"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_snake_case_and_ctx_is_not_an_argument() {
        assert_eq!(snake("PaymentMethods"), "payment_methods");
        let params = [
            Param {
                name: "ctx",
                ty: "&Ctx",
            },
            Param {
                name: "id",
                ty: "String",
            },
        ];
        assert_eq!(
            input_schema(&params),
            json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"], "additionalProperties": false})
        );
        // A parameter that may be left out is not required.
        let params = [
            Param {
                name: "project",
                ty: "String",
            },
            Param {
                name: "limit",
                ty: "Option<u32>",
            },
        ];
        assert_eq!(
            input_schema(&params),
            json!({"type": "object", "properties": {"project": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["project"], "additionalProperties": false})
        );
        assert_eq!(
            input_schema(&[]),
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        );
    }
}
