# Problem types

Every error Seiva returns is an [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457)
problem document, and every problem this framework builds carries a **`type`**:
a stable identifier under `urn:seiva:`.

```json
{
  "type": "urn:seiva:permission-required",
  "title": "Forbidden",
  "status": 403,
  "detail": "permission `notes.create` is required",
  "instance": "/notes",
  "request_id": "01JF7Q..."
}
```

## Translate the type, never the title

RFC 9457 defines `title` as a human-readable summary **for a client that does not
recognise the type**. It is a fallback, not a label: reword it and any translation
keyed on it breaks, and a product that translates it has to carry the server's
English sentences in its own catalogues.

The `type` is the key. A client that speaks nine languages looks up
`urn:seiva:permission-required` and renders its own sentence, in its own
language, with its own wording — and the server's prose never reaches a screen.

## The names are contract

| Rule | Why |
| --- | --- |
| A name never changes once published | A client has learned it; renaming one breaks every client at once |
| The name is the **type**, not the place | Two call sites that refuse for the same reason carry the same type: a client has no use for which function said no |
| `urn:` and not `https://` | A dereferenceable URI promises a page somebody has to serve for ever; an identifier does not need to be a page to be stable |
| Lower-case kebab, ASCII | It is an identifier, not prose — gated by a test |

## The published list

The constants live in `seiva_core::wire::problem_type`, and `problem_type::ALL`
is the whole list for a client that wants to check its catalogue against it.

| `type` | Status | Means |
| --- | --- | --- |
| `urn:seiva:unauthorized` | 401 | The credential presented did not authenticate |
| `urn:seiva:authentication-required` | 401 | The operation is guarded and no credential was presented |
| `urn:seiva:credential-rejected` | 401 | Authentication ran and rejected the credential |
| `urn:seiva:forbidden` | 403 | The permission guard denied the caller |
| `urn:seiva:resource-not-owned` | 403 | The resource belongs to another tenant — no permission grants it |
| `urn:seiva:permission-required` | 403 | A named permission is required and the caller does not hold it |
| `urn:seiva:not-found` | 404 | No such resource |
| `urn:seiva:conflict` | 409 | The request clashes with the resource's current state |
| `urn:seiva:idempotency-key-reused` | 409 | The key was used before with a different request |
| `urn:seiva:idempotent-request-in-progress` | 409 | The first request with this key is still running |
| `urn:seiva:idempotency-key-invalid` | 400 | The `Idempotency-Key` header is missing or malformed |
| `urn:seiva:request-body-rejected` | 400/413 | The body could not be read, or was too large |
| `urn:seiva:unsupported-media-type` | 415 | The request does not declare its body as JSON |
| `urn:seiva:unprocessable-entity` | 422 | The body parsed but did not validate |
| `urn:seiva:malformed-json` | 422 | The body is not well-formed JSON |
| `urn:seiva:unknown-field` | 422 | The body carries a field the schema does not accept |
| `urn:seiva:validation-failed` | 422 | A validation rule refused a well-formed body |
| `urn:seiva:too-many-requests` | 429 | A rate limit was exceeded |
| `urn:seiva:rate-limit-exceeded` | 429 | This caller's own rate limit was exceeded |
| `urn:seiva:internal` | 500 | The server failed, and the cause is not the caller's to know |
| `urn:seiva:authentication-unavailable` | 500 | Authentication could not run, so nothing was decided about the credential |
| `urn:seiva:service-overloaded` | 503 | The service shed this request to stay up |
| `urn:seiva:rate-limiter-unavailable` | 503 | The shared rate-limit store is unavailable and the policy fails closed |
| `urn:seiva:route-timed-out` | 504 | The route exceeded its own deadline |

## `about:blank` is still an answer

`Problem::new(status, title)` leaves the type as `about:blank`, which RFC 9457
defines as "no semantics beyond the status code". That is the honest answer when
a caller has not said what went wrong, and it is why `new` is the one constructor
that does not set a type. A caller who knows says so:

```rust
Problem::new(StatusCode::PAYMENT_REQUIRED, "Payment Required")
    .with_type("urn:acme:subscription-lapsed")
```

An application's own types belong in the application's own namespace, not under
`urn:seiva:`.

## Related

- [Wire schema](wire-schema.md) — how a DTO describes its own shape
- [ADR 0007](../adr/0007-wire-schema-contract-fidelity.md) — contract fidelity
