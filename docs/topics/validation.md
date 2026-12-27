# Validation and DTOs

> Seiva's **input validation** — validated input at the boundary, with honest,
> machine-readable errors.

A facade method's wire types are its own **DTOs** (never domain entities). A write
DTO declares its shape with `serde`, its rules with `Validate`, and its schema with
`WireSchema`. `Validate` and `ValidationError` come from `seiva-core`, so the facade
needs no transport crate.

```rust
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct CreateRecord { pub title: String }

impl Validate for CreateRecord {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.title.trim().is_empty() {
            return Err(ValidationError::new("title must not be empty"));
        }
        Ok(())
    }
}
```

## The `Valid<T>` extractor

The generated controller reads a write body with `seiva::http::Valid<T>`: it
deserialises the JSON into `T` and then calls `T::validate()`. The body **is** the
DTO — there is no wrapper object. On failure:

- a body not sent as `application/json` (or `application/*+json`), or with no
  `Content-Type` → `415`;
- a malformed JSON body or a type mismatch → **`422 Unprocessable Entity`**;
- a field the DTO does not declare → `422`, naming the field;
- a `ValidationError` from `validate()` → `422`, carrying your message;
- a body over the size limit → `413`.

Each is an RFC 9457 `Problem` with its own `type`, listed in
[Problem types](../reference/problem-types.md).

Validation is a method on the type, run at the boundary, and the failure is a typed
problem response — not an afterthought bolted on per handler.

## A field that can be cleared

An `Option<T>` in an update cannot tell a field left out from a `null`. `Change<T>`, from
`seiva_core::wire`, can:

| In the JSON | In Rust | Meaning |
| --- | --- | --- |
| the field is left out | `Change::Keep` | leave it as it is |
| `"due": null` | `Change::Clear` | remove the value |
| `"due": "2027-01-31"` | `Change::Set(value)` | store this one |

```rust
#[derive(Debug, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct UpdateTask {
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Change::is_keep")]
    pub due: Change<String>,
}
```

Here `title` may change and cannot be cleared; `due` may be cleared. The application service
applies it to the row it read, with `cmd.due.apply_to(&mut task.due)`, and `validate()` checks
the new value with `self.due.value()`.

- Both `serde` attributes are needed. Without `default`, a request that leaves the field out is
  a `422`; without `skip_serializing_if`, writing a `Keep` is an error. Neither clears anything.
- `Set` replaces the whole field, lists and nested objects included.
- The OpenAPI document and the TypeScript client show `null` as a value of that field only.
- Changing a published field from `Option<T>` to `Change<T>` gives `null` a new effect. A client
  that sends `null` for what it did not fill starts to clear data.

`examples/vms` uses it for the note of a VM, under `PATCH /v1/projects/{project}/vms/{vm}`. A `PUT` is for
the other case, where the client sends the whole value: there the tags of a VM are a plain `Vec<String>`.

## Where validation lives

Keep *input* validation in `Validate` (shape, required fields, formats). Keep
*business rules* in the domain layer (e.g. a `Record::new` that rejects an empty
title) — the domain enforces invariants regardless of transport. The DTO validates
the request; the domain validates the truth.

## Schema fidelity

Because the DTO derives [`WireSchema`](../reference/wire-schema.md), the OpenAPI
document shows its real fields and which are required — so a client sees exactly
what `Valid<T>` will accept, with no drift between the docs and the server (ADR
0007).

## Related

- [Controllers and routing](transport/controllers-and-routing.md) · [Requests and responses](transport/request-and-response.md)
- [API documents](api-documents.md) · [ADR 0007 — WireSchema](../adr/0007-wire-schema-contract-fidelity.md)

---

*Part of the [Seiva documentation](../index.md).*
