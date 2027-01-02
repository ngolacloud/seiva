# Requests and responses

How a request flows through a Seiva service, and how results and errors come back
on the wire.

## The lifecycle

A request enters the framework layers (outermost first), reaches a module route,
and the generated handler runs the use case:

```
request → request-id → security headers → authn → rate limit → CORS →
          timeout → body-size limit → route handler → facade method → response
```

The layers are covered in [middleware and the layer stack](middleware-layers.md);
this page is about what the handler reads and returns.

## Reading the request

The `#[seiva::controller]` handler extracts exactly what the method needs:

- a **write** body is deserialised and validated as the facade's DTO
  (`seiva::http::Valid<T>`) — the body **is** the DTO (see [Validation](../validation.md));
- a **`get`** reads the id from the path; a **`list`** reads an optional query.

An oversized body (over the 1 MiB default) is rejected with `413` before the handler
runs, one not sent as JSON with `415`, and a field the DTO does not declare is refused
with `422`. For large files, see [Object storage](../object-storage.md).

An API that was published ignoring such fields can go on doing so, one facade at a time:

```rust
#[seiva::facade(version = "v1", unknown_fields = "ignore")]
```

Each request with one is logged at `info`, with the DTO and the field, so you know when it is safe to take the
option out. A misspelt optional field is then ignored too, and the client is not told (ADR 0068).

## Responses

- **Success** — the facade's `Ok` value is serialised to JSON with the
  convention's status: `201 Created` for `create`, `200 OK` otherwise.
  A `create` also sends `Location`, when the facade has a `get` on the same path with one parameter more, such as
  `{id}`, and the answer has a field of that name.
- **Failure** — the facade's error type maps, through its `From<…> for Problem`, to an
  RFC 9457
  [`Problem`](../../reference/crates/index.md) (`application/problem+json`): a
  machine-readable error with a `type`, `title`, `status` and `detail`. Validation
  failures become `422 Unprocessable Entity`; an unmet `#[requires]` is `403`
  (or `401` when no credential was supplied, or an invalid one).

  An application whose clients already read another shape can keep it, with
  `ErrorFormat::json(…).apply(router)`: it writes the body of every `Problem` from a type of
  yours, and describes that type in the OpenAPI document (ADR 0067).

  A facade that needs to tell the client more than the text can add RFC 9457
  extension members (§3.2) with `Problem::with_extension(name, value)`; they render
  beside the standard members. A standard name (`type`, `title`, `status`,
  `detail`, `instance`, `request_id`) is never overwritten by an extension:
  `with_extension` ignores it, and a debug build panics to catch the mistake.

  ```rust
  Problem::conflict("an organisation has at most 5 domains")
      .with_type("urn:example:limit-exceeded")
      .with_extension("limit_key", "org.domains.max")
      .with_extension("effective_value", 5)
  ```

Every response — including a short-circuited one (a `429`, a `401`, a CORS
preflight) — carries the secure headers and a correlation `request-id`, because
those layers are outermost.

## Content type

Requests and responses are JSON. The DTOs derive `serde`, and
[`WireSchema`](../../reference/wire-schema.md) publishes their real shapes into the
OpenAPI document, so a client codes against the exact bodies the server accepts
and returns.

## Related

- [Controllers and routing](controllers-and-routing.md) · [Middleware and layers](middleware-layers.md)
- [Validation](../validation.md) · [Security](../security.md)

---

*Part of the [Seiva documentation](../../index.md).*
