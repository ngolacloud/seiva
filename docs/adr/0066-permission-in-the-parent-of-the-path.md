# ADR 0066 — The permission of a route is checked in the parent its path names

- Status: Accepted (2026-12-28; built)
- Date: 2026-12-28
- Deciders: NgolaCloud
- Follows: ADR 0005 (object-level authorization), ADR 0006 (identity), ADR 0065 (a facade under a parent resource)

## Context

`#[requires("channels.delete")]` asks one question: does the caller hold this permission? The answer comes
from the credential, before anything has read the path.

In many products one person belongs to several organizations, with a different role in each. The same
person may do `DELETE /orgs/a/channels/1` and must not do `DELETE /orgs/b/channels/1`. A set of
permissions with no organization cannot say that. Either the guard lets both through, or each method
of the service repeats the check by hand, which is what `#[requires]` exists to avoid.

ADR 0065 lets a facade live under `orgs/{org}`, and says that the parent in the path proves nothing. An
application, delonix-meet, writes its whole HTTP layer by hand for this reason
([issue 287](https://github.com/ngolacloud/seiva/issues/287)).

## Decision

**An application may give the router a `ScopedAuthorizer`. The guard of each guarded route whose facade
has a parent asks it who the caller is under that parent, and checks the permission on the answer.**

```rust
#[async_trait]
pub trait ScopedAuthorizer: Send + Sync {
    async fn principal_in(&self, principal: &Principal, parents: &Parents)
        -> PortResult<Option<Principal>>;
}

let modules = ScopedAccess::new(Arc::new(Memberships)).protect(modules);
```

1. **It answers with a `Principal`**, not with a list of permissions. The service then receives a `Ctx`
   already bound to that tenant, and so do the idempotency keys and the transaction scope taken from it.
2. **`None` is a `404`.** Somebody who is not a member learns nothing about whether the organization
   exists. A member without the permission gets the usual `403`, and nobody at all the usual `401`.
3. **An error is a `503`.** A guard that cannot tell refuses.
4. **Only a parent counts**: a `{name}` in the facade's own `path`. The id in the path of a method is not one.
5. **It is asked for every such facade, whatever its parent is called.** A new facade under
   `{organization}`, where the application expected `{org}`, is refused until the application says what
   it is. The other way around, a name forgotten in a list would open a route.
6. **It is opt-in.** Without a `ScopedAuthorizer` nothing changes. A `#[public]` method is not asked about.

## Alternatives considered

- **Return the set of permissions**, as the issue proposed. The framework would have to know which parent is the
  tenant to build the `Ctx`.
- **Give `Authenticator` the path.** It would mix who the caller is with what they may do, and it is not
  asynchronous, while a membership is a row in a database.
- **Put every pair in the credential**, such as `a:channels.delete`. The token grows with the memberships, and one
  that was revoked lives until the token expires.
- **Leave it to the service.** `Scoped<T>` still protects each record, but a method that forgets the role check
  compiles.

## Consequences

- **One more read for each such request**, usually from the database. The application decides whether to cache
  it, and for how long a revoked role may live.
- **It replaces the permissions of the credential under a parent.** A global administrator needs a rule in the
  authorizer.
- **Only HTTP asks it.** An agent tool of a facade under a parent (ADR 0048), the `Authorize` behavior and the admin
  console still check the credential's own permissions. Do not expose such a facade as tools when the
  permission depends on the parent. Debt accepted on 2026-12-28.
- **It says nothing about the record.** The service still checks that the channel is in that organization.

## Implementation status (2026-12-28)

**Built.** `seiva::http::{ScopedAuthorizer, Parents, ScopedAccess}`, asked by the guard that `#[seiva::controller]`
mounts. Tests: `crates/seiva/tests/controller/scoped.rs`. Not built: the same question for agent tools.
