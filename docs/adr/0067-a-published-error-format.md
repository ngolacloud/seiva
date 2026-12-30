# ADR 0067 — An application may answer errors in the format it already published

- Status: Accepted (2026-12-28; built)
- Date: 2026-12-28
- Deciders: NgolaCloud
- Follows: ADR 0007 (contract fidelity), ADR 0003 (a facade maps its errors to a `Problem`)

## Context

Every error of a Seiva service is an RFC 9457 `application/problem+json`. It is the right default for a new
service.

A product with a published API has clients that read another shape. delonix-meet answers
`{"error", "code", "details", "request_id"}` in 441 operations, read by its web client and by an Odoo
module. Moving one module to `#[seiva::controller]` would break them
([issue 288](https://github.com/ngolacloud/seiva/issues/288)).

## Decision

**`ErrorFormat::json` takes a function from a `Problem` to a type of the application. Applied to the router,
it writes that type as the body of every error Seiva produces, and describes it in the OpenAPI document.**

```rust
let format = ErrorFormat::json(|problem| ApiFailure { /* … */ });
let app = format.apply(router_with_modules(health, &security, auth, modules));
```

1. **The body and the schema come from one type**, which derives `Serialize` and `WireSchema`. The document cannot
   describe a body that the service never sends.
2. **The status and the headers are not the function's.** `Retry-After` and `WWW-Authenticate` stay, and the
   status is the one the document gives.
3. **The problem travels beside the response**, in its extensions, and the body is written again from it.
   Nothing is parsed. A service without a format pays only for keeping it there.
4. **It belongs to a router**, not to the process, so two routers in one binary may differ.
5. **The component of the document keeps the name `Problem`**, so a generated client keeps the name of its type.

## Alternatives considered

- **`Fn(&Problem) -> Response`**, as the issue proposed. The function could forget the status, and nothing would tie
  its body to the document.
- **A process-wide setting**, as `set_expose_error_details` is. Shorter to build, and it makes tests in one
  process depend on each other.
- **A middleware of the application that rewrites the body.** It parses JSON that was just written, and leaves the
  document wrong.
- **Choose by `Accept`.** The existing clients send `application/json` or nothing.

## Consequences

- **What is not a `Problem` stays as it is**: the empty `404` of a path with no route, the `408` of the timeout, and
  the modules with a format of their own, such as SCIM, MCP and the AI gateway.
- **`seiva openapi` prints the document from the application's `main`**, so it has to call `ErrorFormat::describe`
  there. The served document needs nothing.
- **The clients of the application lose what RFC 9457 gives** and the function leaves out, such as the `type`.

## Implementation status (2026-12-28)

**Built.** `seiva::http::ErrorFormat`. Tests: `crates/seiva/tests/controller/error_format.rs`, with the guard, the
authentication, a refused body, the rate limit and the served document.
