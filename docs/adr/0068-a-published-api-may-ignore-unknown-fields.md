# ADR 0068 — A published API may go on ignoring unknown fields

- Status: Accepted (2026-12-29; built)
- Date: 2026-12-29
- Deciders: NgolaCloud
- Follows: ADR 0065 (HTTP verbs and nested paths), ADR 0067 (a published error format)

## Context

A generated controller refuses a body with a field that the DTO does not declare: `422`, `urn:seiva:unknown-field`. It
stops a client from sending `role` or `tenant` to a DTO that forgot `deny_unknown_fields` (mass assignment), and it tells
a client about a name it wrote wrong.

A product with a published API may have ignored such fields for years. A mobile app in the field that sends one more
field would start to get `422` on a request that worked ([issue 319](https://github.com/ngolacloud/seiva/issues/319)).

## Decision

**`#[facade(unknown_fields = "ignore")]` drops them, for the HTTP bodies of that facade. The default stays `"refuse"`.**

1. **It is in the contract**, because it is a promise to clients. It is one facade at a time, as a product migrates.
2. **Each request with one is logged** at `info`, with the DTO and the first field. The client wrote the name, so it is
   escaped and cut at 64 characters. Neither the value nor the path is logged: a path can have a key of a map.
3. **The rest does not change.** The body must fit the DTO and pass `Validate`. A DTO with
   `#[serde(deny_unknown_fields)]` still refuses.
4. **Agent tools go on refusing.** The option is for clients already in the field, and an agent reads the schema each
   time. A refusal is how it learns that it wrote a name wrong.

## Alternatives considered

- **One setting for the whole service.** It would open the modules that were never published that way.
- **A setting on the DTO.** The same DTO may be used by two facades, and only one of them has old clients.
- **Ignore by default, as axum does.** A new service would lose the protection without knowing it.

## Consequences

- An ignored field never reaches the service, since the DTO has no place for it. What is lost is the warning: a client
  that misspells an optional field gets a success.
- `FacadeDescriptor` has a new public field, `unknown_fields`. A descriptor built by hand needs it.
- The OpenAPI document does not say which rule a facade has. It did not say it before either.

## Implementation status (2026-12-29)

**Built.** `seiva::contract::UnknownFields`. Tests: `crates/seiva/tests/controller/published.rs`, with a nested field, a
body that is not valid, and the default; `crates/seiva/tests/ignored_fields_are_logged.rs`.

---

*Part of the [Seiva documentation](../index.md).*
